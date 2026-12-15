use crate::{
    app_runtime::AppHandle, document_service::BlockSnapshot,
    geist_collection_window::CollectionWindow,
    geist_projection_document::write_geist_projection_document, geist_song_lines::parse_song_lines,
    geist_song_store::LocalSongStore,
};
use serde_json::{json, Value};
use std::path::Path;

fn archive_document_id(graph_dir: &Path, observer: &str) -> Result<String, String> {
    crate::legacy_geist_import::projection_document_id(
        graph_dir,
        &crate::geist_song_store::past_songs_doc_id(observer),
    )
}

fn projected_current_window(graph_dir: &Path, document_id: &str, total: usize) -> CollectionWindow {
    let path = graph_dir
        .join("documents")
        .join(document_id)
        .join("document.json");
    if !path.is_file() {
        return CollectionWindow::latest(total);
    }
    let Ok(record) = crate::document_record_store::read_document_record_cold(graph_dir, &path)
    else {
        return CollectionWindow::latest(total);
    };
    let headings = record
        .blocks
        .iter()
        .filter_map(|block| {
            block
                .id
                .strip_prefix("songs-archive-")?
                .parse::<usize>()
                .ok()
        })
        .collect::<Vec<_>>();
    let Some(last) = headings.first().copied() else {
        return CollectionWindow::latest(total);
    };
    if headings.len() > 1 && headings.first() < headings.last() {
        return CollectionWindow::latest(total);
    }
    let end = last + 1;
    CollectionWindow {
        start: end.saturating_sub(headings.len().min(CollectionWindow::MAX)),
        end,
    }
    .clamp(total)
}

fn display_window(window: CollectionWindow, total: usize) -> CollectionWindow {
    CollectionWindow {
        start: total.saturating_sub(window.end),
        end: total.saturating_sub(window.start),
    }
}

fn current_window(
    graph_dir: &Path,
    document_id: &str,
    total: usize,
) -> Result<CollectionWindow, String> {
    if let Some(window) =
        crate::geist_collection_window::stored_collection_window(graph_dir, document_id, total)?
    {
        return Ok(window);
    }
    Ok(projected_current_window(graph_dir, document_id, total))
}

fn blocks_for_window(store: &LocalSongStore, window: CollectionWindow) -> Vec<BlockSnapshot> {
    let selected = store.archives[window.start..window.end]
        .iter()
        .enumerate()
        .rev()
        .map(|(offset, archive)| (window.start + offset, archive))
        .collect::<Vec<_>>();
    let mut blocks = crate::geist_song_blocks::song_archive_blocks_for(&selected);
    let mut summary = BlockSnapshot {
        id: "songs-archive-window".into(),
        block_type: "paragraph".into(),
        content: format!(
            "Showing {} of {} archived passages. Find searches the rendered window.",
            window.len(),
            store.archives.len()
        ),
        parent_id: None,
        order: 0.0,
        level: None,
        checked: None,
        language: None,
        marks: Vec::new(),
    };
    if store.archives.is_empty() {
        summary.content = "No archived verses yet.".into();
    }
    blocks.insert(1, summary);
    for (index, block) in blocks.iter_mut().enumerate() {
        block.order = index as f64;
    }
    blocks
}

fn publish_with_window(
    app: &AppHandle,
    graph_dir: &Path,
    store: &LocalSongStore,
    window: CollectionWindow,
) -> Result<(String, CollectionWindow, Vec<String>), String> {
    let document_id = archive_document_id(graph_dir, &store.observer)?;
    let blocks = blocks_for_window(store, window);
    let block_ids = blocks
        .iter()
        .map(|block| block.id.clone())
        .collect::<Vec<_>>();
    write_geist_projection_document(
        app,
        graph_dir,
        &store.graph_id,
        &document_id,
        "Songs Archive",
        blocks,
        vec![
            "document.local.read".into(),
            "document.local.materialize.rdf".into(),
            "narrative.local.archive".into(),
        ],
        None,
    )?;
    crate::geist_collection_window::store_collection_window(graph_dir, &document_id, window)?;
    Ok((document_id, window, block_ids))
}

pub(crate) fn publish_song_archive(
    app: &AppHandle,
    store: &LocalSongStore,
) -> Result<String, String> {
    let graph_dir = crate::paths::existing_graph_dir(app, &store.graph_id)?;
    publish_with_window(
        app,
        &graph_dir,
        store,
        CollectionWindow::latest(store.archives.len()),
    )
    .map(|(id, _, _)| id)
}

pub(crate) fn republish_song_archive(
    app: &AppHandle,
    store: &LocalSongStore,
) -> Result<String, String> {
    let graph_dir = crate::paths::existing_graph_dir(app, &store.graph_id)?;
    let document_id = archive_document_id(&graph_dir, &store.observer)?;
    let window = current_window(&graph_dir, &document_id, store.archives.len())?;
    publish_with_window(app, &graph_dir, store, window).map(|(id, _, _)| id)
}

pub(crate) fn window_song_archive(app: AppHandle, arguments: &Value) -> Result<Value, String> {
    let graph_id = crate::mcp_utils::mcp_graph_id_or_default(&app, arguments)?;
    let graph_dir = crate::paths::existing_graph_dir(&app, &graph_id)?;
    let _guard = crate::legacy_geist_import::mutation_guard()?;
    let observer = crate::mcp_utils::mcp_arg_string(
        arguments,
        &["observer", "observerAgentId", "observer_agent_id"],
    )
    .unwrap_or_default();
    let store = crate::geist_song_store::read_song_store_for(&graph_dir, &graph_id, &observer)?;
    let document_id = archive_document_id(&graph_dir, &store.observer)?;
    let total = store.archives.len();
    let current = display_window(current_window(&graph_dir, &document_id, total)?, total);
    let action = crate::mcp_utils::mcp_arg_string(arguments, &["action"])
        .unwrap_or_else(|| "current".into());
    let display = match action.as_str() {
        "current" => current,
        "older" => current.older(total),
        "newer" => current.newer(total),
        "oldest" => CollectionWindow::oldest(total),
        "target" => {
            let block_id = crate::mcp_utils::mcp_arg_string(arguments, &["blockId", "block_id"])
                .ok_or("target archive window requires blockId")?;
            let archive_index = block_id
                .strip_prefix("songs-archive-")
                .and_then(|rest| rest.split('-').next())
                .and_then(|value| value.parse::<usize>().ok())
                .filter(|index| *index < total)
                .ok_or_else(|| format!("archive block {block_id} not found"))?;
            CollectionWindow::containing(total - 1 - archive_index, total)
        }
        _ => return Err(format!("unsupported songs archive action: {action}")),
    };
    let window = display_window(display, total);
    let (_, _, block_ids) = publish_with_window(&app, &graph_dir, &store, window)?;
    let revision =
        crate::geist_collection_window::collection_window_revision(&graph_dir, &document_id)?;
    let page = display.json(total);
    Ok(json!({
        "documentId": document_id,
        "revision": revision,
        "page": page,
        "blockIds": block_ids,
    }))
}

pub(crate) fn search_song_archive(app: AppHandle, arguments: &Value) -> Result<Value, String> {
    let graph_id = crate::mcp_utils::mcp_graph_id_or_default(&app, arguments)?;
    let graph_dir = crate::paths::existing_graph_dir(&app, &graph_id)?;
    let observer = crate::mcp_utils::mcp_arg_string(
        arguments,
        &["observer", "observerAgentId", "observer_agent_id"],
    )
    .unwrap_or_default();
    let store = crate::geist_song_store::read_song_store_for(&graph_dir, &graph_id, &observer)?;
    let query = crate::mcp_utils::mcp_arg_string(arguments, &["query"])
        .unwrap_or_default()
        .to_lowercase();
    let limit = crate::mcp_utils::mcp_arg_usize(arguments, &["limit"], 25).clamp(1, 100);
    if query.trim().is_empty() {
        return Ok(json!({"results": [], "total": 0}));
    }
    let document_id = archive_document_id(&graph_dir, &store.observer)?;
    let mut results = Vec::new();
    for (archive_index, archive) in store.archives.iter().enumerate().rev() {
        for (verse_index, verse) in archive.verses.iter().enumerate() {
            for (voice_index, text) in std::iter::once(&verse.text)
                .chain(verse.counterpoints.iter())
                .enumerate()
            {
                for (line_index, (line, _)) in parse_song_lines(text).into_iter().enumerate() {
                    if !line.is_empty() && line.to_lowercase().contains(&query) {
                        results.push(json!({
                            "documentId": document_id,
                            "blockId": format!("songs-archive-{archive_index}-{verse_index}-line-{voice_index}-{line_index}"),
                            "content": line,
                            "archivedAt": archive.archived_at,
                            "archiveIndex": archive_index,
                        }));
                    }
                }
            }
        }
    }
    let total = results.len();
    results.truncate(limit);
    Ok(json!({"documentId": document_id, "results": results, "total": total}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geist_song_store::{LocalSongArchiveRecord, LocalSongVerse};

    fn verse(text: &str) -> LocalSongVerse {
        LocalSongVerse {
            text: text.into(),
            counterpoints: vec![],
            created_at: "1".into(),
            updated_at: "1".into(),
        }
    }

    #[test]
    fn archive_windows_keep_original_block_ids() {
        let store = LocalSongStore {
            schema_version: 1,
            graph_id: "g".into(),
            observer: String::new(),
            verses: vec![],
            coda: None,
            archives: (0..60)
                .map(|index| LocalSongArchiveRecord {
                    archived_at: format!("{index}"),
                    verses: vec![verse(&format!("verse {index}"))],
                })
                .collect(),
        };
        let blocks = blocks_for_window(&store, CollectionWindow { start: 20, end: 45 });
        assert!(blocks
            .iter()
            .any(|block| block.id == "songs-archive-44-0-line-0-0"));
        assert!(blocks
            .iter()
            .any(|block| block.id == "songs-archive-20-0-line-0-0"));
        assert!(!blocks
            .iter()
            .any(|block| block.id == "songs-archive-19-0-line-0-0"));
        assert_eq!(
            blocks[1].content,
            "Showing 25 of 60 archived passages. Find searches the rendered window."
        );
    }
}
