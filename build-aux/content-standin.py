#!/usr/bin/env python3
# /// script
# requires-python = ">=3.11"
# dependencies = ["onnx==1.24.0", "numpy==2.5.5", "protobuf==7.37.1"]
# ///
"""Make the stand-in for content search's model that the tests and drills run on.

Usage: uv run build-aux/content-standin.py crates/core/tests/fixtures/content

It writes the real model's three files, image.onnx, text.onnx and tokenizer.json, with the same
inputs and outputs in about 2 KB, and the same bytes at every run. A vector is four values
repeated to 768. A photo's first three are how far the mean of its red, green and blue lies from
grey, and "red", "green" and "blue" lie on the same axes, so a red photo has a cosine of 0.99 with
"red" and of -0.5 with the other two. Any other word is on the fourth axis, where no photo is.
"""
import json
import sys
from pathlib import Path

from onnx import TensorProto, checker, helper

WIDTH = 768
# Red, green and blue less their mean, so grey is no colour.
COLOURS = [[2 / 3, -1 / 3, -1 / 3, 0], [-1 / 3, 2 / 3, -1 / 3, 0], [-1 / 3, -1 / 3, 2 / 3, 0]]
# What a grey photo has left, at a right angle to every colour, so that no vector is all zeros.
GREY = [0.1, 0.1, 0.1, 0]
OTHER = [0, 0, 0, 1]
# Each token's values, by its id. The end of the text weighs next to nothing.
TOKENS = {"<pad>": [0] * 4, "<eos>": [0, 0, 0, 0.01], "<bos>": OTHER, "<unk>": OTHER}
TOKENS |= dict(zip(["red", "green", "blue"], COLOURS))


def model(name, given, nodes, **constants):
    """An ONNX model from `given`, whose `nodes` answer in `few`, repeated to WIDTH values."""
    constants["repeats"] = (TensorProto.INT64, [2], [1, WIDTH // 4])
    nodes.append(helper.make_node("Tile", ["few", "repeats"], ["pooler_output"]))
    answer = helper.make_tensor_value_info("pooler_output", TensorProto.FLOAT, ["n", WIDTH])
    weights = [helper.make_tensor(key, *value) for key, value in constants.items()]
    graph = helper.make_graph(nodes, name, [given], [answer], weights)
    made = helper.make_model(graph, ir_version=8, opset_imports=[helper.make_opsetid("", 17)])
    checker.check_model(made, full_check=True)
    return made.SerializeToString(deterministic=True)


def flat(rows):
    return [value for row in rows for value in row]


def main():
    out = Path(sys.argv[1])
    out.mkdir(parents=True, exist_ok=True)
    pixels = helper.make_tensor_value_info("pixel_values", TensorProto.FLOAT, ["n", 3, 256, 256])
    (out / "image.onnx").write_bytes(model(
        "image", pixels,
        [
            helper.make_node("ReduceMean", ["pixel_values"], ["mean"], axes=[2, 3], keepdims=0),
            helper.make_node("MatMul", ["mean", "colours"], ["colour"]),
            helper.make_node("Add", ["colour", "grey"], ["few"]),
        ],
        colours=(TensorProto.FLOAT, [3, 4], flat(COLOURS)),
        grey=(TensorProto.FLOAT, [4], GREY),
    ))
    ids = helper.make_tensor_value_info("input_ids", TensorProto.INT64, ["n", 64])
    (out / "text.onnx").write_bytes(model(
        "text", ids,
        [
            helper.make_node("Gather", ["tokens", "input_ids"], ["each"]),
            helper.make_node("ReduceSum", ["each", "axes"], ["few"], keepdims=0),
        ],
        tokens=(TensorProto.FLOAT, [len(TOKENS), 4], flat(TOKENS.values())),
        axes=(TensorProto.INT64, [1], [1]),
    ))
    # The canonical form of the `tokenizers` crate 1.0, which takes a word as a whole or as unknown.
    one = [{"seq": "A", "type_id": 0}, {"ids": [1], "type_id": 0}]
    two = [{"seq": "B", "type_id": 1}, {"ids": [1], "type_id": 1}]
    tokenizer = {
        "version": "2.0",
        "truncation": None,
        "padding": None,
        "added_tokens": [],
        "normalizer": None,
        "pre_tokenizer": {
            "type": "Split", "pattern": {"String": " "}, "behavior": "Removed", "invert": False,
        },
        "post_processor": {"type": "TemplateProcessing", "single": one, "pair": one + two},
        "decoder": None,
        "model": {
            "type": "BPE", "byte_level": False, "unk_token": "<unk>", "fuse_unk": True,
            "ignore_merges": True, "vocab": {token: id for id, token in enumerate(TOKENS)}, "merges": [],
        },
    }
    (out / "tokenizer.json").write_text(json.dumps(tokenizer, indent=1) + "\n", encoding="utf-8")


main()
