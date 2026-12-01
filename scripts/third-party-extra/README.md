# Notices that no lock file gives

`scripts/third-party-notices.py` reads the crates of `src-tauri/Cargo.lock`
and the packages of the window. A built window also holds things that neither
names:

- code inside a prebuilt file of an npm package (Excalidraw's font subsetter
  holds fonteditor-core and HarfBuzz; pdf.js holds core-js; Cytoscape holds
  bezier-easing and thenable);
- fonts that come inside a package with no notice of their own (Assistant,
  the KaTeX fonts);
- a package that ships no licence file at all (Excalidraw);
- the Rust crates compiled into Oxigraph's wasm (`oxigraph-wasm/`).

Each `*.txt` here is one such component: four header lines (`Name`,
`Licence`, `Where`, `Why`), a line `---`, then the licence text, copied from
the project's own repository. The script puts them all in
`THIRD-PARTY-NOTICES.txt`.

`oxigraph-wasm/` is a manifest that is never built. It has the dependencies
of Oxigraph's JavaScript package (its `js/Cargo.toml` at the version the
window uses), so that `cargo metadata` can list the crates inside the wasm.
The published wasm was built from Oxigraph's own lock, so a version here may
differ in its last number from the one inside the wasm. The script checks
that every crate the wasm names is in the list.

When the window gains a prebuilt file that holds someone else's code, add a
file here. Nothing finds that for you: look at the built window
(`frontend/dist`) for licence banners and `.wasm` files before a release.
