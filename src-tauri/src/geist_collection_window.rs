use crate::app_runtime::AppHandle;
use std::path::{Path, PathBuf};
#[cfg(feature = "desktop")]
use tauri::Manager;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CollectionWindow {
    pub(crate) start: usize,
    pub(crate) end: usize,
}

impl CollectionWindow {
    pub(crate) const CHUNK: usize = 25;
    pub(crate) const MAX: usize = Self::CHUNK * 2;

    pub(crate) fn len(self) -> usize {
        self.end.saturating_sub(self.start)
    }

    pub(crate) fn has_newer(self) -> bool {
        self.start > 0
    }

    pub(crate) fn has_older(self, total: usize) -> bool {
        self.end < total
    }

    pub(crate) fn clamp(self, total: usize) -> Self {
        let start = self.start.min(total);
        Self {
            start,
            end: self
                .end
                .max(start)
                .min(start.saturating_add(Self::MAX))
                .min(total),
        }
    }

    pub(crate) fn initial(total: usize) -> Self {
        Self {
            start: 0,
            end: total.min(Self::CHUNK),
        }
    }

    pub(crate) fn latest(total: usize) -> Self {
        let start = total.saturating_sub(Self::CHUNK);
        Self { start, end: total }
    }

    pub(crate) fn oldest(total: usize) -> Self {
        let start = total.saturating_sub(Self::CHUNK);
        Self { start, end: total }
    }

    pub(crate) fn older(self, total: usize) -> Self {
        let current = self.clamp(total);
        if current.end >= total {
            return current;
        }
        if current.len() >= Self::MAX {
            let start = current.start + Self::CHUNK;
            return Self {
                start,
                end: (start + Self::MAX).min(total),
            };
        }
        Self {
            start: current.start,
            end: current.end.saturating_add(Self::CHUNK).min(total),
        }
    }

    pub(crate) fn newer(self, total: usize) -> Self {
        let current = self.clamp(total);
        let start = current.start.saturating_sub(Self::CHUNK);
        Self {
            start,
            end: current.end.min(start + Self::MAX),
        }
    }

    pub(crate) fn containing(index: usize, total: usize) -> Self {
        if total <= Self::MAX {
            return Self {
                start: 0,
                end: total,
            };
        }
        let start = index
            .min(total - 1)
            .saturating_sub(Self::CHUNK)
            .min(total - Self::MAX);
        Self {
            start,
            end: start + Self::MAX,
        }
    }

    pub(crate) fn anchored(anchor: Option<usize>, chunks: usize, total: usize) -> Self {
        let Some(anchor) = anchor else {
            return Self::initial(total);
        };
        if total == 0 {
            return Self { start: 0, end: 0 };
        }
        let start = anchor.min(total - 1);
        Self {
            start,
            end: start.saturating_add(chunks.max(1) * Self::CHUNK),
        }
        .clamp(total)
    }

    pub(crate) fn json(self, total: usize) -> serde_json::Value {
        serde_json::json!({
            "offset": self.start,
            "count": self.len(),
            "total": total,
            "nextOffset": self.has_older(total).then_some(self.end),
            "previousOffset": self.has_newer().then_some(self.start.saturating_sub(Self::CHUNK)),
            "complete": self.start == 0 && self.end == total,
            "hasOlder": self.has_older(total),
            "hasNewer": self.has_newer(),
        })
    }
}

fn window_state_path(graph_dir: &Path, document_id: &str) -> Result<PathBuf, String> {
    crate::ids::validate_local_id(document_id, "document_id")?;
    Ok(graph_dir
        .join("narrative/collection-windows")
        .join(format!("{document_id}.json")))
}

pub(crate) fn stored_collection_window(
    graph_dir: &Path,
    document_id: &str,
    total: usize,
) -> Result<Option<CollectionWindow>, String> {
    let path = window_state_path(graph_dir, document_id)?;
    if !path.is_file() {
        return Ok(None);
    }
    let value: serde_json::Value =
        crate::storage::read_json(&path).map_err(|error| error.to_string())?;
    if value["schemaVersion"] != 1 || value["documentId"] != document_id {
        return Err("invalid generated collection window".into());
    }
    let start = value["offset"].as_u64().unwrap_or(0) as usize;
    let count = value["count"].as_u64().unwrap_or(0) as usize;
    Ok(Some(
        CollectionWindow {
            start,
            end: start.saturating_add(count),
        }
        .clamp(total),
    ))
}

pub(crate) fn collection_window_revision(
    graph_dir: &Path,
    document_id: &str,
) -> Result<u64, String> {
    let path = window_state_path(graph_dir, document_id)?;
    if !path.is_file() {
        return Ok(0);
    }
    let value: serde_json::Value =
        crate::storage::read_json(&path).map_err(|error| error.to_string())?;
    Ok(value["revision"].as_u64().unwrap_or(0))
}

pub(crate) fn store_collection_window(
    graph_dir: &Path,
    document_id: &str,
    window: CollectionWindow,
) -> Result<(), String> {
    let path = window_state_path(graph_dir, document_id)?;
    let revision = collection_window_revision(graph_dir, document_id)?.saturating_add(1);
    crate::storage::create_dir_all(path.parent().ok_or("collection window parent")?)?;
    crate::storage::write_json(
        &path,
        &serde_json::json!({
            "schemaVersion": 1,
            "documentId": document_id,
            "offset": window.start,
            "count": window.len(),
            "revision": revision,
        }),
    )
    .map_err(Into::into)
}

pub(crate) fn rebuild_existing_generated_collections(
    app: &AppHandle,
    graph_id: &str,
) -> Vec<String> {
    let mut warnings = Vec::new();
    let graph_dir = match crate::paths::existing_graph_dir(app, graph_id) {
        Ok(path) => path,
        Err(error) => return vec![error],
    };
    let _guard = match crate::legacy_geist_import::mutation_guard() {
        Ok(guard) => guard,
        Err(error) => return vec![error],
    };
    if graph_dir.join("memory/memory-queue.json").is_file() {
        if let Err(error) = crate::geist_memory_queue::publish_memory_queue(app, graph_id) {
            warnings.push(format!("Memory Queue: {error}"));
        }
    }

    let narrative = graph_dir.join("narrative");
    let mut observers = Vec::new();
    if narrative.join("song.json").is_file() {
        observers.push(String::new());
    }
    if let Ok(entries) = std::fs::read_dir(&narrative) {
        observers.extend(entries.filter_map(Result::ok).filter_map(|entry| {
            let path = entry.path();
            if !path.is_dir() || !path.join("song.json").is_file() {
                return None;
            }
            path.file_name()?.to_str().map(str::to_string)
        }));
    }
    observers.sort();
    observers.dedup();
    for observer in observers {
        let store =
            match crate::geist_song_store::read_song_store_for(&graph_dir, graph_id, &observer) {
                Ok(store) => store,
                Err(error) => {
                    warnings.push(format!("Songs Archive for {observer:?}: {error}"));
                    continue;
                }
            };
        if store.archives.is_empty() {
            continue;
        }
        if let Err(error) = crate::geist_song_archive_window::republish_song_archive(app, &store) {
            warnings.push(format!("Songs Archive for {observer:?}: {error}"));
        }
    }
    warnings
}

pub(crate) fn schedule_startup_publication(app: &AppHandle) {
    let Ok(graphs_dir) = crate::profile_paths::graphs_dir(app) else {
        return;
    };
    let Ok(entries) = std::fs::read_dir(&graphs_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.join("graph.json").is_file()
            || (!path.join("memory/memory-queue.json").is_file()
                && !path.join("narrative").is_dir())
        {
            continue;
        }
        let Some(graph_id) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        let app = app.clone();
        let graph_id = graph_id.to_string();
        crate::app_runtime::async_runtime::spawn(async move {
            let Some(lifecycle) = app
                .try_state::<std::sync::Arc<crate::cell_lifecycle::CellLifecycle>>()
                .map(|state| state.inner().clone())
            else {
                log::warn!("generated collections for {graph_id} not rebuilt: no cell lifecycle");
                return;
            };
            let _lease = match lifecycle.begin_maintenance("generated-collections-startup") {
                Ok(lease) => lease,
                Err(_) => {
                    log::info!(
                        "generated collections for {graph_id} not rebuilt: the cell is draining"
                    );
                    return;
                }
            };
            let task_app = app.clone();
            let task_graph = graph_id.clone();
            match crate::app_runtime::async_runtime::spawn_blocking(move || {
                rebuild_existing_generated_collections(&task_app, &task_graph)
            })
            .await
            {
                Ok(warnings) => {
                    for warning in warnings {
                        log::warn!("generated collection for {graph_id} not rebuilt: {warning}");
                    }
                }
                Err(error) => {
                    log::warn!("generated collection rebuild for {graph_id} failed: {error}")
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_chunks_overlap_in_both_directions() {
        let initial = CollectionWindow::initial(120);
        assert_eq!((initial.start, initial.end), (0, 25));
        let two = initial.older(120);
        assert_eq!((two.start, two.end), (0, 50));
        let forward = two.older(120);
        assert_eq!((forward.start, forward.end), (25, 75));
        assert_eq!(forward.newer(120), two);
        assert_eq!(
            forward.older(120),
            CollectionWindow {
                start: 50,
                end: 100
            }
        );
        assert_eq!(
            CollectionWindow {
                start: 50,
                end: 100
            }
            .older(120),
            CollectionWindow {
                start: 75,
                end: 120
            }
        );
        assert_eq!(
            CollectionWindow {
                start: 70,
                end: 120
            }
            .older(120),
            CollectionWindow {
                start: 70,
                end: 120
            }
        );
    }

    #[test]
    fn oldest_newer_and_targets_keep_neighboring_context() {
        let oldest = CollectionWindow::oldest(120);
        assert_eq!((oldest.start, oldest.end), (95, 120));
        assert_eq!(
            oldest.newer(120),
            CollectionWindow {
                start: 70,
                end: 120
            }
        );
        assert_eq!(
            CollectionWindow::containing(3, 120),
            CollectionWindow { start: 0, end: 50 }
        );
        assert_eq!(
            CollectionWindow::containing(63, 120),
            CollectionWindow { start: 38, end: 88 }
        );
        assert_eq!(
            CollectionWindow::containing(119, 120),
            CollectionWindow {
                start: 70,
                end: 120
            }
        );
        assert_eq!(
            CollectionWindow::containing(2, 12),
            CollectionWindow { start: 0, end: 12 }
        );
    }

    #[test]
    fn window_state_round_trips_and_clamps_to_the_collection() {
        let dir = std::env::temp_dir().join(format!("collection-window-{}", uuid::Uuid::new_v4()));
        let window = CollectionWindow { start: 25, end: 75 };
        store_collection_window(&dir, "geist-memory-queue", window).unwrap();
        assert_eq!(
            collection_window_revision(&dir, "geist-memory-queue").unwrap(),
            1
        );
        store_collection_window(&dir, "geist-memory-queue", window).unwrap();
        assert_eq!(
            collection_window_revision(&dir, "geist-memory-queue").unwrap(),
            2
        );
        assert_eq!(
            stored_collection_window(&dir, "geist-memory-queue", 120).unwrap(),
            Some(window)
        );
        assert_eq!(
            stored_collection_window(&dir, "geist-memory-queue", 30).unwrap(),
            Some(CollectionWindow { start: 25, end: 30 })
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn an_existing_projection_keeps_its_anchor_across_rebuilds() {
        assert_eq!(
            CollectionWindow::anchored(Some(25), 2, 120),
            CollectionWindow { start: 25, end: 75 }
        );
        assert_eq!(
            CollectionWindow::anchored(Some(25), 2, 30),
            CollectionWindow { start: 25, end: 30 }
        );
        assert_eq!(
            CollectionWindow::anchored(None, 1, 80),
            CollectionWindow { start: 0, end: 25 }
        );
        assert_eq!(
            CollectionWindow::anchored(Some(2), 1, 0),
            CollectionWindow { start: 0, end: 0 }
        );
    }
}
