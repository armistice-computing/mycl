//! The proof at the end of a redaction: search everything the app keeps on
//! disk for one graph, and say where a word still is.
//!
//! Graph document: "Redaction — where a replaced word still survives
//! (2026-11-28)". A replace changes what people and agents read. The word
//! also sits in past states (version history, restore points) and in the
//! app's own records (the operation journal, the RDF store's files). This
//! search reads the files themselves, so it finds the word wherever a later
//! change of the code may put it.
//!
//! What is read: every file of the graph's folder, and the profile's two
//! shared records (the operation journal, the jobs database).
//!
//! A search of the bytes alone is not enough, and says "clean" when it is
//! not (review, 2026-11-29):
//! - A saved document state (Yjs) keeps text in the pieces it was typed in.
//!   "explanation" typed as "e" and then "xplanation" is two pieces with a
//!   header between them. So a state is loaded and its text is read whole.
//! - A JSON file writes a quotation mark or a line break as an escape. So a
//!   JSON file is parsed and its strings are read.
//! - The old import copy keeps whole document states as base64. So a long
//!   JSON string that is base64 is decoded and read as above.
//! - A gzip or tar file is opened.
//!
//! `clean` is true only when nothing was found and every file was read.
//! What is never read is named in `not_searched`.

use crate::find_replace_text::FindSpec;
use base64::Engine;
use serde::Serialize;
use std::{
    collections::BTreeMap,
    io::Read,
    path::{Path, PathBuf},
};

/// The most findings listed one by one. The totals for each place count
/// every finding.
const MAX_LISTED_FINDINGS: usize = 400;
/// A JSON file larger than this is searched as bytes only: its strings are
/// not decoded.
const MAX_JSON_DECODE_BYTES: usize = 96 * 1024 * 1024;
/// The shortest JSON string looked at as possible base64.
const MIN_BASE64_CHARS: usize = 16;
/// The shortest decoded base64 tried as a saved state. A state that holds
/// a word in two pieces is longer than this.
const MIN_STATE_BYTES: usize = 32;
/// How deep a container inside a container is opened.
const MAX_CONTAINER_DEPTH: usize = 3;
/// The most bytes read out of one compressed file.
const MAX_UNPACKED_BYTES: u64 = 1024 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ProofFinding {
    /// What the file is, in words a person can read.
    pub(crate) place: String,
    /// The file, from the profile's folder.
    pub(crate) path: String,
    /// Where in the file, when it is a container: a member of an archive,
    /// or the name of a decoded field.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) inside: Option<String>,
    pub(crate) matches: usize,
}

#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PlaceTotal {
    pub(crate) files: usize,
    pub(crate) matches: usize,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Proof {
    /// True when the word was found nowhere and every file was read whole.
    pub(crate) clean: bool,
    /// True when every file was read whole (`unread` is empty). A proof that
    /// is not complete can not say clean.
    pub(crate) complete: bool,
    pub(crate) files_searched: usize,
    /// Totals for each place, every finding counted.
    pub(crate) places: BTreeMap<String, PlaceTotal>,
    /// The findings, at most `MAX_LISTED_FINDINGS` of them.
    pub(crate) findings: Vec<ProofFinding>,
    pub(crate) findings_cut: bool,
    /// Files that could not be read. A proof with any of these is not a
    /// proof for them.
    pub(crate) unread: Vec<String>,
    /// What this search does not read, in sentences.
    pub(crate) not_searched: Vec<String>,
}

/// What a file is, from its path inside the graph's folder.
fn place_in_graph(relative: &str) -> &'static str {
    let parts: Vec<&str> = relative.split('/').collect();
    match parts.as_slice() {
        ["documents", _, "history", ..] => "document version history",
        ["documents", _, "original", ..] => "the original file of an import",
        ["documents", ..] | ["ydocs", "documents", ..] => "a document",
        ["ydocs", "workspace", ..] => "the workspace (names of folders, files and documents; wires)",
        ["ydocs", ..] => "document records",
        ["restore-points", ..] => "a restore point",
        ["store.oxigraph", ..] => "the RDF store's files",
        ["indexes", ..] => "the search index",
        ["memory", "legacy-geist-source.json"] => "the old import copy",
        ["memory", ..] => "memories",
        ["narrative", ..] => "the Song",
        ["diary", ..] => "the Diary",
        ["values", ..] => "ratings",
        ["dreaming", ..] => "the dreamer's files",
        ["artifacts", _, "revisions", ..] => "an earlier version of an attached file",
        ["artifacts", ..] => "an attached file",
        ["artifact-regions", ..] => "a passage a wire points at in a file",
        ["images", ..] => "an image",
        ["emporium", ..] => "the typed-memory records",
        ["source-sync", ..] => "the source-sync ledger",
        ["pending-uploads", ..] => "an unfinished upload",
        ["graph.json"] => "the graph's own title and description",
        _ => "another file of the graph",
    }
}

struct Search<'a> {
    spec: &'a FindSpec,
    proof: Proof,
    /// The ids of this graph's restore points. They are taken out of
    /// everything before it is searched (a manifest, the index and the
    /// journal all hold them), so a search cannot be used to learn which
    /// points exist.
    hidden: Vec<String>,
}

const HIDDEN_ID: &str = "(a restore point)";

/// The text of a saved Yjs state, read whole: every root of the document,
/// as a map, as a list of XML and as text, since a saved state does not say
/// which of these a root is. None when `bytes` is not a Yjs state.
///
/// The readings are kept apart, because they hold the same words: `maps`
/// (names and map values), and three readings of the lists (`xml` as it is,
/// `xml_plain` without its tags, `text`). A count takes `maps` and the
/// largest of the three.
struct YjsText {
    maps: String,
    lists: [String; 3],
}

fn yjs_text(bytes: &[u8]) -> Option<YjsText> {
    use yrs::{types::ToJson, updates::decoder::Decode, GetString, ReadTxn, Transact};
    // The canonical empty state of a document never written (a new tag page,
    // for one) holds no words: it is read, and empty, not unreadable.
    if bytes == crate::document_sidecar_store::empty_ydoc_update_v1().as_slice() {
        return Some(YjsText { maps: String::new(), lists: Default::default() });
    }
    let read = std::panic::catch_unwind(|| {
        let update = yrs::Update::decode_v1(bytes).ok()?;
        let doc = yrs::Doc::new();
        doc.transact_mut().apply_update(update).ok()?;
        let txn = doc.transact();
        if txn.has_missing_updates() {
            // Some of the state waits for parts that are not here, so its
            // text is not all in the document.
            return None;
        }
        let mut read = YjsText { maps: String::new(), lists: Default::default() };
        let mut roots = 0usize;
        for (name, root) in txn.root_refs() {
            roots += 1;
            read.maps.push_str(name);
            read.maps.push('\n');
            let xml = match root {
                yrs::Out::UndefinedRef(branch) => {
                    let map = yrs::MapRef::from(branch).to_json(&txn);
                    if let Ok(value) = serde_json::to_value(&map) {
                        push_json_strings(&value, &mut read.maps);
                    }
                    read.lists[2].push_str(&yrs::TextRef::from(branch).get_string(&txn));
                    read.lists[2].push('\n');
                    yrs::XmlFragmentRef::from(branch).get_string(&txn)
                }
                other => other.to_string(&txn),
            };
            read.lists[0].push_str(&xml);
            read.lists[0].push('\n');
            push_without_tags(&xml, &mut read.lists[1]);
        }
        (roots > 0).then_some(read)
    });
    read.ok().flatten()
}

/// `xml` without its tags, so a word that is half bold is one word.
fn push_without_tags(xml: &str, text: &mut String) {
    let mut in_tag = false;
    for character in xml.chars() {
        match character {
            '<' => in_tag = true,
            '>' => in_tag = false,
            other if !in_tag => text.push(other),
            _ => {}
        }
    }
    text.push('\n');
}

/// Every string of a JSON value, keys included, one to a line.
fn push_json_strings(value: &serde_json::Value, text: &mut String) {
    match value {
        serde_json::Value::String(string) => {
            text.push_str(string);
            text.push('\n');
        }
        serde_json::Value::Array(items) => items.iter().for_each(|item| push_json_strings(item, text)),
        serde_json::Value::Object(fields) => {
            for (key, item) in fields {
                text.push_str(key);
                text.push('\n');
                push_json_strings(item, text);
            }
        }
        _ => {}
    }
}

/// Whether a file of this name is a saved Yjs state: by its name, and any
/// `.bin` among the document states or in a restore point (an older restore
/// point keeps `workspace.bin` and `documents/{id}.bin`).
fn named_as_yjs(name: &str) -> bool {
    name.ends_with("update-v1.bin")
        || name.ends_with(".yjs")
        || (name.ends_with(".bin") && (name.contains("/ydocs/") || name.contains("/restore-points/")))
}

impl Search<'_> {
    fn count_text(&self, text: &str) -> usize {
        if self.hidden.is_empty() || !text.contains("rp-") {
            return self.spec.count_in_text(text);
        }
        let mut cleared = text.to_string();
        for id in &self.hidden {
            cleared = cleared.replace(id.as_str(), HIDDEN_ID);
        }
        self.spec.count_in_text(&cleared)
    }

    fn count_bytes(&self, bytes: &[u8]) -> usize {
        if self.hidden.is_empty() || !bytes.windows(3).any(|window| window == b"rp-") {
            return self.spec.count_in_bytes(bytes);
        }
        let mut cleared = bytes.to_vec();
        for id in &self.hidden {
            let id = id.as_bytes();
            let mut at = 0;
            while at + id.len() <= cleared.len() {
                if &cleared[at..at + id.len()] == id {
                    cleared.splice(at..at + id.len(), HIDDEN_ID.bytes());
                    at += HIDDEN_ID.len();
                } else {
                    at += 1;
                }
            }
        }
        self.spec.count_in_bytes(&cleared)
    }

    fn record(&mut self, place: &str, path: &str, inside: Option<String>, matches: usize) {
        if matches == 0 {
            return;
        }
        let total = self.proof.places.entry(place.to_string()).or_default();
        total.files += 1;
        total.matches += matches;
        if self.proof.findings.len() < MAX_LISTED_FINDINGS {
            self.proof.findings.push(ProofFinding {
                place: place.to_string(),
                path: path.to_string(),
                inside,
                matches,
            });
        } else {
            self.proof.findings_cut = true;
        }
    }

    fn unread(&mut self, path: &str, inside: &Option<String>, why: &str) {
        let at = match inside {
            Some(inside) => format!("{path} :: {inside}"),
            None => path.to_string(),
        };
        self.proof.unread.push(format!("{at}: {why}"));
    }

    /// Matches in `bytes` read as they are, and read as UTF-16 when they
    /// are not text.
    fn count_plain(&self, bytes: &[u8]) -> usize {
        let mut count = self.count_bytes(bytes);
        if bytes.len() >= 4 {
            if bytes.contains(&0) {
                for skip in 0..2 {
                    for big_endian in [false, true] {
                        let units: Vec<u16> = bytes[skip..]
                            .chunks_exact(2)
                            .map(|pair| {
                                if big_endian {
                                    u16::from_be_bytes([pair[0], pair[1]])
                                } else {
                                    u16::from_le_bytes([pair[0], pair[1]])
                                }
                            })
                            .collect();
                        count += self.count_text(&String::from_utf16_lossy(&units));
                    }
                }
            }
        }
        count
    }

    /// Matches in a parsed JSON value: its strings as they read, not as they
    /// are escaped. Base64 strings are decoded and searched as content.
    fn search_json(&mut self, place: &str, path: &str, inside: &Option<String>, value: &serde_json::Value, depth: usize) -> usize {
        let mut text = String::new();
        push_json_strings(value, &mut text);
        let count = self.count_text(&text);
        let mut decoded = Vec::new();
        collect_base64(value, "", &mut decoded);
        for (field, content) in decoded {
            let label = match inside {
                Some(outer) => format!("{outer} :: {field}"),
                None => field,
            };
            self.search_content(place, path, Some(label), &content, depth + 1, true);
        }
        count
    }

    /// Search one piece of content: opened when it is a container, read as
    /// what it is. `inside` names where the content sits in its file.
    /// `maybe_yjs`: try it as a saved Yjs state whatever its name.
    fn search_content(&mut self, place: &str, path: &str, inside: Option<String>, bytes: &[u8], depth: usize, maybe_yjs: bool) {
        if depth > MAX_CONTAINER_DEPTH {
            self.unread(path, &inside, "a file inside a file inside a file, deeper than is opened");
            return;
        }
        let label = |name: &str| match &inside {
            Some(outer) => format!("{outer} :: {name}"),
            None => name.to_string(),
        };
        // What the content is called: the member or field it is, and for a
        // file itself its path (with a slash in front, so a folder can be
        // looked for as "/ydocs/").
        let name = inside.clone().unwrap_or_else(|| format!("/{path}"));

        if bytes.starts_with(&[0x1f, 0x8b]) {
            let mut unpacked = Vec::new();
            let read = flate2::read::MultiGzDecoder::new(bytes)
                .take(MAX_UNPACKED_BYTES + 1)
                .read_to_end(&mut unpacked);
            if read.is_err() {
                self.unread(path, &inside, "a compressed file that could not be read to its end");
            } else if unpacked.len() as u64 > MAX_UNPACKED_BYTES {
                self.unread(path, &inside, "a compressed file larger than is unpacked; only its first part was read");
            }
            if !unpacked.is_empty() {
                if !self.search_tar(place, path, &inside, &unpacked, depth) {
                    let unpacked_name = format!("(unpacked) {}", name.trim_end_matches(".gz"));
                    let unpacked_inside = if inside.is_some() { label(&unpacked_name) } else { unpacked_name };
                    self.search_content(place, path, Some(unpacked_inside), &unpacked, depth + 1, maybe_yjs);
                }
            }
            return;
        }
        if self.search_tar(place, path, &inside, bytes, depth) {
            return;
        }

        let bytes = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes);
        let first = bytes.iter().find(|byte| !byte.is_ascii_whitespace());
        let looks_json = matches!(first, Some(b'{') | Some(b'['));
        if name.ends_with(".jsonl") {
            // One JSON value on each line. A line that is not JSON is read
            // as bytes.
            let mut count = 0;
            for line in bytes.split(|byte| *byte == b'\n') {
                let plain = self.count_plain(line);
                match serde_json::from_slice::<serde_json::Value>(line) {
                    Ok(value) => count += plain.max(self.search_json(place, path, &inside, &value, depth)),
                    Err(_) => count += plain,
                }
            }
            self.record(place, path, inside, count);
            return;
        }
        if looks_json {
            if bytes.len() > MAX_JSON_DECODE_BYTES {
                self.unread(path, &inside, "a JSON file too large to parse; it was read as bytes, so an escaped or encoded word is not seen");
            } else {
                match serde_json::from_slice::<serde_json::Value>(bytes) {
                    Ok(value) => {
                        // The larger of the two: the strings as they read
                        // (an escape undone), and the bytes (a number, a
                        // value under a key written twice).
                        let count = self.count_plain(bytes).max(self.search_json(place, path, &inside, &value, depth));
                        self.record(place, path, inside, count);
                        return;
                    }
                    Err(_) if name.ends_with(".json") => self.unread(
                        path,
                        &inside,
                        "a JSON file that could not be parsed; it was read as bytes, so an escaped or encoded word is not seen",
                    ),
                    Err(_) => {}
                }
            }
        }

        let mut count = self.count_plain(bytes);
        // Decoded base64 is tried as a state only when it is long enough to
        // be one: an id is base64 too, and is not a state.
        let long_enough = bytes.len() > MIN_STATE_BYTES;
        if named_as_yjs(&name) || (maybe_yjs && long_enough) {
            match yjs_text(bytes) {
                // The larger of the two: the bytes hold every whole piece,
                // the loaded text holds every word made of pieces.
                Some(read) => {
                    let lists = read.lists.iter().map(|text| self.count_text(text)).max().unwrap_or(0);
                    count = count.max(self.count_text(&read.maps) + lists);
                }
                None if named_as_yjs(&name) => self.unread(
                    path,
                    &inside,
                    "a saved document state that could not be loaded; it was read as bytes, so a word typed in pieces is not seen",
                ),
                None => {}
            }
        }
        self.record(place, path, inside, count);
    }

    /// Search the members of a tar file. False when `bytes` is not one.
    fn search_tar(&mut self, place: &str, path: &str, inside: &Option<String>, bytes: &[u8], depth: usize) -> bool {
        if !looks_like_tar(bytes) {
            return false;
        }
        let mut archive = tar::Archive::new(bytes);
        let Ok(entries) = archive.entries() else {
            return false;
        };
        for entry in entries {
            let Ok(mut entry) = entry else {
                self.unread(path, inside, "an archive whose members could not all be read");
                break;
            };
            if !entry.header().entry_type().is_file() {
                continue;
            }
            let name = entry.path().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
            let member = match inside {
                Some(outer) => format!("{outer} :: {name}"),
                None => name.clone(),
            };
            let mut content = Vec::new();
            if entry.read_to_end(&mut content).is_err() {
                self.unread(path, &Some(member), "could not be read");
                continue;
            }
            let name_matches = self.count_text(&name);
            self.record(place, path, Some(format!("{member} (its name)")), name_matches);
            self.search_content(place, path, Some(member), &content, depth + 1, false);
        }
        true
    }

    fn search_file(&mut self, place: &str, file: &Path, shown: &str) {
        self.proof.files_searched += 1;
        match std::fs::read(file) {
            Ok(bytes) => self.search_content(place, shown, None, &bytes, 0, false),
            Err(error) => self.proof.unread.push(format!("{shown}: {error}")),
        }
    }
}

fn looks_like_tar(bytes: &[u8]) -> bool {
    bytes.len() >= 512 && bytes[257..262] == *b"ustar"
}

/// Every long string of `value` that is base64, decoded, with the path of
/// its field. Line breaks inside the string are allowed, and so is a
/// `data:…;base64,` lead.
fn collect_base64(value: &serde_json::Value, at: &str, found: &mut Vec<(String, Vec<u8>)>) {
    match value {
        serde_json::Value::String(text) => {
            let text = match text.find(";base64,") {
                Some(position) if text.starts_with("data:") => &text[position + 8..],
                _ => text.as_str(),
            };
            if text.len() < MIN_BASE64_CHARS || text.contains(' ') {
                return;
            }
            let packed: String = text.chars().filter(|c| !c.is_ascii_whitespace()).filter(|c| *c != '=').collect();
            let padded = match packed.len() % 4 {
                2 => format!("{packed}=="),
                3 => format!("{packed}="),
                _ => packed,
            };
            for engine in [&base64::engine::general_purpose::STANDARD, &base64::engine::general_purpose::URL_SAFE] {
                if let Ok(bytes) = engine.decode(&padded) {
                    found.push((at.to_string(), bytes));
                    break;
                }
            }
        }
        serde_json::Value::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                collect_base64(item, &format!("{at}[{index}]"), found);
            }
        }
        serde_json::Value::Object(fields) => {
            for (key, item) in fields {
                let next = if at.is_empty() { key.clone() } else { format!("{at}.{key}") };
                collect_base64(item, &next, found);
            }
        }
        _ => {}
    }
}

/// The graphs a journal line names, at any depth: the text under every key
/// that speaks of a graph (`graphId`, `graph_id`, `targetGraphId`,
/// `sourceGraphId` and the like).
fn graphs_named(value: &serde_json::Value, found: &mut Vec<String>) {
    match value {
        serde_json::Value::Object(fields) => {
            for (key, item) in fields {
                if key.to_ascii_lowercase().contains("graph") {
                    if let Some(graph) = item.as_str() {
                        found.push(graph.to_string());
                    }
                }
                graphs_named(item, found);
            }
        }
        serde_json::Value::Array(items) => items.iter().for_each(|item| graphs_named(item, found)),
        _ => {}
    }
}

/// A path under the graph's folder as it is shown. A restore point is shown
/// without its id: which points exist is for the tools that list them,
/// under their own permission.
fn shown_in_graph(graph_id: &str, relative: &str) -> String {
    match relative.strip_prefix("restore-points/") {
        Some(rest) if rest.starts_with("rp-") => {
            let rest = rest.split_once('/').map(|(_, rest)| rest).unwrap_or("");
            format!("graphs/{graph_id}/restore-points/(a restore point)/{rest}")
        }
        _ => format!("graphs/{graph_id}/{relative}"),
    }
}

fn files_under(dir: &Path, skip: &dyn Fn(&Path) -> bool, out: &mut Vec<PathBuf>, unread: &mut Vec<PathBuf>) {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(_) => {
            unread.push(dir.to_path_buf());
            return;
        }
    };
    let mut paths: Vec<PathBuf> = entries.filter_map(|entry| entry.ok().map(|entry| entry.path())).collect();
    paths.sort();
    for path in paths {
        if skip(&path) {
            continue;
        }
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            unread.push(path);
            continue;
        };
        if meta.is_dir() {
            files_under(&path, skip, out, unread);
        } else if meta.is_file() {
            out.push(path);
        }
    }
}

/// Search everything kept on disk for `graph_id` under `profile_dir`.
pub(crate) fn search(profile_dir: &Path, graph_id: &str, spec: &FindSpec) -> Proof {
    let graph_dir = profile_dir.join("graphs").join(graph_id);
    let hidden: Vec<String> = std::fs::read_dir(graph_dir.join("restore-points"))
        .map(|entries| {
            entries
                .filter_map(|entry| entry.ok().map(|entry| entry.file_name().to_string_lossy().into_owned()))
                .filter(|name| name.starts_with("rp-"))
                .collect()
        })
        .unwrap_or_default();
    let mut search = Search { spec, proof: Proof::default(), hidden };
    let relative_to_graph = |path: &Path| path.strip_prefix(&graph_dir).unwrap_or(path).to_string_lossy().replace('\\', "/");

    // The graph's own folder, whole. The vectors of the search index are
    // numbers, not words.
    let vectors = graph_dir.join("indexes").join("semantic").join("vectors");
    let skip = |path: &Path| path == vectors || path.file_name().is_some_and(|name| name == "LOCK");
    let mut files = Vec::new();
    let mut unlisted = Vec::new();
    if graph_dir.is_dir() {
        files_under(&graph_dir, &skip, &mut files, &mut unlisted);
    } else {
        search.proof.unread.push(format!("graphs/{graph_id}: there is no such folder"));
    }
    for path in unlisted {
        let shown = shown_in_graph(graph_id, &relative_to_graph(&path));
        search.proof.unread.push(format!("{shown}: could not be listed"));
    }
    for file in files {
        let relative = relative_to_graph(&file);
        let place = place_in_graph(&relative);
        let shown = shown_in_graph(graph_id, &relative);
        // The word in a file's or folder's own name, as the name is shown.
        let in_name = search.count_text(&shown);
        search.record(place, &shown, Some("(the name of the file)".to_string()), in_name);
        search.search_file(place, &file, &shown);
    }

    // The operation journal and the completion log are one file each for
    // the whole profile. A line is counted when it names this graph, and
    // also when it names no graph at all: such a line cannot be given to
    // another graph with any certainty.
    let worklog = profile_dir.join("worklog");
    let mut logs = Vec::new();
    if worklog.is_dir() {
        files_under(&worklog, &|path: &Path| path.file_name().is_some_and(|name| name == ".jsonl-locks"), &mut logs, &mut Vec::new());
    }
    for file in logs {
        let shown = format!("worklog/{}", file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
        search.proof.files_searched += 1;
        let bytes = match std::fs::read(&file) {
            Ok(bytes) => bytes,
            Err(error) => {
                search.proof.unread.push(format!("{shown}: {error}"));
                continue;
            }
        };
        let mut count = 0;
        for line in bytes.split(|byte| *byte == b'\n') {
            if line.iter().all(|byte| byte.is_ascii_whitespace()) {
                continue;
            }
            match serde_json::from_slice::<serde_json::Value>(line) {
                Ok(value) => {
                    let mut graphs = Vec::new();
                    graphs_named(&value, &mut graphs);
                    if graphs.is_empty() || graphs.iter().any(|graph| graph == graph_id) {
                        count += search.search_json("the operation journal", &shown, &None, &value, 0);
                    }
                }
                // A line that is not JSON belongs to no graph that can be
                // told: counted.
                Err(_) => count += search.count_plain(line),
            }
        }
        search.record("the operation journal", &shown, None, count);
    }

    // The jobs database is one for the whole profile and is not text, so a
    // finding there may belong to another graph.
    let jobs = profile_dir.join("jobs");
    if jobs.is_dir() {
        let mut job_files = Vec::new();
        let mut unlisted = Vec::new();
        files_under(&jobs, &|_| false, &mut job_files, &mut unlisted);
        if !unlisted.is_empty() {
            search.proof.unread.push("jobs: a part of the jobs folder could not be listed".to_string());
        }
        for file in job_files {
            let shown = format!("jobs/{}", file.strip_prefix(&jobs).unwrap_or(&file).to_string_lossy());
            search.search_file("the jobs database (shared by every graph of this profile)", &file, &shown);
        }
    }

    let mut proof = search.proof;
    proof.complete = proof.unread.is_empty();
    proof.clean = proof.places.is_empty() && proof.complete;
    proof.not_searched = vec![
        "words inside files that are not text: a PDF, an image, a zip, an office document. The app does not change these".to_string(),
        "the numbers of the search index (they are not words)".to_string(),
        "other graphs of this profile, exports already made, and backups of this disk".to_string(),
        "what an agent has already read and keeps outside the graph".to_string(),
        "pages a store has compressed (the RDF store, the jobs database): a word inside one is not seen. Until a redaction rebuilds those stores, \"clean\" does not cover them".to_string(),
        "text that was deleted from a document but is still kept in its saved state in the pieces it was typed in. The app does not keep deleted text there today".to_string(),
    ];
    proof
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(word: &str) -> FindSpec {
        FindSpec::new(word, false, false, false).unwrap()
    }

    fn profile() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("garden-redaction-proof-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("graphs/g1")).unwrap();
        dir
    }

    fn put(profile: &Path, relative: &str, bytes: &[u8]) {
        let path = profile.join(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    fn places(proof: &Proof) -> Vec<String> {
        proof.places.keys().cloned().collect()
    }

    #[test]
    fn a_graph_without_the_word_is_clean_and_one_with_it_is_not() {
        let profile = profile();
        put(&profile, "graphs/g1/documents/a/document.json", br#"{"title":"Quiet"}"#);
        let empty = search(&profile, "g1", &spec("zyq"));
        assert!(empty.clean, "{empty:?}");
        assert!(empty.complete);
        put(&profile, "graphs/g1/documents/a/document.json", br#"{"title":"About Zyq"}"#);
        let proof = search(&profile, "g1", &spec("zyq"));
        assert!(!proof.clean);
        assert_eq!(places(&proof), vec!["a document"]);
        assert_eq!(proof.findings[0].path, "graphs/g1/documents/a/document.json");
        let _ = std::fs::remove_dir_all(profile);
    }

    #[test]
    fn the_word_is_found_in_binary_bytes_in_utf16_and_in_a_file_name() {
        let profile = profile();
        let mut state = vec![0u8, 1, 2, 0xff, 0xfe];
        state.extend_from_slice(b"about zyq here");
        state.extend_from_slice(&[0xff, 0, 9]);
        put(&profile, "graphs/g1/ydocs/documents/a/update-v1.bin", &state);
        // An odd byte first, so the UTF-16 text does not start on an even byte.
        let mut wide = vec![7u8];
        wide.extend("zyq".encode_utf16().flat_map(|unit| unit.to_le_bytes()));
        put(&profile, "graphs/g1/images/i1/original/picture.bin", &wide);
        put(&profile, "graphs/g1/artifacts/a1/original/notes-zyq.txt", b"nothing here");
        let proof = search(&profile, "g1", &spec("zyq"));
        assert_eq!(proof.places["a document"].matches, 1, "{proof:?}");
        assert_eq!(proof.places["an image"].matches, 1, "{proof:?}");
        assert_eq!(proof.places["an attached file"].matches, 1, "{proof:?}");
        assert!(proof.findings.iter().any(|f| f.inside.as_deref() == Some("(the name of the file)")));
        let _ = std::fs::remove_dir_all(profile);
    }

    #[test]
    fn the_word_is_found_inside_a_restore_point_archive_and_in_a_member_name() {
        let profile = profile();
        let mut packed = Vec::new();
        {
            let gz = flate2::write::GzEncoder::new(&mut packed, flate2::Compression::default());
            let mut tar = tar::Builder::new(gz);
            for (name, body) in [("crdt/documents/a.yjs", &b"\x00\x01the zyq text"[..]), ("artifacts/a1/original/zyq.txt", &b"plain"[..])] {
                let mut header = tar::Header::new_gnu();
                header.set_size(body.len() as u64);
                header.set_mode(0o644);
                header.set_cksum();
                tar.append_data(&mut header, name, body).unwrap();
            }
            tar.into_inner().unwrap().finish().unwrap();
        }
        put(&profile, "graphs/g1/restore-points/rp-1/archive.tar.gz", &packed);
        let proof = search(&profile, "g1", &spec("zyq"));
        assert_eq!(proof.places["a restore point"].matches, 2, "{proof:?}");
        let insides: Vec<String> = proof.findings.iter().filter_map(|f| f.inside.clone()).collect();
        assert!(insides.contains(&"crdt/documents/a.yjs".to_string()), "{insides:?}");
        assert!(insides.contains(&"artifacts/a1/original/zyq.txt (its name)".to_string()), "{insides:?}");
        let _ = std::fs::remove_dir_all(profile);
    }

    #[test]
    fn the_word_is_found_in_a_base64_field_as_the_old_import_copy_keeps_documents() {
        let profile = profile();
        let mut update = vec![1u8, 3, 0xf0];
        update.extend_from_slice(b"an old memory about zyq");
        let encoded = base64::engine::general_purpose::STANDARD.encode(&update);
        assert!(!encoded.to_lowercase().contains("zyq"), "the test needs the word hidden by the encoding");
        let body = serde_json::json!({ "schemaVersion": 1, "documentsBase64": { "geist-memory-queue": encoded } });
        put(&profile, "graphs/g1/memory/legacy-geist-source.json", &serde_json::to_vec(&body).unwrap());
        let proof = search(&profile, "g1", &spec("zyq"));
        assert_eq!(places(&proof), vec!["the old import copy"], "{proof:?}");
        assert_eq!(proof.findings[0].inside.as_deref(), Some("documentsBase64.geist-memory-queue"));
        let _ = std::fs::remove_dir_all(profile);
    }

    #[test]
    fn the_journal_counts_only_the_lines_of_this_graph() {
        let profile = profile();
        let lines = concat!(
            r#"{"operationId":"1","operation":{"graphId":"g1","payload":{"content":"zyq and zyq"}}}"#, "\n",
            r#"{"operationId":"2","operation":{"graphId":"other","payload":{"content":"zyq"}}}"#, "\n",
        );
        put(&profile, "worklog/crdt-operations.jsonl", lines.as_bytes());
        let proof = search(&profile, "g1", &spec("zyq"));
        assert_eq!(proof.places["the operation journal"].matches, 2, "{proof:?}");
        let _ = std::fs::remove_dir_all(profile);
    }

    #[test]
    fn another_graph_of_the_profile_is_not_searched_and_the_jobs_database_is() {
        let profile = profile();
        put(&profile, "graphs/g2/documents/a/document.json", br#"{"title":"zyq"}"#);
        put(&profile, "jobs/jobs.turso-wal", b"\x00\x00record zyq.md\x00");
        let proof = search(&profile, "g1", &spec("zyq"));
        assert_eq!(places(&proof), vec!["the jobs database (shared by every graph of this profile)"], "{proof:?}");
        assert_eq!(proof.findings[0].path, "jobs/jobs.turso-wal");
        assert_eq!(proof.files_searched, 1, "g2's file is not opened: {proof:?}");
        let _ = std::fs::remove_dir_all(profile);
    }

    #[test]
    fn a_file_that_cannot_be_opened_is_named_as_unread() {
        let profile = profile();
        put(&profile, "graphs/g1/restore-points/rp-1/archive.tar.gz", &[0x1f, 0x8b, 0x08, 0, 1, 2, 3]);
        let proof = search(&profile, "g1", &spec("zyq"));
        assert_eq!(proof.unread.len(), 1, "{proof:?}");
        assert!(proof.places.is_empty());
        assert!(!proof.complete);
        assert!(!proof.clean, "nothing found, but a file was not read: that is not clean");
        let _ = std::fs::remove_dir_all(profile);
    }

    /// A saved state that holds "explanation" as two pieces, "e" typed
    /// before a piece that was already there. The bytes do not hold the
    /// word; the loaded document does.
    fn state_with_a_word_in_two_pieces() -> Vec<u8> {
        use yrs::{GetString, ReadTxn, Text, Transact, XmlFragment};
        let doc = yrs::Doc::new();
        let fragment = doc.get_or_insert_xml_fragment("content");
        {
            let mut txn = doc.transact_mut();
            let paragraph = fragment.insert(&mut txn, 0, yrs::XmlElementPrelim::empty("paragraph"));
            let text = paragraph.insert(&mut txn, 0, yrs::XmlTextPrelim::new(""));
            text.insert(&mut txn, 0, "xplanation given");
            drop(txn);
            let mut txn = doc.transact_mut();
            text.insert(&mut txn, 0, "An e");
        }
        let txn = doc.transact();
        assert!(fragment.get_string(&txn).contains("An explanation given"));
        txn.encode_state_as_update_v1(&yrs::StateVector::default())
    }

    #[test]
    fn a_word_typed_in_pieces_is_found_in_a_saved_state_and_in_an_archive_member() {
        let state = state_with_a_word_in_two_pieces();
        assert_eq!(spec("explanation").count_in_bytes(&state), 0, "the test needs a state whose bytes do not hold the word whole");
        let profile = profile();
        put(&profile, "graphs/g1/ydocs/documents/a/update-v1.bin", &state);
        let mut packed = Vec::new();
        {
            let gz = flate2::write::GzEncoder::new(&mut packed, flate2::Compression::default());
            let mut tar = tar::Builder::new(gz);
            let mut header = tar::Header::new_gnu();
            header.set_size(state.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            tar.append_data(&mut header, "crdt/documents/a.yjs", &state[..]).unwrap();
            tar.into_inner().unwrap().finish().unwrap();
        }
        put(&profile, "graphs/g1/restore-points/rp-abc/archive.tar.gz", &packed);
        // And as base64 in JSON, as the old import copy keeps a document.
        let body = serde_json::json!({ "documentsBase64": { "old": base64::engine::general_purpose::STANDARD.encode(&state) } });
        put(&profile, "graphs/g1/memory/legacy-geist-source.json", &serde_json::to_vec(&body).unwrap());
        let proof = search(&profile, "g1", &spec("explanation"));
        assert_eq!(proof.places["a document"].matches, 1, "{proof:?}");
        assert_eq!(proof.places["a restore point"].matches, 1, "{proof:?}");
        assert_eq!(proof.places["the old import copy"].matches, 1, "{proof:?}");
        let _ = std::fs::remove_dir_all(profile);
    }

    #[test]
    fn a_saved_state_that_cannot_be_loaded_is_unread() {
        let profile = profile();
        put(&profile, "graphs/g1/ydocs/documents/a/update-v1.bin", &[0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x7f]);
        let proof = search(&profile, "g1", &spec("zyq"));
        assert!(!proof.clean, "{proof:?}");
        assert!(proof.unread[0].contains("could not be loaded"), "{proof:?}");
        let _ = std::fs::remove_dir_all(profile);
    }

    #[test]
    fn text_with_a_quotation_mark_or_a_line_break_is_found_in_json_and_in_a_jsonl_line() {
        let profile = profile();
        let said = "he said \"zyq\"\nand left";
        put(&profile, "graphs/g1/documents/a/document.json", &serde_json::to_vec(&serde_json::json!({ "blocks": [{ "content": said }] })).unwrap());
        let line = serde_json::to_string(&serde_json::json!({ "operation": { "graphId": "g1", "payload": { "content": said } } })).unwrap();
        put(&profile, "worklog/crdt-operations.jsonl", format!("{line}\n").as_bytes());
        let update = base64::engine::general_purpose::STANDARD.encode(b"\x01\x02 a ledger line about zyq, long enough");
        let ledger = serde_json::to_string(&serde_json::json!({ "update_base64": update })).unwrap();
        put(&profile, "graphs/g1/source-sync/ledger.jsonl", format!("{ledger}\n{ledger}\n").as_bytes());
        let phrase = FindSpec::new("said \"zyq\"\nand", false, false, false).unwrap();
        let proof = search(&profile, "g1", &phrase);
        assert_eq!(proof.places["a document"].matches, 1, "{proof:?}");
        assert_eq!(proof.places["the operation journal"].matches, 1, "{proof:?}");
        let proof = search(&profile, "g1", &spec("zyq"));
        assert_eq!(proof.places["the source-sync ledger"].matches, 2, "base64 inside a .jsonl line: {proof:?}");
        let _ = std::fs::remove_dir_all(profile);
    }

    #[test]
    fn a_journal_line_that_names_no_graph_is_counted() {
        let profile = profile();
        let lines = concat!(
            r#"{"operationId":"1","status":"failed","error":"could not write zyq"}"#, "\n",
            r#"{"operationId":"2","operation":{"graph_id":"g1","payload":{"content":"zyq"}}}"#, "\n",
            r#"{"operationId":"3","operation":{"graphId":"other","payload":{"content":"zyq"}}}"#, "\n",
            "not json at all, zyq\n",
        );
        put(&profile, "worklog/crdt-operations.jsonl", lines.as_bytes());
        let proof = search(&profile, "g1", &spec("zyq"));
        assert_eq!(proof.places["the operation journal"].matches, 3, "{proof:?}");
        let _ = std::fs::remove_dir_all(profile);
    }

    #[test]
    fn a_restore_point_is_shown_without_its_id_and_its_id_cannot_be_searched_for() {
        let profile = profile();
        put(&profile, "graphs/g1/restore-points/rp-d43f00/manifest.json", br#"{"label":"zyq"}"#);
        let proof = search(&profile, "g1", &spec("zyq"));
        assert_eq!(proof.findings[0].path, "graphs/g1/restore-points/(a restore point)/manifest.json");
        let by_id = search(&profile, "g1", &FindSpec::new("rp-d43", true, false, false).unwrap());
        assert!(by_id.places.is_empty(), "the id is not in anything that is searched: {by_id:?}");
        assert!(!format!("{by_id:?}{proof:?}").contains("d43f00"));
        let _ = std::fs::remove_dir_all(profile);
    }

    #[test]
    fn a_regular_expression_and_a_different_case_are_found() {
        let profile = profile();
        put(&profile, "graphs/g1/ydocs/documents/a/blocks.json", br#"[{"content":"Host WEB01 and web02"}]"#);
        let proof = search(&profile, "g1", &FindSpec::new(r"web0\d", true, false, false).unwrap());
        assert_eq!(proof.places["a document"].matches, 2, "{proof:?}");
        let exact = search(&profile, "g1", &FindSpec::new("web01", false, true, false).unwrap());
        assert!(exact.places.is_empty(), "case sensitive: {exact:?}");
        let _ = std::fs::remove_dir_all(profile);
    }

    #[test]
    fn a_number_in_json_is_found_and_json_that_does_not_parse_is_unread() {
        let profile = profile();
        put(&profile, "graphs/g1/documents/a/document.json", br#"{"phone":4155550123,"a":"zyq","a":"x"}"#);
        let proof = search(&profile, "g1", &spec("4155550123"));
        assert_eq!(proof.places["a document"].matches, 1, "{proof:?}");
        let proof = search(&profile, "g1", &spec("zyq"));
        assert_eq!(proof.places["a document"].matches, 1, "a value under a key written twice: {proof:?}");
        put(&profile, "graphs/g1/documents/a/document.json", br#"{"title":"cut off", "x":"#);
        let proof = search(&profile, "g1", &spec("zyq"));
        assert!(!proof.clean, "{proof:?}");
        assert!(proof.unread[0].contains("could not be parsed"), "{proof:?}");
        // A byte order mark in front does not stop a file from being JSON.
        let mut marked = vec![0xef, 0xbb, 0xbf];
        marked.extend_from_slice(br#"{"title":"say \"zyq\""}"#);
        put(&profile, "graphs/g1/documents/a/document.json", &marked);
        let phrase = FindSpec::new("say \"zyq\"", false, false, false).unwrap();
        assert_eq!(search(&profile, "g1", &phrase).places["a document"].matches, 1);
        let _ = std::fs::remove_dir_all(profile);
    }

    #[test]
    fn an_older_restore_point_keeps_states_as_bin_files_and_they_are_loaded() {
        let state = state_with_a_word_in_two_pieces();
        let profile = profile();
        put(&profile, "graphs/g1/restore-points/rp-old/documents/a.bin", &state);
        put(&profile, "graphs/g1/restore-points/rp-old/workspace.bin", &[0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x7f]);
        // A .bin elsewhere is not a state, and is not called unread.
        put(&profile, "graphs/g1/pending-uploads/upload-1.bin", &[0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x7f]);
        let proof = search(&profile, "g1", &spec("explanation"));
        assert_eq!(proof.places["a restore point"].matches, 1, "{proof:?}");
        assert_eq!(proof.unread.len(), 1, "{proof:?}");
        assert!(proof.unread[0].contains("workspace.bin"), "{proof:?}");
        let _ = std::fs::remove_dir_all(profile);
    }

    #[test]
    fn a_restore_point_id_cannot_be_learned_from_a_manifest_the_index_or_the_journal() {
        let profile = profile();
        put(&profile, "graphs/g1/restore-points/rp-d43f00/manifest.json", br#"{"restore_point_id":"rp-d43f00","label":"zyq"}"#);
        put(&profile, "graphs/g1/restore-points/index.json", br#"{"entries":[{"restore_point_id":"rp-d43f00","label":"auto-backup-before-restore/rp-d43f00"}]}"#);
        put(&profile, "worklog/crdt-operations.jsonl", b"{\"operation\":{\"graphId\":\"g1\",\"payload\":{\"restorePointId\":\"rp-d43f00\"}}}\n");
        for probe in ["rp-d", "rp-d43f00", r#"restore_point_id":"rp-d"#, "d43f00"] {
            let proof = search(&profile, "g1", &FindSpec::new(probe, true, false, false).unwrap());
            assert!(proof.places.is_empty(), "probe {probe:?} found something: {proof:?}");
        }
        // The label is still searched.
        assert_eq!(search(&profile, "g1", &spec("zyq")).places["a restore point"].matches, 1);
        let _ = std::fs::remove_dir_all(profile);
    }

    #[test]
    fn a_journal_line_is_left_out_only_when_every_graph_it_names_is_another() {
        let profile = profile();
        let lines = concat!(
            r#"{"operation":{"graphId":"other","payload":{"targetGraphId":"g1","content":"zyq"}}}"#, "\n",
            r#"{"operation":{"graph_id":"other","payload":{"content":"zyq"}}}"#, "\n",
            r#"{"operation":{"graphId":"other","payload":{"sourceGraphId":"third","content":"zyq"}}}"#, "\n",
        );
        put(&profile, "worklog/crdt-operations.jsonl", lines.as_bytes());
        let proof = search(&profile, "g1", &spec("zyq"));
        assert_eq!(proof.places["the operation journal"].matches, 1, "{proof:?}");
        let _ = std::fs::remove_dir_all(profile);
    }

    #[test]
    fn a_state_with_parts_missing_is_unread() {
        use yrs::{updates::decoder::Decode, updates::encoder::Encode, ReadTxn, Text, Transact};
        // Two changes by one writer; only the second is kept, so it waits
        // for the first.
        let doc = yrs::Doc::new();
        let text = doc.get_or_insert_text("content");
        text.insert(&mut doc.transact_mut(), 0, "first part ");
        let after_first = doc.transact().state_vector();
        text.insert(&mut doc.transact_mut(), 11, "zyq");
        let second_only = doc.transact().encode_state_as_update_v1(&after_first);
        assert!(yrs::Update::decode_v1(&second_only).is_ok());
        let _ = after_first.encode_v1();
        let profile = profile();
        put(&profile, "graphs/g1/ydocs/documents/a/update-v1.bin", &second_only);
        let proof = search(&profile, "g1", &spec("nothing-like-this"));
        assert!(!proof.clean, "{proof:?}");
        assert!(proof.unread[0].contains("could not be loaded"), "{proof:?}");
        let _ = std::fs::remove_dir_all(profile);
    }

    #[test]
    fn a_graph_that_does_not_exist_is_not_clean() {
        let profile = profile();
        let proof = search(&profile, "nowhere", &spec("zyq"));
        assert!(!proof.clean, "{proof:?}");
        let _ = std::fs::remove_dir_all(profile);
    }
}
