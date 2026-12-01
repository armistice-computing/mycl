//! The notices that go with a built Mycl are those of the crates it is built
//! from.
//!
//! `THIRD-PARTY-NOTICES.txt` holds the licence texts and copyright notices of
//! everything a built app carries. Most of those licences ask for exactly
//! that: the notice goes with every copy. The file is made by
//! `scripts/third-party-notices.py` and records the `Cargo.lock` it was made
//! from. When a crate is added, removed or changed, the lock changes, and
//! this test fails until the script is run again. The script also stops when
//! a new crate can only be had under the GPL, the LGPL or the AGPL, which a
//! person must read before it ships.
//!
//! WHAT THIS TEST DOES NOT SEE. The window's packages are in the same file,
//! and their lock is in the Shrubbery repository: run the script before every
//! release, on a clean Shrubbery checkout at the commit the release is built
//! from. And a lock file is not the whole of a built window: code inside a
//! prebuilt file, a font inside a package, a wasm. Those are kept by hand in
//! `scripts/third-party-extra` (read its README), and this test only checks
//! that the file was made from the hand-kept notices as they now are.

use sha2::{Digest, Sha256};

const NOTICES: &str = include_str!("../../THIRD-PARTY-NOTICES.txt");
const LOCK: &str = include_str!("../Cargo.lock");
const TAURI_CONF: &str = include_str!("../tauri.conf.json");
const MARK: &str = "Cargo.lock sha256: ";

fn lock_hash(lock: &str) -> String {
    // The same lock with Windows line ends is the same lock. The script does
    // the same.
    Sha256::digest(lock.replace("\r\n", "\n").as_bytes()).iter().map(|byte| format!("{byte:02x}")).collect()
}

#[test]
fn the_notices_were_made_from_this_cargo_lock() {
    let recorded = NOTICES.lines().find_map(|line| line.strip_prefix(MARK)).unwrap_or("").trim();
    assert_eq!(
        recorded,
        lock_hash(LOCK),
        "\n\nsrc-tauri/Cargo.lock changed, so THIRD-PARTY-NOTICES.txt no longer matches what the app is built from.\n\
         Make it again, from the repository's top folder, and commit the result:\n\n    \
         python3 scripts/third-party-notices.py --shrubbery <a CLEAN Shrubbery checkout at main, packages installed>\n\n\
         (The shared ../shrubbery is usually somebody's branch. The head of the script says more.)\n\
         If the script stops at a crate under the GPL, the LGPL or the AGPL, do not go around it: tell Eschaton.\n\n"
    );
}

/// The file is of no use to the person who has the app unless the app carries
/// it. The licence of Mycl itself and its required notice go the same way.
#[test]
fn the_built_app_carries_the_licence_and_the_notices() {
    let conf: serde_json::Value = serde_json::from_str(TAURI_CONF).expect("tauri.conf.json");
    let resources = &conf["bundle"]["resources"];
    for (from, to) in [("../THIRD-PARTY-NOTICES.txt", "THIRD-PARTY-NOTICES.txt"), ("../LICENSE", "LICENSE.txt"), ("../NOTICE.md", "NOTICE.md")] {
        assert_eq!(resources[from].as_str(), Some(to), "tauri.conf.json bundle.resources must carry {from}");
    }
}

#[test]
fn the_notices_say_what_they_cover() {
    for part in [
        "2. RUST CRATES IN THE APP",
        "3. PACKAGES IN THE WINDOW",
        "4. RUST CRATES IN THE WINDOW'S OXIGRAPH WASM",
        "5. IN THE WINDOW AND NAMED BY NO LOCK FILE",
        "6. LICENCE TEXTS AND COPYRIGHT NOTICES",
        "Shrubbery commit: ",
    ] {
        assert!(NOTICES.contains(part), "THIRD-PARTY-NOTICES.txt has no {part:?}: was it made by the script?");
    }
    assert_eq!(lock_hash("a\r\nb\r\n"), lock_hash("a\nb\n"));
}

/// The hand-kept notices, hashed as the script hashes them: each file's path
/// from `scripts/third-party-extra`, a zero byte, its bytes, a zero byte, in
/// the order of a sorted walk.
#[test]
fn the_notices_were_made_from_the_hand_kept_notices_as_they_are() {
    fn walk(folder: &std::path::Path, root: &std::path::Path, hasher: &mut Sha256) {
        // As the script: no dot files, no `target`, and only the kinds of
        // file that are kept there by hand.
        let kept = |name: &str| [".txt", ".md", ".toml", ".lock", ".rs"].iter().any(|end| name.ends_with(end));
        let mut entries: Vec<_> = std::fs::read_dir(folder)
            .expect("scripts/third-party-extra")
            .filter_map(|entry| entry.ok())
            .filter(|entry| {
                let name = entry.file_name().to_string_lossy().to_string();
                if entry.path().is_dir() { !name.starts_with('.') && name != "target" } else { kept(&name) }
            })
            .collect();
        entries.sort_by_key(|entry| entry.file_name());
        // The script takes the files of a folder first, then its folders.
        for entry in entries.iter().filter(|entry| entry.path().is_file()) {
            let relative = entry.path().strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
            hasher.update(relative.as_bytes());
            hasher.update([0]);
            // Bytes, as the script: `\r\n` becomes `\n` and nothing else changes.
            let bytes = std::fs::read(entry.path()).unwrap();
            let mut unix = Vec::with_capacity(bytes.len());
            for (index, byte) in bytes.iter().enumerate() {
                if *byte == b'\r' && bytes.get(index + 1) == Some(&b'\n') {
                    continue;
                }
                unix.push(*byte);
            }
            hasher.update(&unix);
            hasher.update([0]);
        }
        for entry in entries.iter().filter(|entry| entry.path().is_dir()) {
            walk(&entry.path(), root, hasher);
        }
    }
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("scripts").join("third-party-extra");
    let mut hasher = Sha256::new();
    walk(&root, &root, &mut hasher);
    let now: String = hasher.finalize().iter().map(|byte| format!("{byte:02x}")).collect();
    let recorded = NOTICES.lines().find_map(|line| line.strip_prefix("Hand-kept notices sha256: ")).unwrap_or("").trim();
    assert_eq!(
        recorded, now,
        "\n\nscripts/third-party-extra changed, so THIRD-PARTY-NOTICES.txt no longer holds it as it is.\n\
         Make the file again (the head of scripts/third-party-notices.py says how) and commit the result.\n\n"
    );
}
