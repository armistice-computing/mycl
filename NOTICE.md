# Notices

Mycl is a fork of Garden, which was developed by Sophia Labs. Garden's
current form is at https://github.com/sophia-labs/gardend. The fork is
maintained by Armistice Computing.

Mycl is licensed under the [PolyForm Noncommercial License 1.0.0](LICENSE).
The license permits noncommercial use, modification and redistribution
under the same terms.

Required Notice (per the PolyForm Noncommercial license):

> Copyright Veronica Chambers (https://github.com/sophia-labs/garden)

## Third-party software

A built Mycl holds software and fonts written by other people: Rust crates
(listed in `src-tauri/Cargo.lock`), the npm packages of its window (listed in
the lock file of Shrubbery), and the fonts the window shows. Each keeps its
own license.

[`THIRD-PARTY-NOTICES.txt`](THIRD-PARTY-NOTICES.txt) names them, says where
the source of each is, and gives the license texts and copyright notices
that go with a copy. Its head says how the list was made and where it may
fall short. If you find something in Mycl that it does not name, please
open an issue. A built app carries that file, this one and `LICENSE` (as `LICENSE.txt`)
among its resources (on a Mac, in `Mycl.app/Contents/Resources`).

`scripts/third-party-notices.py` makes the file. A test fails when
`src-tauri/Cargo.lock` is no longer the one the file was made from. What no
lock file names (code inside a prebuilt file, a font inside a package) is
kept by hand in `scripts/third-party-extra`.

Some components are under the Mozilla Public License 2.0. Mycl uses them
unchanged; `THIRD-PARTY-NOTICES.txt` lists them with the address of their
source. No component listed there is taken under the GPL, the LGPL or the
AGPL. The file does not list the libraries of the operating system that
Mycl uses through its web view. On Linux those are WebKitGTK, GTK, GLib and
what they need, most of them under the LGPL; a Linux package either asks the
system for them or carries copies of them as separate library files.

Some things are not in the app. We ship none of them. They come to a
computer only when its person asks for them, from their own publishers and
under their own licenses: the PDF reading runtime (Docling, ONNX Runtime and
what they depend on), an embedding model (nomic-embed-text-v2-moe,
bge-small-en-v1.5 or all-MiniLM-L6-v2), and, for the person who chooses the
PyMuPDF4LLM way of reading PDFs, PyMuPDF and PyMuPDF4LLM, which are under the
GNU Affero General Public License 3.0 or a commercial license from Artifex.
Mycl can also call PDF programs that a person has installed themselves
(OCRmyPDF with Tesseract and Ghostscript, GROBID).

## Importer tools

Mycl links its own Trello and OneNote converters from `tools/trello-import`
and `tools/onenote-import`. Their third-party dependencies are included in
`THIRD-PARTY-NOTICES.txt`, including the unchanged
[onenote_parser](https://github.com/msiemens/onenote.rs) 2.1.0 and its macro
crate, both under the Mozilla Public License 2.0.
