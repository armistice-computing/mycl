use crate::{
    app_runtime::AppHandle,
    document_service::{BlockSnapshot, InlineMarkSnapshot},
    geist_collection_window::CollectionWindow,
    geist_memory_store::{memory_sort_key, memory_text, read_memory_store, LocalMemoryRecord},
    geist_projection_document::write_geist_projection_document,
    paths::existing_graph_dir,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, path::Path};

pub(crate) const MEMORY_QUEUE_DOC_ID: &str = "geist-memory-queue";
pub(crate) const MEMORY_QUEUE_CAPABILITY: &str = "memory.local.queue";
pub(crate) const MEMORY_QUEUE_TITLE: &str = "Memory Queue";

type QueueEntry = (LocalMemoryRecord, Option<String>);

pub(crate) fn queue_document_id(graph_dir: &Path) -> Result<String, String> {
    crate::legacy_geist_import::projection_document_id(graph_dir, MEMORY_QUEUE_DOC_ID)
}

/// The memory number a Memory Queue block stands for: `memory-2038` is 2038.
/// Other blocks of the page (`memory-2038-context`, the title) are None.
pub(crate) fn memory_number(block_id: &str) -> Option<u64> {
    block_id.strip_prefix("memory-")?.parse().ok()
}

/// Each memory's own words (as its block on the page shows them), by number,
/// when `document_id` is this graph's Memory Queue page; None for any other
/// document. The page holds only a window of memories, so a wire to a memory
/// outside it read the page's first words ("Memory Queue") as its snippet.
/// Read only.
pub(crate) fn memory_snippets_for(graph_dir: &Path, document_id: &str) -> Option<std::sync::Arc<BTreeMap<u64, String>>> {
    if queue_document_id(graph_dir).ok().as_deref() != Some(document_id) {
        return None;
    }
    // A first sync makes one wire per anchored memory (hundreds), and each
    // wire asks for its snippet: read the store once per change of the file,
    // not once per wire. The key is the file's length and modified time.
    static CACHE: std::sync::Mutex<Option<(std::path::PathBuf, (u64, std::time::SystemTime), std::sync::Arc<BTreeMap<u64, String>>)>> =
        std::sync::Mutex::new(None);
    let stamp = std::fs::metadata(crate::geist_memory_store::memory_store_file(graph_dir))
        .ok()
        .and_then(|meta| Some((meta.len(), meta.modified().ok()?)));
    let mut cache = CACHE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if let (Some(stamp), Some((dir, held, snippets))) = (stamp, cache.as_ref()) {
        if dir == graph_dir && *held == stamp {
            return Some(snippets.clone());
        }
    }
    let store = read_memory_store(graph_dir, "").ok()?;
    let snippets: std::sync::Arc<BTreeMap<u64, String>> = std::sync::Arc::new(
        queue_entries(&store)
            .into_iter()
            .map(|(memory, _)| (memory.number, memory_text(&memory)))
            .collect(),
    );
    *cache = stamp.map(|stamp| (graph_dir.to_path_buf(), stamp, snippets.clone()));
    Some(snippets)
}

fn queue_entries(store: &crate::geist_memory_store::LocalMemoryStore) -> Vec<QueueEntry> {
    let mut by_number = BTreeMap::new();
    let mut archives = store.archives.iter().collect::<Vec<_>>();
    archives.sort_by(|left, right| left.archive_doc_id.cmp(&right.archive_doc_id));
    for archive in archives {
        for memory in &archive.memories {
            by_number
                .entry(memory.number)
                .or_insert_with(|| (memory.clone(), Some(archive.archive_doc_id.clone())));
        }
    }
    for memory in store.memories.values() {
        by_number.insert(memory.number, (memory.clone(), None));
    }
    let mut entries = by_number.into_values().collect::<Vec<_>>();
    entries.sort_by(|(left, _), (right, _)| {
        memory_sort_key(right)
            .cmp(&memory_sort_key(left))
            .then_with(|| right.number.cmp(&left.number))
    });
    entries
}

fn paragraph(id: String, content: String, order: &mut f64, level: Option<i64>) -> BlockSnapshot {
    let block = BlockSnapshot {
        id,
        block_type: if level.is_some() {
            "heading".into()
        } else {
            "paragraph".into()
        },
        content,
        parent_id: None,
        order: *order,
        level,
        checked: None,
        language: None,
        marks: Vec::new(),
    };
    *order += 1.0;
    block
}

fn memory_blocks(entries: &[QueueEntry], window: CollectionWindow) -> Vec<BlockSnapshot> {
    let mut order = 0.0;
    let mut blocks = vec![
        paragraph("memory-queue-title".into(), MEMORY_QUEUE_TITLE.into(), &mut order, Some(1)),
        paragraph(
            "memory-queue-intro".into(),
            "What the house is carrying, with paths back into the work. This page is a read-only view; Find searches the rendered window.".into(),
            &mut order,
            None,
        ),
        paragraph(
            "memory-queue-summary".into(),
            format!("Showing {} of {} memories.", window.len(), entries.len()),
            &mut order,
            None,
        ),
    ];
    if entries.is_empty() {
        blocks.push(paragraph(
            "memory-queue-empty".into(),
            "No memories yet.".into(),
            &mut order,
            None,
        ));
        return blocks;
    }
    for (memory, archive) in &entries[window.start..window.end] {
        blocks.push(paragraph(
            format!("memory-{}", memory.number),
            memory_text(memory),
            &mut order,
            None,
        ));
        let mut context = memory
            .rememberer
            .as_ref()
            .map(|actor| format!("Remembered by {}", actor.label()))
            .unwrap_or_default();
        if let Some(archive) = archive {
            context.push_str(&format!(" · archived in {archive}"));
        }
        let mut marks = Vec::new();
        for anchor in &memory.anchors {
            context.push_str(" · ");
            let start = context.chars().count() as u32;
            context.push_str(&anchor.title_at_creation);
            let end = context.chars().count() as u32;
            marks.push(InlineMarkSnapshot {
                id: format!("memory-{}-anchor-{}", memory.number, marks.len()),
                mark_type: "wikilink".into(),
                start,
                end,
                href: None,
                target_doc_id: Some(anchor.document_id.clone()),
                label: Some(anchor.title_at_creation.clone()),
                target_block_id: anchor.block_id.clone(),
                target_graph_id: None,
                annotation_id: None,
                target_artifact_id: None,
                file_path: None,
                region: None,
                wire_id: None,
            });
        }
        if !context.is_empty() {
            let mut block = paragraph(
                format!("memory-{}-context", memory.number),
                context,
                &mut order,
                None,
            );
            block.marks = marks;
            blocks.push(block);
        }
    }
    blocks
}

fn projected_current_window(
    graph_dir: &Path,
    document_id: &str,
    entries: &[QueueEntry],
) -> CollectionWindow {
    let path = graph_dir
        .join("documents")
        .join(document_id)
        .join("document.json");
    if !path.is_file() {
        return CollectionWindow::initial(entries.len());
    }
    let Ok(record) = crate::document_record_store::read_document_record_cold(graph_dir, &path)
    else {
        return CollectionWindow::initial(entries.len());
    };
    let ids = record
        .blocks
        .iter()
        .filter_map(|block| block.id.strip_prefix("memory-")?.parse::<u64>().ok())
        .collect::<Vec<_>>();
    let anchor = ids.first().and_then(|number| {
        entries
            .iter()
            .position(|(memory, _)| memory.number == *number)
    });
    CollectionWindow::anchored(
        anchor,
        ids.len().div_ceil(CollectionWindow::CHUNK),
        entries.len(),
    )
}

fn current_window(
    graph_dir: &Path,
    document_id: &str,
    entries: &[QueueEntry],
) -> Result<CollectionWindow, String> {
    if let Some(window) = crate::geist_collection_window::stored_collection_window(
        graph_dir,
        document_id,
        entries.len(),
    )? {
        return Ok(window);
    }
    Ok(projected_current_window(graph_dir, document_id, entries))
}

fn publish_with_window(
    app: &AppHandle,
    graph_dir: &Path,
    graph_id: &str,
    entries: &[QueueEntry],
    window: CollectionWindow,
) -> Result<(String, CollectionWindow), String> {
    let document_id = queue_document_id(graph_dir)?;
    write_geist_projection_document(
        app,
        graph_dir,
        graph_id,
        &document_id,
        MEMORY_QUEUE_TITLE,
        memory_blocks(entries, window),
        vec![
            "document.local.read".into(),
            "document.local.materialize.rdf".into(),
            MEMORY_QUEUE_CAPABILITY.into(),
        ],
        None,
    )?;
    crate::geist_collection_window::store_collection_window(graph_dir, &document_id, window)?;
    sync_recall_wires(app, graph_dir, graph_id, &document_id, entries)?;
    Ok((document_id, window))
}

pub(crate) fn publish_memory_queue(
    app: &AppHandle,
    graph_id: &str,
) -> Result<(String, CollectionWindow), String> {
    let graph_dir = existing_graph_dir(app, graph_id)?;
    let store = read_memory_store(&graph_dir, graph_id)?;
    let entries = queue_entries(&store);
    let document_id = queue_document_id(&graph_dir)?;
    let window = current_window(&graph_dir, &document_id, &entries)?;
    publish_with_window(app, &graph_dir, graph_id, &entries, window)
}

pub(crate) fn publish_memory_queue_latest(
    app: &AppHandle,
    graph_id: &str,
) -> Result<(String, CollectionWindow), String> {
    let graph_dir = existing_graph_dir(app, graph_id)?;
    let store = read_memory_store(&graph_dir, graph_id)?;
    let entries = queue_entries(&store);
    publish_with_window(
        app,
        &graph_dir,
        graph_id,
        &entries,
        CollectionWindow::initial(entries.len()),
    )
}

pub(crate) fn window_memory_queue(app: AppHandle, arguments: &Value) -> Result<Value, String> {
    let graph_id = crate::mcp_utils::mcp_graph_id_or_default(&app, arguments)?;
    let graph_dir = existing_graph_dir(&app, &graph_id)?;
    let _guard = crate::legacy_geist_import::mutation_guard()?;
    let store = read_memory_store(&graph_dir, &graph_id)?;
    let entries = queue_entries(&store);
    let document_id = queue_document_id(&graph_dir)?;
    let current = current_window(&graph_dir, &document_id, &entries)?;
    let action = crate::mcp_utils::mcp_arg_string(arguments, &["action"])
        .unwrap_or_else(|| "current".into());
    let window = match action.as_str() {
        "current" => current,
        "older" => current.older(entries.len()),
        "newer" => current.newer(entries.len()),
        "oldest" => CollectionWindow::oldest(entries.len()),
        "target" => {
            let number = crate::mcp_utils::mcp_arg_u64(
                arguments,
                &["number", "memoryNumber", "memory_number"],
            )
            .ok_or("target window requires a memory number")?;
            let index = entries
                .iter()
                .position(|(memory, _)| memory.number == number)
                .ok_or_else(|| format!("memory {number} not found"))?;
            CollectionWindow::containing(index, entries.len())
        }
        _ => return Err(format!("unsupported memory queue action: {action}")),
    };
    let (_, window) = publish_with_window(&app, &graph_dir, &graph_id, &entries, window)?;
    let revision =
        crate::geist_collection_window::collection_window_revision(&graph_dir, &document_id)?;
    Ok(json!({
        "documentId": document_id,
        "document_id": document_id,
        "revision": revision,
        "page": window.json(entries.len()),
        "blockIds": entries[window.start..window.end].iter().map(|(memory, _)| format!("memory-{}", memory.number)).collect::<Vec<_>>(),
    }))
}

fn sync_recall_wires(
    app: &AppHandle,
    graph_dir: &Path,
    graph_id: &str,
    document_id: &str,
    entries: &[QueueEntry],
) -> Result<(), String> {
    let workspace = crate::workspace_record_store::read_workspace_record(graph_dir, graph_id)?;
    // Each recall wire with the words it keeps for its memory end.
    let existing = crate::workspace_entity_projection::workspace_wires(workspace.snapshot.as_ref())
        .into_iter()
        .filter_map(|wire| {
            let id = wire.get("id").and_then(Value::as_str)?.to_string();
            // A deleted wire is not made again, and its words are not checked:
            // a refresh leaves it as it is.
            let gone = ["deletedAt", "tombstonedAt"].iter().any(|key| wire.get(*key).is_some_and(|value| !value.is_null()));
            let snippet = wire
                .get("sourceSnippet")
                .or_else(|| wire.get("source_snippet"))
                .and_then(Value::as_str)
                .map(str::to_string);
            Some((id, (gone, snippet)))
        })
        .collect::<BTreeMap<_, _>>();
    // Before 12/09 a wire to a memory outside the page's window kept the
    // page's first words ("Memory Queue"). Such a wire is refreshed once.
    let mut stale = false;
    let mut wires = Vec::new();
    for (memory, _) in entries {
        for anchor in &memory.anchors {
            let hash = format!(
                "{:x}",
                Sha256::digest(
                    format!(
                        "{}\0{}",
                        anchor.document_id,
                        anchor.block_id.as_deref().unwrap_or("")
                    )
                    .as_bytes()
                )
            );
            let wire_id = format!("w-memory-recall-{}-{}", memory.number, &hash[..24]);
            if let Some((gone, snippet)) = existing.get(&wire_id) {
                stale |= !gone && !keeps_memory_words(memory.number, snippet.as_deref());
                continue;
            }
            wires.push(json!({
                "wireId": wire_id,
                "sourceDocumentId": document_id,
                "sourceBlockId": format!("memory-{}", memory.number),
                "targetDocumentId": anchor.document_id,
                "targetBlockId": anchor.block_id,
                "targetGraphId": graph_id,
                "predicate": "recalls",
                "bidirectional": false,
            }));
        }
    }
    if !wires.is_empty() {
        crate::app_runtime::async_runtime::block_on(
            crate::mcp_workspace_mutation_service::mcp_local_create_wires(
                app.clone(),
                &json!({"graphId": graph_id, "wires": wires}),
            ),
        )?;
    }
    if stale {
        // Every wire with an end on this page takes its words again; the
        // memory ends now read the memory (memory_snippets_for).
        crate::app_runtime::async_runtime::block_on(crate::crdt_queue::enqueue_crdt_operation(
            app.clone(),
            crate::crdt_queue::EnqueueCrdtOperationInput {
                kind: "workspace.refreshWires".to_string(),
                graph_id: graph_id.to_string(),
                document_id: None,
                payload: json!({ "documentIds": [document_id] }),
            },
        ))?;
    }
    Ok(())
}

/// Does a recall wire keep its memory's words? They begin "N. " (memory_text).
fn keeps_memory_words(number: u64, snippet: Option<&str>) -> bool {
    snippet.is_some_and(|snippet| snippet.starts_with(&format!("{number}. ")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_recall_wire_with_the_page_title_is_stale() {
        assert!(keeps_memory_words(2038, Some("2038. Gamma, the Ledger moved")));
        assert!(!keeps_memory_words(2038, Some("Memory Queue")));
        assert!(!keeps_memory_words(2038, Some("20381. another memory")));
        assert!(!keeps_memory_words(2038, None));
    }
    use crate::geist_memory_anchors::MemoryAnchor;
    use crate::geist_memory_store::{LocalMemoryArchiveRecord, LocalMemoryStore};

    fn memory(number: u64, active: &str) -> LocalMemoryRecord {
        LocalMemoryRecord {
            anchors: vec![MemoryAnchor {
                document_id: "doc-target".into(),
                block_id: Some("block-target".into()),
                title_at_creation: "Target".into(),
            }],
            number,
            block_id: format!("source-{number}"),
            content: format!("memory {number}"),
            created_at: active.into(),
            last_active: active.into(),
            rememberer: None,
            edited_at: None,
            edited_by: None,
        }
    }

    #[test]
    fn active_records_win_and_the_window_has_stable_linked_blocks() {
        let store = LocalMemoryStore {
            schema_version: 1,
            graph_id: "g".into(),
            next_number: 3,
            memories: BTreeMap::from([(2.to_string(), memory(2, "20"))]),
            archives: vec![LocalMemoryArchiveRecord {
                archive_doc_id: "archive-a".into(),
                archived_at: "10".into(),
                kept: 0,
                archived: 2,
                memories: vec![memory(1, "10"), memory(2, "1")],
            }],
        };
        let entries = queue_entries(&store);
        assert_eq!(
            entries
                .iter()
                .map(|(memory, _)| memory.number)
                .collect::<Vec<_>>(),
            vec![2, 1]
        );
        let blocks = memory_blocks(&entries, CollectionWindow::initial(2));
        let memory_block = blocks.iter().find(|block| block.id == "memory-2").unwrap();
        assert_eq!(memory_block.content, "2. memory 2");
        let context = blocks
            .iter()
            .find(|block| block.id == "memory-2-context")
            .unwrap();
        assert_eq!(
            context.marks[0].target_doc_id.as_deref(),
            Some("doc-target")
        );
        assert_eq!(
            context.marks[0].target_block_id.as_deref(),
            Some("block-target")
        );
        assert!(blocks
            .iter()
            .find(|block| block.id == "memory-1-context")
            .unwrap()
            .content
            .contains("archived in archive-a"));
    }
}
