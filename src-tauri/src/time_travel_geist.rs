//! Restore points hold the Geist stores (Eschaton, 2026-11-26).
//!
//! Since 2026-11-27 a restore point is a graph archive (`time_travel_archive`)
//! and holds the Geist folders whole. What stays in use from this module:
//! `restore`, for restore points made between 11/26 and 11/27 (kept for one
//! release), and `reproject`, which every restore runs to rebuild the pages.
//!
//! Until this, a restore point held the workspace and the documents, and a
//! restore left memories, the Song and the Diary as they were. A find and
//! replace can now change those stores, and its undo is the restore point,
//! so the restore point has to hold them.
//!
//! What is held: the store files, which are the authority.
//! - `memory/memory-queue.json` and `memory/archives/*.json`
//! - `narrative/song.json` and each `narrative/<observer>/song.json`
//! - `diary/*.json`
//!
//! What is not held: salience values, the dreamer's state, and the original
//! files of an old import (`memory/legacy-geist-source.json`). A restore
//! leaves those as they are, as before.
//!
//! The read-only pages made from these stores (the Song, the Diary pages,
//! memory archive pages) are not copied. They are rebuilt from the restored
//! stores after a restore, by `reproject`.
//!
//! A restore point made before this change has no `geist` entry in its
//! manifest. Restoring it leaves the Geist stores alone, as it always did.

use crate::{
    app_error::{AppError, AppResult},
    app_runtime::AppHandle,
    storage::{read_bytes, write_bytes},
    time_travel_paths::restore_point_dir,
    time_travel_types::RestorePointManifest,
};
use std::path::{Path, PathBuf};

const GEIST_DIR: &str = "geist";

fn json_files_in(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.is_file() && path.extension().is_some_and(|ext| ext == "json"))
        .collect();
    files.sort();
    files
}

/// The Geist store files of a graph, as paths relative to the graph folder.
fn store_files(graph_dir: &Path) -> Vec<String> {
    let mut files: Vec<PathBuf> = Vec::new();
    let queue = graph_dir.join("memory/memory-queue.json");
    if queue.is_file() {
        files.push(queue);
    }
    files.extend(json_files_in(&graph_dir.join("memory/archives")));
    let narrative = graph_dir.join("narrative");
    let song = narrative.join("song.json");
    if song.is_file() {
        files.push(song);
    }
    if let Ok(entries) = std::fs::read_dir(&narrative) {
        let mut observers: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            // `derived-views` holds markers for read-only pages, not a Song.
            .filter(|path| path.is_dir() && path.file_name().is_some_and(|name| name != "derived-views"))
            .map(|path| path.join("song.json"))
            .filter(|path| path.is_file())
            .collect();
        observers.sort();
        files.extend(observers);
    }
    files.extend(json_files_in(&graph_dir.join("diary")));
    files
        .into_iter()
        .filter_map(|path| path.strip_prefix(graph_dir).ok().map(|relative| relative.to_string_lossy().into_owned()))
        .collect()
}

/// A relative path from a manifest must stay inside the folders this module
/// owns; a manifest is a file on disk and is not trusted to say otherwise.
fn checked_relative(relative: &str) -> AppResult<&str> {
    let inside = ["memory/", "narrative/", "diary/"].iter().any(|root| relative.starts_with(root));
    let plain = !relative.split('/').any(|part| part.is_empty() || part == "." || part == "..")
        && !relative.contains('\\')
        && relative.ends_with(".json");
    if inside && plain {
        Ok(relative)
    } else {
        Err(AppError::storage(format!("restore point names a Geist file outside its folders: {relative}")))
    }
}

/// Copy the Geist store files into a restore point of the older shape. A
/// restore point made now is an archive and holds these folders whole, so
/// only tests call this, to make an older point.
#[cfg(test)]
pub(crate) fn capture(
    graph_dir: &Path,
    restore_point_id: &str,
) -> AppResult<crate::time_travel_types::GeistSnapshotRef> {
    let _guard = crate::legacy_geist_import::mutation_guard().map_err(AppError::storage)?;
    let target = restore_point_dir(graph_dir, restore_point_id).join(GEIST_DIR);
    let mut files = Vec::new();
    let mut size_bytes = 0u64;
    for relative in store_files(graph_dir) {
        let bytes = read_bytes(&graph_dir.join(&relative))?;
        size_bytes += bytes.len() as u64;
        write_bytes(&target.join(&relative), &bytes)?;
        files.push(relative);
    }
    Ok(crate::time_travel_types::GeistSnapshotRef { files, size_bytes })
}

/// Put the Geist store files back as the restore point holds them. A store
/// file that exists now and is not in the restore point is removed: it was
/// made after the point. Returns false, and touches nothing, for a restore
/// point that holds no Geist stores.
pub(crate) fn restore(graph_dir: &Path, manifest: &RestorePointManifest) -> AppResult<bool> {
    let Some(geist) = &manifest.geist else {
        return Ok(false);
    };
    // Read everything first, so a missing file fails before any write.
    let source = restore_point_dir(graph_dir, &manifest.restore_point_id).join(GEIST_DIR);
    let mut held = Vec::with_capacity(geist.files.len());
    for relative in &geist.files {
        let relative = checked_relative(relative)?;
        held.push((relative, read_bytes(&source.join(relative))?));
    }
    let _guard = crate::legacy_geist_import::mutation_guard().map_err(AppError::storage)?;
    // A memory's number is used in other places (ratings, anchors, wires)
    // that a restore does not rewind. The next number to give out is
    // therefore never moved back: a memory made after the restore gets a
    // number no earlier memory had.
    let next_number_before = next_memory_number(&graph_dir.join(MEMORY_QUEUE));
    for relative in store_files(graph_dir) {
        if !geist.files.contains(&relative) {
            std::fs::remove_file(graph_dir.join(&relative))
                .map_err(|error| AppError::storage(format!("remove {relative}: {error}")))?;
        }
    }
    for (relative, bytes) in held {
        write_bytes(&graph_dir.join(relative), &bytes)?;
    }
    let queue = graph_dir.join(MEMORY_QUEUE);
    if let (Some(before), Some(restored)) = (next_number_before, next_memory_number(&queue)) {
        if before > restored {
            let mut store: serde_json::Value = crate::storage::read_json(&queue)?;
            store["nextNumber"] = serde_json::json!(before);
            crate::storage::write_json(&queue, &store)?;
        }
    }
    Ok(true)
}

const MEMORY_QUEUE: &str = "memory/memory-queue.json";

fn next_memory_number(path: &Path) -> Option<u64> {
    crate::storage::read_json::<serde_json::Value>(path).ok()?.get("nextNumber")?.as_u64()
}

/// Rebuild what is made from the Geist stores: the search copy of the
/// memories, the memory archive pages, the Song's pages, and the Diary
/// pages. Called after a restore that put the stores back. Each failure is
/// returned as a sentence; none of them undoes the restore, because the
/// stores themselves are already right.
pub(crate) fn reproject(app: &AppHandle, graph_dir: &Path, graph_id: &str) -> Vec<String> {
    let mut warnings = Vec::new();
    match crate::geist_memory_store::read_memory_store(graph_dir, graph_id) {
        Ok(store) => {
            if let Err(error) = crate::geist_memory_rdf::materialize_memory_store(graph_dir, &store) {
                warnings.push(format!("memory index: {error}"));
            }
            for archive in &store.archives {
                if let Err(error) = crate::geist_memory_archive::write_memory_archive_document(
                    app,
                    graph_dir,
                    graph_id,
                    &archive.archive_doc_id,
                    &archive.archived_at,
                    archive.kept,
                    &archive.memories,
                ) {
                    warnings.push(format!("memory archive page {}: {error}", archive.archive_doc_id));
                }
            }
        }
        Err(error) => warnings.push(format!("memories: {error}")),
    }
    // Ratings: the shared store and each observer's own. Only an archive
    // point puts the files back; for an older point this finds nothing to do.
    {
        let mut observers = vec![String::new()];
        if let Ok(entries) = std::fs::read_dir(graph_dir.join("values")) {
            let mut named: Vec<String> = entries
                .filter_map(Result::ok)
                .filter(|entry| entry.path().is_dir())
                .filter_map(|entry| entry.file_name().to_str().map(str::to_string))
                .collect();
            named.sort();
            observers.extend(named);
        }
        match crate::salience_value_store::value_mutation_guard() {
            Ok(_guard) => {
                for observer in observers {
                    let rebuilt = crate::salience_value_store::read_value_store_for(graph_dir, graph_id, &observer)
                        .and_then(|store| {
                            crate::salience_rdf_materializer::reconcile_value_store(graph_dir, &store).map(|_| ())
                        });
                    if let Err(error) = rebuilt {
                        warnings.push(format!("ratings index ({}): {error}", if observer.is_empty() { "shared" } else { observer.as_str() }));
                    }
                }
            }
            Err(error) => warnings.push(format!("ratings index: {error}")),
        }
    }
    for relative in store_files(graph_dir) {
        if let Some(inner) = relative.strip_prefix("narrative/") {
            // The observer is the folder the file sits in, so the Song is
            // read by its own reader and written back where it came from.
            let observer = inner.strip_suffix("song.json").unwrap_or("").trim_end_matches('/');
            match crate::geist_song_store::read_song_store_for(graph_dir, graph_id, observer) {
                Ok(store) => {
                    match crate::geist_song_store::persist_song_store(app, graph_dir, &store) {
                        Ok(more) => warnings.extend(more.into_iter().map(|warning| format!("the Song: {warning}"))),
                        Err(error) => warnings.push(format!("the Song ({relative}): {error}")),
                    }
                }
                Err(error) => warnings.push(format!("the Song ({relative}): {error}")),
            }
        } else if let Some(agent) = relative.strip_prefix("diary/").and_then(|name| name.strip_suffix(".json")) {
            let projected = crate::geist_diary_store::read_diary_store(graph_dir, graph_id, agent)
                .and_then(|store| crate::geist_diary_service::project_diary(app, graph_dir, &store));
            if let Err(error) = projected {
                warnings.push(format!("the Diary of {agent}: {error}"));
            }
        }
    }
    warnings
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_manifest_cannot_name_a_file_outside_the_geist_folders() {
        for accepted in ["memory/memory-queue.json", "memory/archives/a.json", "narrative/song.json", "narrative/beta/song.json", "diary/gamma.json"] {
            assert!(checked_relative(accepted).is_ok(), "{accepted}");
        }
        for refused in ["../x.json", "memory/../../x.json", "documents/a/document.json", "/etc/passwd", "memory/a.txt", "memory//a.json", "diary\\a.json"] {
            assert!(checked_relative(refused).is_err(), "{refused}");
        }
    }
}
