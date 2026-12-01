//! Nobody changes an importer without being asked whether its version must
//! go up.
//!
//! Each importer under `tools/` stamps its name and version into every note
//! it makes and into its report (Eschaton, 2026-11-30), so that a person can
//! tell later which of their notes an older importer made and may want to
//! import again. That only works if the version is raised when the output
//! changes. A comment asking for it is read by nobody.
//!
//! So each importer keeps a file `version-mark.txt` beside its Cargo.toml:
//! its version, and a fingerprint of its source. This test fails when the
//! source no longer matches the fingerprint, or the version no longer matches
//! Cargo.toml. To make it pass again you must write a new mark, and to write
//! it you must answer: does the same input now come out differently?
//!
//! - Yes: raise `version` in the importer's Cargo.toml, then write the mark.
//! - No (a comment, a refactoring, a test): write the mark with the same
//!   version.
//!
//! The failure message gives the mark to write.

use sha2::{Digest, Sha256};

struct Importer {
    name: &'static str,
    cargo_toml: &'static str,
    mark: &'static str,
    /// Every source file that decides what the importer writes.
    sources: &'static [(&'static str, &'static str)],
}

const IMPORTERS: &[Importer] = &[Importer {
    name: "tools/onenote-import",
    cargo_toml: include_str!("../../tools/onenote-import/Cargo.toml"),
    mark: include_str!("../../tools/onenote-import/version-mark.txt"),
    sources: &[
        ("src/lib.rs", include_str!("../../tools/onenote-import/src/lib.rs")),
        ("src/page.rs", include_str!("../../tools/onenote-import/src/page.rs")),
        ("src/text.rs", include_str!("../../tools/onenote-import/src/text.rs")),
        ("src/main.rs", include_str!("../../tools/onenote-import/src/main.rs")),
        // The reader's version is part of what decides the output.
        ("Cargo.toml", include_str!("../../tools/onenote-import/Cargo.toml")),
        ("Cargo.lock", include_str!("../../tools/onenote-import/Cargo.lock")),
    ],
}, Importer {
    name: "tools/trello-import",
    cargo_toml: include_str!("../../tools/trello-import/Cargo.toml"),
    mark: include_str!("../../tools/trello-import/version-mark.txt"),
    sources: &[
        ("src/lib.rs", include_str!("../../tools/trello-import/src/lib.rs")),
        ("src/vault.rs", include_str!("../../tools/trello-import/src/vault.rs")),
        ("src/wires.rs", include_str!("../../tools/trello-import/src/wires.rs")),
        ("src/markdown.rs", include_str!("../../tools/trello-import/src/markdown.rs")),
        ("src/main.rs", include_str!("../../tools/trello-import/src/main.rs")),
        ("src/tests.rs", include_str!("../../tools/trello-import/src/tests.rs")),
        ("Cargo.toml", include_str!("../../tools/trello-import/Cargo.toml")),
        ("Cargo.lock", include_str!("../../tools/trello-import/Cargo.lock")),
    ],
}];

/// A source file added to an importer and not listed above would be outside
/// the guard. So the list is checked against the folder.
#[test]
fn every_source_file_of_an_importer_is_under_the_guard() {
    for importer in IMPORTERS {
        let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join(importer.name).join("src");
        let mut on_disk: Vec<String> = std::fs::read_dir(&folder)
            .unwrap_or_else(|error| panic!("{}: {error}", folder.display()))
            .filter_map(|entry| entry.ok())
            .map(|entry| format!("src/{}", entry.file_name().to_string_lossy()))
            .filter(|name| name.ends_with(".rs"))
            .collect();
        on_disk.sort();
        let mut listed: Vec<String> = importer.sources.iter().map(|(name, _)| name.to_string()).filter(|name| name.starts_with("src/")).collect();
        listed.sort();
        assert_eq!(listed, on_disk, "{}: add every file of src/ to its `sources` in this test", importer.name);
    }
}

fn version_in(cargo_toml: &str) -> String {
    cargo_toml
        .lines()
        .find_map(|line| line.strip_prefix("version = \""))
        .and_then(|rest| rest.split('"').next())
        .unwrap_or("")
        .to_string()
}

fn fingerprint(sources: &[(&str, &str)]) -> String {
    let mut hasher = Sha256::new();
    for (name, text) in sources {
        hasher.update(name.as_bytes());
        hasher.update([0]);
        // The same file with Windows line ends is the same source.
        hasher.update(text.replace("\r\n", "\n").as_bytes());
        hasher.update([0]);
    }
    hasher.finalize().iter().take(12).map(|byte| format!("{byte:02x}")).collect()
}

#[test]
fn an_importer_that_changed_has_a_new_version_mark() {
    for importer in IMPORTERS {
        let version = version_in(importer.cargo_toml);
        assert!(!version.is_empty(), "{}: no version in Cargo.toml", importer.name);
        let wanted = format!("{version} {}", fingerprint(importer.sources));
        let recorded = importer.mark.lines().find(|line| !line.trim().is_empty() && !line.starts_with('#')).unwrap_or("").trim();
        assert_eq!(
            recorded, wanted,
            "\n\n{name} was changed, or its version was.\n\
             Does the same input now come out differently (other text, other names, other front matter, another reader version)?\n\
             - YES: raise `version` in {name}/Cargo.toml first. People use it to know what to import again.\n\
             - NO (a comment, a refactoring, a test): keep the version.\n\
             Then put this line in {name}/version-mark.txt, in place of the old one, and run the test again.\n\
             (If you raised the version, build the importer once first: its Cargo.lock holds its own version,\n\
             and the line below changes when the lock does.)\n\n    {wanted}\n\n",
            name = importer.name,
        );
    }
}

#[test]
fn the_fingerprint_changes_with_any_source_file_and_not_with_line_ends() {
    let a = fingerprint(&[("a.rs", "one\ntwo\n"), ("b.rs", "three\n")]);
    assert_eq!(a, fingerprint(&[("a.rs", "one\r\ntwo\r\n"), ("b.rs", "three\n")]));
    assert_ne!(a, fingerprint(&[("a.rs", "one\ntwo\n"), ("b.rs", "three!\n")]));
    assert_ne!(a, fingerprint(&[("a.rs", "one\ntwo\nthree\n"), ("b.rs", "")]), "moving a line to another file is a change");
    assert_eq!(version_in("[package]\nname = \"x\"\nversion = \"1.2.3\"\n"), "1.2.3");
}
