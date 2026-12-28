#!/usr/bin/env python3
"""The licences of all the APK carries, as the assets of the app's Licences page.

`licences.py <out> <group:name:version|file>…` is run by Gradle with the libraries of the release
build. The crates come from `cargo tree`, the credits the two apps share from `LEGAL` in the
desktop's `actions.rs`, and each text from the crate, the library or the toolchain it belongs to, so
nothing is fetched. It fails at anything it knows no licence of, so nothing is left out unseen.

`licences/index` has a line for each row of the page, with its part, name, licence, credit in markup
and the numbers of its texts between tabs, and `licences/<number>` is a text.
"""

import ast
import html
import io
import os
import re
import shutil
import subprocess
import sys
import tomllib
import zipfile
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
TARGETS = ["aarch64-linux-android", "x86_64-linux-android"]
TEXT = re.compile(r"(licen[cs]e|copying|notice|unlicense|al2\.0|lgpl2\.1)[^/]*$", re.I)

# What GTK calls the licences of the shared credits, and what those the desktop words itself are under.
GTK = {
    "Gpl30": "GPL-3.0-or-later",
    "Lgpl21": "LGPL-2.1-or-later",
    "Lgpl21Only": "LGPL-2.1-only",
    "Lgpl30": "LGPL-3.0-or-later",
    "Apache20": "Apache-2.0",
}
CUSTOM = {"LensFun Lens Database": "CC-BY-SA-3.0", "SigLIP 2": "Apache-2.0"}
# The shared credits the phone gives in a row of its own below.
DESKTOP = {"Map"}
# The project behind each Maven group, Apache-2.0 by the POMs of them all. JNA's own is a choice.
ANDROID = {
    "androidx": ("AndroidX", "https://developer.android.com/jetpack/androidx"),
    "com.google.guava": ("Guava", "https://github.com/google/guava"),
    "net.java.dev.jna": ("JNA", "https://github.com/java-native-access/jna"),
    "org.jetbrains": ("JetBrains annotations", "https://github.com/JetBrains/java-annotations"),
    "org.jetbrains.kotlin": ("Kotlin", "https://github.com/JetBrains/kotlin"),
    "org.jetbrains.kotlinx": ("Kotlin coroutines and serialization", "https://github.com/Kotlin"),
    "org.jspecify": ("JSpecify", "https://github.com/jspecify/jspecify"),
}


def output(*command):
    return subprocess.run(command, cwd=REPO, check=True, stdout=subprocess.PIPE, text=True).stdout


def read(path):
    return path.read_text(errors="replace")


def crates():
    """The crates linked into the library, each name and version with its licence, credit and texts."""
    targets = [arg for target in TARGETS for arg in ("--target", target)]
    tree = output(
        *("cargo", "tree", "--offline", "--locked", "-p", "violetear-android", "-e", "normal,no-proc-macro"),
        *("--prefix", "none", "--format", "{p}|{l}|{r}", *targets),
    )
    sources = Path(os.environ.get("CARGO_HOME", Path.home() / ".cargo")) / "registry/src"
    found, homes = {}, {}
    for line in sorted({line.removesuffix(" (*)") for line in tree.split("\n") if line}):
        package, licence, home = line.split("|")
        name, version, *where = package.split(" ", 2)
        if where:  # violetear's own, by their path
            continue
        # An older cargo may have left the same one under another name of the registry.
        folder, *_ = sources.glob(f"*/{name}-{version[1:]}")
        files = [f for f in sorted(folder.rglob("*")) if TEXT.match(f.name) and f.is_file()]
        # None of what a crate only tests with or could be built with.
        texts = [read(f) for f in files if not {"tests", "sqlcipher"} & set(f.relative_to(folder).parts)]
        authors = tomllib.loads(read(folder / "Cargo.toml"))["package"].get("authors", [])
        names = ", ".join(re.sub(r"\s*<.*", "", author) for author in authors)
        credit = f"By {names}" if names and not texts else ""
        found[name, version[1:]] = (licence.replace("/", " OR "), credit, texts, home)
        homes.setdefault(home, []).extend(texts)
    # One without a text has that of another crate of its repository, where it names one.
    return {key: (licence, credit, texts or homes[home] if home else texts) for key, (licence, credit, texts, home) in found.items()}


def toolchain():
    """The Rust standard library and the crates linked into it, from the toolchain's own copyright file."""
    root = Path(output("rustc", "--print", "sysroot").strip())
    linked = {re.match(r"lib(\w+)-", f.name)[1] for f in root.glob(f"lib/rustlib/{TARGETS[0]}/lib/*.rlib")}
    about, *parts = read(root / "share/doc/rust/COPYRIGHT-library.html").split("<h3>📦 ")
    # Its own files, a few of which are under a licence of their own.
    said = re.findall(r"License:</b> (.*?)</p>", about)
    names = {name for one in said for name in re.findall(r"[\w.-]+(?: WITH [\w.-]+)?", one)} - {"AND", "OR"}
    assert linked and {"Apache-2.0", "MIT"} < names
    licence = " AND ".join(["(Apache-2.0 OR MIT)", *sorted(names - {"Apache-2.0", "MIT"})])
    credit = "<br>".join(f"© {holder}" for holder in sorted(set(re.findall(r"Copyright:</b> (.*?)</p>", about))))
    # A licence and the exception it is given WITH are a text each.
    files = {file for name in names for file in name.split(" WITH ")}
    texts = [read(root / f"share/doc/rust/licenses/{file}.txt") for file in sorted(files)]
    found = {("Rust standard library", output("rustc", "--version").split()[1]): (licence, credit, texts)}
    for part in parts:
        name, version = re.match(r"([\w-]+?)-(\d.*?)</h3>", part).groups()
        if name.replace("-", "_") in linked:
            licence = re.search(r"<b>License:</b> (.*?)</p>", part)[1]
            found[name, version] = (html.unescape(licence), "", [html.unescape(text) for text in re.findall(r"<pre>(.*?)</pre>", part, re.S)])
    return found


def shared():
    """The credits both apps give, from the desktop's list, as the title, the copyright, GTK's name of the licence and markup."""
    [legal] = re.findall(r"const LEGAL: &\[Legal\] = &(\[.*?\n\]);", read(REPO / "apps/gtk/src/actions.rs"), re.S)
    legal = re.sub(r"^\s*//.*$", "", legal, flags=re.M).replace("Some(", "(")
    # A `Some` over several lines ends in a comma, which makes a tuple of it here.
    plain = lambda field: field[0] if isinstance(field, tuple) else field
    credits = [tuple(map(plain, credit)) for credit in ast.literal_eval(re.sub(r"gtk::License::(\w+)", r'"\1"', legal))]
    assert DESKTOP < {credit[0] for credit in credits}
    return [credit for credit in credits if credit[0] not in DESKTOP]


def inside(data):
    """The licence texts in an AAR or a JAR, those of the JARs in it too."""
    with zipfile.ZipFile(io.BytesIO(data)) as archive:
        for name in archive.namelist():
            if name.endswith(".jar"):
                yield from inside(archive.read(name))
            elif TEXT.search(name.rsplit("/", 1)[-1]):
                yield archive.read(name).decode()


def flowed(text):
    """`text` without the line breaks of a fixed width, which a phone's screen is narrower than."""
    blocks = []
    for block in re.split(r"\n\s*\n", text.replace("\r", "").strip()):
        lines = [line.strip() for line in block.split("\n")]
        # A line much shorter than the others ended there on purpose.
        said, widest = lines[0], max(map(len, lines))
        for before, line in zip(lines, lines[1:]):
            starts = re.match(r"(?-i:Copyright)|\(c\)|©|http|[-*•=]|\(?([a-z]|[ivx]+|\d+)[.)]\s", line, re.I)
            said += ("\n" if starts or widest < 40 or len(before) < 0.6 * widest else " ") + line
        blocks.append(said)
    return "\n\n".join(blocks)


def main(out, artifacts):
    linked = crates()
    by_name = {name: key for key in linked for name in [key[0]]}
    android = {}
    for artifact in artifacts:
        group, file = artifact.split(":", 1)[0], artifact.split("|", 1)[1]
        project = ANDROID["androidx" if group.startswith("androidx.") else group]
        android.setdefault(project, set()).update(inside(Path(file).read_bytes()))
    [apache] = android[ANDROID["androidx"]]
    # The whole texts for what names a licence and carries none of it.
    whole = {
        "GPL-3.0-or-later": read(REPO / "LICENSE"),
        "LGPL-2.1-or-later": linked[by_name["rawler"]][2][0],
        "Apache-2.0": apache,
        "MIT": read(Path(output("rustc", "--print", "sysroot").strip()) / "share/doc/rust/licenses/MIT.txt"),
        "MPL-2.0": linked[by_name["nucleo-matcher"]][2][0],
    }

    repository = tomllib.loads(read(REPO / "Cargo.toml"))["workspace"]["package"]["repository"]
    rows = [("", "Violetear", "GPL-3.0-or-later", repository, "", [])]
    credited = set()
    for title, copyright, licence, said in shared():
        credit = "<br>".join(filter(None, (copyright, said)))
        # A crate as well, whose licence and texts are the ones to show.
        if key := by_name.get(title.lower()):
            credited.add(key)
            rows.append(("", title, linked[key][0], address(*key), credit, linked[key][2]))
        else:
            # Ported into violetear, so its source is there, but for those that say where they are
            # from.
            named = (CUSTOM[title], "") if licence == "Custom" else (GTK[licence], repository)
            rows.append(("", title, *named, credit, []))
    fonts = REPO / "crates/core/fonts/LICENSE"
    rows += [
        ("", "DejaVu Sans Bold", "Bitstream-Vera", "https://dejavu-fonts.github.io", "", [read(fonts)]),
        ("", "Material Icons", "Apache-2.0", "https://fonts.google.com/icons", "© Google", []),
        ("", "Natural Earth", "Public domain", "https://www.naturalearthdata.com/", "Made with Natural Earth, whose map data is in the public domain.", []),
        ("", "SQLite", "Public domain", "https://sqlite.org/copyright.html", "The author disclaims copyright to this source code.", []),
    ]
    rows += [("Android libraries", name, "Apache-2.0", home, "", texts) for (name, home), texts in android.items()]
    ffi = REPO / "android/licences/libffi"
    rows += [("Android libraries", "libffi", "MIT", "https://github.com/libffi/libffi", "", [read(ffi)])]
    rust = {**toolchain(), **{key: crate for key, crate in linked.items() if key not in credited}}
    rows += [("Rust crates", " ".join(key), licence, address(*key), credit, texts) for key, (licence, credit, texts) in rust.items()]

    shutil.rmtree(out / "licences", ignore_errors=True)
    (out / "licences").mkdir(parents=True)
    kept, index = {}, []
    for part, name, licence, home, credit, texts in sorted(rows, key=lambda row: (row[0], row[1] != "Violetear", row[1].lower())):
        # Of a choice the text of one does.
        texts = texts or [whole[one] for one in licence.split(" OR ") if one in whole][:1]
        # The shortest first, which is the one with a name in it.
        numbers = [str(kept.setdefault(flowed(text), len(kept))) for text in sorted(set(texts), key=lambda text: (len(text), text))]
        assert numbers or credit and ("<a " in credit or licence == "Public domain"), f"{name} has no text of {licence}"
        link = f'<a href="{home}">{home}</a>' if home else ""
        index.append("\t".join((part, name, licence, "<br>".join(filter(None, (credit, link))), ",".join(numbers))))
    (out / "licences/index").write_text("\n".join(index))
    for text, number in kept.items():
        (out / f"licences/{number}").write_text(text)


def address(name, version):
    """Where the source of a crate is, which the MPL and the LGPL ask to say."""
    return "https://github.com/rust-lang/rust" if name == "Rust standard library" else f"https://crates.io/crates/{name}/{version}"


if __name__ == "__main__":
    main(Path(sys.argv[1]), sys.argv[2:])
