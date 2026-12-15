//! The tag index's reads (tag rework; Delta's answer (d), msg-9d03b560):
//! the blocks one tag page gathers, and the open todos Home shows. A pull:
//! the frontend reads here when the workspace room's `tagIndex.revision`
//! changes (the push), or when a tag page opens.
//!
//! The source is the RDF projection, where every block attribute is a
//! `doc:<key>` triple: a tagged block carries `doc:data-tags` (a JSON array
//! of tag ids, or names until resolved), and a todo `doc:data-todo-due` or
//! `doc:data-todo-done`. Text and titles come from the document records,
//! read only for the documents that hold a returned block.

use crate::{
    app_runtime::AppHandle,
    crdt_engine::tag_chips::{normalize_tag_name, TODO_DONE_TAG_ID, TODO_TAG_ID},
    graph_paths::existing_graph_dir,
    runtime_config::MDOC_NS,
};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::Path;

/// One block a tag gathers.
#[derive(Debug, Clone)]
struct TaggedBlock {
    document_id: String,
    block_id: String,
    tags: Vec<String>,
    due: Option<String>,
    done: Option<String>,
    /// The block's place in its document.
    order: f64,
}

/// The default and the largest page of blocks.
const DEFAULT_LIMIT: usize = 50;
const MAX_LIMIT: usize = 200;

fn literal(term: Option<&oxigraph::model::Term>) -> Option<String> {
    match term {
        Some(oxigraph::model::Term::Literal(value)) => {
            Some(value.value().trim().to_string()).filter(|v| !v.is_empty())
        }
        _ => None,
    }
}

/// A real calendar day, YYYY-MM-DD, or None. A chip date that is not one
/// (a typo, "tomorrow") counts as no date, so it never expires by accident.
fn valid_day(value: Option<String>) -> Option<String> {
    value.filter(|day| chrono::NaiveDate::parse_from_str(day, "%Y-%m-%d").is_ok() && day.len() == 10)
}

/// The block id from a block's RDF subject, `...#block-{id}`.
fn block_id_of(subject: &str) -> Option<String> {
    let (_, block_id) = subject.rsplit_once("#block-")?;
    Some(block_id.to_string()).filter(|id| !id.is_empty())
}

/// Every block whose data-tags holds one of `keys` exactly (an id, or a name
/// a chip carries until its id is known).
fn tagged_blocks(graph_dir: &Path, graph_id: &str, keys: &[String]) -> Result<Vec<TaggedBlock>, String> {
    if keys.is_empty() {
        return Ok(Vec::new());
    }
    let prefix = format!("{}:projection:document:", crate::rdf::graph_subject(graph_id));
    // A coarse CONTAINS on the quoted key narrows the scan; the JSON parse
    // below decides exactly. Keys are escaped as SPARQL literals.
    let filters = keys
        .iter()
        .map(|key| {
            let quoted = serde_json::to_string(key).unwrap_or_default();
            format!("CONTAINS(?tags, {})", oxigraph::model::Literal::new_simple_literal(&quoted))
        })
        .collect::<Vec<_>>()
        .join(" || ");
    let query = format!(
        "SELECT ?g ?block ?tags ?due ?done ?ord WHERE {{ GRAPH ?g {{ ?block <{ns}data-tags> ?tags . \
         OPTIONAL {{ ?block <{ns}data-todo-due> ?due }} OPTIONAL {{ ?block <{ns}data-todo-done> ?done }} \
         OPTIONAL {{ ?block <{ns}siblingOrder> ?ord }} }} \
         FILTER(STRSTARTS(STR(?g), {prefix})) FILTER({filters}) }}",
        ns = MDOC_NS,
        prefix = oxigraph::model::Literal::new_simple_literal(&prefix),
    );
    let store = crate::rdf_store_service::open_graph_store(graph_dir)?;
    let results = oxigraph::sparql::SparqlEvaluator::new()
        .parse_query(&query)
        .map_err(|error| format!("parse tag query: {error}"))?
        .on_store(&store)
        .execute()
        .map_err(|error| format!("run tag query: {error}"))?;
    let oxigraph::sparql::QueryResults::Solutions(solutions) = results else {
        return Err("tag query returned no solutions".into());
    };
    let mut blocks = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for solution in solutions {
        let solution = solution.map_err(|error| format!("read tag query: {error}"))?;
        // The document is the projection graph's last segment; the block,
        // the subject's fragment.
        let Some(oxigraph::model::Term::NamedNode(graph)) = solution.get("g") else {
            continue;
        };
        let Some(document_id) = graph.as_str().strip_prefix(prefix.as_str()).map(str::to_string) else {
            continue;
        };
        let Some(oxigraph::model::Term::NamedNode(subject)) = solution.get("block") else {
            continue;
        };
        let Some(block_id) = block_id_of(subject.as_str()) else {
            continue;
        };
        let raw = literal(solution.get("tags")).unwrap_or_default();
        let tags: Vec<String> = serde_json::from_str::<Vec<String>>(&raw).unwrap_or_default();
        if !tags.iter().any(|tag| keys.contains(tag)) {
            continue;
        }
        if !seen.insert((document_id.clone(), block_id.clone())) {
            continue;
        }
        blocks.push(TaggedBlock {
            document_id,
            block_id,
            tags,
            due: valid_day(literal(solution.get("due"))),
            done: valid_day(literal(solution.get("done"))),
            order: literal(solution.get("ord")).and_then(|o| o.parse().ok()).unwrap_or(0.0),
        });
    }
    Ok(blocks)
}

/// Each document's title and last-filed time, from one read of the
/// workspace snapshot (not one record per document).
struct Workspace {
    rows: HashMap<String, (String, f64)>,
}

impl Workspace {
    fn read(graph_dir: &Path, graph_id: &str) -> Self {
        let snapshot = crate::workspace_record_store::read_workspace_record(graph_dir, graph_id)
            .ok()
            .and_then(|workspace| workspace.snapshot);
        let rows = crate::workspace_entity_projection::workspace_documents(snapshot.as_ref())
            .into_iter()
            .filter_map(|entity| {
                let id = entity.get("id").or_else(|| entity.get("documentId")).and_then(Value::as_str)?.to_string();
                let title = entity.get("title").and_then(Value::as_str).unwrap_or_default().to_string();
                let updated = entity.get("updatedAt").and_then(Value::as_f64).unwrap_or(0.0);
                Some((id, (title, updated)))
            })
            .collect();
        Self { rows }
    }
    fn title(&self, document_id: &str) -> Option<String> {
        self.rows.get(document_id).map(|(title, _)| title.clone())
    }
    fn updated(&self, document_id: &str) -> f64 {
        self.rows.get(document_id).map(|(_, updated)| *updated).unwrap_or(0.0)
    }
    fn kind_is_tag(&self, graph_dir: &Path, graph_id: &str, document_id: &str) -> bool {
        let snapshot = crate::workspace_record_store::read_workspace_record(graph_dir, graph_id)
            .ok()
            .and_then(|workspace| workspace.snapshot);
        crate::workspace_entity_projection::workspace_document_entity(snapshot.as_ref(), document_id)
            .map(|entity| {
                entity.get("kind").or_else(|| entity.pointer("/extra/kind")).and_then(Value::as_str)
                    == Some(crate::crdt_engine::tag_chips::TAG_PAGE_KIND)
            })
            .unwrap_or(false)
    }
}

/// The text of the returned rows' blocks: one record read per document on
/// the page, never for the whole match.
fn page_texts(graph_dir: &Path, rows: &[&TaggedBlock]) -> HashMap<(String, String), String> {
    let mut texts = HashMap::new();
    let mut documents: Vec<&str> = rows.iter().map(|b| b.document_id.as_str()).collect();
    documents.sort_unstable();
    documents.dedup();
    for document_id in documents {
        let Ok(dir) = crate::document_paths::document_dir(graph_dir, document_id) else { continue };
        let Ok(record) = crate::document_record_store::read_document_record_cold(graph_dir, &dir.join("document.json")) else {
            continue;
        };
        for block in &record.blocks {
            if rows.iter().any(|b| b.document_id == document_id && b.block_id == block.id) {
                texts.insert((document_id.to_string(), block.id.clone()), block.content.clone());
            }
        }
    }
    texts
}

/// The keys that name a tag page in data-tags: its id, and the name a chip
/// carries before its id is known (the page's title is its name).
fn keys_for(workspace: &Workspace, tag_id: &str) -> Vec<String> {
    let mut keys = vec![tag_id.to_string()];
    if tag_id == TODO_TAG_ID {
        keys.push("todo".to_string());
    } else if tag_id != TODO_DONE_TAG_ID {
        if let Some(name) = workspace.title(tag_id).map(|t| normalize_tag_name(&t)).filter(|n| !n.is_empty()) {
            keys.push(name);
        }
    }
    keys
}

fn row(block: &TaggedBlock, workspace: &Workspace, texts: &HashMap<(String, String), String>, state: &str) -> Value {
    json!({
        "documentId": block.document_id,
        "documentTitle": workspace.title(&block.document_id),
        "blockId": block.block_id,
        "text": texts.get(&(block.document_id.clone(), block.block_id.clone())).cloned().unwrap_or_default(),
        "tags": block.tags,
        "due": block.due,
        "doneAt": block.done,
        "state": state,
    })
}

/// Today, as the caller's local day (YYYY-MM-DD), or gardend's local day.
fn today_or_local(today: Option<&str>) -> String {
    valid_day(today.map(|day| day.trim().to_string()))
        .unwrap_or_else(crate::crdt_engine::tag_chips::local_today)
}

/// The order of documents for "newest": last filed first, then by id, so
/// pages never reshuffle between reads.
fn newest_then_place(workspace: &Workspace, a: &TaggedBlock, b: &TaggedBlock) -> std::cmp::Ordering {
    workspace
        .updated(&b.document_id)
        .partial_cmp(&workspace.updated(&a.document_id))
        .unwrap_or(std::cmp::Ordering::Equal)
        .then_with(|| a.document_id.cmp(&b.document_id))
        .then_with(|| a.order.partial_cmp(&b.order).unwrap_or(std::cmp::Ordering::Equal))
        .then_with(|| a.block_id.cmp(&b.block_id))
}

/// Open todos (dated soonest first, then undated newest first) and expired
/// ones (most recently due first).
fn ordered_todos<'a>(blocks: &'a [TaggedBlock], workspace: &Workspace, today: &str) -> (Vec<&'a TaggedBlock>, Vec<&'a TaggedBlock>) {
    let (mut open, mut expired): (Vec<&TaggedBlock>, Vec<&TaggedBlock>) = blocks
        .iter()
        .partition(|block| block.due.as_deref().map_or(true, |due| due >= today));
    open.sort_by(|a, b| match (&a.due, &b.due) {
        (Some(x), Some(y)) => x.cmp(y).then_with(|| newest_then_place(workspace, a, b)),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => newest_then_place(workspace, a, b),
    });
    expired.sort_by(|a, b| b.due.cmp(&a.due).then_with(|| newest_then_place(workspace, a, b)));
    (open, expired)
}

/// The blocks one tag page gathers, a page at a time.
/// - The todo page: open todos (dated soonest first, then undated newest),
///   then expired ones; each row says which.
/// - The done page: newest done first.
/// - Any other tag: newest document first, in document order within one.
/// A document that is not a tag page is "not found".
pub(crate) fn tag_page_blocks(
    app: &AppHandle,
    graph_id: &str,
    tag_id: &str,
    offset: usize,
    limit: Option<usize>,
    today: Option<&str>,
) -> Result<Value, String> {
    let graph_dir = existing_graph_dir(app, graph_id)?;
    let workspace = Workspace::read(&graph_dir, graph_id);
    let fixed = tag_id == TODO_TAG_ID || tag_id == TODO_DONE_TAG_ID;
    if !fixed && !workspace.kind_is_tag(&graph_dir, graph_id, tag_id) {
        return Err(format!("tag page not found: {tag_id}"));
    }
    let keys = keys_for(&workspace, tag_id);
    // A checked todo carries tag-todo-done, not tag-todo, so the todo page
    // gathers only open and expired todos.
    let blocks = tagged_blocks(&graph_dir, graph_id, &keys)?;
    let today = today_or_local(today);
    let rows: Vec<(&TaggedBlock, &str)> = if tag_id == TODO_TAG_ID {
        let (open, expired) = ordered_todos(&blocks, &workspace, &today);
        open.into_iter().map(|b| (b, "open")).chain(expired.into_iter().map(|b| (b, "expired"))).collect()
    } else if tag_id == TODO_DONE_TAG_ID {
        let mut done: Vec<&TaggedBlock> = blocks.iter().collect();
        done.sort_by(|a, b| b.done.cmp(&a.done).then_with(|| newest_then_place(&workspace, a, b)));
        done.into_iter().map(|b| (b, "done")).collect()
    } else {
        let mut all: Vec<&TaggedBlock> = blocks.iter().collect();
        all.sort_by(|a, b| newest_then_place(&workspace, a, b));
        all.into_iter().map(|b| (b, "tagged")).collect()
    };
    let total = rows.len();
    let limit = limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);
    let page: Vec<(&TaggedBlock, &str)> = rows.iter().skip(offset).take(limit).copied().collect();
    let texts = page_texts(&graph_dir, &page.iter().map(|(b, _)| *b).collect::<Vec<_>>());
    let next = (offset + page.len() < total).then_some(offset + page.len());
    Ok(json!({
        "graphId": graph_id,
        "tagId": tag_id,
        "today": today,
        "total": total,
        "openCount": rows.iter().filter(|(_, state)| *state == "open").count(),
        "expiredCount": rows.iter().filter(|(_, state)| *state == "expired").count(),
        "offset": offset,
        "limit": limit,
        "nextOffset": next,
        "blocks": page.iter().map(|(block, state)| row(block, &workspace, &texts, state)).collect::<Vec<_>>(),
    }))
}

/// Home's "To do": open todos that have not expired, dated soonest first,
/// then undated newest first; at most `limit` (default 5), with the count of
/// all of them. `total` 0 means Home shows no list.
pub(crate) fn open_todos(app: &AppHandle, graph_id: &str, limit: Option<usize>, today: Option<&str>) -> Result<Value, String> {
    let graph_dir = existing_graph_dir(app, graph_id)?;
    let workspace = Workspace::read(&graph_dir, graph_id);
    let keys = vec![TODO_TAG_ID.to_string(), "todo".to_string()];
    let blocks = tagged_blocks(&graph_dir, graph_id, &keys)?;
    let today = today_or_local(today);
    let (open, _) = ordered_todos(&blocks, &workspace, &today);
    let limit = limit.unwrap_or(5).clamp(1, MAX_LIMIT);
    let page: Vec<&TaggedBlock> = open.iter().take(limit).copied().collect();
    let texts = page_texts(&graph_dir, &page);
    Ok(json!({
        "graphId": graph_id,
        "tagId": TODO_TAG_ID,
        "today": today,
        "total": open.len(),
        "limit": limit,
        "blocks": page.iter().map(|block| row(block, &workspace, &texts, "open")).collect::<Vec<_>>(),
    }))
}

// ---------------------------------------------------------------------------
// The push: a revision in the workspace room when any document's tagged
// blocks change.
// ---------------------------------------------------------------------------

/// The last tag fingerprint saved for each tagged document, by
/// "graph/document". Untagged documents are not kept, so it holds at most one
/// entry per tagged document. Empty after a start, so the first save of each
/// tagged document bumps once; that only makes Home read again.
fn fingerprints() -> &'static std::sync::Mutex<HashMap<String, u64>> {
    static FINGERPRINTS: std::sync::OnceLock<std::sync::Mutex<HashMap<String, u64>>> =
        std::sync::OnceLock::new();
    FINGERPRINTS.get_or_init(Default::default)
}

const DERIVED: &[&str] = &["data-tags", "data-todo-due", "data-todo-done"];

/// A hash of what a tag read shows of a saved document: each tagged block's
/// id, derived tag attributes and text, and the document's title. 0 when no
/// block is tagged.
fn tag_fingerprint(title: &str, tree: Option<&crate::document_types::DocumentTreeSnapshot>) -> u64 {
    use std::hash::{Hash, Hasher};
    fn text(node: &crate::document_types::TreeNodeSnapshot, out: &mut String) {
        if let Some(content) = &node.text_content {
            out.push_str(content);
        }
        for (key, value) in &node.attributes.extra {
            if matches!(key.as_str(), "name" | "tagId" | "date" | "doneAt") {
                out.push_str(value);
            }
        }
        for child in &node.children {
            text(child, out);
        }
    }
    fn walk(node: &crate::document_types::TreeNodeSnapshot, out: &mut Vec<(String, Vec<String>, String)>) {
        let values: Vec<String> = DERIVED
            .iter()
            .map(|key| node.attributes.extra.get(*key).cloned().unwrap_or_default())
            .collect();
        if values.iter().any(|value| !value.is_empty()) {
            let mut words = String::new();
            text(node, &mut words);
            out.push((node.attributes.block_id.clone().unwrap_or_default(), values, words));
        }
        for child in &node.children {
            walk(child, out);
        }
    }
    let Some(tree) = tree else { return 0 };
    let mut tagged = Vec::new();
    walk(&tree.root, &mut tagged);
    if tagged.is_empty() {
        return 0;
    }
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    title.hash(&mut hasher);
    tagged.hash(&mut hasher);
    hasher.finish().max(1)
}

/// Each graph's bump task: absent (none), 1 (on its way), 2 (on its way,
/// and more changed since it began).
fn pending() -> &'static std::sync::Mutex<HashMap<String, u8>> {
    static PENDING: std::sync::OnceLock<std::sync::Mutex<HashMap<String, u8>>> = std::sync::OnceLock::new();
    PENDING.get_or_init(Default::default)
}

/// Bump the graph's tagIndex.revision soon. One task per graph at a time:
/// changes while it waits or runs mark it to go again once, so a long op
/// that holds the queue (an import) never piles bumps up behind it (review
/// 3). A bump refused because a restore is running waits for the restore
/// to end (up to ten minutes) instead of being dropped.
fn schedule_bump(app: &AppHandle, graph_id: &str) {
    {
        let mut pending = pending().lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        match pending.get(graph_id).copied() {
            Some(_) => {
                pending.insert(graph_id.to_string(), 2);
                return;
            }
            None => {
                pending.insert(graph_id.to_string(), 1);
            }
        }
    }
    /// If the task panics, its graph must not stay "on its way" for good.
    struct Unstick(String);
    impl Drop for Unstick {
        fn drop(&mut self) {
            if std::thread::panicking() {
                pending().lock().unwrap_or_else(|poisoned| poisoned.into_inner()).remove(&self.0);
            }
        }
    }
    let (app, graph_id) = (app.clone(), graph_id.to_string());
    crate::app_runtime::async_runtime::spawn(async move {
        let _unstick = Unstick(graph_id.clone());
        // A bump belongs to the profile it was scheduled in. If the profile
        // changed while it waited (the test suite switches profiles), it is
        // never sent into the new one, unless a change there asked for it.
        let mut profile = crate::profile_paths::profile_dir(&app).ok();
        loop {
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
            let current = crate::profile_paths::profile_dir(&app).ok();
            if current != profile {
                let mut pending = pending().lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                if pending.get(&graph_id).copied() == Some(2) {
                    pending.insert(graph_id.clone(), 1);
                    profile = current;
                    continue;
                }
                pending.remove(&graph_id);
                break;
            }
            // Changes from here on need a bump after this one.
            pending().lock().unwrap_or_else(|poisoned| poisoned.into_inner()).insert(graph_id.clone(), 1);
            let mut attempts = 0;
            loop {
                match crate::crdt_engine::workspace_ops::bump_tag_index_revision(&app, &graph_id).await {
                    Ok(()) => break,
                    Err(error) if error.to_lowercase().contains("restore") && attempts < 300 => {
                        attempts += 1;
                        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                    }
                    Err(error) => {
                        log::warn!("tag index revision for {graph_id} not bumped: {error}");
                        break;
                    }
                }
            }
            let mut pending = pending().lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            if pending.get(&graph_id).copied() == Some(2) {
                continue;
            }
            pending.remove(&graph_id);
            break;
        }
    });
}

/// Called after a document is saved. When what a tag read shows of it
/// changed, the revision rises (in a task: the save holds the persistence
/// lease and must not wait on the workspace room).
pub(crate) fn note_saved_document(
    app: &AppHandle,
    graph_id: &str,
    document_id: &str,
    title: &str,
    tree: Option<&crate::document_types::DocumentTreeSnapshot>,
) {
    let fingerprint = tag_fingerprint(title, tree);
    let key = format!("{graph_id}/{document_id}");
    let changed = {
        let mut known = fingerprints().lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let prior = if fingerprint == 0 { known.remove(&key) } else { known.insert(key, fingerprint) };
        prior.map_or(fingerprint != 0, |prior| prior != fingerprint)
    };
    if changed {
        schedule_bump(app, graph_id);
    }
}

/// Called after a document is deleted: its todos and tagged blocks leave
/// Home and the tag pages.
pub(crate) fn note_deleted_document(app: &AppHandle, graph_id: &str, document_id: &str) {
    fingerprints()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .remove(&format!("{graph_id}/{document_id}"));
    schedule_bump(app, graph_id);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn block_ids_parse_from_rdf_subjects() {
        assert_eq!(block_id_of("urn:mnemosyne:local:document:plans#block-b"), Some("b".to_string()));
        assert_eq!(block_id_of("urn:x:doc:chores#frag"), None);
    }
}
