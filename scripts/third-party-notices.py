#!/usr/bin/env python3
"""Write THIRD-PARTY-NOTICES.txt: the licences and copyright notices of the
software that a built Mycl carries.

Many of those licences (MIT, BSD, ISC, Apache-2.0, OFL-1.1) ask that their
text and copyright line go with every copy, a built app included. This script
collects them, and the built app carries the file (`bundle.resources` in
`src-tauri/tauri.conf.json`).

Run it from anywhere:

    python3 scripts/third-party-notices.py --shrubbery <a clean checkout>

`--shrubbery` must be a CLEAN Shrubbery checkout at the commit the app is
built from (main, for a release), with its packages installed
(`pnpm install --frozen-lockfile`). The shared working tree of the frontend
people is usually on another branch: make a worktree of your own.

It needs the crates of `src-tauri/Cargo.lock` on this computer (any build has
fetched them), and once `cargo fetch --manifest-path
scripts/third-party-extra/oxigraph-wasm/Cargo.toml`. The script itself reads;
it installs and fetches nothing.

A lock file is not the whole of what a built window holds. What no lock names
is kept by hand in `scripts/third-party-extra` (read its README).

What it lists:
- Rust: every crate the app can link on a platform we build for, with the
  default features and `devtools`. Crates that only run while building are left out, except
  proc-macro crates, which are kept: the list may hold more than the app, and
  never less.
- The window: every production package of `@shrubbery/organism` and of the
  workspace packages it uses. Again more than the built window, never less.

A test (`third_party_notices_guard_tests.rs`) fails when `Cargo.lock` is not
the one this file was made from. Then run this script again.
"""
import argparse
import hashlib
import json
import os
import re
import subprocess
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
MANIFEST = os.path.join(ROOT, "src-tauri", "Cargo.toml")
LOCK = os.path.join(ROOT, "src-tauri", "Cargo.lock")
OUT = os.path.join(ROOT, "THIRD-PARTY-NOTICES.txt")
EXTRA = os.path.join(HERE, "third-party-extra")

# Every platform a release is, or may be, built for.
TRIPLES = [
    "aarch64-apple-darwin",
    "x86_64-apple-darwin",
    "x86_64-unknown-linux-gnu",
    "aarch64-unknown-linux-gnu",
    "x86_64-pc-windows-msvc",
]

# A name that holds one of these words anywhere: `MIT-LICENSE`, `THIRD_PARTY`.
LICENCE_FILE = re.compile(r"(?i)(licen[cs]e|copying|notice|copyright|third[_-]?party|patents|^ofl)")
NOT_A_TEXT = (".rs", ".js", ".mjs", ".cjs", ".ts", ".py", ".json", ".toml", ".yml", ".yaml", ".sh", ".c", ".h", ".cc", ".go", ".png", ".svg", ".html", ".css", ".map", ".inc", ".cmake", ".mk", ".in")
# Folders of a crate that hold code the crate brings along (C or C++).
SKIPPED_FOLDERS = {"tests", "test", "contrib", "programs", "examples", "doc", "docs", "benches", "fuzz", ".github"}
MAX_TEXT = 200_000
GPL_TEXT = re.compile(r"\s*GNU GENERAL PUBLIC LICENSE")
# Crates that bring a library offered under the GPL or a permissive licence.
# A new one must be read by a person before it is added here.
TAKEN_UNDER_THE_OTHER_CHOICE = {"oxrocksdb-sys", "zstd-sys"}

BSD3_TEXT = """Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions are met:

1. Redistributions of source code must retain the above copyright notice, this
   list of conditions and the following disclaimer.
2. Redistributions in binary form must reproduce the above copyright notice,
   this list of conditions and the following disclaimer in the documentation
   and/or other materials provided with the distribution.
3. Neither the name of the copyright holder nor the names of its contributors
   may be used to endorse or promote products derived from this software
   without specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS"
AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE
DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR CONTRIBUTORS BE LIABLE
FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL
DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR
SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER
CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY,
OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE."""

MIT_TEXT = """Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE."""

ISC_TEXT = """Permission to use, copy, modify, and/or distribute this software for any
purpose with or without fee is hereby granted, provided that the above
copyright notice and this permission notice appear in all copies.

THE SOFTWARE IS PROVIDED "AS IS" AND THE AUTHOR DISCLAIMS ALL WARRANTIES WITH
REGARD TO THIS SOFTWARE INCLUDING ALL IMPLIED WARRANTIES OF MERCHANTABILITY
AND FITNESS. IN NO EVENT SHALL THE AUTHOR BE LIABLE FOR ANY SPECIAL, DIRECT,
INDIRECT, OR CONSEQUENTIAL DAMAGES OR ANY DAMAGES WHATSOEVER RESULTING FROM
LOSS OF USE, DATA OR PROFITS, WHETHER IN AN ACTION OF CONTRACT, NEGLIGENCE OR
OTHER TORTIOUS ACTION, ARISING OUT OF OR IN CONNECTION WITH THE USE OR
PERFORMANCE OF THIS SOFTWARE."""

ZLIB_TEXT = """This software is provided 'as-is', without any express or implied warranty.
In no event will the authors be held liable for any damages arising from the
use of this software.

Permission is granted to anyone to use this software for any purpose,
including commercial applications, and to alter it and redistribute it
freely, subject to the following restrictions:

1. The origin of this software must not be misrepresented; you must not claim
   that you wrote the original software. If you use this software in a
   product, an acknowledgment in the product documentation would be
   appreciated but is not required.
2. Altered source versions must be plainly marked as such, and must not be
   misrepresented as being the original software.
3. This notice may not be removed or altered from any source distribution."""


def fail(message):
    sys.exit(f"third-party-notices: {message}")


def sha256_of(path):
    return hashlib.sha256(open(path, "rb").read().replace(b"\r\n", b"\n")).hexdigest()


def read_text(path):
    data = open(path, "rb").read(MAX_TEXT)
    text = data.decode("utf-8", errors="replace").replace("\r\n", "\n").replace("\r", "\n")
    return "\n".join(line.rstrip() for line in text.split("\n")).strip("\n")


def licence_files(folder, deep):
    """Licence files at the top of a package; with `deep`, also those of the
    code it brings along, three folders down at most."""
    found = []
    for here, folders, files in os.walk(folder):
        depth = 0 if here == folder else os.path.relpath(here, folder).count(os.sep) + 1
        folders[:] = sorted(f for f in folders if deep and depth < 3 and f.lower() not in SKIPPED_FOLDERS and f != "node_modules")
        for name in sorted(files):
            # A dot file or a template is a tool's, not a licence text.
            if LICENCE_FILE.search(name) and not name.startswith(".") and "template" not in name.lower() and not name.lower().endswith(NOT_A_TEXT):
                found.append(os.path.relpath(os.path.join(here, name), folder).replace(os.sep, "/"))
    return found


# ---- Rust -----------------------------------------------------------------


def cargo_metadata(manifest, triple, features):
    cmd = ["cargo", "metadata", "--format-version", "1", "--manifest-path", manifest, "--filter-platform", triple, "--locked", "--offline"]
    if features:
        cmd += ["--features", features]
    done = subprocess.run(cmd, capture_output=True, text=True)
    if done.returncode != 0:
        fail(f"cargo metadata for {manifest} ({triple}) failed. Fetch its crates once: cargo fetch --manifest-path {manifest}\n{done.stderr.strip()[-800:]}")
    return json.loads(done.stdout)


def crates(manifest=MANIFEST, triples=TRIPLES, features="devtools", kind="crate"):
    # `devtools` is in the build Eschaton installs (scripts/install-garden.sh)
    # and not in a release. Listing with it keeps the list a superset.
    found = {}
    for triple in triples:
        meta = cargo_metadata(manifest, triple, features)
        packages = {p["id"]: p for p in meta["packages"]}
        nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
        root = meta["resolve"]["root"]
        seen, stack = set(), [root]
        while stack:
            here = stack.pop()
            if here in seen:
                continue
            seen.add(here)
            for dep in nodes[here]["deps"]:
                # A normal dependency. Build and dev dependencies are not in the app.
                if any(kind["kind"] is None for kind in dep["dep_kinds"]):
                    stack.append(dep["pkg"])
        seen.discard(root)
        for package_id in seen:
            package = packages[package_id]
            found[(package["name"], package["version"])] = package
    rows = []
    for (name, version), package in sorted(found.items()):
        folder = os.path.dirname(package["manifest_path"])
        if package["source"] is None:
            # The two Mycl converters are first-party; their registry
            # dependencies have already been visited in the walk above.
            if os.path.relpath(folder, ROOT) in {"tools/trello-import", "tools/onenote-import"}:
                continue
            fail(f"classify local dependency before publishing notices: {name}")
        rows.append({
            "kind": kind,
            "name": name,
            "version": version,
            "licence": package.get("license") or ("see its licence file" if package.get("license_file") else "not stated"),
            "where": package.get("repository") or package.get("homepage") or f"https://crates.io/crates/{name}",
            "authors": ", ".join(package.get("authors") or []),
            "folder": folder,
            # Deep: a crate may bring code of other people in a subfolder,
            # with that code's own licence file beside it.
            "files": licence_files(folder, True),
        })
    return rows


# ---- What no lock file names ----------------------------------------------


def wasm_crates(window):
    """The crates inside Oxigraph's wasm, from the manifest that stands for
    it. Stops if the wasm names a crate that the list does not hold."""
    rows = crates(os.path.join(EXTRA, "oxigraph-wasm", "Cargo.toml"), ["wasm32-unknown-unknown"], None, "crate in the wasm")
    listed = {row["name"] for row in rows}
    package = [row for row in window if row["name"] == "oxigraph"]
    if not package:
        fail("the window has no `oxigraph` package any more: remove scripts/third-party-extra/oxigraph-wasm and this check")
    wanted = open(os.path.join(EXTRA, "oxigraph-wasm", "Cargo.toml")).read()
    for row in package:
        if f'oxigraph = {{ version = "={row["version"]}"' not in wanted:
            fail(f"the window uses oxigraph {row['version']}; scripts/third-party-extra/oxigraph-wasm/Cargo.toml is for another version. Bring it in step with Oxigraph's js/Cargo.toml.")
        data = open(os.path.join(row["folder"], "web_bg.wasm"), "rb").read()
        named = set(m.decode() for m in re.findall(rb"registry/src/[^/]+/([A-Za-z0-9_\-]+?)-\d+\.\d+\.\d+[A-Za-z0-9.+\-]*/", data))
        missing = sorted(named - listed)
        if missing:
            fail("Oxigraph's wasm names crates that scripts/third-party-extra/oxigraph-wasm does not list: " + ", ".join(missing))
    return rows


def extras():
    rows = []
    for name in sorted(os.listdir(EXTRA)):
        if not name.endswith(".txt"):
            continue
        head, mark, text = open(os.path.join(EXTRA, name), encoding="utf-8").read().partition("\n---\n")
        fields = dict(line.split(": ", 1) for line in head.split("\n") if ": " in line)
        if not mark or not text.strip() or not all(key in fields for key in ("Name", "Licence", "Where", "Why")):
            fail(f"scripts/third-party-extra/{name}: needs Name, Licence, Where, Why, a line `---`, then the text")
        rows.append({
            "kind": "extra", "name": fields["Name"], "version": "", "licence": fields["Licence"], "where": fields["Where"],
            "authors": "", "why": fields["Why"], "folder": EXTRA, "files": [name], "text": text.strip("\n"),
        })
    return rows


# ---- The window -----------------------------------------------------------


def npm_packages(shrubbery):
    cmd = ["pnpm", "-C", shrubbery, "--filter", "@shrubbery/organism...", "licenses", "list", "--prod", "--json"]
    done = subprocess.run(cmd, capture_output=True, text=True)
    if done.returncode != 0:
        fail(f"pnpm licenses failed in {shrubbery} (run `pnpm install` there):\n{done.stderr.strip()[-800:]}")
    listing = json.loads(done.stdout)
    rows = []
    for licence, items in listing.items():
        for item in items:
            for version, folder in zip(item["versions"], item["paths"]):
                try:
                    manifest = json.load(open(os.path.join(folder, "package.json")))
                except (OSError, ValueError):
                    manifest = {}
                # A package for one system or processor is a build tool's
                # native half. It cannot be in a web page, and leaving it out
                # makes the list the same on every computer.
                if manifest.get("os") or manifest.get("cpu"):
                    continue
                repository = manifest.get("repository")
                if isinstance(repository, dict):
                    repository = repository.get("url")
                author = manifest.get("author")
                if isinstance(author, dict):
                    author = author.get("name")
                rows.append({
                    "kind": "package",
                    "name": item["name"],
                    "version": version,
                    "licence": manifest.get("license") if isinstance(manifest.get("license"), str) else licence,
                    "where": (repository or item.get("homepage") or f"https://www.npmjs.com/package/{item['name']}").replace("git+", ""),
                    "authors": author or item.get("author") or "",
                    "folder": folder,
                    "files": licence_files(folder, item["name"] in ("pdfjs-dist",)),
                })
    rows.sort(key=lambda row: (row["name"], row["version"]))
    return rows


HAND_KEPT = (".txt", ".md", ".toml", ".lock", ".rs")


def extra_hash():
    """One hash over scripts/third-party-extra, for the guard test."""
    hasher = hashlib.sha256()
    for here, folders, files in os.walk(EXTRA):
        # Not what a computer leaves behind: `.DS_Store`, a `target` folder.
        folders[:] = sorted(f for f in folders if not f.startswith(".") and f != "target")
        for name in sorted(files):
            if not name.endswith(HAND_KEPT):
                continue
            path = os.path.join(here, name)
            hasher.update(os.path.relpath(path, EXTRA).replace(os.sep, "/").encode() + b"\0")
            hasher.update(open(path, "rb").read().replace(b"\r\n", b"\n") + b"\0")
    return hasher.hexdigest()


def git_head(folder):
    done = subprocess.run(["git", "-C", folder, "rev-parse", "HEAD"], capture_output=True, text=True)
    return done.stdout.strip() if done.returncode == 0 else "unknown"


# ---- Writing --------------------------------------------------------------


def has(licence, word):
    return word in re.split(r"[\s/()]+", licence or "")


def write(rust, window, wasm, extra, shrubbery):
    out = []
    put = out.append
    rule = "=" * 78

    put("THIRD-PARTY NOTICES FOR MYCL")
    put("")
    put("Made by scripts/third-party-notices.py. Do not edit by hand: run the script.")
    put(f"Cargo.lock sha256: {sha256_of(LOCK)}")
    put(f"Shrubbery commit: {git_head(shrubbery)}")
    put(f"Shrubbery pnpm-lock.yaml sha256: {sha256_of(os.path.join(shrubbery, 'pnpm-lock.yaml'))}")
    put(f"Hand-kept notices sha256: {extra_hash()}")
    put("")
    put("Mycl itself is under the PolyForm Noncommercial License 1.0.0 (see LICENSE.txt and")
    put("NOTICE.md). A built Mycl also holds software and fonts written by other people.")
    put("Each of those keeps its own licence. This file gives their names, where their")
    put("source is, and the licence texts and copyright notices that must go with a")
    put("copy.")
    put("")
    put("How the lists were made, so that you can judge them:")
    put("- section 2: every crate of the app's lock file that a build for any of our")
    put("  platforms can link. A given build holds fewer.")
    put("- section 3: every production package of the window's lock file, at the")
    put("  Shrubbery commit named above. The built window holds fewer.")
    put("- section 4: the crates compiled into Oxigraph's wasm, which the window")
    put("  loads. They are listed from Oxigraph's own manifest; a version may differ in")
    put("  its last number from the one inside the wasm.")
    put("- section 5: things in the window that no lock file names, found by reading")
    put("  the built window and kept by hand in scripts/third-party-extra.")
    put("Section 5 is as complete as the last reading of a built window. If you find")
    put("something in Mycl that is not here, please tell us:")
    put("https://github.com/armistice-computing/mycl/issues")
    put("")
    put(rule)
    put("1. THINGS TO KNOW")
    put(rule)
    put("")
    put("Where a component offers a choice of licences, Mycl takes it under a")
    put("permissive one: MIT or Apache-2.0 where offered. In particular oxrocksdb-sys")
    put("(\"GPL-2.0-only OR Apache-2.0\") and the RocksDB library inside it are used under")
    put("the Apache License 2.0, the Zstandard library inside zstd-sys (\"BSD or")
    put("GPL-2.0\") under its BSD licence, and dompurify (\"MPL-2.0 OR Apache-2.0\")")
    put("under the Apache License 2.0. The text of the GPL is therefore not given here.")
    # If a GPL text appears anywhere else, a person must read why.
    put("No component listed in this file is taken under the GPL, the LGPL or the AGPL.")
    put("")
    put("This file does not list the libraries of the operating system that Mycl uses")
    put("through its web view. On Linux those are WebKitGTK, GTK, GLib and what they")
    put("need, most of them under the GNU Lesser General Public License. A Linux")
    put("package of Mycl either asks the system for them or carries copies of them as")
    put("separate library files, which you may replace with your own builds. Their")
    put("source is at https://webkitgtk.org and https://gitlab.gnome.org/GNOME, and we")
    put("will give you the source of the exact versions in a package of ours if you")
    put("ask: https://github.com/armistice-computing/mycl/issues")
    put("")
    put("The Rust standard library is compiled into the app. It is under MIT or")
    put("Apache-2.0, copyright The Rust Project Contributors:")
    put("https://github.com/rust-lang/rust")
    put("")
    everything = rust + window + wasm + extra
    mpl = [row for row in everything if has(row["licence"], "MPL-2.0") and not has(row["licence"], "OR")]
    put("These components are under the Mozilla Public License 2.0. Mycl uses them")
    put("unchanged. Their source is at the address beside each, and the licence text is")
    put("at https://mozilla.org/MPL/2.0/ and in section 6.")
    put("")
    for row in mpl:
        put(f"  {row['name']} {row['version']}  {row['where']}")
    put("")
    put("Fonts in the window: Inter, JetBrains Mono, Literata, Piazzolla, Public Sans")
    put("and Source Sans 3 (each in its @fontsource-variable package, section 3; Source")
    put("Sans 3 also in section 5, with Adobe's copyright line) and Assistant (inside")
    put("Excalidraw, section 5) are under the SIL Open Font License 1.1. The KaTeX")
    put("fonts come inside the katex package; the licence file of their own repository")
    put("is in section 5.")
    put("")
    put("NOT IN THE APP. We ship none of the following. Mycl fetches the first three")
    put("kinds to your computer only when you ask for them, from their own publishers;")
    put("the last kind it only uses if you have installed it yourself. Each is under")
    put("its own licence, which is then yours to keep:")
    put("- the PDF reading runtime: Docling (MIT,")
    put("  https://github.com/docling-project/docling), ONNX Runtime, and the many")
    put("  Python packages they depend on;")
    put("- if you choose the PyMuPDF4LLM way of reading PDFs: PyMuPDF and PyMuPDF4LLM")
    put("  (https://github.com/pymupdf/PyMuPDF), which are under the GNU Affero General")
    put("  Public License 3.0 or a commercial licence from Artifex;")
    put("- an embedding model, whichever you choose: nomic-ai/nomic-embed-text-v2-moe,")
    put("  BAAI/bge-small-en-v1.5 or sentence-transformers/all-MiniLM-L6-v2, each from")
    put("  https://huggingface.co under the licence its page states;")
    put("- programs of your own that Mycl can call to read PDFs: OCRmyPDF with")
    put("  Tesseract and Ghostscript, and GROBID.")
    put("")

    def listing(title, number, rows, noun):
        put(rule)
        put(f"{number}. {title} ({len(rows)})")
        put(rule)
        put("")
        for row in rows:
            put(f"{row['name']} {row['version']}  [{row['licence']}]  {row['where']}")
        put("")
        counts = {}
        for row in rows:
            counts[row["licence"]] = counts.get(row["licence"], 0) + 1
        put(f"By licence, as each {noun} states it:")
        for licence, count in sorted(counts.items(), key=lambda item: (-item[1], item[0])):
            put(f"  {count:4}  {licence}")
        put("")

    listing("RUST CRATES IN THE APP", 2, rust, "crate")
    listing("PACKAGES IN THE WINDOW", 3, window, "package")
    listing("RUST CRATES IN THE WINDOW'S OXIGRAPH WASM", 4, wasm, "crate")

    put(rule)
    put(f"5. IN THE WINDOW AND NAMED BY NO LOCK FILE ({len(extra)})")
    put(rule)
    put("")
    for row in extra:
        put(f"{row['name']}  [{row['licence']}]  {row['where']}")
        put(f"  {row['why']}")
    put("")

    put(rule)
    put("6. LICENCE TEXTS AND COPYRIGHT NOTICES")
    put(rule)
    put("")
    put("Each text is given once, with every component that ships exactly that text.")
    put("")
    texts = {}
    without = []
    for row in everything:
        if not row["files"]:
            without.append(row)
        for name in row["files"]:
            text = row["text"] if row["kind"] == "extra" else read_text(os.path.join(row["folder"], name))
            if not text.strip():
                continue
            # RocksDB and Zstandard each offer the GPL as one of two choices
            # and ship its text. Mycl takes the other choice (section 1), so
            # the GPL's text is not a notice of ours to carry.
            if GPL_TEXT.match(text) and row["name"] in TAKEN_UNDER_THE_OTHER_CHOICE:
                continue
            key = hashlib.sha256(re.sub(r"\s+", " ", text).strip().encode()).hexdigest()
            entry = texts.setdefault(key, {"text": text, "users": []})
            entry["users"].append(f"{row['name']} {row['version']} ({name})".replace("  (", " ("))
    # Section 1 says no component is taken under the GPL, LGPL or AGPL. Make
    # that true or stop: a person must read the new component's terms.
    for row in everything:
        licence = row["licence"] or ""
        if re.search(r"GPL", licence) and not re.search(r"\bOR\b|/", licence):
            fail(f"{row['name']} {row['version']} is under {licence} with no other choice. Read its terms before shipping it.")
    for entry in texts.values():
        if re.match(r"\s*GNU (LESSER |AFFERO |LIBRARY )?GENERAL PUBLIC LICENSE", entry["text"]):
            fail("a GPL-family licence text is shipped by: " + "; ".join(entry["users"]) + ". Read why, then decide (see TAKEN_UNDER_THE_OTHER_CHOICE).")
    ordered = sorted(texts.values(), key=lambda entry: (-len(entry["users"]), entry["users"][0]))
    for entry in ordered:
        put("-" * 78)
        users = sorted(set(entry["users"]))
        put("Shipped by: " + "; ".join(users))
        put("-" * 78)
        put("")
        put(entry["text"])
        put("")

    put(rule)
    put(f"7. COMPONENTS THAT SHIP NO LICENCE FILE ({len(without)})")
    put(rule)
    put("")
    put("Each of these states its licence and ships no text of it. Its copyright")
    put("belongs to its authors, named here where the component names them. The")
    put("standard texts follow. The Apache License 2.0 and the Mozilla Public License")
    put("2.0 are in section 6.")
    put("")
    for row in without:
        authors = f"  Copyright (c) {row['authors']}" if row["authors"] else f"  Copyright (c) the {row['name']} authors"
        put(f"{row['name']} {row['version']}  [{row['licence']}]  {row['where']}")
        put(authors)
    put("")
    for title, text in (("MIT License", MIT_TEXT), ("BSD 3-Clause License", BSD3_TEXT), ("ISC License", ISC_TEXT), ("zlib License", ZLIB_TEXT)):
        put("-" * 78)
        put(title)
        put("-" * 78)
        put("")
        put(text)
        put("")
    return "\n".join(out).rstrip("\n") + "\n"


def main():
    parser = argparse.ArgumentParser(description="Write THIRD-PARTY-NOTICES.txt")
    parser.add_argument("--shrubbery", required=True, help="a Shrubbery checkout with its packages installed")
    parser.add_argument("--check", action="store_true", help="write nothing; fail if the file would change")
    args = parser.parse_args()
    shrubbery = os.path.abspath(args.shrubbery)
    if not os.path.isfile(os.path.join(shrubbery, "pnpm-lock.yaml")):
        fail(f"{shrubbery} is not a Shrubbery checkout")
    dirty = subprocess.run(["git", "-C", shrubbery, "status", "--porcelain"], capture_output=True, text=True).stdout.strip()
    if dirty:
        fail(f"{shrubbery} has uncommitted changes. Use a clean checkout at the commit the app is built from.")
    window = npm_packages(shrubbery)
    text = write(crates(), window, wasm_crates(window), extras(), shrubbery)
    if args.check:
        current = open(OUT).read() if os.path.exists(OUT) else ""
        if current != text:
            fail("THIRD-PARTY-NOTICES.txt is out of date: run this script without --check")
        print("THIRD-PARTY-NOTICES.txt is current")
        return
    open(OUT, "w").write(text)
    print(f"wrote {OUT}: {len(text) // 1024} KiB")


if __name__ == "__main__":
    main()
