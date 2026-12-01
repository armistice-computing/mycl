//! Find and replace in the Diary and the Song (contract: graph document
//! "Find and replace across a graph — backend contract (2026-11-24)", the
//! rest of stage 2). Memories are in `geist_memory_edit`.
//!
//! Both stores are files that are the authority; the read-only pages made
//! from them are rebuilt after a change, and a failure there is a warning,
//! not a failed replace.
//!
//! The Diary: every agent's entries. An edited entry keeps its author and
//! its date, and gains who edited it and when.
//!
//! The Song: every observer's verses, the voices added to them
//! (counterpoints), the coda, and the past verses in the archive. A verse
//! has no author; an edited verse gets a new `updatedAt`. A line of the
//! Song is a line of verse, so a replacement that holds a line break is
//! refused for the Song, and a replace that would change the lines of a
//! verse, as the Song itself reads lines, leaves that verse as it is.
//!
//! One store that cannot be read or saved is reported and does not stop
//! the others: each agent's Diary and each observer's Song is its own file.

use crate::{
    app_runtime::AppHandle,
    clock::timestamp,
    document_chronicle::ChronicleActor,
    find_replace_text::FindSpec,
    geist_diary_store::{
        count_sentences, diary_agent_segment, read_diary_store, write_diary_store, DIARY_MAX_CHARS,
    },
    geist_song_lines::parse_song_lines,
    geist_song_store::{persist_song_store, read_song_store_for, LocalSongStore},
    graph_service::touch_graph_updated_at,
    paths::existing_graph_dir,
    profile_service::touch_profile_updated_at,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{collections::BTreeSet, path::Path};

/// The agents that have a Diary in this graph, by the name of their file.
/// A file whose name is not an agent's (a copy someone left, `x.bak.json`)
/// is not a Diary and is passed over.
fn diary_agents(graph_dir: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(graph_dir.join("diary")) else {
        return Vec::new();
    };
    let mut agents: Vec<String> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.is_file())
        .filter(|path| path.extension().is_some_and(|extension| extension == "json"))
        .filter_map(|path| path.file_stem().and_then(|stem| stem.to_str()).map(str::to_string))
        .filter(|stem| diary_agent_segment(stem).is_ok_and(|segment| segment == *stem))
        .collect();
    agents.sort();
    agents
}

/// The Diary entries that hold a match, changing nothing; and a sentence
/// for each Diary that could not be read.
pub(crate) fn preview_diary(
    app: &AppHandle,
    graph_id: &str,
    spec: &FindSpec,
    replacement: Option<&str>,
) -> Result<(Vec<Value>, Vec<String>), String> {
    let graph_dir = existing_graph_dir(app, graph_id)?;
    let mut found = Vec::new();
    let mut unread = Vec::new();
    for agent in diary_agents(&graph_dir) {
        let store = match read_diary_store(&graph_dir, graph_id, &agent) {
            Ok(store) => store,
            Err(error) => {
                unread.push(format!("the Diary of {agent} could not be read: {error}"));
                continue;
            }
        };
        for entry in &store.entries {
            let matches = spec.matches(&entry.text, replacement);
            if matches.is_empty() {
                continue;
            }
            found.push(json!({
                "kind": "diary",
                "agent": store.agent,
                "number": entry.number,
                "hand": entry.hand,
                "createdAt": entry.created_at,
                "matches": matches,
            }));
        }
    }
    Ok((found, unread))
}

/// Why a replaced Diary entry may not be kept, if it may not. A Diary line
/// is one short paragraph: the writer allows four sentences and
/// `DIARY_MAX_CHARS` characters, on one line. An older entry that is
/// already past a limit keeps what it has and may not go further.
fn diary_refusal(before: &str, after: &str) -> Option<&'static str> {
    if after.trim().is_empty() {
        return Some("emptied it");
    }
    let breaks = |text: &str| text.chars().filter(|c| matches!(c, '\n' | '\r' | '\t')).count();
    if breaks(after) > breaks(before) {
        return Some("broken it into lines");
    }
    if count_sentences(after) > count_sentences(before).max(4) {
        return Some("made it longer than a Diary entry may be");
    }
    if after.chars().count() > before.chars().count().max(DIARY_MAX_CHARS) {
        return Some("made it longer than a Diary entry may be");
    }
    None
}

/// Mark the graph and the profile as changed, as the Diary's and the Song's
/// own writers do after a write.
fn touch(app: &AppHandle, graph_dir: &Path, warnings: &mut Vec<String>) {
    if let Err(error) = touch_graph_updated_at(graph_dir) {
        warnings.push(error.to_string());
    }
    if let Err(error) = touch_profile_updated_at(app) {
        warnings.push(error);
    }
}

/// Replace text in Diary entries: all that match, or those named in `only`
/// as (agent, number).
pub(crate) fn replace_in_diary(
    app: &AppHandle,
    graph_id: &str,
    spec: &FindSpec,
    replacement: &str,
    only: Option<&BTreeSet<(String, u64)>>,
    edited_by: Option<ChronicleActor>,
) -> Result<Value, String> {
    let _lease =
        crate::crdt_engine::persistence_coordinator::acquire_hot_write_blocking_if_managed(app, graph_id)?;
    let _guard = crate::legacy_geist_import::mutation_guard()?;
    let graph_dir = existing_graph_dir(app, graph_id)?;
    let now = timestamp();
    let mut changed = Vec::new();
    let mut warnings = Vec::new();
    let mut seen: BTreeSet<(String, u64)> = BTreeSet::new();
    for agent in diary_agents(&graph_dir) {
        let mut store = match read_diary_store(&graph_dir, graph_id, &agent) {
            Ok(store) => store,
            Err(error) => {
                warnings.push(format!("the Diary of {agent} was not changed: it could not be read: {error}"));
                continue;
            }
        };
        let mut edits = Vec::new();
        for entry in store.entries.iter_mut() {
            let key = (store.agent.clone(), entry.number);
            if only.is_some_and(|only| !only.contains(&key)) {
                continue;
            }
            seen.insert(key);
            let count = spec.matches(&entry.text, None).len();
            if count == 0 {
                continue;
            }
            let replaced = spec.replace_all(&entry.text, replacement);
            if let Some(reason) = diary_refusal(&entry.text, &replaced) {
                warnings.push(format!(
                    "the Diary of {}, entry {}, was left as it is: the replace would have {reason}",
                    store.agent, entry.number
                ));
                continue;
            }
            entry.text = replaced;
            entry.edited_at = Some(now.clone());
            entry.edited_by = edited_by.clone();
            edits.push(json!({ "kind": "diary", "agent": store.agent, "number": entry.number, "replaced": count }));
        }
        if edits.is_empty() {
            continue;
        }
        // The file is the Diary. Only once it is saved are its entries
        // counted as changed.
        if let Err(error) = write_diary_store(&graph_dir, &store) {
            warnings.push(format!("the Diary of {} was not changed: it could not be saved: {error}", store.agent));
            continue;
        }
        changed.extend(edits);
        if let Err(error) = crate::geist_diary_service::project_diary(app, &graph_dir, &store) {
            warnings.push(format!("the Diary page of {}: {error}", store.agent));
        }
    }
    for (agent, number) in only.into_iter().flatten() {
        if !seen.contains(&(agent.clone(), *number)) {
            warnings.push(format!("the Diary of {agent} has no entry {number}; nothing was changed for it"));
        }
    }
    if !changed.is_empty() {
        touch(app, &graph_dir, &mut warnings);
    }
    let replaced: u64 = changed.iter().filter_map(|entry| entry["replaced"].as_u64()).sum();
    Ok(json!({ "replaced": replaced, "entriesChanged": changed.len(), "items": changed, "warnings": warnings }))
}

/// The observers that have a Song in this graph: "" for the shared Song,
/// and the name of each folder under `narrative/` that holds one.
fn song_observers(graph_dir: &Path) -> Vec<String> {
    let narrative = graph_dir.join("narrative");
    let mut observers = Vec::new();
    if narrative.join("song.json").is_file() {
        observers.push(String::new());
    }
    if let Ok(entries) = std::fs::read_dir(&narrative) {
        let mut named: Vec<String> = entries
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            // `derived-views` holds markers of read-only pages, not a Song.
            .filter(|path| path.is_dir())
            .filter(|path| path.file_name().is_some_and(|name| name != "derived-views"))
            .filter(|path| path.join("song.json").is_file())
            .filter_map(|path| path.file_name().and_then(|name| name.to_str()).map(str::to_string))
            .collect();
        named.sort();
        observers.extend(named);
    }
    observers
}

/// A short name for a piece of text, made from the text itself.
fn text_mark(text: &str) -> String {
    Sha256::digest(text.as_bytes()).iter().take(6).map(|byte| format!("{byte:02x}")).collect()
}

/// One piece of text in a Song, with the id a caller names it by.
///
/// The id holds the dates the store keeps and a mark made from the text
/// itself. Dates alone do not name a part: a Song brought in from an older
/// system has verses with no dates at all, and the coda has none in its
/// name. With the text's mark in the id, a part that was changed, or sung
/// over, since the preview has another id: the choice then names nothing,
/// and the replace says so, and never changes a different part.
struct SongPart<'a> {
    id: String,
    part: &'static str,
    created_at: String,
    archived_at: Option<String>,
    /// Which verse this part belongs to, in the order `song_parts` walks
    /// them; `None` for the coda.
    verse: Option<usize>,
    text: &'a mut String,
}

fn song_parts(store: &mut LocalSongStore) -> Vec<SongPart<'_>> {
    let mut parts = Vec::new();
    let mut verse_index = 0usize;
    for verse in store.verses.iter_mut() {
        let created_at = verse.created_at.clone();
        let id = format!("verse:{created_at}:{}", text_mark(&verse.text));
        parts.push(SongPart {
            id: id.clone(),
            part: "verse",
            created_at: created_at.clone(),
            archived_at: None,
            verse: Some(verse_index),
            text: &mut verse.text,
        });
        for (index, voice) in verse.counterpoints.iter_mut().enumerate() {
            parts.push(SongPart {
                id: format!("{id}:voice:{}:{}", index + 1, text_mark(voice)),
                part: "counterpoint",
                created_at: created_at.clone(),
                archived_at: None,
                verse: Some(verse_index),
                text: voice,
            });
        }
        verse_index += 1;
    }
    if let Some(coda) = store.coda.as_mut() {
        parts.push(SongPart {
            id: format!("coda:{}", text_mark(&coda.text)),
            part: "coda",
            created_at: coda.created_at.clone(),
            archived_at: None,
            verse: None,
            text: &mut coda.text,
        });
    }
    for (archive_index, archive) in store.archives.iter_mut().enumerate() {
        let archived_at = archive.archived_at.clone();
        for (index, verse) in archive.verses.iter_mut().enumerate() {
            let created_at = verse.created_at.clone();
            let id = format!("past:{}:{archived_at}:{}:{}", archive_index + 1, index + 1, text_mark(&verse.text));
            parts.push(SongPart {
                id: id.clone(),
                part: "past verse",
                created_at: created_at.clone(),
                archived_at: Some(archived_at.clone()),
                verse: Some(verse_index),
                text: &mut verse.text,
            });
            for (voice_index, voice) in verse.counterpoints.iter_mut().enumerate() {
                parts.push(SongPart {
                    id: format!("{id}:voice:{}:{}", voice_index + 1, text_mark(voice)),
                    part: "past counterpoint",
                    created_at: created_at.clone(),
                    archived_at: Some(archived_at.clone()),
                    verse: Some(verse_index),
                    text: voice,
                });
            }
            verse_index += 1;
        }
    }
    parts
}

/// The lines of a piece of the Song as the Song reads them: how many, and
/// after which of them a stanza ends. The Song's own reader decides this
/// (`parse_song_lines`): a newline is a line break, and so is the older
/// ` / ` mark.
fn line_shape(text: &str) -> Vec<bool> {
    parse_song_lines(text).into_iter().map(|(_, stanza_ends)| stanza_ends).collect()
}

/// The parts of every Song that hold a match, changing nothing; and a
/// sentence for each Song that could not be read.
pub(crate) fn preview_song(
    app: &AppHandle,
    graph_id: &str,
    spec: &FindSpec,
    replacement: Option<&str>,
) -> Result<(Vec<Value>, Vec<String>), String> {
    let graph_dir = existing_graph_dir(app, graph_id)?;
    let mut found = Vec::new();
    let mut unread = Vec::new();
    for observer in song_observers(&graph_dir) {
        let mut store = match read_song_store_for(&graph_dir, graph_id, &observer) {
            Ok(store) => store,
            Err(error) => {
                unread.push(format!("the Song{} could not be read: {error}", of_observer(&observer)));
                continue;
            }
        };
        for part in song_parts(&mut store) {
            let matches = spec.matches(part.text, replacement);
            if matches.is_empty() {
                continue;
            }
            found.push(json!({
                "kind": "song",
                "observer": observer,
                "id": part.id,
                "part": part.part,
                "createdAt": part.created_at,
                "archivedAt": part.archived_at,
                "matches": matches,
            }));
        }
    }
    Ok((found, unread))
}

fn of_observer(observer: &str) -> String {
    if observer.is_empty() {
        String::new()
    } else {
        format!(" of {observer}")
    }
}

/// Replace text in the Song: every part that matches, or those named in
/// `only` as (observer, id).
pub(crate) fn replace_in_song(
    app: &AppHandle,
    graph_id: &str,
    spec: &FindSpec,
    replacement: &str,
    only: Option<&BTreeSet<(String, String)>>,
) -> Result<Value, String> {
    if replacement.contains('\n') || replacement.contains('\r') {
        return Ok(json!({
            "replaced": 0, "partsChanged": 0, "items": [],
            "warnings": ["the Song was left as it is: a line of the Song is a line of verse, and the replacement holds a line break"],
        }));
    }
    let _lease =
        crate::crdt_engine::persistence_coordinator::acquire_hot_write_blocking_if_managed(app, graph_id)?;
    let _guard = crate::legacy_geist_import::mutation_guard()?;
    let graph_dir = existing_graph_dir(app, graph_id)?;
    let now = timestamp();
    let mut changed = Vec::new();
    let mut warnings = Vec::new();
    let mut seen: BTreeSet<(String, String)> = BTreeSet::new();
    for observer in song_observers(&graph_dir) {
        let mut store = match read_song_store_for(&graph_dir, graph_id, &observer) {
            Ok(store) => store,
            Err(error) => {
                warnings.push(format!("the Song{} was not changed: it could not be read: {error}", of_observer(&observer)));
                continue;
            }
        };
        let mut touched_verses: BTreeSet<usize> = BTreeSet::new();
        let mut edits = Vec::new();
        for part in song_parts(&mut store) {
            let key = (observer.clone(), part.id.clone());
            if only.is_some_and(|only| !only.contains(&key)) {
                continue;
            }
            seen.insert(key);
            let count = spec.matches(part.text, None).len();
            if count == 0 {
                continue;
            }
            let replaced = spec.replace_all(part.text, replacement);
            // The replacement holds no newline, but it may hold the older
            // ` / ` line mark, and a regular expression can remove a line or
            // a mark through what it matched. The lines of a verse stay as
            // they are, as the Song reads lines.
            if replaced.trim().is_empty() || line_shape(&replaced) != line_shape(part.text) {
                warnings.push(format!(
                    "the Song{}, a {}, was left as it is: the replace would have changed its lines",
                    of_observer(&observer),
                    part.part
                ));
                continue;
            }
            *part.text = replaced;
            touched_verses.extend(part.verse);
            edits.push(json!({ "kind": "song", "observer": observer, "id": part.id, "part": part.part, "replaced": count }));
        }
        if edits.is_empty() {
            continue;
        }
        // A verse has no author to keep; the mark of an edit is its date.
        // The verses are walked in the order `song_parts` numbered them.
        let all_verses = store
            .verses
            .iter_mut()
            .chain(store.archives.iter_mut().flat_map(|archive| archive.verses.iter_mut()));
        for (index, verse) in all_verses.enumerate() {
            if touched_verses.contains(&index) {
                verse.updated_at = now.clone();
            }
        }
        match persist_song_store(app, &graph_dir, &store) {
            Ok(more) => {
                changed.extend(edits);
                warnings.extend(more.into_iter().map(|warning| format!("the Song: {warning}")));
            }
            Err(error) => warnings.push(format!(
                "the Song{} was not changed: it could not be saved: {error}",
                of_observer(&observer)
            )),
        }
    }
    for (observer, id) in only.into_iter().flatten() {
        if !seen.contains(&(observer.clone(), id.clone())) {
            warnings.push(format!(
                "a chosen part of the Song{} was not found: the Song has changed since the preview, so nothing was changed for it",
                of_observer(observer)
            ));
        }
    }
    if !changed.is_empty() {
        touch(app, &graph_dir, &mut warnings);
    }
    let replaced: u64 = changed.iter().filter_map(|entry| entry["replaced"].as_u64()).sum();
    Ok(json!({ "replaced": replaced, "partsChanged": changed.len(), "items": changed, "warnings": warnings }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_diary_entry_may_not_be_emptied_broken_or_made_too_long() {
        assert_eq!(diary_refusal("I scanned web01.", "I scanned db7."), None);
        assert_eq!(diary_refusal("web01", " "), Some("emptied it"));
        assert_eq!(diary_refusal("One line.", "One\nline."), Some("broken it into lines"));
        assert_eq!(diary_refusal("One line.", "One\tline."), Some("broken it into lines"));
        // An entry already on two lines keeps its two lines.
        assert_eq!(diary_refusal("One\nline.", "One\nrow."), None);
        assert_eq!(diary_refusal("A. B. C. D.", "A. B. C. D. E."), Some("made it longer than a Diary entry may be"));
        // An older entry of five sentences keeps five, and may not have six.
        assert_eq!(diary_refusal("A. B. C. D. E.", "A. B. C. D. F."), None);
        let long = "x".repeat(DIARY_MAX_CHARS + 1);
        assert_eq!(diary_refusal("x", &long), Some("made it longer than a Diary entry may be"));
    }

    #[test]
    fn the_lines_of_a_verse_are_counted_as_the_song_counts_them() {
        assert_eq!(line_shape("one\ntwo"), line_shape("uno\ndos"));
        // The older mark is a line break too.
        assert_ne!(line_shape("one\ntwo"), line_shape("one / more\ntwo"));
        // A line emptied by a replace is a line lost and a stanza made.
        assert_ne!(line_shape("one\ntwo\nthree"), line_shape("one\n\nthree"));
        // Removing a stanza break changes the shape.
        assert_ne!(line_shape("one\n\ntwo"), line_shape("one\ntwo"));
    }
}
