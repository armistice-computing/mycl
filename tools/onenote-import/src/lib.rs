//! Turn a folder of OneNote section files (`.one`) into a folder of Markdown
//! notes that Mycl's vault import takes.
//!
//! The input is what a person gets when they download a notebook's folder
//! from OneDrive, or the backup files of OneNote for Mac: one `.one` file for
//! each section, in folders for section groups. Nothing is fetched from
//! anywhere, and no Microsoft account is used.
//!
//! The output, under one folder named after the notebook:
//! - a folder for each section, with one `.md` file for each page;
//! - in each section folder, `attachments/` with the pictures and files of
//!   its pages;
//! - `OneNote import report.md`: what was read, and what was not carried
//!   over.
//!
//! Every string in a notebook is another person's text. It is escaped before
//! it is written (`text.rs`), and a title never chooses where a file goes.
//!
//! How OneNote stores runs of formatting, link addresses, numbered lists and
//! checkbox tags was learned from the parser's sister project one2md (MIT,
//! Markus Siemens). No code of it is linked.

pub mod text;

mod page;

use onenote_parser::section::Section;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// The most `.one` files read from one folder.
pub const MAX_SECTIONS: usize = 2_000;
/// The largest `.one` file read.
pub const MAX_SECTION_BYTES: u64 = 512 * 1024 * 1024;
/// The largest picture or attached file carried over.
pub const MAX_ATTACHMENT_BYTES: u64 = 256 * 1024 * 1024;
/// The most bytes of pictures and attached files carried over from one
/// notebook, and the most of them by number. A notebook can name one large
/// file many times at no cost to itself; here each naming is a copy.
pub const MAX_ALL_ATTACHMENT_BYTES: u64 = 4 * 1024 * 1024 * 1024;
pub const MAX_ATTACHMENTS: usize = 20_000;
/// The most subpages a page is wired to, and the most of a child's title
/// kept in the wire. The vault import refuses a note whose front matter is
/// over 64 KiB, and that refusal stops the whole import.
pub const MAX_WIRED_SUBPAGES: usize = 200;
/// The most bytes of `wires:` lines in one note's front matter.
pub const MAX_WIRE_BYTES: usize = 40 * 1024;
/// The longest title, author or section name written into front matter, in
/// characters and in bytes.
pub const MAX_FIELD_CHARS: usize = 240;
pub const MAX_FIELD_BYTES: usize = 720;

pub const REPORT_FILE: &str = "OneNote import report.md";
/// The largest graph.json the vault import reads (`MAX_MANIFEST` in
/// `src-tauri/src/vault_plan_export.rs`). A larger one would make the import
/// refuse the folder, so the page order is left out before that happens.
pub const MAX_MANIFEST_BYTES: usize = 8 * 1024 * 1024;

/// The name and version of this importer, as each note and the report carry
/// it. RAISE THE VERSION (in Cargo.toml) whenever a change makes the same
/// notebook come out differently, so that a person can tell which of their
/// notes an older importer made and may want to import again.
///
/// This is enforced, not only asked for: `version-mark.txt` beside
/// Cargo.toml holds the version and a fingerprint of this source, and a test
/// in the app's suite (`src-tauri/src/importer_version_guard_tests.rs`)
/// fails on any change here until the mark is written again.
pub const IMPORTER: &str = concat!("onenote-import ", env!("CARGO_PKG_VERSION"));
/// The version of the OneNote reader this importer is built with. It is
/// pinned in Cargo.toml; a test keeps the two the same.
pub const READER: &str = "onenote_parser 2.1.0";

/// The version of Mycl this importer was built with: the importer lives in
/// Mycl's source, and this is that source's version.
pub fn mycl_version() -> String {
    let config = include_str!("../../../src-tauri/tauri.conf.json");
    config
        .split("\"version\"")
        .nth(1)
        .and_then(|rest| rest.split('"').nth(1))
        .filter(|version| !version.is_empty() && version.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '+'))
        .unwrap_or("unknown")
        .to_string()
}

/// What the conversion made: every file, by its path under the output
/// folder, and the count of what was and was not carried over.
#[derive(Debug, Default)]
pub struct Output {
    budget: Option<Budget>,
    pub files: BTreeMap<String, Vec<u8>>,
    pub report: Report,
    pub notebook: String,
    /// When the conversion was made, as seconds since 1970.
    pub made_at: i64,
    /// The bytes and the number of the pictures and attached files so far.
    pub attachment_bytes: u64,
    pub attachment_count: usize,
    /// How many attachments each section has so far, by its folder. The
    /// number is part of an attachment's name.
    pub section_attachments: BTreeMap<String, usize>,
}

/// Native capture policy. Payload limits are not a bound on parser memory.
#[derive(Clone, Copy, Debug)]
pub struct OutputLimits {
    pub bytes: usize,
    pub entries: usize,
    pub note_bytes: usize,
    pub attachment_bytes: usize,
}

pub const OUTPUT_LIMIT: &str = "OneNote conversion exceeds output limits.";

#[derive(Debug)]
struct Budget {
    limits: OutputLimits,
    bytes: usize,
    directories: BTreeSet<String>,
    report_bytes: usize,
    failed: bool,
}

impl Budget {
    fn new(limits: OutputLimits) -> Self {
        Self { limits, bytes: 0, directories: BTreeSet::new(), report_bytes: 0, failed: false }
    }
}

impl Output {
    fn remaining(&self) -> usize {
        self.budget.as_ref().map_or(usize::MAX, |b| b.limits.bytes - b.bytes)
    }

    fn text_room(&self) -> usize {
        self.budget.as_ref().map_or(usize::MAX, |b| self.remaining().min(b.limits.note_bytes))
    }

    fn fail(&mut self) {
        if let Some(b) = &mut self.budget { b.failed = true; }
    }

    fn check(&self) -> Result<(), String> {
        if self.budget.as_ref().is_some_and(|b| b.failed) { Err(OUTPUT_LIMIT.into()) } else { Ok(()) }
    }

    fn fits_entry(&self, path: &str) -> bool {
        self.budget.as_ref().is_none_or(|b| {
            let parents = path.match_indices('/').filter(|(i, _)| !b.directories.contains(&path[..*i])).count();
            !b.failed && self.files.len() + b.directories.len() + parents < b.limits.entries
        })
    }

    fn remark(&mut self, note: String) {
        let room = self.text_room();
        if let Some(b) = &mut self.budget {
            // Report bullets escape punctuation and include a prefix and newline.
            let next = b.report_bytes.saturating_add(note.len().saturating_mul(2)).saturating_add(3);
            if next > room || b.failed { b.failed = true; return; }
            b.report_bytes = next;
        }
        self.report.notes.push(note);
    }

    /// Add a file at `path`. False, and nothing is added, when a file is
    /// already there: one output never replaces another without a word.
    pub fn put(&mut self, path: String, bytes: Vec<u8>) -> bool {
        if let Some(b) = &self.budget {
            let per_file = if path.ends_with(".md") { b.limits.note_bytes } else { b.limits.attachment_bytes };
            if !self.fits_entry(&path) || bytes.len() > self.remaining().min(per_file) {
                self.fail();
                return false;
            }
        }
        match self.files.entry(path) {
            std::collections::btree_map::Entry::Vacant(place) => {
                if let Some(b) = &mut self.budget {
                    b.bytes += bytes.len();
                    for (i, _) in place.key().match_indices('/') {
                        b.directories.insert(place.key()[..i].to_string());
                    }
                }
                place.insert(bytes);
                true
            }
            std::collections::btree_map::Entry::Occupied(_) => false,
        }
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub sections: usize,
    pub pages: usize,
    pub pictures: usize,
    pub attached_files: usize,
    pub tables: usize,
    /// Handwriting and drawings. They are not carried over.
    pub ink: usize,
    /// Mathematics. Carried over as plain text, without its layout.
    pub math: usize,
    /// Content of a kind the parser does not know.
    pub unknown: usize,
    /// One sentence for each thing that was left out or that went wrong.
    pub notes: Vec<String>,
}

/// The `.one` files under `source`, each with the folders it sits in below
/// `source` (the section groups). Sorted, so two runs give the same output.
/// Symbolic links are not followed. OneNote's own recycle bin is left out.
pub fn section_files(source: &Path) -> Result<Vec<(Vec<String>, PathBuf)>, String> {
    fn walk(dir: &Path, groups: &[String], found: &mut Vec<(Vec<String>, PathBuf)>) -> Result<(), String> {
        let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)
            .map_err(|error| format!("{}: {error}", dir.display()))?
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .collect();
        entries.sort();
        for path in entries {
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            let name = path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
            if meta.is_dir() {
                if name.eq_ignore_ascii_case("OneNote_RecycleBin") || name.starts_with('.') {
                    continue;
                }
                if groups.len() >= 16 {
                    return Err(format!("{}: section groups are nested too deep", path.display()));
                }
                let mut inner = groups.to_vec();
                inner.push(name);
                walk(&path, &inner, found)?;
            } else if meta.is_file() && name.to_ascii_lowercase().ends_with(".one") {
                if found.len() >= MAX_SECTIONS {
                    return Err(format!("more than {MAX_SECTIONS} section files"));
                }
                found.push((groups.to_vec(), path));
            }
        }
        Ok(())
    }
    let mut found = Vec::new();
    if source.is_file() {
        found.push((Vec::new(), source.to_path_buf()));
    } else {
        walk(source, &[], &mut found)?;
    }
    Ok(found)
}

/// Convert the notebook folder (or the single `.one` file) at `source`.
/// Nothing is written: the caller writes `Output::files`.
pub fn convert(source: &Path) -> Result<Output, String> {
    convert_inner(source, None)
}

pub fn convert_bounded(source: &Path, limits: OutputLimits) -> Result<Output, String> {
    convert_inner(source, Some(limits))
}

fn convert_inner(source: &Path, limits: Option<OutputLimits>) -> Result<Output, String> {
    let files = section_files(source)?;
    if files.is_empty() {
        return Err(format!(
            "{}: no OneNote section files (.one) here. Download the notebook's folder from OneDrive, or point at the folder of OneNote's backup files",
            source.display()
        ));
    }
    let notebook_title = if source.is_file() {
        source.parent().and_then(Path::file_name)
    } else {
        source.file_name()
    }
    .map(|name| name.to_string_lossy().into_owned())
    .unwrap_or_default();
    let mut notebook = text::file_name(&notebook_title, "OneNote notebook");
    // The notebook's folder sits beside graph.json.
    if notebook.eq_ignore_ascii_case("graph.json") {
        notebook = "OneNote notebook".to_string();
    }

    let made_at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|since| since.as_secs() as i64)
        .unwrap_or(0);
    let mut output = Output { notebook: notebook.clone(), made_at, budget: limits.map(Budget::new), ..Output::default() };
    let parser = onenote_parser::Parser::new();
    // The paths of the pages, in the order OneNote has them in each section.
    let mut page_order: Vec<String> = Vec::new();
    // Every page of the notebook has an identity that no other page has.
    let mut page_ids: BTreeSet<String> = BTreeSet::new();
    let mut next_page = 0usize;
    // Folder names already given out, by their parent folder.
    let mut taken: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut group_folders: BTreeMap<Vec<String>, String> = BTreeMap::new();
    group_folders.insert(Vec::new(), notebook.clone());
    // The report sits in the notebook's folder; no section takes its name.
    taken.entry(notebook.clone()).or_default().insert(REPORT_FILE.to_lowercase());
    taken.entry(notebook.clone()).or_default().insert(REPORT_FILE.trim_end_matches(".md").to_lowercase());

    for (groups, path) in files {
        output.check()?;
        let shown = path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
        match std::fs::metadata(&path) {
            Ok(meta) if meta.len() > MAX_SECTION_BYTES => {
                output.remark(format!("The section file \"{shown}\" is larger than this tool reads, and was left out."));
                continue;
            }
            Err(error) => {
                output.remark(format!("The section file \"{shown}\" could not be read ({error}), and was left out."));
                continue;
            }
            _ => {}
        }
        let as_text = path.to_string_lossy().into_owned();
        let typed = typed_path::TypedPath::derive(as_text.as_str()).to_path_buf();
        let section: Section = match parser.parse_section(typed.to_path()) {
            Ok(section) => section,
            Err(error) => {
                output.remark(format!("The section file \"{shown}\" could not be understood ({error}), and was left out."));
                continue;
            }
        };
        // The folder of the section's group, made on the way down.
        let mut folder = notebook.clone();
        for depth in 1..=groups.len() {
            let key = groups[..depth].to_vec();
            folder = match group_folders.get(&key) {
                Some(folder) => folder.clone(),
                None => {
                    let name = text::unique_name(&text::file_name(&groups[depth - 1], "Section group"), taken.entry(folder.clone()).or_default());
                    let made = format!("{folder}/{name}");
                    group_folders.insert(key, made.clone());
                    made
                }
            };
        }
        // The section's name is the one the file holds inside, which is the
        // name the person sees in OneNote. The file's own name can be an
        // older one: a section made as "Untitled Section" and renamed keeps
        // "Untitled Section.one" on OneDrive. The file's name is used only
        // when the file holds no name.
        let stem = path.file_stem().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
        let held = section.display_name().trim();
        let wanted = if held.is_empty() { stem.as_str() } else { held };
        if wanted.len() > output.text_room() { return Err(OUTPUT_LIMIT.into()); }
        let section_name = text::unique_name(&text::file_name(wanted, "Section"), taken.entry(folder.clone()).or_default());
        let section_folder = format!("{folder}/{section_name}");
        output.report.sections += 1;
        // What the parser itself remarked on, in its own words, each once.
        // Some of it is harmless ("preserving its contents"); the person
        // can judge from the words.
        let mut remarks: BTreeMap<String, usize> = BTreeMap::new();
        let mut warning_bytes = 0usize;
        for warning in section.report().warnings() {
            if limits.is_some() {
                warning_bytes = warning_bytes.saturating_add(warning.message().len())
                    .saturating_add(warning.page().map_or(0, |(_, title)| title.len())).saturating_add(32);
                if warning_bytes > output.text_room() { return Err(OUTPUT_LIMIT.into()); }
            }
            let place = warning.page().map(|(_, title)| format!(" on the page \"{title}\"")).unwrap_or_default();
            *remarks.entry(format!("{}{place}", warning.message())).or_default() += 1;
        }
        for (remark, times) in remarks {
            let times = if times > 1 { format!(" ({times} times)") } else { String::new() };
            output.remark(format!("In the section \"{section_name}\" the OneNote reader remarked: {remark}{times}."));
        }

        let mut page_names = BTreeSet::new();
        // The attachments folder is a name no page may take.
        page_names.insert("attachments".to_string());
        // The pages in OneNote's order, each with an identity and its
        // subpages. A subpage belongs to the nearest page before it that is
        // one level up.
        let iter = || section.page_series().iter().flat_map(|series| series.pages());
        if let Some(limits) = limits {
            let mut metadata_bytes = 0usize;
            for (i, page) in iter().enumerate() {
                metadata_bytes = metadata_bytes.saturating_add(page.title_text().map_or(0, str::len))
                    .saturating_add(page.link_target_id().len()).saturating_add(1);
                if i >= limits.entries.saturating_sub(output.files.len()) || metadata_bytes > output.remaining()
                    || page.title_text().map_or(0, str::len) > output.text_room()
                    || page.link_target_id().len() > output.text_room() {
                    return Err(OUTPUT_LIMIT.into());
                }
            }
        }
        let pages: Vec<&onenote_parser::page::Page> = iter().collect();
        let listed: Vec<page::Listed> = pages
            .iter()
            .map(|page| {
                next_page += 1;
                page::Listed::new(page, next_page, &mut page_ids)
            })
            .collect();
        let children = page::children_of(&listed);
        for (index, page) in pages.iter().enumerate() {
            let contained: Vec<&page::Listed> = children[index].iter().map(|child| &listed[*child]).collect();
            let path = page::write_page(page, &listed[index], &contained, &section_name, &section_folder, &mut page_names, &mut output);
            output.check()?;
            // OneNote's own order of the pages of a section.
            page_order.push(path);
        }
    }
    output.check()?;
    if output.report.sections == 0 {
        return Err(format!("no section could be read:\n{}", output.report.notes.join("\n")));
    }
    // The mark of Mycl's own Markdown-folder format, at the top of the
    // output. With it the vault import reads `id` and `wires` in the notes'
    // front matter (a page's `contains` wires to its subpages), and `order`
    // here: the pages of each section in OneNote's order, which the import
    // puts on the sidebar. The order of the SECTIONS is not known: the
    // notebook's table of contents in a OneDrive download lists none.
    let manifest_room = output.budget.as_ref().map_or(usize::MAX, |b| output.remaining().min(b.limits.attachment_bytes));
    let graph_json = if let Some(manifest) = manifest(&page_order, manifest_room)? {
        manifest
    } else {
        output.remark("The notebook has so many pages that their order could not be written down for the import. The pages are all here; in the sidebar they will not be in OneNote's order.".to_string());
        manifest(&[], manifest_room)?.ok_or(OUTPUT_LIMIT)?
    };
    output.check()?;
    if let Some(b) = &output.budget {
        if b.report_bytes > output.text_room().min(output.remaining().saturating_sub(graph_json.len())) {
            return Err(OUTPUT_LIMIT.into());
        }
    }
    let report = report_markdown(&output);
    if !output.put(format!("{notebook}/{REPORT_FILE}"), report.into_bytes()) || !output.put("graph.json".to_string(), graph_json.into_bytes()) {
        output.check()?;
        return Err("the report or graph.json has the name of something already written. Nothing was written".to_string());
    }
    Ok(output)
}

fn manifest(order: &[String], room: usize) -> Result<Option<String>, String> {
    let mut out = format!("{{\"format\":\"mycl-markdown-folder\",\"version\":1,\"madeBy\":\"{IMPORTER}\",\"order\":[");
    for (i, path) in order.iter().enumerate() {
        let field = text::front_matter_value(path);
        let len = out.len() + usize::from(i != 0) + field.len() + 3;
        if len > MAX_MANIFEST_BYTES { return Ok(None); }
        if len > room { return Err(OUTPUT_LIMIT.into()); }
        if i != 0 { out.push(','); }
        out.push_str(&field);
    }
    if out.len() + 3 > room { return Err(OUTPUT_LIMIT.into()); }
    out.push_str("]}\n");
    Ok(Some(out))
}

fn report_markdown(output: &Output) -> String {
    let report = &output.report;
    let mut text = String::new();
    text.push_str(&format!("---\ntitle: {}\nid: \"mycl-import-report-onenote\"\n---\n\n", text::front_matter_value("OneNote import report")));
    text.push_str(&format!(
        "This folder was made from the OneNote notebook \"{}\" by Mycl's OneNote converter.\n\n",
        text::escape_inline(&output.notebook)
    ));
    text.push_str("## How this was made\n\n");
    text.push_str(&format!("- Importer: {IMPORTER}\n"));
    text.push_str(&format!("- OneNote reader: {READER}\n"));
    text.push_str(&format!("- Mycl version the importer was built with: {}\n", mycl_version()));
    text.push_str(&format!("- Made on: {}\n", text::iso_time(output.made_at)));
    text.push_str("\nEach note says in its front matter which importer made it (`importer`). When a later importer does better, that line tells you which notes an older one made.\n\n");
    text.push_str("## What was read\n\n");
    for (count, what) in [
        (report.sections, "section(s)"),
        (report.pages, "page(s)"),
        (report.pictures, "picture(s)"),
        (report.attached_files, "attached file(s)"),
        (report.tables, "table(s)"),
    ] {
        text.push_str(&format!("- {count} {what}\n"));
    }
    text.push_str("\n## What was not carried over\n\n");
    text.push_str("- The place of each box on a page. OneNote lets a note sit anywhere; here the boxes of a page follow one another from the top down.\n");
    text.push_str("- Colours, fonts and sizes of text. Bold, italic, struck-through text, links, headings, lists, checkboxes and tables are kept.\n");
    text.push_str(&format!("- Handwriting and drawings: {} on these pages. Each is marked in its page.\n", report.ink));
    text.push_str(&format!("- The layout of mathematics: {} formula(s) are kept as plain text.\n", report.math));
    if report.unknown > 0 {
        text.push_str(&format!("- {} piece(s) of a kind this converter does not know. Each is marked in its page.\n", report.unknown));
    }
    text.push_str("- Earlier versions of pages, and the notebook's recycle bin.\n");
    text.push_str("\n## Order and subpages\n\n");
    text.push_str("The pages of each section are in the order OneNote had them. The sections themselves are in the order of their names: a notebook downloaded from OneDrive does not say what order its sections were in.\n\n");
    text.push_str("A OneNote subpage is a note like the others. Its parent page has a `contains` wire to it, so the two are tied as they were. Choose this whole folder when you import, not the notebook's folder inside it: the wires are made only then.\n");
    if !report.notes.is_empty() {
        text.push_str("\n## Notes\n\n");
        for note in &report.notes {
            text.push_str(&format!("- {}\n", text::escape_inline(note)));
        }
    }
    text
}

/// Write `output` under `destination`, which must not exist. The files are
/// written to a folder beside it first and moved into place at the end, so a
/// run that fails leaves nothing that looks finished.
pub fn write(output: &Output, destination: &Path) -> Result<(), String> {
    if destination.exists() {
        return Err(format!("{} is already there. Give a folder that does not exist yet", destination.display()));
    }
    let parent = destination.parent().filter(|parent| !parent.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let name = destination.file_name().ok_or("the destination has no name")?.to_string_lossy().into_owned();
    // A folder of its own beside the destination, with a name nobody else
    // has: `create_dir` fails if it is there.
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|since| since.subsec_nanos()).unwrap_or(0);
    let staging = parent.join(format!(".{name}.writing-{}-{nanos}", std::process::id()));
    std::fs::create_dir(&staging).map_err(|error| format!("{}: {error}", staging.display()))?;
    let made = (|| -> Result<(), String> {
        for (relative, bytes) in &output.files {
            // A path made here holds only names from `text::file_name`. Still,
            // check: nothing is written outside the folder.
            if relative.split('/').any(|part| part.is_empty() || part == "." || part == "..") || relative.contains('\\') {
                return Err(format!("refusing a path that leaves the folder: {relative}"));
            }
            let path = staging.join(relative);
            let folder = path.parent().ok_or("a file with no folder")?;
            std::fs::create_dir_all(folder).map_err(|error| format!("{}: {error}", folder.display()))?;
            std::fs::write(&path, bytes).map_err(|error| format!("{}: {error}", path.display()))?;
        }
        // The move into place never replaces: if a folder of that name was
        // made while this ran, even an empty one, it stays as it is and this
        // run fails. (`std::fs::rename` would replace an empty folder.)
        #[cfg(unix)]
        let moved = rustix::fs::renameat_with(rustix::fs::CWD, &staging, rustix::fs::CWD, destination, rustix::fs::RenameFlags::NOREPLACE)
            .map_err(|error| error.to_string());
        // Off Unix there is no rename that refuses to replace: on current
        // Windows `std::fs::rename` replaces an empty directory too. So the
        // move is refused there until one exists (collection imports are
        // refused on Windows anyway: vault_import's pending payload is
        // Unix-only).
        #[cfg(not(unix))]
        let moved: Result<(), String> = Err("writing an import folder is not yet supported on this platform".to_string());
        moved.map_err(|error| {
            format!("{}: {error}. If something of that name was made while this ran, it was left as it is", destination.display())
        })
    })();
    if made.is_err() {
        let _ = std::fs::remove_dir_all(&staging);
    }
    made
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_files_and_shared_directories_consume_the_same_budget() {
        let limits = OutputLimits { bytes: 8, entries: 4, note_bytes: 4, attachment_bytes: 8 };
        let make = || Output { budget: Some(Budget::new(limits)), ..Output::default() };
        let mut out = make();
        assert!(!out.put("a.md".into(), vec![0; 5]));
        assert!(out.files.is_empty());
        let mut out = make();
        assert!(out.put("s/page.md".into(), vec![0; 4]));
        assert!(out.put("s/report.md".into(), vec![0; 3]));
        assert!(!out.put("graph.json".into(), vec![0; 2]));
        assert_eq!(out.remaining(), 1);
        assert_eq!(out.check().unwrap_err(), OUTPUT_LIMIT);
        let mut out = make();
        for name in ["s/a.md", "s/b.md", "graph.json"] { assert!(out.put(name.into(), vec![])); }
        assert!(!out.put("s/c.md".into(), vec![]));
        assert_eq!(out.files.len(), 3);
    }

    #[test]
    fn report_remarks_and_manifest_are_bounded_before_assembly() {
        let limits = OutputLimits { bytes: 16, entries: 3, note_bytes: 8, attachment_bytes: 8 };
        let mut out = Output { budget: Some(Budget::new(limits)), ..Output::default() };
        out.remark("ab".into());
        out.remark("cd".into());
        assert_eq!(out.report.notes, ["ab"]);
        assert_eq!(out.check().unwrap_err(), OUTPUT_LIMIT);
        let size = manifest(&[], usize::MAX).unwrap().unwrap().len();
        assert!(manifest(&[], size).unwrap().is_some());
        assert_eq!(manifest(&["abc".into()], size).unwrap_err(), OUTPUT_LIMIT);
    }

    #[test]
    fn the_report_names_the_importer_the_reader_and_mycl() {
        let output = Output { notebook: "N".into(), made_at: 1_796_057_580, ..Output::default() };
        let report = report_markdown(&output);
        assert!(report.contains(&format!("- Importer: onenote-import {}", env!("CARGO_PKG_VERSION"))), "{report}");
        assert!(report.contains("- OneNote reader: onenote_parser 2.1.0"), "{report}");
        assert!(report.contains("- Made on: 2026-11-30T16:53:00Z"), "{report}");
        let mycl = mycl_version();
        assert!(mycl.chars().next().is_some_and(|c| c.is_ascii_digit()), "Mycl's version was not found: {mycl}");
        assert!(report.contains(&format!("built with: {mycl}")), "{report}");
    }

    #[test]
    fn one_output_never_replaces_another() {
        let mut output = Output::default();
        assert!(output.put("a/b.md".into(), b"first".to_vec()));
        assert!(!output.put("a/b.md".into(), b"second".to_vec()));
        assert_eq!(output.files["a/b.md"], b"first");
    }

    #[test]
    fn writing_never_replaces_a_folder_and_leaves_nothing_behind_when_it_fails() {
        let root = std::env::temp_dir().join(format!("onenote-import-test-{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().subsec_nanos()));
        std::fs::create_dir_all(&root).unwrap();
        let mut output = Output::default();
        output.put("N/S/page.md".into(), b"note".to_vec());
        let destination = root.join("out");
        write(&output, &destination).unwrap();
        assert_eq!(std::fs::read(destination.join("N/S/page.md")).unwrap(), b"note");
        // A second run to the same place: refused, the first run's files stay.
        output.files.insert("N/S/page.md".into(), b"other".to_vec());
        assert!(write(&output, &destination).is_err());
        assert_eq!(std::fs::read(destination.join("N/S/page.md")).unwrap(), b"note");
        // An EMPTY folder of that name is not replaced either.
        let empty = root.join("empty");
        std::fs::create_dir(&empty).unwrap();
        assert!(write(&output, &empty).is_err());
        assert_eq!(std::fs::read_dir(&empty).unwrap().count(), 0);
        // A path that leaves the folder: refused, and no staging folder is left.
        let mut bad = Output::default();
        bad.files.insert("../escape.md".into(), b"x".to_vec());
        assert!(write(&bad, &root.join("bad")).is_err());
        let left: Vec<String> = std::fs::read_dir(&root).unwrap().map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned()).collect();
        assert!(left.iter().all(|name| name == "out" || name == "empty"), "{left:?}");
        assert!(!root.join("escape.md").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_reader_named_in_the_report_is_the_one_that_is_pinned() {
        let version = READER.rsplit(' ').next().unwrap();
        assert!(include_str!("../Cargo.toml").contains(&format!("onenote_parser = \"={version}\"")), "READER and Cargo.toml differ");
    }
}
