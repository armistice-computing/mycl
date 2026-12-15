# Headless companion assets

Stage these alongside the desktop packages in the **same Mycl release**.
This is a native build and smoke gate, not an uploader. Run it on each
release builder (macOS ARM64, Linux ARM64 and Linux x86-64 as applicable)
against the exact clean public Mycl tag for that release:

    pnpm release:headless --tag vX.Y.Z --output /absolute/path/to/release-assets

Desktop packages currently come from the merged private sources. For headless
packages use the **published source tree**, not the private checkout: the
descriptor identifies the public export commit, not a claim of binary equality
with a private build. Start with the first release tag containing this tool;
do not backfill v0.3.0. A builder needs the Git checkout and tag refs, not
just a source tarball. Build after the release tag exists, before finalizing
the asset list and SHA256SUMS.txt.

Requires Python 3.10+, Git, the native Rust toolchain (host target installed)
and the normal native gardend build dependencies. CARGO_TARGET_DIR may point
at a release builder's cache. Use a staging directory outside the checkout.
Do not build release assets from a merely similar private commit. Do not
cross-compile and call that a native boot test. Build and run the Linux smoke
inside the same Ubuntu 22.04 builder image as the desktop Linux packages, for
the same glibc floor. On an ARM Mac, the Linux ARM64 run is native to the VM;
the amd64 run is emulated. No Windows headless asset is offered yet, regardless
of desktop support. On macOS a browser download can be quarantined: a local
smoke pass does not establish Gatekeeper acceptance or notarization.

Each native builder stages a tar.gz containing gardend, LICENSE, NOTICE.md
and THIRD-PARTY-NOTICES.txt, and a JSON descriptor alongside it. Both share
the stem mycl-headless-vX.Y.Z-<rust-target>. The descriptor identifies the
tag and source commit and provides byte length and SHA-256 hashes for the
archive and extracted executable. Publish both files when assembling the
desktop release; all platform descriptors must name the same public commit.
A checksum verifies content against a trusted descriptor, not publisher
identity by itself. Nothing here signs, notarizes or uploads a release.

Before staging, the tool extracts the executable from the new archive,
boots it in an empty private profile on 127.0.0.1 with a fresh port and
credential, checks the manifest's PID and GET /health, sends SIGTERM and
requires a clean exit. No desktop instance, owner token, or existing profile
is used. This is a core boot check, not a test of downloads, embeddings,
PDF extraction, Gatekeeper, or the minimum supported OS image. Test on the
oldest supported native builder image before advertising that compatibility.

For development only:

    python3 tools/headless-release/package.py --test-binary /path/to/gardend --output /tmp/preview-assets

Those artifacts say LOCAL-TEST and deliberately carry no tag or source commit.
Never attach them to a release. Existing output files are not overwritten.
