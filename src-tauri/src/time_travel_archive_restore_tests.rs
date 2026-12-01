//! Whole restores of a restore point that is a graph archive, through the
//! real restore job on a disposable graph.
use super::*;
use crate::graph_service::{create_graph_service, CreateGraphInput};

const GRAPH: &str = "restore-archive";

fn with_graph(test: impl FnOnce(AppHandle, &Path)) {
    let _serial = crate::tauri_runtime::profile_env_serial().lock().unwrap_or_else(|p| p.into_inner());
    let previous = std::env::var_os("GARDEN_PROFILE_DIR");
    let profile = tempfile::tempdir().unwrap();
    std::env::set_var("GARDEN_PROFILE_DIR", profile.path());
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let app = crate::tauri_runtime::build_mock_app_for_tests(true);
        create_graph_service(&app, CreateGraphInput {
            title: "Archive restore".into(), graph_id: Some(GRAPH.into()), description: None, operation_id: None,
        })
        .unwrap();
        test(app, profile.path());
    }));
    match previous {
        Some(value) => std::env::set_var("GARDEN_PROFILE_DIR", value),
        None => std::env::remove_var("GARDEN_PROFILE_DIR"),
    }
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
}

fn block_on<T>(future: impl std::future::Future<Output = T>) -> T {
    crate::app_runtime::async_runtime::block_on(future)
}

fn write(app: &AppHandle, id: &str, title: &str, markdown: &str) {
    block_on(crate::document_mutation_service::mcp_local_write_document(
        app.clone(),
        &json!({ "graphId": GRAPH, "documentId": id, "title": title, "content": markdown, "format": "markdown" }),
    ))
    .unwrap();
}

fn folder(app: &AppHandle, id: &str) {
    block_on(crate::mcp_workspace_crdt_service::mcp_local_create_folder(
        app.clone(),
        &json!({ "graphId": GRAPH, "folderId": id, "name": id }),
    ))
    .unwrap();
}

fn remember(app: &AppHandle, content: &str) -> u64 {
    block_on(crate::geist_memory_service::mcp_local_remember(
        app.clone(),
        &json!({ "graphId": GRAPH, "content": content }),
        None,
    ))
    .unwrap()["number"]
        .as_u64()
        .unwrap()
}

fn gamma() -> crate::document_chronicle::ChronicleActor {
    serde_json::from_value(json!({ "kind": "agent", "name": "gamma" })).unwrap()
}

fn record(app: &AppHandle, id: &str) -> Option<DocumentRecord> {
    let dir = existing_graph_dir(app, GRAPH).unwrap();
    crate::document_record_store::read_graph_documents_cold(&dir)
        .unwrap()
        .into_iter()
        .find(|record| record.document_id == id)
}

fn text(app: &AppHandle, id: &str) -> String {
    record(app, id)
        .map(|record| record.blocks.iter().map(|block| block.content.clone()).collect::<Vec<_>>().join("\n"))
        .unwrap_or_default()
}

fn workspace(app: &AppHandle) -> String {
    let dir = existing_graph_dir(app, GRAPH).unwrap();
    crate::workspace_record_store::read_workspace_record(&dir, GRAPH)
        .unwrap()
        .snapshot
        .map(|snapshot| snapshot.to_string())
        .unwrap_or_default()
}

fn capture(app: &AppHandle) -> String {
    capture_restore_point(app, GRAPH, RestorePointTrigger::Manual, Some("test".into())).unwrap()["restorePointId"]
        .as_str()
        .unwrap()
        .to_string()
}

/// Run the real restore job and return its result and its recorded outcome.
fn restore(app: &AppHandle, profile: &Path, point_id: &str) -> (AppResult<()>, Value) {
    let jobs = Arc::new(LocalJobRegistry::new(profile.join(format!("jobs-{}", uuid::Uuid::new_v4().simple()))).unwrap());
    let job = jobs.insert_queued(RESTORE_JOB_TYPE, Some(GRAPH.into()), json!({ "graphId": GRAPH })).unwrap();
    let result = block_on(run_restore(app, jobs.clone(), GRAPH, point_id, &job.job_id));
    let outcome = jobs
        .get(&job.job_id)
        .unwrap()
        .map(|record| {
            let mut outcome = restore_operation_json(&record);
            // The job keeps what the restore returned inline or in a file of
            // its own; the tests read it as `detail`.
            let returned = record
                .detail
                .get("result_inline")
                .cloned()
                .or_else(|| jobs.read_spilled_result(&record).ok().flatten())
                .unwrap_or(Value::Null);
            outcome["detail"] = returned;
            outcome
        })
        .unwrap_or(Value::Null);
    (result, outcome)
}

fn history_files(app: &AppHandle, id: &str) -> usize {
    fn count(dir: &Path) -> usize {
        std::fs::read_dir(dir)
            .map(|entries| {
                entries
                    .flatten()
                    .map(|entry| if entry.path().is_dir() { count(&entry.path()) } else { 1 })
                    .sum()
            })
            .unwrap_or(0)
    }
    count(&existing_graph_dir(app, GRAPH).unwrap().join("documents").join(id).join("history"))
}

#[test]
fn making_a_restore_point_writes_one_archive_and_nothing_into_document_history() {
    with_graph(|app, _| {
        write(&app, "alpha", "Alpha", "The first text of alpha.");
        let before = history_files(&app, "alpha");
        let point_id = capture(&app);
        assert_eq!(history_files(&app, "alpha"), before, "a restore point adds nothing to a document's history");
        let dir = existing_graph_dir(&app, GRAPH).unwrap();
        let manifest = read_manifest(&dir, &point_id).unwrap();
        let archive = manifest.archive.clone().expect("the restore point is an archive");
        assert_eq!(manifest.schema_version, 3);
        assert!(crate::time_travel_archive::archive_path(&dir, &point_id).is_file());
        assert_eq!(manifest.content_hash_sha256, archive.sha256);
        assert!(manifest.documents.iter().any(|doc| doc.document_id == "alpha" && doc.title == "Alpha"));
        let state = std::fs::read(document_ydoc_state_path(&dir, "alpha")).unwrap();
        assert_eq!(
            crate::time_travel_archive::archived_document_state(&dir, &point_id, "alpha").unwrap(),
            state
        );
        // The list gives the archive's size on disk.
        let listed = crate::time_travel_service::list_restore_points_response(&app, GRAPH, None, None).unwrap();
        assert_eq!(listed["restorePoints"][0]["sizeBytes"], archive.size_bytes);
    });
}

#[test]
fn a_restore_puts_the_whole_graph_back() {
    with_graph(|app, profile| {
        let dir = existing_graph_dir(&app, GRAPH).unwrap();
        folder(&app, "before");
        write(&app, "alpha", "Alpha", "The first text of alpha.");
        write(&app, "beta", "Beta", "Beta is only renamed.");
        write(&app, "gone", "Gone", "This one is deleted after the point.");
        write(&app, "same", "Same", "Nothing happens to this one.");
        let first = remember(&app, "A memory from before the point.");
        crate::geist_diary_service::mcp_local_diary(
            app.clone(),
            &json!({ "graphId": GRAPH, "entry": "I wrote this before the point." }),
            Some(gamma()),
        )
        .unwrap();
        let alpha_block = record(&app, "alpha").unwrap().blocks[0].id.clone();
        crate::salience_mcp_valuation::mcp_local_value(
            app.clone(),
            &json!({ "graphId": GRAPH, "documentId": "alpha", "blockId": alpha_block, "importance": 2 }),
        )
        .unwrap();
        let values_before = std::fs::read(dir.join("values/block-values.json")).unwrap();
        let diary_before = std::fs::read(dir.join("diary/gamma.json")).unwrap();
        let artifact = dir.join("artifacts/art-1/original/paper.txt");
        std::fs::create_dir_all(artifact.parent().unwrap()).unwrap();
        std::fs::write(&artifact, b"the paper").unwrap();
        // An earlier version of that file, kept as the app keeps one.
        let earlier = dir.join("artifacts/art-1/revisions/rev-1/paper.txt");
        std::fs::create_dir_all(earlier.parent().unwrap()).unwrap();
        std::fs::write(&earlier, b"the paper, first version").unwrap();
        let versions = dir.join("artifacts/art-1/revisions/index.json");
        std::fs::write(&versions, br#"{"schemaVersion":1,"entries":[{"revisionId":"rev-1"}]}"#).unwrap();
        let same_before = record(&app, "same").unwrap();
        // A person's dream choices; and the dreamer's own state, which is
        // rebuilt each night and is not part of a restore point.
        std::fs::create_dir_all(dir.join("dreaming")).unwrap();
        std::fs::write(dir.join("dreaming/exclusions.json"), br#"{"documents":["alpha"]}"#).unwrap();
        std::fs::write(dir.join("dreaming/dream-state.json"), br#"{"night":1}"#).unwrap();

        let point_id = capture(&app);
        std::fs::write(dir.join("dreaming/exclusions.json"), br#"{"documents":[]}"#).unwrap();
        std::fs::write(dir.join("dreaming/settings.json"), br#"{"enabled":true}"#).unwrap();
        std::fs::write(dir.join("dreaming/dream-state.json"), br#"{"night":2}"#).unwrap();

        // Everything below happens after the point.
        folder(&app, "after");
        write(&app, "alpha", "Alpha", "Alpha was rewritten.");
        write(&app, "beta", "Beta renamed", "Beta is only renamed.");
        write(&app, "late", "Late", "Made after the point.");
        block_on(crate::mcp_workspace_crdt_service::mcp_local_delete_document(
            app.clone(),
            &json!({ "graphId": GRAPH, "documentId": "gone" }),
        ))
        .unwrap();
        assert!(record(&app, "gone").is_none());
        assert!(crate::document_tombstone_store::document_is_tombstoned(&dir, "gone").unwrap());
        let second = remember(&app, "A memory from after the point.");
        crate::geist_diary_service::mcp_local_diary(
            app.clone(),
            &json!({ "graphId": GRAPH, "entry": "I wrote this after the point." }),
            Some(gamma()),
        )
        .unwrap();
        crate::salience_mcp_valuation::mcp_local_value(
            app.clone(),
            &json!({ "graphId": GRAPH, "documentId": "alpha", "blockId": alpha_block, "importance": 5 }),
        )
        .unwrap();
        assert_ne!(std::fs::read(dir.join("values/block-values.json")).unwrap(), values_before);
        std::fs::remove_file(&artifact).unwrap();
        std::fs::remove_file(&earlier).unwrap();
        std::fs::write(&versions, br#"{"schemaVersion":1,"entries":[]}"#).unwrap();
        write(&app, "late", "Late", "Made after the point.");
        let late_history = history_files(&app, "late");
        assert!(late_history > 0, "the later document has version history");

        let (result, outcome) = restore(&app, profile, &point_id);
        result.unwrap();

        // Documents.
        assert_eq!(text(&app, "alpha"), "The first text of alpha.");
        assert_eq!(record(&app, "beta").unwrap().title, "Beta");
        assert_eq!(text(&app, "gone"), "This one is deleted after the point.");
        assert!(!crate::document_tombstone_store::document_is_tombstoned(&dir, "gone").unwrap());
        let same_after = record(&app, "same").unwrap();
        assert_eq!(same_after.revision, same_before.revision, "an unchanged document is not rewritten");
        assert_eq!(same_after.updated_at, same_before.updated_at);
        // The workspace.
        let workspace_now = workspace(&app);
        assert!(workspace_now.contains("before"), "{workspace_now}");
        assert!(!workspace_now.contains("\"after\""), "{workspace_now}");
        assert!(workspace_now.contains("\"gone\""), "{workspace_now}");
        assert!(!workspace_now.contains("\"late\""), "{workspace_now}");
        // A document made after the point is deleted, not only unlisted: its
        // record is gone, so search and its id no longer reach it.
        assert!(record(&app, "late").is_none(), "a document made after the point is still on disk");
        assert!(!dir.join("documents/late").exists());
        assert!(!document_ydoc_state_path(&dir, "late").exists());
        assert_eq!(outcome["detail"]["documentsRemoved"], json!(["late"]), "{outcome}");
        assert!(!workspace_now.contains("Beta renamed"), "{workspace_now}");
        // The Geist stores.
        let memories = crate::geist_memory_store::read_memory_store(&dir, GRAPH).unwrap();
        assert!(memories.memories.contains_key(&first.to_string()));
        assert!(!memories.memories.contains_key(&second.to_string()), "a later memory is gone");
        assert!(memories.next_number > second, "a memory's number is never given out twice");
        assert_eq!(std::fs::read(dir.join("diary/gamma.json")).unwrap(), diary_before);
        assert_eq!(std::fs::read(dir.join("values/block-values.json")).unwrap(), values_before);
        // Files.
        assert_eq!(std::fs::read(&artifact).unwrap(), b"the paper");
        assert_eq!(std::fs::read(&earlier).unwrap(), b"the paper, first version", "an earlier version of a file comes back");
        assert!(std::fs::read_to_string(&versions).unwrap().contains("rev-1"), "and the list of versions");
        // A restore leaves everything about dreaming as the person last
        // left it: going back must not bring back consent, or un-exclude a
        // document.
        assert_eq!(std::fs::read(dir.join("dreaming/exclusions.json")).unwrap(), br#"{"documents":[]}"#);
        assert_eq!(std::fs::read(dir.join("dreaming/settings.json")).unwrap(), br#"{"enabled":true}"#);
        assert_eq!(std::fs::read(dir.join("dreaming/dream-state.json")).unwrap(), br#"{"night":2}"#);
        // What the job says it did.
        assert_eq!(outcome["state"], "succeeded", "{outcome}");
        assert_eq!(outcome["detail"]["documentsChanged"], 2, "{outcome}");
        assert_eq!(outcome["detail"]["documentsBroughtBack"], 1, "{outcome}");
        assert_eq!(outcome["detail"]["documentsUnchanged"], 1, "{outcome}");
        assert_eq!(outcome["detail"]["geistWarnings"], json!([]), "{outcome}");
        // Nothing is left unpacked.
        assert!(!crate::time_travel_paths::restore_points_dir(&dir).join(".unpacking").join("x").exists());
        let unpacking = crate::time_travel_paths::restore_points_dir(&dir).join(".unpacking");
        let left = std::fs::read_dir(&unpacking).map(|entries| entries.count()).unwrap_or(0);
        assert_eq!(left, 0, "the unpacked copy is removed");

        // The graph is usable afterwards: a restored and a brought-back
        // document both take a new write.
        write(&app, "alpha", "Alpha", "Alpha, written again after the restore.");
        write(&app, "gone", "Gone", "Back, and written again.");
        assert_eq!(text(&app, "alpha"), "Alpha, written again after the restore.");
        assert_eq!(text(&app, "gone"), "Back, and written again.");

        // The backup made before the restore is itself an archive, and going
        // to it brings back what the restore removed.
        let backup_id = outcome["detail"]["backupPointerId"].as_str().unwrap().to_string();
        assert!(read_manifest(&dir, &backup_id).unwrap().archive.is_some());
        let (again, undone) = restore(&app, profile, &backup_id);
        again.unwrap();
        assert_eq!(text(&app, "late"), "Made after the point.");
        assert_eq!(history_files(&app, "late"), late_history, "it comes back with its version history");
        assert_eq!(text(&app, "alpha"), "Alpha was rewritten.");
        assert_eq!(record(&app, "beta").unwrap().title, "Beta renamed");
        assert!(record(&app, "gone").is_none(), "the document deleted before the backup is deleted again");
        assert_eq!(undone["detail"]["documentsBroughtBack"], 1, "{undone}");
        assert_eq!(undone["detail"]["documentsRemoved"], json!(["gone"]), "{undone}");
        let memories = crate::geist_memory_store::read_memory_store(&dir, GRAPH).unwrap();
        assert!(memories.memories.contains_key(&second.to_string()), "the later memory is back");
        assert!(!artifact.exists() || std::fs::read(&artifact).unwrap() == b"the paper");
    });
}

/// The latest a restore can fail: documents, workspace, Geist stores and
/// files are all back at the point. The rollback must undo every one.
#[test]
fn a_restore_that_fails_at_the_end_puts_the_graph_back_as_it_was() {
    with_graph(|app, profile| {
        let dir = existing_graph_dir(&app, GRAPH).unwrap();
        folder(&app, "before");
        write(&app, "alpha", "Alpha", "The first text of alpha.");
        write(&app, "gone", "Gone", "Deleted after the point.");
        remember(&app, "A memory from before the point.");
        let point_id = capture(&app);
        folder(&app, "after");
        write(&app, "alpha", "Alpha", "Alpha was rewritten.");
        write(&app, "late", "Late", "Made after the point.");
        block_on(crate::mcp_workspace_crdt_service::mcp_local_delete_document(
            app.clone(),
            &json!({ "graphId": GRAPH, "documentId": "gone" }),
        ))
        .unwrap();
        let later = remember(&app, "A memory from after the point.");

        crate::time_travel_archive::fail_next_apply_for_test(&point_id);
        let (result, outcome) = restore(&app, profile, &point_id);
        assert!(result.unwrap_err().message_ref().contains("failure at the end of apply"));
        // The job ends as failed, and its error says the graph was rolled back.
        assert_eq!(outcome["state"], "failed", "{outcome}");
        assert!(outcome["error"].as_str().unwrap_or_default().contains("rolled_back"), "{outcome}");

        assert_eq!(text_of_state(&dir, "alpha"), "Alpha was rewritten.");
        assert_eq!(text(&app, "alpha"), "Alpha was rewritten.");
        assert_eq!(text(&app, "late"), "Made after the point.");
        let workspace_now = workspace(&app);
        assert!(workspace_now.contains("\"after\""), "{workspace_now}");
        assert!(workspace_now.contains("\"late\""), "{workspace_now}");
        assert!(!workspace_now.contains("\"gone\""), "the deleted document is deleted again: {workspace_now}");
        // The restore had brought it back; the rollback deletes it again,
        // files and marker both.
        assert!(record(&app, "gone").is_none(), "a document the failed restore brought back is still on disk");
        assert!(!dir.join("documents/gone").exists());
        assert!(crate::document_tombstone_store::document_is_tombstoned(&dir, "gone").unwrap());
        let memories = crate::geist_memory_store::read_memory_store(&dir, GRAPH).unwrap();
        assert!(memories.memories.contains_key(&later.to_string()), "the later memory is back");
        // The graph takes writes afterwards.
        write(&app, "alpha", "Alpha", "Written after the failed restore.");
        assert_eq!(text(&app, "alpha"), "Written after the failed restore.");
    });
}

/// A document whose record cannot be read stops the restore while it is
/// still being prepared: nothing has changed, so nothing needs undoing.
#[test]
fn a_document_that_cannot_be_read_stops_the_restore_before_anything_changes() {
    with_graph(|app, profile| {
        let dir = existing_graph_dir(&app, GRAPH).unwrap();
        write(&app, "alpha", "Alpha", "The first text of alpha.");
        write(&app, "broken", "Broken", "This record will not be readable.");
        let point_id = capture(&app);
        write(&app, "alpha", "Alpha", "Alpha was rewritten.");
        write(&app, "broken", "Broken", "Rewritten too, so the restore must touch it.");
        remember(&app, "A memory from after the point.");
        let memory_before = std::fs::read(dir.join("memory/memory-queue.json")).unwrap();
        let workspace_before = std::fs::read(workspace_ydoc_state_path(&dir)).unwrap();
        // A real failure: one document's record cannot be read.
        std::fs::write(dir.join("documents/broken/document.json"), b"{ not json").unwrap();

        let (result, outcome) = restore(&app, profile, &point_id);
        let error = result.unwrap_err();
        assert!(error.message_ref().contains("broken"), "the error names the document: {}", error.message_ref());
        assert_eq!(outcome["state"], "failed", "{outcome}");
        assert_eq!(text_of_state(&dir, "alpha"), "Alpha was rewritten.");
        assert_eq!(std::fs::read(workspace_ydoc_state_path(&dir)).unwrap(), workspace_before);
        assert_eq!(std::fs::read(dir.join("memory/memory-queue.json")).unwrap(), memory_before);
    });
}

/// The text of a document read from its saved state, not from its record.
fn text_of_state(dir: &Path, id: &str) -> String {
    use yrs::{updates::decoder::Decode, Transact};
    let bytes = std::fs::read(document_ydoc_state_path(dir, id)).unwrap();
    let doc = yrs::Doc::new();
    doc.transact_mut().apply_update(yrs::Update::decode_v1(&bytes).unwrap()).unwrap();
    crate::crdt_engine::projection::materialize_ydoc(&doc, id).body.trim().to_string()
}

#[test]
fn a_damaged_archive_is_refused_before_anything_changes() {
    with_graph(|app, profile| {
        let dir = existing_graph_dir(&app, GRAPH).unwrap();
        write(&app, "alpha", "Alpha", "The first text of alpha.");
        let point_id = capture(&app);
        write(&app, "alpha", "Alpha", "Alpha was rewritten.");
        let archive = crate::time_travel_archive::archive_path(&dir, &point_id);
        let mut bytes = std::fs::read(&archive).unwrap();
        let middle = bytes.len() / 2;
        bytes[middle] ^= 0xff;
        std::fs::write(&archive, &bytes).unwrap();

        let (result, _) = restore(&app, profile, &point_id);
        let error = result.unwrap_err();
        assert!(error.message_ref().contains("damaged"), "{}", error.message_ref());
        assert_eq!(text(&app, "alpha"), "Alpha was rewritten.");
        // Refused before any change, so the open documents stay usable.
        write(&app, "alpha", "Alpha", "Still writable.");
        assert_eq!(text(&app, "alpha"), "Still writable.");
    });
}

#[test]
fn a_restore_point_of_the_older_shape_still_restores() {
    with_graph(|app, profile| {
        let dir = existing_graph_dir(&app, GRAPH).unwrap();
        write(&app, "alpha", "Alpha", "The first text of alpha.");
        let first = remember(&app, "A memory from before the point.");
        let point_id = crate::time_travel_service::capture_bundle_point_for_test(
            &app,
            GRAPH,
            RestorePointTrigger::Manual,
            None,
        )
        .unwrap()["restorePointId"]
            .as_str()
            .unwrap()
            .to_string();
        let manifest = read_manifest(&dir, &point_id).unwrap();
        assert_eq!(manifest.schema_version, 2);
        assert!(manifest.archive.is_none());
        write(&app, "alpha", "Alpha", "Alpha was rewritten.");
        let second = remember(&app, "A memory from after the point.");

        let (result, outcome) = restore(&app, profile, &point_id);
        result.unwrap();
        assert_eq!(text(&app, "alpha"), "The first text of alpha.");
        let memories = crate::geist_memory_store::read_memory_store(&dir, GRAPH).unwrap();
        assert!(memories.memories.contains_key(&first.to_string()));
        assert!(!memories.memories.contains_key(&second.to_string()));
        assert_eq!(outcome["state"], "succeeded", "{outcome}");
        assert!(outcome["detail"]["documentsChanged"].is_null(), "an older point cannot say this: {outcome}");
        // The backup taken before it is of the new shape.
        let backup_id = outcome["detail"]["backupPointerId"].as_str().unwrap().to_string();
        assert!(read_manifest(&dir, &backup_id).unwrap().archive.is_some());
    });
}

#[test]
fn a_restore_keeps_the_read_only_pages_and_their_markers() {
    with_graph(|app, profile| {
        let dir = existing_graph_dir(&app, GRAPH).unwrap();
        write(&app, "alpha", "Alpha", "The first text of alpha.");
        remember(&app, "The first memory.");
        let point_id = capture(&app);
        // After the point: a memory archive, which makes a read-only page
        // and its marker.
        remember(&app, "The second memory.");
        crate::geist_memory_service::mcp_local_archive_memories(app.clone(), &json!({ "graphId": GRAPH, "keep": 1 })).unwrap();
        let markers = dir.join("narrative/derived-views");
        let before: Vec<String> = std::fs::read_dir(&markers)
            .map(|entries| entries.flatten().filter_map(|entry| entry.file_name().to_str().map(str::to_string)).collect())
            .unwrap_or_default();
        assert!(!before.is_empty(), "the archive page has a marker");

        let (result, _) = restore(&app, profile, &point_id);
        result.unwrap();
        for marker in &before {
            assert!(markers.join(marker).is_file(), "the marker {marker} of a page made after the point is kept");
        }
    });
}

/// A folder that joins the list of Geist folders later is not in an older
/// archive. Restoring that archive must leave the folder alone, not empty it.
#[test]
fn a_restore_leaves_alone_a_folder_its_archive_was_not_made_to_hold() {
    with_graph(|app, profile| {
        let dir = existing_graph_dir(&app, GRAPH).unwrap();
        write(&app, "alpha", "Alpha", "The first text of alpha.");
        remember(&app, "A memory from before the point.");
        let point_id = capture(&app);
        // Make the point one that was not made to hold the Diary.
        let manifest_path = crate::time_travel_paths::restore_point_manifest_path(&dir, &point_id);
        let mut manifest: Value = crate::storage::read_json(&manifest_path).unwrap();
        assert_eq!(manifest["archive"]["geist_roots"], json!(["memory", "narrative", "values", "diary"]));
        manifest["archive"]["geist_roots"] = json!(["memory", "narrative", "values"]);
        crate::storage::write_json(&manifest_path, &manifest).unwrap();
        crate::geist_diary_service::mcp_local_diary(
            app.clone(),
            &json!({ "graphId": GRAPH, "entry": "I wrote this after the point." }),
            Some(gamma()),
        )
        .unwrap();
        let later = remember(&app, "A memory from after the point.");
        let diary = std::fs::read(dir.join("diary/gamma.json")).unwrap();

        let (result, _) = restore(&app, profile, &point_id);
        result.unwrap();
        assert_eq!(std::fs::read(dir.join("diary/gamma.json")).unwrap(), diary, "the Diary is untouched");
        let memories = crate::geist_memory_store::read_memory_store(&dir, GRAPH).unwrap();
        assert!(!memories.memories.contains_key(&later.to_string()), "memories, which it holds, went back");
    });
}

/// Eschaton, 2026-11-27: a duplicate is a full duplicate. Until then it had
/// documents and files only.
#[test]
fn a_duplicate_carries_memories_the_diary_ratings_and_dream_choices() {
    with_graph(|app, _| {
        let dir = existing_graph_dir(&app, GRAPH).unwrap();
        write(&app, "alpha", "Alpha", "The first text of alpha.");
        let number = remember(&app, "A memory of the first graph.");
        crate::geist_diary_service::mcp_local_diary(
            app.clone(),
            &json!({ "graphId": GRAPH, "entry": "I wrote this in the first graph." }),
            Some(gamma()),
        )
        .unwrap();
        let alpha_block = record(&app, "alpha").unwrap().blocks[0].id.clone();
        crate::salience_mcp_valuation::mcp_local_value(
            app.clone(),
            &json!({ "graphId": GRAPH, "documentId": "alpha", "blockId": alpha_block, "importance": 4 }),
        )
        .unwrap();
        std::fs::create_dir_all(dir.join("dreaming")).unwrap();
        std::fs::write(dir.join("dreaming/exclusions.json"), br#"{"documents":["alpha"]}"#).unwrap();
        std::fs::write(dir.join("dreaming/dream-state.json"), br#"{"night":1}"#).unwrap();
        std::fs::write(dir.join("dreaming/schedule.json"), br#"{"lastStartedMs":5}"#).unwrap();
        // The first graph has consented to nightly dreaming.
        std::fs::write(
            dir.join("dreaming/settings.json"),
            br#"{"residueDays":3.0,"nightly":{"enabled":true,"changedAt":"2026-11-01T00:00:00Z"},"catchUp":true}"#,
        )
        .unwrap();

        block_on(crate::graph_duplicate_service::duplicate_graph(
            app.clone(),
            GRAPH.to_string(),
            "the-copy".to_string(),
            None,
        ))
        .unwrap();

        let copy = existing_graph_dir(&app, "the-copy").unwrap();
        let memories = crate::geist_memory_store::read_memory_store(&copy, "the-copy").unwrap();
        assert_eq!(memories.memories[&number.to_string()].content, "A memory of the first graph.");
        let raw = std::fs::read_to_string(copy.join("memory/memory-queue.json")).unwrap();
        assert!(!raw.contains(&format!("\"{GRAPH}\"")), "the copied store still names the first graph: {raw}");
        let diary = std::fs::read_to_string(copy.join("diary/gamma.json")).unwrap();
        assert!(diary.contains("I wrote this in the first graph."), "{diary}");
        let values = std::fs::read_to_string(copy.join("values/block-values.json")).unwrap();
        assert!(values.contains(&alpha_block), "{values}");
        assert_eq!(std::fs::read(copy.join("dreaming/exclusions.json")).unwrap(), br#"{"documents":["alpha"]}"#);
        assert!(!copy.join("dreaming/dream-state.json").exists(), "the dreamer's own state is not copied");
        assert!(!copy.join("dreaming/schedule.json").exists(), "the log of the last run is not copied");
        // The settings come over, except the consent: the copy has not
        // consented to be dreamed on, and the first graph still has.
        let copied = crate::dreaming::graph_settings::read(&copy);
        assert_eq!(copied.residue_days, Some(3.0));
        assert_eq!(copied.catch_up, Some(true));
        assert_eq!(copied.nightly.as_ref().map(|nightly| nightly.enabled), Some(false), "{copied:?}");
        assert_eq!(crate::dreaming::graph_settings::read(&dir).nightly.map(|nightly| nightly.enabled), Some(true));
        // The first graph is as it was.
        let first = crate::geist_memory_store::read_memory_store(&dir, GRAPH).unwrap();
        assert!(first.memories.contains_key(&number.to_string()));
        // The copy takes a new memory with a number of its own.
        let next = block_on(crate::geist_memory_service::mcp_local_remember(
            app.clone(),
            &json!({ "graphId": "the-copy", "content": "A memory of the copy." }),
            None,
        ))
        .unwrap()["number"]
            .as_u64()
            .unwrap();
        assert!(next > number);
    });
}

/// Two archive points are compared document by document, by the hash of
/// each one's saved state; and the snapshot route reads the workspace out of
/// the archive.
#[test]
fn two_archive_points_can_be_compared_and_a_point_can_show_its_workspace() {
    with_graph(|app, _| {
        write(&app, "alpha", "Alpha", "The first text of alpha.");
        write(&app, "same", "Same", "Nothing happens to this one.");
        write(&app, "gone", "Gone", "Deleted between the two points.");
        let first = capture(&app);
        write(&app, "alpha", "Alpha", "Alpha was rewritten, and is longer now.");
        write(&app, "late", "Late", "Made between the two points.");
        block_on(crate::mcp_workspace_crdt_service::mcp_local_delete_document(
            app.clone(),
            &json!({ "graphId": GRAPH, "documentId": "gone" }),
        ))
        .unwrap();
        let second = capture(&app);

        let diff = crate::time_travel_service::diff_restore_points_response(&app, GRAPH, &second, Some(&first)).unwrap();
        let aggregate = &diff["aggregate"];
        assert_eq!(aggregate["docsAdded"], 1, "{diff}");
        assert_eq!(aggregate["docsRemoved"], 1, "{diff}");
        assert_eq!(aggregate["docsModified"], 1, "{diff}");
        assert_eq!(aggregate["comparison"], "by saved state", "{diff}");
        assert!(aggregate["totalCharDelta"].is_null(), "an archive point does not count characters: {diff}");
        assert!(aggregate["totalStateBytesDelta"].is_i64(), "{diff}");

        let shown = crate::time_travel_service::restore_point_workspace_payload(&app, GRAPH, &first).unwrap();
        let catalog = shown["workspace"]["snapshot"].to_string();
        assert!(catalog.contains("\"gone\""), "the first point's workspace lists what it had: {catalog}");
        assert!(!catalog.contains("\"late\""), "{catalog}");
        assert!(!shown["workspace"]["ydocUpdateBase64"].as_str().unwrap_or_default().is_empty());

        let listed = crate::time_travel_service::list_restore_points_response(&app, GRAPH, None, None).unwrap();
        assert_eq!(listed["restorePoints"][0]["format"], "archive", "{listed}");
        // A point of the older shape says so in the list.
        crate::time_travel_service::capture_bundle_point_for_test(&app, GRAPH, RestorePointTrigger::Manual, None).unwrap();
        let listed = crate::time_travel_service::list_restore_points_response(&app, GRAPH, None, None).unwrap();
        assert_eq!(listed["restorePoints"][0]["format"], "bundle", "{listed}");
    });
}

/// The way the app and the tools start a restore: `start_restore`, then
/// asking for the operation until it ends. Every other test here calls the
/// job directly, which is how a check at this door that refused every
/// archive point went unseen for a day.
#[test]
fn a_restore_started_the_way_the_app_starts_it_runs_to_the_end() {
    with_graph(|app, profile| {
        let dir = existing_graph_dir(&app, GRAPH).unwrap();
        write(&app, "alpha", "Alpha", "The first text of alpha.");
        let point_id = capture(&app);
        write(&app, "alpha", "Alpha", "Alpha was rewritten.");

        let jobs = Arc::new(LocalJobRegistry::new(profile.join("door-jobs")).unwrap());
        let plan = start_restore(&app, jobs.clone(), GRAPH, &point_id, true).unwrap();
        assert_eq!(plan["state"], "dry_run", "{plan}");
        let started = start_restore(&app, jobs.clone(), GRAPH, &point_id, false).unwrap();
        let operation_id = started["operationId"].as_str().expect("an operation id").to_string();
        let mut last = Value::Null;
        for _ in 0..300 {
            last = get_restore_operation(&jobs, &operation_id).unwrap();
            if ["succeeded", "failed", "rolled_back"].contains(&last["state"].as_str().unwrap_or_default()) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        assert_eq!(last["state"], "succeeded", "{last}");
        assert_eq!(text(&app, "alpha"), "The first text of alpha.");

        // A point whose archive file is gone is refused at the door.
        std::fs::remove_file(crate::time_travel_archive::archive_path(&dir, &point_id)).unwrap();
        let refused = start_restore(&app, jobs, GRAPH, &point_id, false).unwrap_err();
        assert!(refused.message_ref().contains("lost its archive"), "{}", refused.message_ref());
    });
}
