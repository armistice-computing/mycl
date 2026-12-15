//! Find and replace across a graph: the one service behind the `find_replace`
//! tool, which the app's window calls too. Contract: graph document "Find and
//! replace across a graph — backend contract (2026-11-24)".
//!
//! Two steps in one entry point. Without `apply`, it finds and changes
//! nothing. With `apply: true`, it captures a restore point and then replaces,
//! one operation per document.
//!
//! Saved document records pick the candidate documents. The positions come
//! from each candidate's CRDT text, the text the edit is applied to.

use crate::{
    app_runtime::AppHandle,
    crdt_queue::{enqueue_crdt_operation, EnqueueCrdtOperationInput},
    find_replace_text::FindSpec,
    mcp_utils::{mcp_arg_bool, mcp_arg_string, mcp_arg_usize, mcp_required_graph_id},
    paths::existing_graph_dir,
    search_document_store::read_search_only_documents,
    time_travel_types::RestorePointTrigger,
    workspace_record_store::read_workspace_record,
};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
#[cfg(feature = "desktop")]
use tauri::Manager;

/// Matches listed in one answer when the caller names no limit.
const DEFAULT_MATCH_LIMIT: usize = 1_000;
const MAX_MATCH_LIMIT: usize = 20_000;

const RESTORE_NOTE: &str = "Going back to this restore point undoes the replace and also discards everything written in the graph after it. The replaced text still exists in this and older restore points and in document version history. A document listed as skipped for a save error may have been changed; read it.";

/// What a redaction says of itself. It is being built in steps (graph
/// document "Redaction — where a replaced word still survives"); the proof
/// in the same answer shows what each step has left.
const REDACT_NOTE: &str = "A redaction cannot be undone: no restore point was made. It changed what a rename changes, and also folder names, rating tags, the titles memories recorded, and the page \"What Has Become Important\". It dropped every older version of a document that held the words, and deleted every restore point of this graph. NOT YET CLEARED by this build, and named by the proof: the operation journal, the RDF store's files, the jobs database, read-only documents, the Dream Journal, the old import copy, and the names and contents of files. Copies outside this graph (exports, backups, other graphs, what an agent has read) are never reached.";

const NO_RESTORE_NOTE: &str = "No restore point was made; this replace cannot be undone from Mycl. The replaced text still exists in older restore points and in document version history. A document listed as skipped for a save error may have been changed; read it.";

/// A document as the candidate pass sees it.
struct Candidate {
    document_id: String,
    title: String,
    revision: u64,
    body_matches: bool,
    title_matches: bool,
    /// A comment of the document holds a match (only looked for when the
    /// caller asked for comments).
    comments_match: bool,
}

fn string_list(arguments: &Value, keys: &[&str]) -> Option<Vec<String>> {
    keys.iter().find_map(|key| arguments.get(*key)).and_then(Value::as_array).map(|list| {
        list.iter()
            .filter_map(|entry| match entry {
                Value::String(id) => Some(id.clone()),
                Value::Object(map) => map
                    .get("documentId")
                    .or_else(|| map.get("document_id"))
                    .and_then(Value::as_str)
                    .map(str::to_string),
                _ => None,
            })
            .collect()
    })
}

/// Ids of the documents the workspace marks read-only (imported files that
/// have not been made editable).
/// How many wires have an end on each block, by (document, block). A wire
/// that is deleted, or is the stored mirror of a two-way wire, is not
/// counted; a wire with both ends on one block counts once.
fn wires_on_blocks(snapshot: Option<&Value>) -> std::collections::BTreeMap<(String, String), usize> {
    let mut counts = std::collections::BTreeMap::new();
    let wires = snapshot.and_then(|snapshot| snapshot.get("wires")).and_then(Value::as_array);
    for wire in wires.into_iter().flatten() {
        if !crate::wire_state::wire_is_active(wire) {
            continue;
        }
        if wire.get("id").and_then(Value::as_str).is_some_and(|id| id.ends_with("-inv")) {
            continue;
        }
        let end = |document: &str, block: &str| {
            let document = wire.get(document).and_then(Value::as_str)?;
            let block = wire.get(block).and_then(Value::as_str).filter(|block| !block.is_empty())?;
            Some((document.to_string(), block.to_string()))
        };
        let source = end("sourceDocumentId", "sourceBlockId");
        let target = end("targetDocumentId", "targetBlockId");
        if let Some(source) = source.clone() {
            *counts.entry(source).or_insert(0) += 1;
        }
        if let Some(target) = target.filter(|target| Some(target) != source.as_ref()) {
            *counts.entry(target).or_insert(0) += 1;
        }
    }
    counts
}

fn read_only_documents(snapshot: Option<&Value>) -> BTreeSet<String> {
    snapshot
        .and_then(|snapshot| snapshot.get("documents"))
        .and_then(Value::as_array)
        .map(|documents| {
            documents
                .iter()
                .filter(|document| {
                    document
                        .get("readOnly")
                        .or_else(|| document.get("read_only"))
                        .and_then(Value::as_bool)
                        .unwrap_or(false)
                })
                .filter_map(|document| {
                    document
                        .get("id")
                        .or_else(|| document.get("documentId"))
                        .and_then(Value::as_str)
                        .map(str::to_string)
                })
                .collect()
        })
        .unwrap_or_default()
}

pub(super) async fn mcp_local_find_replace(
    app: AppHandle,
    arguments: &Value,
) -> Result<Value, String> {
    let graph_id = mcp_required_graph_id(arguments)?;
    let graph_dir = existing_graph_dir(&app, &graph_id)?;
    // Taken as written: leading and trailing spaces are part of the text.
    let find = arguments
        .get("find")
        .and_then(Value::as_str)
        .ok_or_else(|| "find_replace: find is required".to_string())?
        .to_string();
    let replacement = arguments.get("replacement").and_then(Value::as_str).map(str::to_string);
    let is_regex = mcp_arg_bool(arguments, &["regex"], false);
    let case_sensitive = mcp_arg_bool(arguments, &["caseSensitive", "case_sensitive"], false);
    let whole_word = mcp_arg_bool(arguments, &["wholeWord", "whole_word"], false);
    let include_titles = mcp_arg_bool(arguments, &["includeTitles", "include_titles"], false);
    let apply = mcp_arg_bool(arguments, &["apply"], false);
    // On unless the caller turns it off: a restore point keeps the replaced
    // words, which a redaction may not want.
    let make_restore_point = mcp_arg_bool(arguments, &["restorePoint", "restore_point"], true);
    let limit = mcp_arg_usize(arguments, &["limit"], DEFAULT_MATCH_LIMIT).clamp(1, MAX_MATCH_LIMIT);
    // Comments are their own switch, off by default (Eschaton, 2026-11-24).
    let include_comments = mcp_arg_bool(arguments, &["comments", "includeComments", "include_comments"], false);
    // The Geist stores are one more switch, off by default (Eschaton,
    // 2026-11-24). Memories are reached; the rest are named as not yet.
    let include_geist = mcp_arg_bool(arguments, &["extras", "includeGeist", "include_geist"], false);
    // A redaction: every match in the whole graph, with every switch on and
    // no restore point, since a restore point would keep the words
    // (Eschaton, 2026-11-29).
    let redact = mcp_arg_bool(arguments, &["redact"], false);
    let (include_titles, include_comments, include_geist, make_restore_point) = if redact {
        (true, true, true, false)
    } else {
        (include_titles, include_comments, include_geist, make_restore_point)
    };
    if apply && replacement.is_none() {
        return Err("find_replace: apply needs a replacement (an empty string deletes the matches)".to_string());
    }
    let spec = FindSpec::new(&find, is_regex, case_sensitive, whole_word)?;

    // The proof search: where the app's files for this graph hold the text,
    // past states and the app's own records included. It reads files and
    // changes nothing. It is the last step of a redaction, and it can be
    // asked for on its own (graph document "Redaction — where a replaced
    // word still survives (2026-11-28)").
    if mcp_arg_bool(arguments, &["proof"], false) {
        if apply {
            return Err("find_replace: proof reads only; ask for it without apply".to_string());
        }
        let profile_dir = crate::profile_paths::profile_dir(&app)?;
        // Never by whole words: in a saved state the byte before a word can
        // be a letter, and a proof that misses a word is worse than one
        // that finds it inside a longer word.
        let spec = FindSpec::new(&find, is_regex, case_sensitive, false)?;
        let proof = {
            let graph_id = graph_id.clone();
            crate::search_executor::run(move || Ok(crate::redaction_proof::search(&profile_dir, &graph_id, &spec))).await?
        };
        return Ok(json!({
            "success": true,
            "applied": false,
            "graphId": graph_id,
            "find": find,
            "proof": proof,
            "wholeWordIgnored": whole_word,
            "note": "the proof reads what is saved on disk; a document open with changes not yet saved is read as it was last saved. It does not match by whole words: a word inside a longer word is counted",
        }));
    }

    // Scope: the whole graph, one folder with everything under it, or a list.
    let workspace = read_workspace_record(&graph_dir, &graph_id)?;
    let snapshot = workspace.snapshot.as_ref();
    let read_only = read_only_documents(snapshot);
    let wires_on_blocks = wires_on_blocks(snapshot);
    let folder_id = mcp_arg_string(arguments, &["folderId", "folder_id"]);
    let folder_scope = match folder_id.as_deref() {
        Some(folder_id) => Some(
            crate::workspace_projection_service::folder_document_ids(snapshot, folder_id)
                .ok_or_else(|| format!("find_replace: no folder {folder_id} in this graph"))?,
        ),
        None => None,
    };
    let listed_scope: Option<BTreeSet<String>> =
        string_list(arguments, &["documentIds", "document_ids"]).map(|ids| ids.into_iter().collect());
    let in_scope = |document_id: &str| {
        folder_scope.as_ref().is_none_or(|scope| scope.contains(document_id))
            && listed_scope.as_ref().is_none_or(|scope| scope.contains(document_id))
    };

    // Candidates, from the saved records. A document open right now may hold
    // text its record does not have yet, so every open document in scope is a
    // candidate whatever its record says.
    let open_documents: BTreeSet<String> = {
        let prefix = format!("doc:{graph_id}:");
        app.state::<crate::crdt_engine::rooms::RoomRegistry>()
            .rooms_with_prefix(&prefix)
            .await
            .into_iter()
            .filter_map(|(key, _)| key.strip_prefix(&prefix).map(str::to_string))
            .collect()
    };
    let candidates: Vec<Candidate> = {
        let spec = spec.clone();
        let graph_dir = graph_dir.clone();
        crate::search_executor::run(move || {
            Ok(read_search_only_documents(&graph_dir)?
                .into_iter()
                .map(|document| Candidate {
                    body_matches: spec.is_match(&document.body)
                        || document.blocks.iter().any(|block| spec.is_match(&block.content)),
                    title_matches: spec.is_match(&document.title),
                    // Comments are not in the saved record; they are read
                    // from the document's saved CRDT state. A state that
                    // cannot be read counts as a candidate, so the preview
                    // tries the document and says so if it fails.
                    comments_match: include_comments
                        && crate::crdt_engine::document_ops::comments_from_ydoc_state_file(
                            &crate::ydoc_paths::document_ydoc_state_path(&graph_dir, &document.document_id),
                        )
                        .map(|comments| {
                            comments.values().any(|comment| {
                                !crate::crdt_engine::document_ops::comment_text_matches(
                                    comment,
                                    crate::crdt_engine::document_ops::replaceable_comment_fields(&document.document_id),
                                    &spec,
                                    None,
                                )
                                    .is_empty()
                            })
                        })
                        .unwrap_or(true),
                    document_id: document.document_id,
                    title: document.title,
                    revision: document.revision,
                })
                .collect())
        })
        .await?
    };
    let mut candidates: Vec<Candidate> = candidates
        .into_iter()
        .filter(|candidate| in_scope(&candidate.document_id))
        .filter(|candidate| {
            candidate.body_matches
                || candidate.comments_match
                || open_documents.contains(&candidate.document_id)
                || (include_titles && candidate.title_matches)
        })
        .collect();
    candidates.sort_by(|a, b| a.title.cmp(&b.title).then_with(|| a.document_id.cmp(&b.document_id)));

    // The choice an apply carries from a preview. Naming `documents` or
    // `matches` at all is a choice: an empty list chooses nothing.
    for key in ["documents", "matches", "commentItems", "geistItems"] {
        if arguments.get(key).is_some_and(|value| !value.is_array() && !value.is_null()) {
            return Err(format!("find_replace: {key} must be a list"));
        }
    }
    let chosen_documents: Option<BTreeMap<String, Option<u64>>> = arguments
        .get("documents")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(|entry| match entry {
                    Value::String(id) => Some((id.clone(), None)),
                    Value::Object(map) => {
                        let id = map.get("documentId").or_else(|| map.get("document_id"))?.as_str()?;
                        let revision = map
                            .get("expectedRevision")
                            .or_else(|| map.get("expected_revision"))
                            .or_else(|| map.get("revision"))
                            .and_then(Value::as_u64);
                        Some((id.to_string(), revision))
                    }
                    _ => None,
                })
                .collect()
        });
    let mut chosen_matches: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    let matches_named = arguments.get("matches").is_some_and(Value::is_array);
    if let Some(list) = arguments.get("matches").and_then(Value::as_array) {
        for entry in list {
            let document_id = entry
                .get("documentId")
                .or_else(|| entry.get("document_id"))
                .and_then(Value::as_str)
                .ok_or_else(|| "find_replace: every item of matches needs documentId, blockId, offset and text".to_string())?;
            chosen_matches.entry(document_id.to_string()).or_default().push(entry.clone());
        }
    }
    // Chosen comments, by document: { documentId, commentId } each.
    let mut chosen_comments: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    // The text the preview showed for a chosen comment, when the caller
    // sends it back: the apply refuses the document if it differs now.
    let mut chosen_comment_texts: BTreeMap<String, Map<String, Value>> = BTreeMap::new();
    let comments_named = arguments.get("commentItems").is_some_and(Value::is_array);
    if let Some(list) = arguments.get("commentItems").and_then(Value::as_array) {
        for entry in list {
            let field = |name: &str| entry.get(name).and_then(Value::as_str).map(str::to_string);
            let (Some(document_id), Some(comment_id)) = (field("documentId"), field("commentId")) else {
                return Err("find_replace: every item of commentItems needs documentId and commentId".to_string());
            };
            if let Some(text) = field("text") {
                chosen_comment_texts
                    .entry(document_id.clone())
                    .or_default()
                    .insert(comment_id.clone(), json!(text));
            }
            chosen_comments.entry(document_id).or_default().insert(comment_id);
        }
    }
    // Chosen Geist items, each as the preview listed it:
    // { kind: "memory", number }, { kind: "diary", agent, number },
    // { kind: "song", observer, id }.
    let mut chosen_memories: BTreeSet<u64> = BTreeSet::new();
    let mut chosen_diary: BTreeSet<(String, u64)> = BTreeSet::new();
    let mut chosen_song: BTreeSet<(String, String)> = BTreeSet::new();
    let geist_named = arguments.get("geistItems").is_some_and(Value::is_array);
    if let Some(list) = arguments.get("geistItems").and_then(Value::as_array) {
        for entry in list {
            let text = |name: &str| entry.get(name).and_then(Value::as_str).map(str::to_string);
            let number = entry.get("number").and_then(Value::as_u64);
            match (entry.get("kind").and_then(Value::as_str), number) {
                (Some("memory"), Some(number)) => {
                    chosen_memories.insert(number);
                }
                (Some("diary"), Some(number)) => {
                    let agent = text("agent")
                        .ok_or_else(|| "find_replace: a diary item of geistItems needs agent and number".to_string())?;
                    chosen_diary.insert((agent, number));
                }
                (Some("song"), _) => {
                    let id = text("id")
                        .ok_or_else(|| "find_replace: a song item of geistItems needs id (and observer, when the Song is an observer's)".to_string())?;
                    chosen_song.insert((text("observer").unwrap_or_default(), id));
                }
                _ => {
                    return Err("find_replace: every item of geistItems needs a kind (memory, diary or song) and what names it: number; agent and number; id".to_string())
                }
            }
        }
    }
    let geist_items_chosen = chosen_memories.len() + chosen_diary.len() + chosen_song.len();
    let has_choice = chosen_documents.is_some() || matches_named || comments_named || geist_named;
    // A list of chosen items without its switch would choose nothing and
    // change nothing, silently. Say what is missing. An EMPTY list is not
    // that: it chooses nothing and says so, and a caller that always sends
    // every list (the Replace in Graph window does) sends it with the
    // switch off. Refusing it made every apply from that window fail
    // (found 2026-11-27 by running the window's calls against a node).
    if !chosen_comments.is_empty() && !include_comments {
        return Err("find_replace: commentItems needs comments: true".to_string());
    }
    if geist_items_chosen > 0 && !include_geist {
        return Err("find_replace: geistItems needs extras: true".to_string());
    }
    // The Geist stores belong to the whole graph. A replace scoped to a
    // folder or to listed documents leaves them out, and says so.
    let scoped = folder_scope.is_some() || listed_scope.is_some();
    // A redaction cannot be undone, and the permission to use this tool was
    // given for replaces that can. So only the person runs one: a call made
    // with an agent's key is refused. (Gamma's default, 2026-11-29, until
    // Eschaton rules on who may redact.)
    if redact && apply {
        if let Some(actor) = crate::document_chronicle::current_actor() {
            if actor.kind != "human" {
                return Err("find_replace: a redaction cannot be undone, and only the person the graph belongs to can run one. An agent can run the preview (redact without apply) and the proof".to_string());
            }
        }
    }
    if redact && (scoped || has_choice) {
        return Err("find_replace: a redaction is of the whole graph and of every match. Leave out folderId, documentIds and the lists of chosen items".to_string());
    }
    let geist_reached = include_geist && !scoped;
    // The Dream Journal is NOT reached. It keeps its words nowhere but in
    // its own page, and that page is a read-only page of the app: the engine
    // refuses an edit to it, as it does for the Song's and the Diary's
    // pages. It is listed with the documents as read-only, with its
    // matches, and skipped by an apply. (A first attempt treated it as
    // editable behind the switch; the preview then promised an edit the
    // engine refused. Review, 2026-11-28.)
    const DREAM_JOURNAL_NOTE: &str = "the Dream Journal is not changed: it is a read-only page that the dreamer writes again from the documents at the next dream. Its matches are listed with the documents, as the read-only page \"Dream Journal\"";
    // Titles follow the choice of documents, never the choice of matches.
    let title_is_chosen = |document_id: &str| {
        !has_choice || chosen_documents.as_ref().is_some_and(|chosen| chosen.contains_key(document_id))
    };
    let is_chosen = |document_id: &str| {
        !has_choice
            || chosen_documents.as_ref().is_some_and(|chosen| chosen.contains_key(document_id))
            || chosen_matches.contains_key(document_id)
            || chosen_comments.contains_key(document_id)
    };

    if !apply {
        let mut documents = Vec::new();
        let mut titles = Vec::new();
        let (mut total_matches, mut listed_matches, mut documents_with_matches) = (0usize, 0usize, 0usize);
        // Documents the preview could not answer for. They are named, so a
        // person redacting a word knows where it may still be.
        let mut unreached = Vec::new();
        let mut comments = Vec::new();
        let mut comment_matches = 0usize;
        for candidate in &candidates {
            if include_comments
                && (candidate.comments_match || open_documents.contains(&candidate.document_id))
            {
                match crate::crdt_engine::block_ops::preview_replace_comments(
                    &app,
                    &graph_id,
                    &candidate.document_id,
                    &spec,
                    replacement.as_deref(),
                )
                .await
                {
                    Ok(found) => {
                        for mut comment in found {
                            comment_matches += comment["fields"]
                                .as_array()
                                .into_iter()
                                .flatten()
                                .filter_map(|field| field["matches"].as_array().map(Vec::len))
                                .sum::<usize>();
                            comment["documentId"] = json!(candidate.document_id);
                            comment["title"] = json!(candidate.title);
                            comment["readOnly"] = json!(read_only.contains(&candidate.document_id));
                            comments.push(comment);
                        }
                    }
                    Err(error) => unreached.push(json!({
                        "documentId": candidate.document_id,
                        "title": candidate.title,
                        "reason": format!("its comments could not be read: {error}"),
                    })),
                }
            }
            if include_titles && candidate.title_matches {
                let mut entry = json!({
                    "documentId": candidate.document_id,
                    "title": candidate.title,
                    "readOnly": read_only.contains(&candidate.document_id),
                });
                if let Some(replacement) = replacement.as_deref() {
                    entry["newTitle"] = json!(spec.replace_all(&candidate.title, replacement));
                }
                titles.push(entry);
            }
            if !candidate.body_matches && !open_documents.contains(&candidate.document_id) {
                continue;
            }
            let blocks = match crate::crdt_engine::block_ops::preview_replace_text(
                &app,
                &graph_id,
                &candidate.document_id,
                &spec,
                replacement.as_deref(),
            )
            .await
            {
                Ok(blocks) => blocks,
                Err(error) => {
                    unreached.push(json!({
                        "documentId": candidate.document_id,
                        "title": candidate.title,
                        "reason": format!("the document could not be opened: {error}"),
                    }));
                    continue;
                }
            };
            let count: usize = blocks.iter().map(|(_, found)| found.len()).sum();
            if count == 0 {
                if candidate.body_matches {
                    unreached.push(json!({
                        "documentId": candidate.document_id,
                        "title": candidate.title,
                        "reason": "its saved text holds a match, but its editable text does not; a replace will not reach it",
                    }));
                }
                continue;
            }
            total_matches += count;
            documents_with_matches += 1;
            let mut listed_blocks = Vec::new();
            for (block_id, found) in blocks {
                let room = limit.saturating_sub(listed_matches);
                if room == 0 {
                    break;
                }
                let shown: Vec<_> = found.into_iter().take(room).collect();
                listed_matches += shown.len();
                // The wires on this passage: a wire keeps a copy of the
                // words at each end, and the window says so beside a match.
                let wire_count = wires_on_blocks
                    .get(&(candidate.document_id.clone(), block_id.clone()))
                    .copied()
                    .unwrap_or(0);
                listed_blocks.push(json!({ "blockId": block_id, "wireCount": wire_count, "matches": shown }));
            }
            documents.push(json!({
                "documentId": candidate.document_id,
                "title": candidate.title,
                "revision": candidate.revision,
                "readOnly": read_only.contains(&candidate.document_id),
                // The passages of a PDF's annotations are quotations of the
                // file. They are listed, and a replace leaves them: the file
                // still holds the words. The notes on them are comments.
                "quotesAFile": crate::crdt_engine::document_ops::quotes_a_file(&candidate.document_id),
                "matchCount": count,
                "blocks": listed_blocks,
            }));
        }
        let mut result = Map::new();
        result.insert("success".into(), json!(true));
        result.insert("applied".into(), json!(false));
        result.insert("graphId".into(), json!(graph_id));
        result.insert("totalMatches".into(), json!(total_matches));
        result.insert("documentsWithMatches".into(), json!(documents_with_matches));
        result.insert("listedMatches".into(), json!(listed_matches));
        result.insert("truncated".into(), json!(listed_matches < total_matches));
        result.insert("documents".into(), Value::Array(documents));
        if include_titles {
            result.insert("titles".into(), Value::Array(titles));
        }
        if include_comments {
            result.insert("commentMatches".into(), json!(comment_matches));
            result.insert("comments".into(), Value::Array(comments));
        }
        if include_geist {
            let geist = if geist_reached {
                let memories = {
                    let (app, graph_id, spec, replacement) =
                        (app.clone(), graph_id.clone(), spec.clone(), replacement.clone());
                    crate::search_executor::run(move || {
                        crate::geist_memory_edit::preview_memories(&app, &graph_id, &spec, replacement.as_deref())
                    })
                    .await?
                };
                let memory_matches: usize = memories
                    .iter()
                    .filter_map(|memory| memory["matches"].as_array().map(Vec::len))
                    .sum();
                let (app, graph_id, spec, replacement) =
                    (app.clone(), graph_id.clone(), spec.clone(), replacement.clone());
                let ((diary, diary_unread), (song, song_unread)) = crate::search_executor::run(move || {
                    let diary = crate::geist_text_edit::preview_diary(&app, &graph_id, &spec, replacement.as_deref())?;
                    let song = crate::geist_text_edit::preview_song(&app, &graph_id, &spec, replacement.as_deref())?;
                    Ok((diary, song))
                })
                .await?;
                // A Diary or a Song that could not be read is named, and the
                // rest of the preview stands.
                let unread: Vec<String> = diary_unread.into_iter().chain(song_unread).collect();
                let count = |items: &[Value]| -> usize {
                    items.iter().filter_map(|item| item["matches"].as_array().map(Vec::len)).sum()
                };
                json!({
                    "memoryMatches": memory_matches,
                    "memories": memories,
                    "diaryMatches": count(&diary),
                    "diary": diary,
                    "songMatches": count(&song),
                    "song": song,
                    "unread": unread,
                    "notReached": [DREAM_JOURNAL_NOTE],
                })
            } else {
                json!({ "skipped": "memories and the other graph-wide stores are left out of a replace scoped to a folder or to listed documents" })
            };
            result.insert("geist".into(), geist);
        }
        result.insert("unreached".into(), Value::Array(unreached));
        result.insert(
            "note".into(),
            json!("Nothing was changed. To replace, call again with apply: true and a replacement; pass documents (ids with the revisions above) or matches (documentId, blockId, offset, text) to change only some."),
        );
        return Ok(Value::Object(result));
    }

    // Apply. What is open and unsaved is saved first: the revision check
    // reads saved records, and a restore point holds only what is saved.
    let replacement = replacement.unwrap_or_default();
    crate::crdt_projection_flush::flush_graph_projection(app.clone(), &graph_id)
        .await
        .map_err(|error| format!("find_replace: open documents could not be saved first, so nothing was changed: {error}"))?;
    // The label does not carry the searched text: a redaction must not write
    // the word it removes into the restore point's own record.
    let label = "Before find and replace".to_string();
    let restore_point = if !make_restore_point {
        Value::Null
    } else {

        let (app, graph_id) = (app.clone(), graph_id.clone());
        crate::search_executor::run(move || {
            crate::time_travel_service::capture_restore_point(
                &app,
                &graph_id,
                RestorePointTrigger::Manual,
                Some(label),
            )
            .map_err(|error| format!("find_replace: no restore point could be made, so nothing was changed: {error}"))
        })
        .await?
    };

    let (mut changed, mut skipped, mut renamed) = (Vec::new(), Vec::new(), Vec::new());
    let mut warnings: Vec<String> = Vec::new();
    let mut total_replaced = 0u64;
    // A chosen document that holds no match in this scope is said so, not
    // passed over.
    let candidate_ids: BTreeSet<&str> = candidates.iter().map(|c| c.document_id.as_str()).collect();
    let chosen_ids: BTreeSet<&str> = chosen_documents
        .iter()
        .flat_map(|chosen| chosen.keys())
        .chain(chosen_matches.keys())
        .chain(chosen_comments.keys())
        .map(String::as_str)
        .collect();
    let edited_by = crate::document_chronicle::current_actor().map(|actor| actor.label());
    let mut total_comments_replaced = 0u64;
    for document_id in chosen_ids.difference(&candidate_ids) {
        skipped.push(json!({
            "documentId": document_id,
            "reason": "not among the documents that hold a match in this scope",
        }));
    }
    for candidate in &candidates {
        let document_id = &candidate.document_id;
        if !is_chosen(document_id) {
            continue;
        }
        let may_hold_text = candidate.body_matches
            || candidate.comments_match
            || open_documents.contains(document_id);
        if read_only.contains(document_id) {
            if may_hold_text || (include_titles && candidate.title_matches) {
                skipped.push(json!({ "documentId": document_id, "title": candidate.title, "reason": "read-only" }));
            }
            continue;
        }
        if may_hold_text {
            let mut payload = json!({
                "documentId": document_id,
                "find": find,
                "replacement": replacement,
                "regex": is_regex,
                "caseSensitive": case_sensitive,
                "wholeWord": whole_word,
            });
            // Which blocks: all of them, unless there is a choice. With a
            // choice, a document chosen whole takes all, one chosen by
            // matches takes those, and one chosen only by its comments takes
            // none.
            let chosen_whole = chosen_documents.as_ref().is_some_and(|chosen| chosen.contains_key(document_id));
            let quotes_a_file = crate::crdt_engine::document_ops::quotes_a_file(document_id);
            if quotes_a_file {
                // The passages quoted from a PDF are never replaced. Only
                // the notes on them can be, as comments.
                payload["matches"] = json!([]);
                let comments_wanted = include_comments
                    && (!has_choice || chosen_whole || chosen_comments.contains_key(document_id));
                if candidate.body_matches || chosen_matches.contains_key(document_id) {
                    skipped.push(json!({
                        "documentId": document_id,
                        "title": candidate.title,
                        "reason": "its passages are quotations of a file and were left as they are; the file still holds the words. Notes on the passages are comments",
                    }));
                }
                if !comments_wanted {
                    continue;
                }
            } else if let Some(matches) = chosen_matches.get(document_id) {
                payload["matches"] = Value::Array(matches.clone());
            } else if has_choice && !chosen_whole {
                payload["matches"] = json!([]);
            }
            // Which comments: none unless asked. Then all of them, or with a
            // choice those of a document chosen whole, or the ones named.
            if include_comments {
                if !has_choice || chosen_whole {
                    payload["comments"] = json!(true);
                } else if let Some(comment_ids) = chosen_comments.get(document_id) {
                    payload["comments"] = json!(true);
                    payload["commentIds"] = json!(comment_ids);
                }
                if let Some(texts) = chosen_comment_texts.get(document_id) {
                    payload["commentTexts"] = Value::Object(texts.clone());
                }
                if let Some(edited_by) = edited_by.as_deref() {
                    payload["editedBy"] = json!(edited_by);
                }
            }
            if let Some(Some(revision)) = chosen_documents.as_ref().map(|chosen| chosen.get(document_id).copied().flatten()) {
                payload["expectedRevision"] = json!(revision);
            }
            let outcome = enqueue_crdt_operation(
                app.clone(),
                EnqueueCrdtOperationInput {
                    kind: "block.replaceText".to_string(),
                    graph_id: graph_id.clone(),
                    document_id: Some(document_id.clone()),
                    payload,
                },
            )
            .await;
            match outcome {
                Ok(value) => {
                    let replaced = value.get("replaced").and_then(Value::as_u64).unwrap_or(0);
                    let comments_replaced = value.get("commentsReplaced").and_then(Value::as_u64).unwrap_or(0);
                    total_replaced += replaced;
                    total_comments_replaced += comments_replaced;
                    let mut entry = json!({ "documentId": document_id, "title": candidate.title, "replaced": replaced });
                    if include_comments {
                        entry["commentsReplaced"] = json!(comments_replaced);
                    }
                    changed.push(entry);
                }
                // An open document in scope that holds no match is not news.
                // (It is news when the caller chose that document by name.)
                Err(error)
                    if error.contains("holds no match")
                        && !candidate.body_matches
                        && !candidate.comments_match
                        && !has_choice => {}
                // The projected text shows a chip as #name, which the
                // document's own text does not hold; a redaction changes
                // tag names itself (redaction_reach), so this is no news.
                Err(error) if redact && error.contains("holds no match") => {}
                Err(error) => skipped.push(json!({ "documentId": document_id, "title": candidate.title, "reason": error })),
            }
        }
        if include_titles && candidate.title_matches && title_is_chosen(document_id) {
            let new_title = spec.replace_all(&candidate.title, &replacement);
            if new_title.trim().is_empty() {
                skipped.push(json!({ "documentId": document_id, "title": candidate.title, "reason": "the title would be empty" }));
            } else if new_title != candidate.title {
                let outcome = enqueue_crdt_operation(
                    app.clone(),
                    EnqueueCrdtOperationInput {
                        kind: "workspace.updateDocument".to_string(),
                        graph_id: graph_id.clone(),
                        document_id: Some(document_id.clone()),
                        payload: json!({ "documentId": document_id, "title": new_title }),
                    },
                )
                .await;
                match outcome {
                    Ok(_) => renamed.push(json!({ "documentId": document_id, "from": candidate.title, "to": new_title })),
                    // A redaction renames tag pages itself, after this loop
                    // (redaction_reach), so the lock's refusal is no news.
                    Err(error) if redact && error.contains(crate::crdt_engine::tag_chips::TAG_TITLE_LOCKED) => {}
                    Err(error) => skipped.push(json!({ "documentId": document_id, "title": candidate.title, "reason": format!("title: {error}") })),
                }
            }
        }
    }
    // The Geist stores, when asked for and when the replace is graph-wide.
    // With a choice, only the memories named; with none, every match.
    let mut geist = Value::Null;
    if include_geist {
        geist = if !geist_reached {
            json!({ "skipped": "memories and the other graph-wide stores are left out of a replace scoped to a folder or to listed documents" })
        } else {
            // With a choice, only the items named; with none, every match.
            let actor = crate::document_chronicle::current_actor();
            let memories_wanted = !has_choice || !chosen_memories.is_empty();
            let diary_wanted = !has_choice || !chosen_diary.is_empty();
            let song_wanted = !has_choice || !chosen_song.is_empty();
            let only_memories = has_choice.then(|| chosen_memories.clone());
            let only_diary = has_choice.then(|| chosen_diary.clone());
            let only_song = has_choice.then(|| chosen_song.clone());
            let (app, graph_id, spec, replacement) =
                (app.clone(), graph_id.clone(), spec.clone(), replacement.clone());
            let nothing = || json!({ "replaced": 0, "items": [], "warnings": [] });
            // Each store is tried on its own: one that fails is reported and
            // does not stop the others.
            let outcomes = crate::search_executor::run(move || {
                let failed = |what: &str, error: String| json!({ "replaced": 0, "items": [], "warnings": [], "failed": format!("{what} were not changed: {error}") });
                let memories = if memories_wanted {
                    crate::geist_memory_edit::replace_in_memories(&app, &graph_id, &spec, &replacement, only_memories.as_ref(), actor.clone(), redact)
                        .unwrap_or_else(|error| failed("memories", error))
                } else {
                    nothing()
                };
                let diary = if diary_wanted {
                    crate::geist_text_edit::replace_in_diary(&app, &graph_id, &spec, &replacement, only_diary.as_ref(), actor.clone())
                        .unwrap_or_else(|error| failed("Diary entries", error))
                } else {
                    nothing()
                };
                let song = if song_wanted {
                    crate::geist_text_edit::replace_in_song(&app, &graph_id, &spec, &replacement, only_song.as_ref())
                        .unwrap_or_else(|error| failed("the parts of the Song", error))
                } else {
                    nothing()
                };
                Ok((memories, diary, song))
            })
            .await;
            match outcomes {
                Ok((memories, diary, song)) => {
                    for (label, outcome) in [("memories", &memories), ("the Diary", &diary), ("the Song", &song)] {
                        if let Some(failed) = outcome["failed"].as_str() {
                            warnings.push(failed.to_string());
                        }
                        for warning in outcome["warnings"].as_array().into_iter().flatten() {
                            if let Some(warning) = warning.as_str() {
                                warnings.push(format!("{label}: {warning}"));
                            }
                        }
                    }
                    let mut items: Vec<Value> = Vec::new();
                    for outcome in [&memories, &diary, &song] {
                        items.extend(outcome["items"].as_array().cloned().unwrap_or_default());
                    }
                    json!({
                        "memoriesChanged": memories["memoriesChanged"].as_u64().unwrap_or(0),
                        "memoryMatchesReplaced": memories["replaced"],
                        "diaryEntriesChanged": diary["entriesChanged"].as_u64().unwrap_or(0),
                        "diaryMatchesReplaced": diary["replaced"],
                        "songPartsChanged": song["partsChanged"].as_u64().unwrap_or(0),
                        "songMatchesReplaced": song["replaced"],
                        "items": items,
                        "notReached": [DREAM_JOURNAL_NOTE],
                    })
                }
                Err(error) => {
                    warnings.push(format!("memories, the Diary and the Song were not changed: {error}"));
                    json!({ "memoriesChanged": 0, "memoryMatchesReplaced": 0, "diaryEntriesChanged": 0, "diaryMatchesReplaced": 0, "songPartsChanged": 0, "songMatchesReplaced": 0, "items": [] })
                }
            }
        };
    }
    // A wire keeps a copy of each end's words. The copies of the wires on the
    // documents just changed are brought up to date, so the replaced words
    // do not stay behind in them.
    let touched: Vec<String> = changed
        .iter()
        .chain(renamed.iter())
        .filter_map(|entry: &Value| entry["documentId"].as_str().map(str::to_string))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let mut wire_previews = Value::Null;
    if !touched.is_empty() {
        match refresh_wires(&app, &graph_id, Some(touched)).await {
            Ok(outcome) => wire_previews = json!({
                "wiresExamined": outcome["wiresExamined"],
                "wiresChanged": outcome["wiresChanged"],
            }),
            Err(error) => warnings.push(format!(
                "the stored previews of wires on the changed documents were not refreshed, so they may still hold the old words: {error}"
            )),
        }
    }
    if !renamed.is_empty() {
        // The changes are made; a failure here must not hide the report.
        if let Err(error) = crate::crdt_projection_flush::flush_graph_projection(app.clone(), &graph_id).await {
            warnings.push(format!("the sidebar may show old titles until the next save: {error}"));
        }
    }

    // A redaction goes on to the places a rename leaves, and ends with the
    // proof: a search of the graph's files for what was to be removed.
    let (mut redaction, mut proof) = (Value::Null, Value::Null);
    if redact {
        if mcp_arg_bool(arguments, &["restorePoint", "restore_point"], false) {
            warnings.push("restorePoint was asked for and not made: a redaction makes none, because a restore point keeps the words".to_string());
        }
        let any_case = FindSpec::new(&find, is_regex, false, whole_word)?;
        // The tag pass finds its documents in the RDF projection: save
        // everything first, so a chip written a moment ago is there (review 3).
        if let Err(error) = crate::crdt_projection_flush::flush_graph_projection(app.clone(), &graph_id).await {
            warnings.push(format!("not everything could be saved before tag names were looked for: {error}"));
        }
        let tag_find = crate::redaction_reach::TagFind { find: &find, regex: is_regex, whole_word };
        let mut reached = crate::redaction_reach::reach(&app, &graph_id, &spec, &any_case, &tag_find, &replacement).await;
        // The documents whose tag names changed join the ones whose text
        // did, so their older versions are cleared too.
        let tag_documents: Vec<Value> = reached
            .as_object_mut()
            .and_then(|reached| reached.remove("tagDocumentIds"))
            .and_then(|ids| ids.as_array().cloned())
            .unwrap_or_default();
        for warning in reached["warnings"].as_array().cloned().unwrap_or_default() {
            if let Some(warning) = warning.as_str() {
                warnings.push(warning.to_string());
            }
        }
        if let Some(reached) = reached.as_object_mut() {
            reached.remove("warnings");
        }
        // Then the past: kept versions that hold the word, and every
        // restore point. The live graph is saved first, so the newest
        // version of each changed document is the changed one.
        if let Err(error) = crate::crdt_projection_flush::flush_graph_projection(app.clone(), &graph_id).await {
            warnings.push(format!("not everything could be saved before the older versions were cleared: {error}"));
        }
        let mut changed_now: Vec<String> = changed
            .iter()
            .chain(renamed.iter())
            .filter_map(|entry: &Value| entry["documentId"].as_str().map(str::to_string))
            .chain(tag_documents.iter().filter_map(|id| id.as_str().map(str::to_string)))
            .collect();
        changed_now.sort();
        changed_now.dedup();
        let mut past = crate::redaction_reach::clear_the_past(&app, &graph_id, &any_case, changed_now).await;
        for warning in past["warnings"].as_array().cloned().unwrap_or_default() {
            if let Some(warning) = warning.as_str() {
                warnings.push(warning.to_string());
            }
        }
        if let Some(past) = past.as_object_mut() {
            past.remove("warnings");
        }
        reached["past"] = past;
        redaction = reached;
        if let Err(error) = crate::crdt_projection_flush::flush_graph_projection(app.clone(), &graph_id).await {
            warnings.push(format!("the proof reads what is saved, and not everything could be saved first: {error}"));
        }
        // Never by whole words: see the proof's own door above.
        let proof_spec = FindSpec::new(&find, is_regex, case_sensitive, false)?;
        let profile_dir = crate::profile_paths::profile_dir(&app)?;
        let searched = {
            let graph_id = graph_id.clone();
            crate::search_executor::run(move || Ok(crate::redaction_proof::search(&profile_dir, &graph_id, &proof_spec))).await
        };
        proof = match searched {
            Ok(found) => json!(found),
            Err(error) => {
                warnings.push(format!("the proof could not be run, so nothing is known of what is left: {error}"));
                Value::Null
            }
        };
        // A tag name holds the words joined ("john-smith"), which the find
        // as written does not match. The proof also looks for those forms,
        // ignoring case as tag names are lowercase (review 3).
        let tag_forms: Vec<FindSpec> = crate::crdt_engine::tag_chips::tag_name_specs(&find, is_regex, false)
            .unwrap_or_default()
            .into_iter()
            .skip(1)
            .collect();
        if !tag_forms.is_empty() && proof.is_object() {
            let profile_dir = crate::profile_paths::profile_dir(&app)?;
            let graph_id = graph_id.clone();
            let forms = match crate::search_executor::run(move || {
                Ok(tag_forms
                    .iter()
                    .map(|spec| json!(crate::redaction_proof::search(&profile_dir, &graph_id, spec)))
                    .collect::<Vec<Value>>())
            })
            .await
            {
                Ok(forms) => forms,
                Err(error) => {
                    // Not knowing is not clean (review 4).
                    warnings.push(format!("the proof could not look for the joined forms of the words in tag names: {error}"));
                    proof["clean"] = json!(false);
                    Vec::new()
                }
            };
            let found: Vec<Value> = forms
                .into_iter()
                .filter(|form| form["places"].as_object().is_some_and(|places| !places.is_empty()))
                .collect();
            if !found.is_empty() {
                proof["clean"] = json!(false);
                proof["tagNameForms"] = Value::Array(found);
            }
        }
    }

    let mut answer = json!({
        "success": true,
        "applied": true,
        "graphId": graph_id,
        "replaced": total_replaced,
        "commentsReplaced": total_comments_replaced,
        "documentsChanged": changed.len(),
        "changed": changed,
        "renamed": renamed,
        "skipped": skipped,
        "warnings": warnings,
        "wirePreviews": wire_previews,
        "geist": geist,
        "restorePoint": restore_point,
        "note": if redact { REDACT_NOTE } else if make_restore_point { RESTORE_NOTE } else { NO_RESTORE_NOTE },
    });
    if redact {
        answer["redaction"] = redaction;
        answer["proof"] = proof;
    }
    Ok(answer)
}

/// Bring the stored title and words of a graph's wires up to date: all of
/// them, or those with an end in one of `documentIds`. A wire keeps a copy
/// of each end's words from when it was made; this makes the copies match
/// the documents as they are now.
pub(super) async fn mcp_local_refresh_wires(
    app: AppHandle,
    arguments: &Value,
) -> Result<Value, String> {
    let graph_id = mcp_required_graph_id(arguments)?;
    existing_graph_dir(&app, &graph_id)?;
    let document_ids = string_list(arguments, &["documentIds", "document_ids"]);
    // The copies are taken from saved records, so save what is open first.
    crate::crdt_projection_flush::flush_graph_projection(app.clone(), &graph_id).await?;
    refresh_wires(&app, &graph_id, document_ids).await
}

async fn refresh_wires(
    app: &AppHandle,
    graph_id: &str,
    document_ids: Option<Vec<String>>,
) -> Result<Value, String> {
    let mut payload = Map::new();
    if let Some(document_ids) = document_ids {
        payload.insert("documentIds".into(), json!(document_ids));
    }
    let outcome = enqueue_crdt_operation(
        app.clone(),
        EnqueueCrdtOperationInput {
            kind: "workspace.refreshWires".to_string(),
            graph_id: graph_id.to_string(),
            document_id: None,
            payload: Value::Object(payload),
        },
    )
    .await?;
    Ok(json!({
        "success": true,
        "graphId": graph_id,
        "wiresExamined": outcome.get("wiresExamined").cloned().unwrap_or(Value::Null),
        "wiresChanged": outcome.get("wiresChanged").cloned().unwrap_or(Value::Null),
    }))
}
