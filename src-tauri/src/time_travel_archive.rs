//! A restore point is a graph archive (Eschaton, 2026-11-27).
//!
//! Plan: graph document "Restore points as graph archives — plan
//! (2026-11-27)".
//!
//! Making a restore point writes one file, `restore-points/<id>/archive.tar.gz`,
//! with the same writer an export uses (`graph_archive_export`), without the
//! RDF dump. So a restore point holds what a backup holds: the workspace,
//! every document's state, authorship records, artifact and image files, and
//! the Geist stores. Nothing is written into the documents' version history.
//!
//! Restoring is an import over the same graph, with the same ids:
//! 1. `prepare` checks the archive against its recorded hash and unpacks it
//!    into a staging folder. Nothing in the graph has changed yet, so a
//!    damaged archive fails here.
//! 2. `apply` puts back each document, then the workspace, then the Geist
//!    stores, then artifact files.
//! The caller (`time_travel_restore_service`) owns the rest: the backup
//! point, the lease, closing rooms, rebuilding the RDF copy and the Geist
//! pages, verifying, and rolling back.
//!
//! What a restore leaves as it is:
//! - Read-only pages made by the app (the Song, Diary pages, memory archive
//!   pages) and their markers in `narrative/derived-views/`. They are rebuilt
//!   from the restored stores afterwards.
//! - A document made after the point. It leaves the workspace, because the
//!   workspace goes back; its files stay on disk.
//! - An artifact file added after the point.

use crate::{
    app_error::{AppError, AppResult},
    crdt_engine::{
        import_archive_ops::{
            artifact_revision_entry_path_is_valid, geist_entry_path_is_valid,
            original_entry_path_is_valid, region_entry_path_is_valid,
        },
        projection,
        workspace_ops::materialize_workspace_snapshot_json,
    },
    document_chronicle::{ChronicleActor, ChronicleEntry, DocumentChronicle},
    document_record_store::read_document_record_cold,
    document_types::{BlockSnapshot, DocumentRecord},
    geist_derived_restore::PreservedRestore,
    graph_archive_export::{write_graph_archive, ArchiveCounts, GEIST_ROOTS, ORIGINAL_ROOTS},
    graph_record_store::{next_content_revision, GraphRecord},
    paths::{document_ydoc_state_path, ensure_document_dirs},
    rdf_service::{materialize_document_record, open_graph_store},
    runtime_config::{DOCUMENT_SCHEMA_VERSION, LOCAL_GRAPH_ORIGIN, LOCAL_PROVIDER_ID},
    storage::{display_path, read_json, write_json},
    storage_file_ops::{read_bytes, write_bytes},
    time_travel_paths::{restore_point_dir, restore_points_dir},
    time_travel_types::{ArchiveRef, RestorePointManifest},
};
use flate2::read::GzDecoder;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::{BufReader, Read},
    path::{Path, PathBuf},
};
use yrs::{updates::decoder::Decode, Doc, Transact, Update};

pub(crate) const ARCHIVE_FILE: &str = "archive.tar.gz";
pub(crate) const ARCHIVE_WORKSPACE_PATH: &str = "crdt/workspace.yjs";
const UNPACKING_DIR: &str = ".unpacking";
const MEMORY_QUEUE: &str = "memory/memory-queue.json";
/// Markers of the read-only pages the app makes. A restore keeps the pages,
/// so it keeps their markers: neither put back nor removed.
const DERIVED_VIEW_MARKERS: &str = "narrative/derived-views/";

pub(crate) fn archive_path(graph_dir: &Path, restore_point_id: &str) -> PathBuf {
    restore_point_dir(graph_dir, restore_point_id).join(ARCHIVE_FILE)
}

pub(crate) fn file_sha256(path: &Path) -> AppResult<String> {
    let mut file = File::open(path)
        .map_err(|error| AppError::storage(format!("open {}: {error}", display_path(path))))?;
    let mut hasher = Sha256::new();
    let mut chunk = vec![0u8; 1 << 16];
    loop {
        let count = file
            .read(&mut chunk)
            .map_err(|error| AppError::storage(format!("read {}: {error}", display_path(path))))?;
        if count == 0 {
            break;
        }
        hasher.update(&chunk[..count]);
    }
    Ok(hasher.finalize().iter().map(|byte| format!("{byte:02x}")).collect())
}

/// Write the archive of a new restore point. The caller holds the graph's
/// lease and has made sure every document in the workspace has its saved
/// state file.
pub(crate) fn write_archive(
    graph_dir: &Path,
    graph_id: &str,
    restore_point_id: &str,
) -> AppResult<(ArchiveRef, ArchiveCounts, Vec<String>)> {
    let path = archive_path(graph_dir, restore_point_id);
    let manifest = json!({
        "version": 1,
        "format": "mnemosyne-graph-export",
        "kind": "restore-point",
        "source_user_id": "default",
        "source_graph_id": graph_id,
        "includes_artifacts": true,
        "exported_at": crate::clock::timestamp(),
        "exporter": "gardend",
        "files": {
            "workspace": ARCHIVE_WORKSPACE_PATH,
            "documents_dir": "crdt/documents/",
            "chronicle_dir": "chronicle/documents/"
        }
    });
    let mut warnings = Vec::new();
    let counts = write_graph_archive(graph_dir, graph_id, &path, &manifest, None, true, &mut warnings)
        .map_err(AppError::storage)?;
    let reference = ArchiveRef {
        file: ARCHIVE_FILE.to_string(),
        size_bytes: counts.archive_size_bytes,
        sha256: file_sha256(&path)?,
        chronicle_count: counts.chronicle_count as u64,
        artifact_file_count: counts.artifact_file_count as u64,
        geist_file_count: counts.geist_file_count as u64,
        geist_roots: GEIST_ROOTS.iter().map(|root| root.to_string()).collect(),
    };
    Ok((reference, counts, warnings))
}

/// The unpacked archive. The folder is removed when this is dropped.
pub(crate) struct Unpacked {
    dir: PathBuf,
}

impl Drop for Unpacked {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Only these paths are taken out of an archive. An archive is a file on
/// disk and is not trusted to name anything else.
fn accepted_entry(path: &str) -> bool {
    if path == ARCHIVE_WORKSPACE_PATH {
        return true;
    }
    for (prefix, suffix) in [("crdt/documents/", ".yjs"), ("chronicle/documents/", ".json")] {
        if let Some(id) = path.strip_prefix(prefix).and_then(|rest| rest.strip_suffix(suffix)) {
            return crate::ids::validate_local_id(id, "document_id").is_ok();
        }
    }
    geist_entry_path_is_valid(path)
        || region_entry_path_is_valid(path)
        || artifact_revision_entry_path_is_valid(path)
        || (original_entry_path_is_valid(path)
            && !path.contains('\\')
            && !path.split('/').any(|segment| segment == "."))
}

fn unpack(graph_dir: &Path, manifest: &RestorePointManifest) -> AppResult<Unpacked> {
    let reference = manifest
        .archive
        .as_ref()
        .ok_or_else(|| AppError::internal("restore point holds no archive"))?;
    let path = archive_path(graph_dir, &manifest.restore_point_id);
    if !path.is_file() {
        return Err(AppError::storage(format!(
            "restore point {} has lost its archive file",
            manifest.restore_point_id
        )));
    }
    let found = file_sha256(&path)?;
    if found != reference.sha256 {
        return Err(AppError::storage(format!(
            "restore point {} is damaged: its archive does not match the hash recorded when it was made",
            manifest.restore_point_id
        )));
    }
    // One restore runs on a graph at a time, so anything in the unpacking
    // folder was left by a restore that did not finish.
    let root = restore_points_dir(graph_dir).join(UNPACKING_DIR);
    let _ = std::fs::remove_dir_all(&root);
    let unpacked = Unpacked { dir: root.join(uuid::Uuid::new_v4().simple().to_string()) };
    let file = File::open(&path)
        .map_err(|error| AppError::storage(format!("open restore point archive: {error}")))?;
    let mut archive = tar::Archive::new(GzDecoder::new(BufReader::new(file)));
    let entries = archive
        .entries()
        .map_err(|error| AppError::storage(format!("read restore point archive: {error}")))?;
    for entry in entries {
        let mut entry =
            entry.map_err(|error| AppError::storage(format!("read restore point archive: {error}")))?;
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let Some(relative) = entry.path().ok().and_then(|path| path.to_str().map(str::to_string)) else {
            continue;
        };
        if !accepted_entry(&relative) {
            continue;
        }
        let target = unpacked.dir.join(&relative);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| AppError::storage(format!("unpack {relative}: {error}")))?;
        }
        let mut out = File::create(&target)
            .map_err(|error| AppError::storage(format!("unpack {relative}: {error}")))?;
        std::io::copy(&mut entry, &mut out)
            .map_err(|error| AppError::storage(format!("unpack {relative}: {error}")))?;
    }
    Ok(unpacked)
}

pub(crate) struct Prepared {
    unpacked: Unpacked,
    pub(crate) preserved: PreservedRestore,
}

/// Everything that can fail before the graph is touched: the hash check, the
/// unpacking, and working out the workspace to put back.
pub(crate) fn prepare(graph_dir: &Path, manifest: &RestorePointManifest) -> AppResult<Prepared> {
    let unpacked = unpack(graph_dir, manifest)?;
    let workspace_file = unpacked.dir.join(ARCHIVE_WORKSPACE_PATH);
    let workspace_bytes = if workspace_file.is_file() {
        read_bytes(&workspace_file).map_err(AppError::storage)?
    } else {
        Vec::new()
    };
    let workspace_snapshot = if workspace_bytes.is_empty() {
        Value::Null
    } else {
        let doc = decode_doc(&workspace_bytes, "workspace")?;
        materialize_workspace_snapshot_json(&manifest.graph_id, &doc).map_err(AppError::storage)?
    };
    let preserved = crate::geist_derived_restore::prepare_with(
        graph_dir,
        &manifest.graph_id,
        manifest.documents.iter().map(|doc| doc.document_id.clone()),
        workspace_bytes,
        workspace_snapshot,
    )?;
    Ok(Prepared { unpacked, preserved })
}

fn decode_doc(bytes: &[u8], what: &str) -> AppResult<Doc> {
    let doc = Doc::new();
    if !bytes.is_empty() {
        let update = Update::decode_v1(bytes)
            .map_err(|error| AppError::storage(format!("decode {what} state from the restore point: {error}")))?;
        doc.transact_mut()
            .apply_update(update)
            .map_err(|error| AppError::storage(format!("apply {what} state from the restore point: {error}")))?;
    }
    Ok(doc)
}

/// Titles by document id, as the restored workspace has them.
fn workspace_titles(snapshot: &Value) -> BTreeMap<String, String> {
    snapshot
        .get("documents")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|row| {
            let id = row
                .get("documentId")
                .or_else(|| row.get("document_id"))
                .or_else(|| row.get("id"))
                .and_then(Value::as_str)?;
            let title = row.get("title").and_then(Value::as_str)?;
            Some((id.to_string(), title.to_string()))
        })
        .collect()
}

/// What happened to the documents of a restore.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct ApplyCounts {
    /// Their state differed from the restore point and was put back.
    pub(crate) documents_changed: usize,
    /// Already as the restore point holds them; not rewritten.
    pub(crate) documents_unchanged: usize,
    /// Deleted after the point and made again.
    pub(crate) documents_brought_back: usize,
    /// Listed by the restored workspace but without state in the archive and
    /// not recorded as empty when the point was made. Left as they are.
    pub(crate) documents_left_alone: Vec<String>,
    /// Every document the restored workspace lists. A document the graph has
    /// that is not in this set was made after the point.
    pub(crate) held: BTreeSet<String>,
}

/// Where a restore point keeps the version history of documents that a
/// restore deleted while this point was its backup. Going to the point
/// brings a document back with that history.
pub(crate) fn history_stash_dir(graph_dir: &Path, restore_point_id: &str) -> PathBuf {
    restore_point_dir(graph_dir, restore_point_id).join("document-history")
}

/// Copy a folder and everything in it. Symbolic links are not followed.
pub(crate) fn copy_tree(source: &Path, target: &Path) -> AppResult<()> {
    std::fs::create_dir_all(target)
        .map_err(|error| AppError::storage(format!("create {}: {error}", display_path(target))))?;
    let entries = std::fs::read_dir(source)
        .map_err(|error| AppError::storage(format!("list {}: {error}", display_path(source))))?;
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        let to = target.join(entry.file_name());
        if meta.is_dir() {
            copy_tree(&path, &to)?;
        } else if meta.is_file() {
            let bytes = read_bytes(&path).map_err(AppError::storage)?;
            write_bytes(&to, &bytes).map_err(AppError::storage)?;
        }
    }
    Ok(())
}

/// Put the graph's files back as the archive holds them.
pub(crate) fn apply(
    graph_dir: &Path,
    manifest: &RestorePointManifest,
    prepared: Prepared,
) -> AppResult<ApplyCounts> {
    let staging = prepared.unpacked.dir.clone();
    let preserved = &prepared.preserved;
    let titles = workspace_titles(&preserved.workspace_snapshot);
    let mut counts = ApplyCounts::default();
    // The documents of the point are those the workspace being put back
    // lists. The manifest's list was read from another file when the point
    // was made and is used only for what it alone knows: which documents
    // were empty then.
    let listed: BTreeMap<&str, &crate::time_travel_types::DocumentSnapshotRef> =
        manifest.documents.iter().map(|doc| (doc.document_id.as_str(), doc)).collect();
    let mut ids: BTreeSet<String> = titles.keys().cloned().collect();
    ids.extend(listed.keys().map(|id| id.to_string()));
    counts.held = ids.clone();
    let history_stash = history_stash_dir(graph_dir, &manifest.restore_point_id);
    // As the older restore does: every document is tried, and any failure
    // fails the whole restore, so a half-restored graph never reports success.
    let mut failures: Vec<String> = Vec::new();
    for id in &ids {
        if preserved.derived_ids.contains(id) {
            continue;
        }
        let staged = staging.join("crdt/documents").join(format!("{id}.yjs"));
        let bytes = if staged.is_file() {
            read_bytes(&staged).map_err(AppError::storage)?
        } else if listed.get(id.as_str()).is_some_and(|doc| doc.size_bytes == 0) {
            // The capture recorded this document as empty: it goes back to
            // empty.
            Vec::new()
        } else {
            // No state in the archive, and nothing says it was empty: a
            // catalog entry without a record, or an archive that lacks it.
            // Emptying it would lose what it holds now, so it is left.
            counts.documents_left_alone.push(id.clone());
            continue;
        };
        let chronicle_file = staging.join("chronicle/documents").join(format!("{id}.json"));
        let chronicle = if chronicle_file.is_file() {
            read_json::<ChronicleEntry>(&chronicle_file).ok()
        } else {
            None
        };
        let title = titles
            .get(id)
            .map(String::as_str)
            .or_else(|| listed.get(id.as_str()).map(|doc| doc.title.as_str()))
            .unwrap_or(id.as_str());
        match restore_document(graph_dir, &manifest.graph_id, id, title, &bytes, chronicle.as_ref(), &history_stash) {
            Ok(DocumentOutcome::Changed) => counts.documents_changed += 1,
            Ok(DocumentOutcome::Unchanged) => counts.documents_unchanged += 1,
            Ok(DocumentOutcome::BroughtBack) => counts.documents_brought_back += 1,
            Err(error) => {
                log::error!("restore of document {id} FAILED: {}", error.message_ref());
                failures.push(format!("{id}: {}", error.message_ref()));
            }
        }
    }
    if !failures.is_empty() {
        return Err(AppError::internal(format!(
            "restore incomplete: {count} document(s) failed: {detail}",
            count = failures.len(),
            detail = failures.join("; ")
        )));
    }
    write_bytes(&crate::ydoc_paths::workspace_ydoc_state_path(graph_dir), &preserved.workspace_bytes)
        .map_err(AppError::storage)?;
    if !preserved.workspace_snapshot.is_null() {
        write_json(&crate::ydoc_paths::workspace_snapshot_path(graph_dir), &preserved.workspace_snapshot)
            .map_err(AppError::storage)?;
    }
    let roots = manifest.archive.as_ref().map(|archive| archive.geist_roots.clone()).unwrap_or_default();
    restore_geist_stores(graph_dir, &staging, &roots)?;
    restore_files(graph_dir, &staging)?;
    #[cfg(test)]
    {
        let mut armed = FAIL_AT_END_OF_APPLY.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if armed.as_deref() == Some(manifest.restore_point_id.as_str()) {
            *armed = None;
            return Err(AppError::storage("test: failure at the end of apply"));
        }
    }
    Ok(counts)
}

#[cfg(test)]
static FAIL_AT_END_OF_APPLY: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// For tests: the next `apply` of this restore point fails after it has put
/// back the documents, the workspace, the Geist stores and the files. That
/// is the latest a failure can come, so a rollback has the most to undo.
#[cfg(test)]
pub(crate) fn fail_next_apply_for_test(restore_point_id: &str) {
    *FAIL_AT_END_OF_APPLY.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) =
        Some(restore_point_id.to_string());
}

enum DocumentOutcome {
    Changed,
    Unchanged,
    BroughtBack,
}

fn restore_document(
    graph_dir: &Path,
    graph_id: &str,
    document_id: &str,
    title: &str,
    bytes: &[u8],
    chronicle: Option<&ChronicleEntry>,
    history_stash: &Path,
) -> AppResult<DocumentOutcome> {
    crate::geist_derived_view::require_editable(graph_dir, document_id).map_err(AppError::conflict)?;
    let document_dir = crate::document_paths::document_dir(graph_dir, document_id).map_err(AppError::storage)?;
    let record_path = document_dir.join("document.json");
    let state_path = document_ydoc_state_path(graph_dir, document_id);
    let tombstone_path = crate::document_tombstone_store::document_tombstone_path(graph_dir, document_id)
        .map_err(AppError::storage)?;
    let deleted = tombstone_path.exists();
    // A deleted document has no record. If a delete was interrupted, files
    // may be left behind its marker; they are not the document and are not
    // read as one.
    let existing: Option<DocumentRecord> = if !deleted && record_path.is_file() {
        Some(read_document_record_cold(graph_dir, &record_path).map_err(AppError::storage)?)
    } else {
        None
    };

    // Most documents have not changed since the point was made. Such a
    // document is left alone: its record and its history gain nothing.
    if let Some(record) = &existing {
        let same_state = state_path.is_file()
            && std::fs::metadata(&state_path).map(|meta| meta.len()).ok() == Some(bytes.len() as u64)
            && read_bytes(&state_path).map_err(AppError::storage)? == bytes;
        if same_state && record.title == title {
            return Ok(DocumentOutcome::Unchanged);
        }
    }

    // Everything that can fail without writing comes first.
    let doc = decode_doc(bytes, "document")?;
    let snapshot = projection::materialize_ydoc(&doc, document_id);
    let blocks: Vec<BlockSnapshot> = serde_json::from_value(snapshot.blocks_json)
        .map_err(|error| AppError::internal(format!("blocks of {document_id}: {error}")))?;
    let tree: Option<crate::document_types::DocumentTreeSnapshot> = serde_json::from_value(snapshot.tree_json)
        .map_err(|error| AppError::internal(format!("tree of {document_id}: {error}")))?;
    let tiptap_json = snapshot.tiptap_json;
    let graph: GraphRecord = read_json(&graph_dir.join("graph.json"))?;
    // The same stamp discipline as every other writer of a record: at or
    // above every content revision recorded so far, never the bare clock.
    let stamp = next_content_revision(graph.content_revision.as_deref())?;

    let brought_back = existing.is_none();
    if deleted {
        // What an interrupted delete left behind goes first.
        for leftover in [document_dir.clone(), crate::paths::document_ydoc_dir(graph_dir, document_id)] {
            if leftover.is_dir() {
                std::fs::remove_dir_all(&leftover)
                    .map_err(|error| AppError::storage(format!("clear what a delete left of {document_id}: {error}")))?;
            }
        }
    }
    ensure_document_dirs(graph_dir, document_id).map_err(AppError::storage)?;
    if brought_back {
        // The version history, if a restore put it aside when it deleted
        // this document.
        let kept = history_stash.join(document_id);
        if kept.is_dir() {
            copy_tree(&kept, &document_dir.join("history"))?;
        }
    }
    // The archive says this document existed at the point. A deletion made
    // after the point is undone with everything else, so its marker goes;
    // while the marker stays, the document cannot be opened. If a later step
    // of the restore fails, the rollback deletes this document again, which
    // sets a marker again.
    if deleted {
        std::fs::remove_file(&tombstone_path)
            .map_err(|error| AppError::storage(format!("remove deletion marker of {document_id}: {error}")))?;
    }
    // The state file is written first and the record after it. The check
    // above for an unchanged document reads the state file: whatever step
    // fails from here on, a rollback finds the state file differing from the
    // backup and writes all three again.
    write_bytes(&state_path, bytes).map_err(AppError::storage)?;
    let mut record = match existing {
        Some(record) => record,
        None => DocumentRecord {
            document_id: document_id.to_string(),
            graph_id: graph_id.to_string(),
            title: title.to_string(),
            revision: chronicle.map(|entry| entry.revision).unwrap_or(0),
            body: String::new(),
            origin: LOCAL_GRAPH_ORIGIN.to_string(),
            provider_id: LOCAL_PROVIDER_ID.to_string(),
            local_path: display_path(&document_dir),
            rdf_subject: crate::rdf::document_subject(document_id),
            created_at: chronicle.map(|entry| entry.created_at.clone()).unwrap_or_else(|| stamp.clone()),
            updated_at: stamp.clone(),
            capabilities: vec![
                "document.local.read".to_string(),
                "document.local.write".to_string(),
                "document.local.materialize.rdf".to_string(),
                "document.local.ydoc".to_string(),
                "document.local.tiptap-tree".to_string(),
            ],
            schema_version: DOCUMENT_SCHEMA_VERSION,
            tiptap_xml: String::new(),
            tiptap_json: None,
            ydoc_update_base64: String::new(),
            ydoc_state_path: display_path(&state_path),
            tree: None,
            blocks: Vec::new(),
            rdf_triple_count: 0,
            chronicle: chronicle.map(|entry| entry.chronicle.clone()).unwrap_or_else(|| {
                DocumentChronicle::created_by(ChronicleActor::system("restore-point"))
            }),
        },
    };
    record.title = title.to_string();
    record.body = snapshot.body;
    record.tiptap_xml = projection::ydoc_to_tiptap_xml(&doc);
    record.blocks = blocks;
    // The record is written whole, as a save would write it. The older
    // restore cleared these two "for the next save to make again"; the next
    // save then came by itself the first time the document was opened, and
    // raised its revision behind the back of anyone who had just read it (a
    // replace previewed right after a restore was refused as "changed since
    // the preview"; found 2026-11-27 on a real node).
    record.tree = tree;
    record.tiptap_json = Some(tiptap_json);
    // The state lives in the state file, written below.
    record.ydoc_update_base64 = String::new();
    record.revision = record.revision.saturating_add(1);
    record.updated_at = stamp;
    write_json(&record_path, &record).map_err(AppError::storage)?;

    // The RDF copy of this document is made right here, as the older restore
    // does, so no later seeding pass can skip it and leave old content.
    let store = open_graph_store(graph_dir).map_err(AppError::rdf)?;
    materialize_document_record(&store, &record).map_err(AppError::rdf)?;
    Ok(if brought_back { DocumentOutcome::BroughtBack } else { DocumentOutcome::Changed })
}

/// Every file under `root`, as paths relative to `base`. Symbolic links are
/// not followed.
fn files_under(base: &Path, root: &str) -> Vec<String> {
    fn walk(dir: &Path, base: &Path, depth: usize, out: &mut Vec<String>) {
        if depth > 8 {
            return;
        }
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                walk(&path, base, depth + 1, out);
            } else if meta.is_file() {
                if let Some(relative) = path.strip_prefix(base).ok().and_then(|path| path.to_str()) {
                    out.push(relative.replace('\\', "/"));
                }
            }
        }
    }
    let mut out = Vec::new();
    walk(&base.join(root), base, 1, &mut out);
    out.sort();
    out
}

pub(crate) fn next_memory_number(path: &Path) -> Option<u64> {
    read_json::<Value>(path).ok()?.get("nextNumber")?.as_u64()
}

/// The Geist stores go back whole: a store file made after the point is
/// removed, every file the archive holds is written.
fn restore_geist_stores(graph_dir: &Path, staging: &Path, roots: &[String]) -> AppResult<()> {
    // Rating a block does not take the graph's lease, so its own lock is
    // held here: a rating made during the swap would otherwise be lost, or
    // would write the old values back. The order (ratings, then the rest) is
    // the order import takes these two locks.
    let _values = crate::salience_value_store::value_mutation_guard().map_err(AppError::storage)?;
    let _guard = crate::legacy_geist_import::mutation_guard().map_err(AppError::storage)?;
    // A memory's number is used in places a restore does not rewind (wires,
    // other documents' text). The next number to give out never moves back,
    // so a memory made after the restore gets a number no earlier one had.
    let next_number_before = next_memory_number(&graph_dir.join(MEMORY_QUEUE));
    // Only the folders this archive was made to hold, and only those this
    // build still knows.
    for root in GEIST_ROOTS.iter().filter(|root| roots.iter().any(|held| held == *root)) {
        let held: BTreeSet<String> = files_under(staging, root)
            .into_iter()
            .filter(|relative| !relative.starts_with(DERIVED_VIEW_MARKERS))
            .collect();
        for relative in files_under(graph_dir, root) {
            if relative.starts_with(DERIVED_VIEW_MARKERS) || held.contains(&relative) {
                continue;
            }
            // A file is removed only if an archive could have held it. One
            // that sits too deep to be unpacked was never in the held set,
            // and its absence there says nothing about when it was made.
            if !geist_entry_path_is_valid(&relative) {
                continue;
            }
            std::fs::remove_file(graph_dir.join(&relative))
                .map_err(|error| AppError::storage(format!("remove {relative}: {error}")))?;
        }
        for relative in &held {
            let bytes = read_bytes(&staging.join(relative)).map_err(AppError::storage)?;
            write_bytes(&graph_dir.join(relative), &bytes).map_err(AppError::storage)?;
        }
    }
    // The dream settings and exclusions are in the archive (it is written
    // by the export's writer) and are deliberately NOT put back: a restore
    // must not switch nightly dreaming on again, or let a document excluded
    // since the point be dreamed on. See `DREAM_CHOICE_FILES`.
    let queue = graph_dir.join(MEMORY_QUEUE);
    if let (Some(before), Some(restored)) = (next_number_before, next_memory_number(&queue)) {
        if before > restored {
            let mut store: Value = read_json(&queue)?;
            store["nextNumber"] = json!(before);
            write_json(&queue, &store)?;
        }
    }
    Ok(())
}

/// Artifact, image and source files, and what artifact wires said. A file
/// the archive holds is written if it is missing or differs; nothing is
/// removed, because the restored workspace decides which of them are in use.
fn restore_files(graph_dir: &Path, staging: &Path) -> AppResult<()> {
    let roots = ORIGINAL_ROOTS.iter().copied().chain([crate::artifact_regions::REGIONS_DIR]);
    for root in roots {
        for relative in files_under(staging, root) {
            let source = staging.join(&relative);
            let target = graph_dir.join(&relative);
            let same_size = std::fs::metadata(&target).map(|meta| meta.len()).ok()
                == std::fs::metadata(&source).map(|meta| meta.len()).ok();
            let bytes = read_bytes(&source).map_err(AppError::storage)?;
            if same_size && read_bytes(&target).map_err(AppError::storage)? == bytes {
                continue;
            }
            write_bytes(&target, &bytes).map_err(AppError::storage)?;
        }
    }
    Ok(())
}

/// One entry of a restore point's archive, read without unpacking the rest,
/// or `None` when the archive has no such entry.
pub(crate) fn archived_entry(graph_dir: &Path, restore_point_id: &str, wanted: &str) -> Option<Vec<u8>> {
    let file = File::open(archive_path(graph_dir, restore_point_id)).ok()?;
    let mut archive = tar::Archive::new(GzDecoder::new(BufReader::new(file)));
    for entry in archive.entries().ok()? {
        let mut entry = entry.ok()?;
        if entry.path().ok()?.to_str() == Some(wanted) {
            let mut bytes = Vec::new();
            entry.read_to_end(&mut bytes).ok()?;
            return Some(bytes);
        }
    }
    None
}

/// The workspace a restore point's archive holds: its state and the catalog
/// made from that state. Empty state and `Null` for a graph that had no
/// workspace file yet.
pub(crate) fn archived_workspace(
    graph_dir: &Path,
    graph_id: &str,
    restore_point_id: &str,
) -> AppResult<(Vec<u8>, Value)> {
    // The archive is checked against its recorded hash first. Without that,
    // a damaged archive reads as "no workspace entry" and would be answered
    // as an empty workspace.
    let manifest = crate::time_travel_store::read_manifest(graph_dir, restore_point_id)?;
    let recorded = manifest.archive.as_ref().map(|archive| archive.sha256.as_str()).unwrap_or_default();
    if file_sha256(&archive_path(graph_dir, restore_point_id))? != recorded {
        return Err(AppError::storage(format!(
            "restore point {restore_point_id} is damaged: its archive does not match the hash recorded when it was made"
        )));
    }
    let bytes = archived_entry(graph_dir, restore_point_id, ARCHIVE_WORKSPACE_PATH).unwrap_or_default();
    if bytes.is_empty() {
        return Ok((bytes, Value::Null));
    }
    let doc = decode_doc(&bytes, "workspace")?;
    let snapshot = materialize_workspace_snapshot_json(graph_id, &doc).map_err(AppError::storage)?;
    Ok((bytes, snapshot))
}

/// For tests: one document's saved state as a restore point holds it.
#[cfg(test)]
pub(crate) fn archived_document_state(
    graph_dir: &Path,
    restore_point_id: &str,
    document_id: &str,
) -> Option<Vec<u8>> {
    archived_entry(graph_dir, restore_point_id, &format!("crdt/documents/{document_id}.yjs"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_known_paths_are_taken_out_of_an_archive() {
        for accepted in [
            "crdt/workspace.yjs",
            "crdt/documents/doc-a.yjs",
            "chronicle/documents/doc-a.json",
            "memory/memory-queue.json",
            "narrative/beta/song.json",
            "values/block-values.json",
            "diary/gamma.json",
            "dreaming/settings.json",
            "dreaming/exclusions.json",
            "artifacts/art-1/original/paper.pdf",
            "artifacts/art-1/revisions/index.json",
            "artifacts/art-1/revisions/rev-1/paper.pdf",
            "artifacts/art-1/revisions/rev-1/manifest.json",
            "images/img-1/original/a.png",
        ] {
            assert!(accepted_entry(accepted), "{accepted}");
        }
        for refused in [
            "manifest.json",
            "rdf/graph.nq",
            "../x.json",
            "crdt/documents/../../graph.json.yjs",
            "crdt/documents/a/b.yjs",
            "memory/../graph.json",
            "/etc/passwd",
            "graph.json",
            "ydocs/workspace/update-v1.bin",
            "artifacts/../original/x",
            "artifacts/art-1/revisions/../../../graph.json",
            "artifacts/art-1/revisions/rev-1/deep/paper.pdf",
            "artifacts/art-1/revisions/other.json",
            "artifacts/art-1/thumbnails/a.png",
            "images/img-1/revisions/index.json",
            "artifacts/./original/x",
            "restore-points/index.json",
            "dreaming/dream-state.json",
            "dreaming/schedule.json",
            "dreaming/x/settings.json",
        ] {
            assert!(!accepted_entry(refused), "{refused}");
        }
    }
}
