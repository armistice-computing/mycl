//! Rewriting the text of memories that already exist, for find and replace
//! across a graph (contract: graph document "Find and replace across a graph
//! — backend contract (2026-11-24)", stage 2).
//!
//! Until this, a memory was only ever added or moved to an archive. An edit
//! keeps who remembered it and when, and adds who edited it and when.
//!
//! An archived memory has three copies: the store's own archive record (the
//! authority), the archive's file, and the archive's read-only document. All
//! three are rewritten from the authority, as the archiving itself does.

use crate::{
    app_runtime::AppHandle,
    clock::timestamp,
    document_chronicle::ChronicleActor,
    find_replace_text::FindSpec,
    geist_memory_archive::write_memory_archive_document,
    geist_memory_rdf::materialize_memory_store,
    geist_memory_store::{
        read_memory_store, write_memory_archive_file, write_memory_store, LocalMemoryRecord,
    },
    graph_service::touch_graph_updated_at,
    paths::existing_graph_dir,
    profile_service::touch_profile_updated_at,
};
use serde_json::{json, Value};
use std::collections::BTreeSet;

fn memory_entry(memory: &LocalMemoryRecord, archive_doc_id: Option<&str>, matches: Value) -> Value {
    json!({
        "kind": "memory",
        "number": memory.number,
        "archived": archive_doc_id.is_some(),
        "archiveDocId": archive_doc_id,
        "rememberer": memory.rememberer.as_ref().map(ChronicleActor::label),
        "createdAt": memory.created_at,
        "matches": matches,
    })
}

/// The memories that hold a match, active and archived, changing nothing.
pub(crate) fn preview_memories(
    app: &AppHandle,
    graph_id: &str,
    spec: &FindSpec,
    replacement: Option<&str>,
) -> Result<Vec<Value>, String> {
    let graph_dir = existing_graph_dir(app, graph_id)?;
    let store = read_memory_store(&graph_dir, graph_id)?;
    let mut found = Vec::new();
    let active = store.memories.values().map(|memory| (memory, None));
    let archived = store.archives.iter().flat_map(|archive| {
        archive.memories.iter().map(|memory| (memory, Some(archive.archive_doc_id.as_str())))
    });
    for (memory, archive_doc_id) in active.chain(archived) {
        let matches = spec.matches(&memory.content, replacement);
        if !matches.is_empty() {
            found.push(memory_entry(memory, archive_doc_id, json!(matches)));
        }
    }
    found.sort_by_key(|entry| entry["number"].as_u64());
    Ok(found)
}

/// Replace text in memories: all that match, or those whose numbers are in
/// `only`. Returns the changed memories with a count each, and any warning
/// from rebuilding the copies. The store file is the authority and is written
/// first; a failure after that is a warning, not a failed replace.
pub(crate) fn replace_in_memories(
    app: &AppHandle,
    graph_id: &str,
    spec: &FindSpec,
    replacement: &str,
    only: Option<&BTreeSet<u64>>,
    edited_by: Option<ChronicleActor>,
    // A redaction also changes the title of a document as a memory's anchor
    // recorded it when the memory was made. A rename leaves it: it is a
    // record of that day (Eschaton, 2026-11-29).
    anchor_titles: bool,
) -> Result<Value, String> {
    let _lease =
        crate::crdt_engine::persistence_coordinator::acquire_hot_write_blocking_if_managed(app, graph_id)?;
    let _guard = crate::legacy_geist_import::mutation_guard()?;
    let graph_dir = existing_graph_dir(app, graph_id)?;
    let mut store = read_memory_store(&graph_dir, graph_id)?;
    let now = timestamp();
    let mut changed = Vec::new();
    let mut left_empty: Vec<u64> = Vec::new();
    let mut edit = |memory: &mut LocalMemoryRecord, archive_doc_id: Option<&str>| -> bool {
        if only.is_some_and(|only| !only.contains(&memory.number)) {
            return false;
        }
        let count = spec.matches(&memory.content, None).len();
        let mut anchors_changed = 0usize;
        if anchor_titles {
            for anchor in memory.anchors.iter_mut() {
                if spec.is_match(&anchor.title_at_creation) {
                    anchor.title_at_creation = spec.replace_all(&anchor.title_at_creation, replacement);
                    anchors_changed += 1;
                }
            }
        }
        // A memory whose anchor titles changed is written and reported
        // whatever happens to its words. Its words are then as they were, so
        // it gains no "edited" mark: the mark is for the words.
        let anchors_only = |changed: &mut Vec<Value>| {
            if anchors_changed > 0 {
                changed.push(json!({
                    "kind": "memory", "number": memory.number, "replaced": 0,
                    "anchorTitlesChanged": anchors_changed,
                    "archived": archive_doc_id.is_some(),
                }));
            }
            anchors_changed > 0
        };
        if count == 0 {
            return anchors_only(&mut changed);
        }
        let replaced = spec.replace_all(&memory.content, replacement);
        if replaced.trim().is_empty() {
            // A memory with no words is not a memory; leave it and say so.
            left_empty.push(memory.number);
            return anchors_only(&mut changed);
        }
        memory.content = replaced;
        memory.edited_at = Some(now.clone());
        memory.edited_by = edited_by.clone();
        let mut entry = json!({
            "kind": "memory", "number": memory.number, "replaced": count,
            "archived": archive_doc_id.is_some(),
        });
        if anchors_changed > 0 {
            entry["anchorTitlesChanged"] = json!(anchors_changed);
        }
        changed.push(entry);
        true
    };
    let mut touched_active = false;
    for memory in store.memories.values_mut() {
        touched_active |= edit(memory, None);
    }
    let mut touched_archives = Vec::new();
    for (index, archive) in store.archives.iter_mut().enumerate() {
        let archive_doc_id = archive.archive_doc_id.clone();
        let mut touched = false;
        for memory in archive.memories.iter_mut() {
            touched |= edit(memory, Some(&archive_doc_id));
        }
        if touched {
            touched_archives.push(index);
        }
    }
    let replaced: u64 = changed.iter().filter_map(|entry| entry["replaced"].as_u64()).sum();
    let mut warnings: Vec<String> = left_empty
        .iter()
        .map(|number| format!("memory {number} was left as it is: the replace would have emptied it"))
        .collect();
    // An archive's file is a copy of the store's record. If an earlier
    // replace wrote the store and then failed (or the process died) before
    // the copies were rewritten, the file still holds the old words, and the
    // store no longer matches the search. Such an archive is found here by
    // comparing its file with the store, and its copies are rewritten, so a
    // second run heals what the first left behind.
    for (index, archive) in store.archives.iter().enumerate() {
        if touched_archives.contains(&index) {
            continue;
        }
        let path = graph_dir.join("memory/archives").join(format!("{}.json", archive.archive_doc_id));
        let on_disk = std::fs::read_to_string(&path)
            .ok()
            .and_then(|text| serde_json::from_str::<Value>(&text).ok());
        if on_disk.is_some_and(|on_disk| on_disk != json!(archive.memories)) {
            touched_archives.push(index);
        }
    }
    if !touched_active && touched_archives.is_empty() {
        return Ok(json!({ "replaced": 0, "memoriesChanged": 0, "items": changed, "warnings": warnings }));
    }
    if !changed.is_empty() {
        write_memory_store(&graph_dir, &store)?;
    }

    for index in touched_archives {
        let archive = &store.archives[index];
        if let Err(error) = write_memory_archive_file(&graph_dir, &archive.archive_doc_id, &archive.memories) {
            warnings.push(format!("archive file {}: {error}", archive.archive_doc_id));
        }
        if let Err(error) = write_memory_archive_document(
            app,
            &graph_dir,
            graph_id,
            &archive.archive_doc_id,
            &archive.archived_at,
            archive.kept,
            &archive.memories,
        ) {
            warnings.push(format!("archive page {}: {error}", archive.archive_doc_id));
        }
    }
    if let Err(error) = materialize_memory_store(&graph_dir, &store) {
        warnings.push(format!("memory index: {error}"));
    }
    if let Err(error) = crate::geist_memory_queue::publish_memory_queue(app, graph_id) {
        warnings.push(format!("memory queue projection: {error}"));
    }
    if let Err(error) = touch_graph_updated_at(&graph_dir) {
        warnings.push(error.to_string());
    }
    if let Err(error) = touch_profile_updated_at(app) {
        warnings.push(error);
    }
    Ok(json!({
        "replaced": replaced,
        "memoriesChanged": changed.len(),
        "items": changed,
        "warnings": warnings,
    }))
}
