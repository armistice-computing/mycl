//! What a redaction reaches in the live graph and a rename does not.
//!
//! Graph document: "Redaction — where a replaced word still survives
//! (2026-11-28)", group A, with Eschaton's rulings of 2026-11-29. A rename
//! (`find_replace` without `redact`) changes documents, titles, comments,
//! memories, the Diary and the Song. A redaction also changes:
//!
//! - the names of folders;
//! - rating tags, in every observer's value store and in the RDF made from
//!   them;
//! - (in `geist_memory_edit`) the title a memory's anchor recorded when the
//!   memory was made;
//! - the page "What Has Become Important", which quotes rated blocks: it is
//!   written again at once, not after the usual wait.
//!
//! Each step is tried on its own. One that fails is reported in `warnings`
//! and does not stop the others; the proof at the end of the redaction shows
//! what is left.

use crate::{
    app_runtime::AppHandle,
    crdt_queue::{enqueue_crdt_operation, EnqueueCrdtOperationInput},
    find_replace_text::FindSpec,
    graph_paths::existing_graph_dir,
};
use serde_json::{json, Value};

/// The folders of a workspace snapshot, as (id, name).
fn folders_of(snapshot: Option<&Value>) -> Vec<(String, String)> {
    snapshot
        .and_then(|snapshot| snapshot.get("folders"))
        .and_then(Value::as_array)
        .map(|folders| {
            folders
                .iter()
                .filter_map(|folder| {
                    let id = folder.get("id").and_then(Value::as_str)?;
                    let name = folder.get("name").or_else(|| folder.get("title")).and_then(Value::as_str)?;
                    Some((id.to_string(), name.to_string()))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Rename every folder whose name holds a match.
async fn rename_folders(
    app: &AppHandle,
    graph_id: &str,
    spec: &FindSpec,
    replacement: &str,
    warnings: &mut Vec<String>,
) -> Vec<Value> {
    let folders = match existing_graph_dir(app, graph_id)
        .and_then(|graph_dir| crate::workspace_record_store::read_workspace_record(&graph_dir, graph_id).map_err(|error| error.to_string()))
    {
        Ok(workspace) => folders_of(workspace.snapshot.as_ref()),
        Err(error) => {
            warnings.push(format!("folder names were not changed: {error}"));
            return Vec::new();
        }
    };
    let mut renamed = Vec::new();
    for (folder_id, name) in folders {
        if !spec.is_match(&name) {
            continue;
        }
        let new_name = spec.replace_all(&name, replacement);
        if new_name.trim().is_empty() {
            warnings.push(format!("a folder was left as it is: its name would be empty (folder {folder_id})"));
            continue;
        }
        let outcome = enqueue_crdt_operation(
            app.clone(),
            EnqueueCrdtOperationInput {
                kind: "workspace.updateFolder".to_string(),
                graph_id: graph_id.to_string(),
                document_id: Some(folder_id.clone()),
                payload: json!({ "folderId": folder_id, "name": new_name }),
            },
        )
        .await;
        match outcome {
            Ok(_) => renamed.push(json!({ "folderId": folder_id, "to": new_name })),
            Err(error) => warnings.push(format!("folder {folder_id} was not renamed: {error}")),
        }
    }
    renamed
}

/// Replace in the rating tags of every observer's value store, and bring the
/// RDF made from each store up to date. Returns how many tags changed.
///
/// `spec` here ignores case, whatever the redaction asked: a tag is kept in
/// lower case, so "Acme" in a document is "acme" in a tag.
///
/// A rating also keeps a receipt for each valuation event, and the receipt
/// is the event as text, tags included. The receipts of a changed record are
/// changed the same way. A receipt is how a repeated event is known; after
/// this a repeat of an event that carried the old tag no longer matches its
/// receipt and is refused, which is right: the old tag must not come back.
fn replace_in_tags(app: &AppHandle, graph_id: &str, spec: &FindSpec, replacement: &str) -> Result<usize, String> {
    use crate::salience_value_store::{read_value_store_for, write_value_store};
    let _lease =
        crate::crdt_engine::persistence_coordinator::acquire_hot_write_blocking_if_managed(app, graph_id)?;
    let _guard = crate::salience_value_store::value_mutation_guard()?;
    let graph_dir = existing_graph_dir(app, graph_id)?;
    let mut changed = 0usize;
    for observer in crate::salience_value_store::observers_with_a_store(&graph_dir)? {
        let mut store = read_value_store_for(&graph_dir, graph_id, &observer)?;
        let mut changed_here = 0usize;
        for record in store.blocks.values_mut() {
            let mut receipts_changed = false;
            for receipt in record.valuation_receipts.values_mut() {
                if spec.is_match(receipt) {
                    *receipt = spec.replace_all(receipt, &replacement.to_lowercase());
                    receipts_changed = true;
                }
            }
            if !record.tags.iter().any(|tag| spec.is_match(tag)) {
                changed_here += usize::from(receipts_changed);
                continue;
            }
            let before = record.tags.clone();
            let replaced: Vec<String> = before.iter().map(|tag| spec.replace_all(tag, replacement)).collect();
            // A tag that becomes empty is dropped by the same rule that
            // tidies a tag when it is first given.
            record.tags = crate::salience_value_scoring::normalize_value_tags(replaced);
            changed_here += before.iter().filter(|tag| spec.is_match(tag)).count();
        }
        if changed_here > 0 {
            write_value_store(&graph_dir, &store)?;
            crate::salience_rdf_materializer::reconcile_value_store(&graph_dir, &store)?;
            changed += changed_here;
        }
    }
    Ok(changed)
}

/// The past states of a graph: kept versions of documents, and restore
/// points. A redaction drops the versions that hold a match and deletes
/// every restore point (Eschaton, 2026-11-29). A restore point is the whole
/// graph as it was, so every one made before the redaction holds the words;
/// none is looked into, all are deleted.
///
/// `changed` are the documents this redaction changed. Such a document does
/// not "still hold the word", whatever its saved record says at this moment.
pub(crate) async fn clear_the_past(app: &AppHandle, graph_id: &str, spec: &FindSpec, changed: Vec<String>) -> Value {
    let mut warnings: Vec<String> = Vec::new();
    // A restore reads a restore point while it runs. None may be running.
    if let Err(error) = crate::restore_guard::require_no_active_restore(app, graph_id) {
        warnings.push(format!("older versions and restore points were not cleared, because a restore is running: {error}"));
        return json!({ "versions": Value::Null, "restorePointsDeleted": 0, "warnings": warnings });
    }
    let (app_for_run, graph_for_run, spec_for_run) = (app.clone(), graph_id.to_string(), spec.clone());
    let outcome = crate::search_executor::run(move || {
        let (app, graph_id, spec) = (app_for_run, graph_for_run, spec_for_run);
        let graph_dir = existing_graph_dir(&app, &graph_id)?;
        // The documents that still hold the word themselves: their newest
        // version is the document as it is, and is left.
        let still_holding: std::collections::BTreeSet<String> = crate::document_record_store::read_graph_documents_cold(&graph_dir)?
            .into_iter()
            .filter(|record| !changed.contains(&record.document_id))
            .filter(|record| spec.is_match(&record.title) || record.blocks.iter().any(|block| spec.is_match(&block.content)))
            .map(|record| record.document_id)
            .collect();
        let versions = crate::document_history_service::drop_versions_that_hold(&app, &graph_id, &spec, &still_holding)?;

        // From here on a failure is told beside what was already done.
        let mut deleted = 0usize;
        let mut not_deleted: Vec<String> = Vec::new();
        match crate::time_travel_store::read_index(&graph_dir, &graph_id) {
            Ok(index) => {
                for entry in &index.entries {
                    let id = entry.restore_point_id.as_str();
                    let gone = crate::time_travel_store::delete_restore_point(&graph_dir, id)
                        .and_then(|_| crate::time_travel_store::remove_index_entry(&graph_dir, &graph_id, id));
                    match gone {
                        Ok(_) => deleted += 1,
                        Err(error) => not_deleted.push(error.to_string()),
                    }
                }
            }
            Err(error) => not_deleted.push(format!("the list of restore points could not be read: {error}")),
        }
        // Then by the folder, not by the list: a point the list does not
        // name (made by a capture that did not finish, or left when the
        // list was lost) and what an unfinished restore unpacked are on the
        // disk all the same. Everything but the list goes.
        let folder = crate::time_travel_paths::restore_points_dir(&graph_dir);
        let list = crate::time_travel_paths::restore_point_index_path(&graph_dir);
        if let Ok(entries) = std::fs::read_dir(&folder) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path == list {
                    continue;
                }
                let unlisted_point = entry.file_name().to_string_lossy().starts_with("rp-");
                let removed = if path.is_dir() { std::fs::remove_dir_all(&path) } else { std::fs::remove_file(&path) };
                match removed {
                    Ok(_) if unlisted_point => deleted += 1,
                    Ok(_) => {}
                    Err(error) => not_deleted.push(format!("a leftover in the restore points folder: {error}")),
                }
            }
        }
        Ok((versions, deleted, not_deleted))
    })
    .await;
    match outcome {
        Ok((mut versions, deleted, not_deleted)) => {
            for warning in versions["warnings"].as_array().cloned().unwrap_or_default() {
                if let Some(warning) = warning.as_str() {
                    warnings.push(warning.to_string());
                }
            }
            if let Some(versions) = versions.as_object_mut() {
                versions.remove("warnings");
            }
            if !not_deleted.is_empty() {
                warnings.push(format!("{} restore point(s) could not be deleted and still hold the words: {}", not_deleted.len(), not_deleted.join("; ")));
            }
            json!({ "versions": versions, "restorePointsDeleted": deleted, "warnings": warnings })
        }
        Err(error) => {
            warnings.push(format!("older versions and restore points were not cleared: {error}"));
            json!({ "versions": Value::Null, "restorePointsDeleted": 0, "warnings": warnings })
        }
    }
}

/// The steps of a redaction in the live graph that come after the replace
/// itself. `memories` is what `replace_in_memories` already reported about
/// anchor titles, passed through for the one report.
/// How the redaction was asked, for the tag ops, which rebuild the search
/// themselves (always ignoring case: tag names are lowercase).
pub(crate) struct TagFind<'a> {
    pub(crate) find: &'a str,
    pub(crate) regex: bool,
    pub(crate) whole_word: bool,
}

/// The documents whose tag names hold a match: a chip's name, or a name in
/// a block's data-tags or data-tag-expirations, read from the RDF projection
/// (chips have always been projected, even before their text was).
fn documents_with_tag_names(app: &AppHandle, graph_id: &str, specs: &[FindSpec]) -> Result<Vec<String>, String> {
    let graph_dir = existing_graph_dir(app, graph_id)?;
    let ns = crate::runtime_config::MDOC_NS;
    let prefix = format!("{}:projection:document:", crate::rdf::graph_subject(graph_id));
    let query = format!(
        "SELECT DISTINCT ?g ?v WHERE {{ GRAPH ?g {{ \
         {{ ?c a <{ns}TagChip> ; <{ns}name> ?v }} UNION {{ ?b <{ns}data-tags> ?v }} UNION {{ ?b <{ns}data-tag-expirations> ?v }} }} \
         FILTER(STRSTARTS(STR(?g), {prefix})) }}",
        prefix = oxigraph::model::Literal::new_simple_literal(&prefix),
    );
    let store = crate::rdf_store_service::open_graph_store(&graph_dir)?;
    let results = oxigraph::sparql::SparqlEvaluator::new()
        .parse_query(&query)
        .map_err(|error| format!("parse tag-name query: {error}"))?
        .on_store(&store)
        .execute()
        .map_err(|error| format!("run tag-name query: {error}"))?;
    let oxigraph::sparql::QueryResults::Solutions(solutions) = results else {
        return Err("tag-name query returned no solutions".into());
    };
    let mut documents = std::collections::BTreeSet::new();
    for solution in solutions {
        let solution = solution.map_err(|error| format!("read tag-name query: {error}"))?;
        let (Some(oxigraph::model::Term::NamedNode(graph)), Some(oxigraph::model::Term::Literal(value))) =
            (solution.get("g"), solution.get("v"))
        else {
            continue;
        };
        if specs.iter().any(|spec| spec.is_match(value.value())) {
            if let Some(document_id) = graph.as_str().strip_prefix(prefix.as_str()) {
                documents.insert(document_id.to_string());
            }
        }
    }
    Ok(documents.into_iter().collect())
}

/// Tags (Eschaton's ruling, 12/07): the word is replaced inside each tag
/// name and the result made a valid tag again; a tag page keeps its id, so
/// every chip still points to it; the page, the name map and every chip
/// take the same new name; a new name that collides stays a separate page.
async fn redact_tags(
    app: &AppHandle,
    graph_id: &str,
    tag_find: &TagFind<'_>,
    replacement: &str,
    warnings: &mut Vec<String>,
) -> (Value, Vec<String>) {
    let payload = json!({
        "find": tag_find.find,
        "regex": tag_find.regex,
        "wholeWord": tag_find.whole_word,
        "replacement": replacement,
    });
    let mut changed_documents = Vec::new();
    let pages = match enqueue_crdt_operation(
        app.clone(),
        EnqueueCrdtOperationInput {
            kind: "workspace.redactTagPages".to_string(),
            graph_id: graph_id.to_string(),
            document_id: None,
            payload: payload.clone(),
        },
    )
    .await
    {
        Ok(value) => value,
        Err(error) => {
            warnings.push(format!("tag pages were not renamed: {error}"));
            Value::Null
        }
    };
    for page in pages["renamed"].as_array().cloned().unwrap_or_default() {
        if let Some(id) = page["documentId"].as_str() {
            changed_documents.push(id.to_string());
        }
    }
    if pages["keptFixedPages"].as_array().is_some_and(|kept| !kept.is_empty()) {
        warnings.push("the todo and Done pages keep their titles, so a redaction of \"todo\" or \"done\" leaves those words in them".to_string());
    }
    let specs = match crate::crdt_engine::tag_chips::tag_name_specs(tag_find.find, tag_find.regex, tag_find.whole_word) {
        Ok(specs) => specs,
        Err(error) => {
            warnings.push(format!("tag names inside documents were not changed: {error}"));
            return (json!({ "pagesRenamed": pages["renamed"].clone(), "tagNamesChanged": 0 }), changed_documents);
        }
    };
    let documents = match documents_with_tag_names(app, graph_id, &specs) {
        Ok(documents) => documents,
        Err(error) => {
            warnings.push(format!("tag names inside documents were not changed: {error}"));
            Vec::new()
        }
    };
    let mut chips_changed = 0u64;
    for document_id in documents {
        let outcome = enqueue_crdt_operation(
            app.clone(),
            EnqueueCrdtOperationInput {
                kind: "block.redactTagNames".to_string(),
                graph_id: graph_id.to_string(),
                document_id: Some(document_id.clone()),
                payload: payload.clone(),
            },
        )
        .await;
        match outcome {
            Ok(value) => {
                let changed = value["changed"].as_u64().unwrap_or(0);
                if changed > 0 {
                    chips_changed += changed;
                    changed_documents.push(document_id);
                }
            }
            Err(error) => warnings.push(format!("the tag names in {document_id} were not changed: {error}")),
        }
    }
    let report = json!({
        "pagesRenamed": pages["renamed"].clone(),
        "tagNamesChanged": chips_changed,
    });
    (report, changed_documents)
}

pub(crate) async fn reach(
    app: &AppHandle,
    graph_id: &str,
    spec: &FindSpec,
    any_case: &FindSpec,
    tag_find: &TagFind<'_>,
    replacement: &str,
) -> Value {
    let mut warnings: Vec<String> = Vec::new();
    let folders = rename_folders(app, graph_id, spec, replacement, &mut warnings).await;
    let (tags_report, tag_documents) = redact_tags(app, graph_id, tag_find, replacement, &mut warnings).await;

    let tags = {
        let (app, graph_id, any_case, replacement) = (app.clone(), graph_id.to_string(), any_case.clone(), replacement.to_string());
        crate::search_executor::run(move || replace_in_tags(&app, &graph_id, &any_case, &replacement)).await
    };
    let tags_changed = match tags {
        Ok(count) => count,
        Err(error) => {
            warnings.push(format!("rating tags were not changed: {error}"));
            0
        }
    };

    // Save what the steps above changed, then write the page again from the
    // documents and ratings as they now are.
    if let Err(error) = crate::crdt_projection_flush::flush_graph_projection(app.clone(), graph_id).await {
        warnings.push(format!("the changes are made, but were not all saved at once: {error}"));
    }
    let page = {
        let (app, graph_id) = (app.clone(), graph_id.to_string());
        crate::search_executor::run(move || crate::geist_important_blocks::rebuild_important_blocks_projection(&app, &graph_id)).await
    };
    let page_rebuilt = match page {
        Ok(_) => true,
        Err(error) => {
            warnings.push(format!("the page \"What Has Become Important\" was not written again, so it may still quote the old words: {error}"));
            false
        }
    };

    json!({
        "foldersRenamed": folders,
        "tagPages": tags_report,
        "tagDocumentIds": tag_documents,
        "tagsChanged": tags_changed,
        "importantPageRebuilt": page_rebuilt,
        "warnings": warnings,
    })
}
