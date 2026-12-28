#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.12"
# dependencies = [
#     "blake3==1.0.12",
#     "numpy==2.5.5",
#     "onnx==1.24.0",
#     "onnx-ir==1.2.0",  # onnxruntime's quantizer imports it without asking for it
#     "onnxruntime==1.32.0",
#     "pillow==13.0.0",
#     "sympy==1.14.0",
#     "tokenizers==1.0.0",
# ]
#
# [tool.uv]
# # Holds what these bring in to one state too, as protobuf writes the files' bytes.
# exclude-newer = "2026-12-25T00:00:00Z"
# ///
"""Make the model of the content search from SigLIP 2 B/32 (Google, Apache-2.0).

Usage: uv run build-aux/content-model.py [--cache <folder>] [--check] <out-folder>

It downloads the model's ONNX form from Hugging Face at REVISION into the cache folder, refuses a
source whose SHA-256 is not the one pinned here, and writes into the out folder

  image.onnx      the image part, its matrix products in int8 with a scale a channel and those of
                  the MLPs' `fc2` layers in 4-bit
  text.onnx       the text part, its word table in int8 with a scale a word and its matrix products
                  in 4-bit
  tokenizer.json  the tokenizer in the canonical form of the `tokenizers` crate 1.0
  LICENSE         the Apache-2.0 licence after a note of what was changed

The same sources give the same bytes, whose sizes and hashes it prints.

With --check it makes nothing and scores the files in the out folder on 900 photos of
Crossmodal-3600, each with a caption in English and in German, which takes a few minutes. It fails
where they find MAX_LOSS points less than the sources do in either language.
"""

import argparse
import hashlib
import io
import json
import logging
import sys
import tarfile
import tempfile
import urllib.request
import zipfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

import numpy as np
import onnx
import onnxruntime
from blake3 import blake3
from onnx import TensorProto, helper, numpy_helper
from onnxruntime.quantization import QuantType, quantize_dynamic
from onnxruntime.quantization.matmul_nbits_quantizer import MatMulNBitsQuantizer
from PIL import Image
from tokenizers import Tokenizer

REPO = "https://huggingface.co/onnx-community/siglip2-base-patch32-256-ONNX"
REVISION = "7efccb86b5b6601bfe9e14326e1c11b40b68d44c"
CROSSMODAL = "https://open-images-dataset.s3.amazonaws.com/crossmodal-3600"
# Each source's address, size and SHA-256. The photos and captions are for the check alone.
SOURCES = {
    "vision_model.onnx": (
        f"{REPO}/resolve/{REVISION}/onnx/vision_model.onnx",
        378478689,
        "0ddb7507cfcb54c2cd503029949add9dc6586de67164bb69c2c09588cdcc9719",
    ),
    "text_model_fp16.onnx": (
        f"{REPO}/resolve/{REVISION}/onnx/text_model_fp16.onnx",
        564862230,
        "3f8149272095410332433ca84f2c99611ed4679429eff43fbf3983ea15664ef3",
    ),
    "tokenizer.json": (
        f"{REPO}/resolve/{REVISION}/tokenizer.json",
        34363039,
        "cb9140fae3ac5122c972d37adf83e1248471a38147ad76f8215c8872c6fd8322",
    ),
    "LICENSE-2.0.txt": (
        "https://www.apache.org/licenses/LICENSE-2.0.txt",
        11358,
        "cfc7749b96f63bd31c3c42b5c471bf756814053e847c10f3eb003417bc523d30",
    ),
    "images.tgz": (
        f"{CROSSMODAL}/images.tgz",
        316290330,
        "ba57c58d7f7a35d95315157b609ca280d55ba10a107026f67d2e98371e221188",
    ),
    "captions.zip": (
        "https://google.github.io/crossmodal-3600/web-data/captions.zip",
        16778794,
        "7964f969d39319a96769499b199042015754f8d5607b6aad2d1c2c2e55f5e562",
    ),
}
MODEL = ("vision_model.onnx", "text_model_fp16.onnx", "tokenizer.json")
# A source comes in this many ranges at once, as the photos' server is slow on each.
RANGES = 8
WORDS = 256000
TOKENS = 64
EDGE = 256
MAX_LOSS = 2.0
NOTE = f"""\
The files image.onnx, text.onnx and tokenizer.json are a changed copy of SigLIP 2 B/32 by Google.
The original is https://huggingface.co/google/siglip2-base-patch32-256 under the Apache License 2.0.
They were made from its ONNX form at {REPO} in revision {REVISION}.

The violetear project changed all three files with its script build-aux/content-model.py.
In image.onnx the weights of the matrix products are rounded to 8 bits, and those of the fc2 layers to 4 bits.
In text.onnx the word table is rounded to 8 bits and the weights of the matrix products to 4 bits.
In tokenizer.json the same tokenizer is written in the form of version 1.0 of the tokenizers library.

The licence of the original follows and holds for the changed files too.

"""


def fetch(cache, name):
    """A source's path in the cache, downloaded if it is not there and refused if its hash is wrong."""
    url, size, pinned = SOURCES[name]
    path = cache / name
    found = path
    if not path.exists():
        print(f"downloading {url}", file=sys.stderr)
        found = cache / f"{name}.part"

        def piece(i):
            ends = f"bytes={size * i // RANGES}-{size * (i + 1) // RANGES - 1}"
            request = urllib.request.Request(url, headers={"Range": ends})
            with urllib.request.urlopen(request, timeout=60) as answer:
                return answer.read()

        with ThreadPoolExecutor(RANGES) as pool, open(found, "wb") as out:
            out.writelines(pool.map(piece, range(RANGES)))
    with open(found, "rb") as file:
        digest = hashlib.file_digest(file, "sha256").hexdigest()
    if digest != pinned:
        sys.exit(f"{found} is refused, as its SHA-256 is {digest} and not {pinned}")
    return found.rename(path)


def four_bits(model, out):
    """Write `model` with the weights of the matrix products that are still floats in 4-bit."""
    quantizer = MatMulNBitsQuantizer(model, bits=4, block_size=32, is_symmetric=True, accuracy_level=4)
    quantizer.process()
    quantizer.model.save_model_to_file(str(out), False)


def make_image(source, out):
    products = ["MatMul", "Gemm"]
    fc2 = [n.name for n in onnx.load(source).graph.node if n.op_type in products and "fc2" in n.name]
    with tempfile.TemporaryDirectory() as scratch:
        int8 = f"{scratch}/int8.onnx"
        quantize_dynamic(
            source,
            int8,
            op_types_to_quantize=products,
            per_channel=True,
            weight_type=QuantType.QInt8,
            nodes_to_exclude=fc2,
        )
        four_bits(onnx.load(int8), out)


def make_text(source, out):
    model = onnx.load(source)
    graph = model.graph

    def widen(tensor):
        if tensor.data_type == TensorProto.FLOAT16:
            tensor.CopyFrom(numpy_helper.from_array(numpy_helper.to_array(tensor).astype(np.float32), tensor.name))

    # Every half-precision float becomes a full one, as a CPU computes in those.
    for tensor in graph.initializer:
        widen(tensor)
    for node in graph.node:
        for attribute in node.attribute:
            if node.op_type == "Cast" and attribute.name == "to" and attribute.i == TensorProto.FLOAT16:
                attribute.i = TensorProto.FLOAT
            if attribute.type == onnx.AttributeProto.TENSOR:
                widen(attribute.t)
    del graph.value_info[:]
    for value in [*graph.output, *graph.input]:
        if value.type.tensor_type.elem_type == TensorProto.FLOAT16:
            value.type.tensor_type.elem_type = TensorProto.FLOAT

    # The word table is looked up in int8 and scaled back, a scale a word.
    tensors = {t.name: t for t in graph.initializer}
    at, lookup = next(
        (i, n)
        for i, n in enumerate(graph.node)
        if n.op_type == "Gather" and n.input[0] in tensors and tensors[n.input[0]].dims[0] == WORDS
    )
    table, ids, embedded = tensors[lookup.input[0]], lookup.input[1], lookup.output[0]
    weights = numpy_helper.to_array(table)
    scales = np.maximum(np.abs(weights).max(1, keepdims=True) / 127, 1e-12).astype(np.float32)
    words = np.round(weights / scales).astype(np.int8)
    graph.initializer.remove(table)
    graph.initializer.extend([numpy_helper.from_array(words, "tok_q"), numpy_helper.from_array(scales, "tok_s")])
    graph.node.remove(lookup)
    steps = [
        helper.make_node("Gather", ["tok_q", ids], ["tq0"]),
        helper.make_node("Cast", ["tq0"], ["tq1"], to=TensorProto.FLOAT),
        helper.make_node("Gather", ["tok_s", ids], ["ts0"]),
        helper.make_node("Mul", ["tq1", "ts0"], [embedded]),
    ]
    for i, step in enumerate(steps):
        graph.node.insert(at + i, step)
    four_bits(model, out)


def make_tokenizer(source, out):
    text = Tokenizer.from_file(str(source)).to_str(pretty=True)
    # The Python package writes two empty fields that the crate's `canonicalize_file` leaves out.
    for field in ("piece_normalizer", "role_to_token"):
        text = text.replace(f'  "{field}": null,\n', "")
    out.write_text(text, encoding="utf-8")


def make(cache, out):
    image, text, tokenizer, licence = (fetch(cache, name) for name in (*MODEL, "LICENSE-2.0.txt"))
    out.mkdir(parents=True, exist_ok=True)
    make_image(image, out / "image.onnx")
    make_text(text, out / "text.onnx")
    make_tokenizer(tokenizer, out / "tokenizer.json")
    (out / "LICENSE").write_text(NOTE + licence.read_text(encoding="utf-8"), encoding="utf-8")
    for name in ("image.onnx", "text.onnx", "tokenizer.json", "LICENSE"):
        data = (out / name).read_bytes()
        print(f"{name}  {len(data)} bytes")
        print(f"  sha256  {hashlib.sha256(data).hexdigest()}")
        print(f"  blake3  {blake3(data).hexdigest()}")


def vectors(part, inputs):
    """The unit vectors a part of the model gives, each input run alone and on one thread as in violetear."""
    options = onnxruntime.SessionOptions()
    options.intra_op_num_threads = 1
    session = onnxruntime.InferenceSession(part, options, providers=["CPUExecutionProvider"])
    name = session.get_inputs()[0].name
    with ThreadPoolExecutor() as pool:
        found = np.concatenate(list(pool.map(lambda i: session.run(["pooler_output"], {name: i})[0], inputs)))
    return found / np.linalg.norm(found, axis=1, keepdims=True)


def pixels(photo):
    """A photo squashed to the model's square, in -1..1 and channel by channel."""
    small = Image.open(io.BytesIO(photo)).convert("RGB").resize((EDGE, EDGE), Image.Resampling.BILINEAR)
    return (np.asarray(small, np.float32) / 127.5 - 1).transpose(2, 0, 1)[None]


def tokens(tokenizer, captions):
    """The captions' tokens, which the tokenizer ends with token 1 and pads to TOKENS but does not cut."""
    encode = Tokenizer.from_file(str(tokenizer)).compile().encode
    found = [encode(c).ids for c in captions]
    return [np.array([ids if len(ids) <= TOKENS else ids[: TOKENS - 1] + [1]]) for ids in found]


def recall(images, texts):
    """The mean of the recall at 1, 5 and 10 in percent, where text i belongs to photo i.

    The true photo's score comes from the same matrix as the others', since one computed apart
    differs by rounding and would rank the photo below itself. Every photo not scored lower ranks
    before it, so a part that answers NaN or the same for all finds nothing.
    """
    scores = texts @ images.T
    rank = (~(scores < scores.diagonal()[:, None])).sum(1) - 1
    return 100 * np.mean([(rank < k).mean() for k in (1, 5, 10)])


def check(cache, out):
    with zipfile.ZipFile(fetch(cache, "captions.zip")) as archive, archive.open("captions.jsonl") as lines:
        rows = sorted(map(json.loads, lines), key=lambda row: row["image/key"])[::4]
    captions = [" ".join(row[lang]["caption"][0].split()).lower() for lang in ("en", "de") for row in rows]
    photos = dict.fromkeys(row["image/key"] + ".jpg" for row in rows)
    with tarfile.open(fetch(cache, "images.tgz")) as archive:
        for member in archive:
            if member.name in photos:
                photos[member.name] = pixels(archive.extractfile(member).read())

    scores = {}
    for name, image, text, tokenizer in (
        ("sources", *(fetch(cache, source) for source in MODEL)),
        ("converted", out / "image.onnx", out / "text.onnx", out / "tokenizer.json"),
    ):
        images = vectors(image, photos.values())
        english, german = np.split(vectors(text, tokens(tokenizer, captions)), 2)
        scores[name] = np.array([recall(images, english), recall(images, german)])
        print(f"{name:9}  EN {scores[name][0]:.1f}  DE {scores[name][1]:.1f}", flush=True)
    if (scores["sources"] - scores["converted"] > MAX_LOSS).any():
        sys.exit(f"the converted files lose more than {MAX_LOSS} points")


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("out", type=Path, help="the folder of the three files")
    parser.add_argument(
        "--cache", type=Path, default=Path.home() / ".cache/violetear-content-model", help="where the downloads are kept"
    )
    parser.add_argument("--check", action="store_true", help="score the files in the folder and make nothing")
    args = parser.parse_args()
    # The quantizer reports every node it passes and warns of a preparation the trial did without.
    logging.disable(logging.WARNING)
    args.cache.mkdir(parents=True, exist_ok=True)
    (check if args.check else make)(args.cache, args.out)


if __name__ == "__main__":
    main()
