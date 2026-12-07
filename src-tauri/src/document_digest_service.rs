//! `document_digest`: the look before the read (Eschaton, 2026-12-04). One
//! call says how big a document is, how fresh, how it opens and ends, its
//! outline, its wires, the blocks people valued, its comments and the
//! memories anchored to it, so an agent with a small context window can look
//! at ten documents for the cost of reading one. Each field is sent once, and
//! a part with nothing in it is left out.
use crate::app_runtime::AppHandle;
use crate::{
    active_documents::try_live_projection,
    document_projection_service::document_blocks_for_read,
    document_service::{read_document, read_workspace_record, BlockSnapshot},
    json_utils::json_string,
    mcp_utils::{mcp_arg_usize, mcp_required_document_id, mcp_required_graph_id},
    paths::existing_graph_dir,
    salience_service::local_block_value_scores,
    workspace_entity_projection::{folder_path, workspace_documents, workspace_entity_id, workspace_folders},
};
use serde_json::{json, Value};

/// How the text opens and ends when some block is valued, and when none is
/// (the valued blocks then are not there to show what matters, so more of
/// the text is shown instead).
const OPENING_ENDING: (usize, usize) = (175, 25);
const OPENING_ENDING_NOTHING_VALUED: (usize, usize) = (250, 50);
/// One or two wires are shown whole; from this many on, only counts.
const WIRES_SHOWN_WHOLE_BELOW: usize = 3;
/// A valued block's words, cut as wire snippets are.
const VALUED_WORDS: usize = 240;

/// `developer`: the caller may see the record's storage details (the owner
/// and developer keys, as for gated parameters).
pub(super) async fn mcp_local_document_digest(
    app: AppHandle,
    arguments: &Value,
    developer: bool,
) -> Result<Value, String> {
    let graph_id = mcp_required_graph_id(arguments)?;
    let document_id = mcp_required_document_id(arguments)?;
    let top_valued = mcp_arg_usize(arguments, &["topValued", "top_valued"], 3).min(20);
    let graph_dir = existing_graph_dir(&app, &graph_id)?;
    let workspace = read_workspace_record(&graph_dir, &graph_id)?;
    let document = read_document(app.clone(), graph_id.clone(), document_id.clone())?;
    let blocks = match try_live_projection(&app, &graph_id, &document_id).await {
        Some(live) => live.blocks,
        None => document_blocks_for_read(&document),
    };
    let snapshot = workspace.snapshot.as_ref();
    let documents = workspace_documents(snapshot);
    let workspace_document = documents
        .iter()
        .find(|candidate| workspace_entity_id(candidate).as_deref() == Some(document_id.as_str()));
    let parent_id = workspace_document
        .and_then(|entity| json_string(entity.get("parentId").or_else(|| entity.get("parent_id"))));
    let access = crate::document_access::resolve(&graph_dir, &document_id, Some(&document),
        workspace_document.map(crate::document_access::workspace_flag).unwrap_or(false))?;

    let text = blocks.iter().map(|block| block.content.as_str()).collect::<Vec<_>>().join("\n");
    let words = |content: &str| content.split_whitespace().count();
    // The text a plain read_document pages through: its default format, xml.
    let read_chars = if document.tiptap_xml.trim().is_empty() { &document.body } else { &document.tiptap_xml }.chars().count();

    let mut result = json!({
        "documentId": document_id,
        "title": document.title,
        "readOnly": access.read_only,
        "derived": access.derived,
        "readOnlyOwner": access.read_only_owner,
        "size": {
            "words": words(&text),
            "characters": text.chars().count(),
            "blocks": blocks.len(),
            // How many pages read_document takes at its default page size.
            "readPages": read_chars.div_ceil(crate::document_mcp_service::DEFAULT_READ_CHARS).max(1),
        },
        "updatedAt": document.updated_at,
        "createdAt": document.created_at,
        "revision": document.revision,
    });
    if let Some(folder) = folder_path(&workspace_folders(snapshot), parent_id).filter(|path| !path.is_empty()) {
        result["folderPath"] = json!(folder);
    }
    if let Some(actor) = &document.chronicle.updated_by {
        result["updatedBy"] = json!(actor.label());
    }

    // The blocks people valued: only those that carry a value.
    let valued = if top_valued == 0 {
        Vec::new()
    } else {
        valued_blocks(&app, &graph_id, &document_id, &blocks, top_valued)?
    };
    let (open, end) = if valued.is_empty() { OPENING_ENDING_NOTHING_VALUED } else { OPENING_ENDING };
    let (opening, ending) = opening_and_ending(&text, open, end);
    if !opening.is_empty() {
        result["opening"] = json!(opening);
    }
    if let Some(ending) = ending {
        result["ending"] = json!(ending);
    }

    let headings = outline(&blocks);
    if !headings.is_empty() {
        result["headings"] = json!(headings);
    }

    let empty = json!({});
    let block_order: Vec<&str> = blocks.iter().map(|block| block.id.as_str()).collect();
    // Counted first without the other ends' words; those are read only when
    // the wires are few enough to be shown whole.
    let list = |words: &dyn Fn(&str) -> std::collections::HashMap<String, String>| {
        crate::mcp_wire_read_service::document_wires_for_read(snapshot.unwrap_or(&empty), &graph_id, &document_id, &block_order, words)
    };
    let mut wires = list(&|_| Default::default());
    if wires["wireCount"]["total"].as_u64().unwrap_or(0) < WIRES_SHOWN_WHOLE_BELOW as u64 {
        wires = list(&|other| crate::mcp_wire_read_service::document_block_texts(&graph_dir, other));
    }
    if let Some(part) = wire_part(wires["wires"].as_array().map(Vec::as_slice).unwrap_or_default()) {
        result["wires"] = part;
    }

    if !valued.is_empty() {
        result["valued"] = json!(valued);
    }

    // A comments problem is reported, never in place of the digest.
    match crate::document_comments_read::document_comments_for_read(&document) {
        Ok(Some(comments)) => {
            let comments = comments.as_array().cloned().unwrap_or_default();
            let open = comments
                .iter()
                .filter(|comment| comment.get("unreadable").is_none() && comment["resolved"].as_bool() != Some(true))
                .count();
            result["comments"] = json!({ "count": comments.len(), "open": open });
        }
        Ok(None) => {}
        Err(error) => result["commentsError"] = json!(error),
    }

    // Memories anchored to the document. On by default: the dispatcher
    // always sends true or false (false for a key that may not recall), so
    // here only an explicit true shows them.
    if arguments.get("includeMemories").and_then(Value::as_bool) == Some(true) {
        if let Some(part) = memory_part(crate::geist_memory_anchors::reverse_context(&graph_dir, &graph_id, &document_id)) {
            result["memories"] = part;
        }
    }

    if developer {
        result["developer"] = json!({
            "localPath": document.local_path,
            "rdfSubject": document.rdf_subject,
            "schemaVersion": document.schema_version,
        });
    }
    Ok(result)
}

/// The first `open` characters and the last `end`, each trimmed. A text
/// short enough to show whole comes back whole, with no ending.
fn opening_and_ending(text: &str, open: usize, end: usize) -> (String, Option<String>) {
    let text = text.trim();
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= open + end {
        return (text.to_string(), None);
    }
    let opening: String = chars[..open].iter().collect();
    let ending: String = chars[chars.len() - end..].iter().collect();
    (opening.trim_end().to_string(), Some(ending.trim_start().to_string()))
}

/// Each heading with the words of its section: the blocks after it up to the
/// next heading of the same or a higher level (so a section's count holds
/// its subsections).
fn outline(blocks: &[BlockSnapshot]) -> Vec<Value> {
    blocks
        .iter()
        .enumerate()
        .filter(|(_, block)| block.block_type == "heading")
        .map(|(index, heading)| {
            let level = heading.level.unwrap_or(1);
            let words: usize = blocks[index + 1..]
                .iter()
                .take_while(|block| block.block_type != "heading" || block.level.unwrap_or(1) > level)
                .map(|block| block.content.split_whitespace().count())
                .sum();
            json!({ "blockId": heading.id, "level": level, "text": heading.content, "words": words })
        })
        .collect()
}

/// One or two wires whole, as read_document lists them; three or more as
/// counts by direction and kind. None when there are no wires.
fn wire_part(wires: &[Value]) -> Option<Value> {
    if wires.is_empty() {
        return None;
    }
    if wires.len() < WIRES_SHOWN_WHOLE_BELOW {
        return Some(json!({ "total": wires.len(), "list": wires }));
    }
    let mut kinds = serde_json::Map::new();
    let (mut outgoing, mut incoming) = (0usize, 0usize);
    for wire in wires {
        let kind = wire["predicate"].as_str().unwrap_or("relatedTo").to_string();
        let way = if wire["direction"] == "outgoing" { outgoing += 1; "outgoing" } else { incoming += 1; "incoming" };
        let entry = kinds.entry(kind).or_insert_with(|| json!({}));
        entry[way] = json!(entry[way].as_u64().unwrap_or(0) + 1);
    }
    Some(json!({ "total": wires.len(), "outgoing": outgoing, "incoming": incoming, "byKind": kinds }))
}

/// The most valued blocks still in the document that carry a value, best
/// first, with their words.
fn valued_blocks(
    app: &AppHandle,
    graph_id: &str,
    document_id: &str,
    blocks: &[BlockSnapshot],
    limit: usize,
) -> Result<Vec<Value>, String> {
    // Ask for more than wanted: blocks with no value or no longer in the
    // document are passed over.
    let scores = local_block_value_scores(app, graph_id, Some(document_id), None, None, 50, None, None)?;
    // The person's own rating with the agents', as get_important_blocks
    // shows it: a block only she rated is valued, and one she let go (her
    // importance 0) is not.
    let number = |score: &Value, combined: &str, agents: &str| {
        score.get(combined).and_then(Value::as_f64).or_else(|| score.get(agents).and_then(Value::as_f64)).unwrap_or(0.0)
    };
    let importance = |score: &Value| number(score, "combined_importance", "cumulative_importance");
    let valence = |score: &Value| number(score, "combined_valence", "cumulative_valence");
    let round = |value: f64| (value * 100.0).round() / 100.0;
    Ok(scores
        .iter()
        .filter(|score| importance(score) != 0.0 || valence(score) != 0.0)
        .filter_map(|score| {
            let block_id = score.get("block_id").and_then(Value::as_str)?;
            let block = blocks.iter().find(|block| block.id == block_id)?;
            Some(json!({
                "blockId": block_id,
                "importance": round(importance(score)),
                "valence": round(valence(score)),
                "text": block.content.chars().take(VALUED_WORDS).collect::<String>(),
            }))
        })
        .take(limit)
        .collect())
}

/// The memories anchored to the document, each field once. None when there
/// are none.
fn memory_part(context: Value) -> Option<Value> {
    if context["available"] == false {
        return Some(json!({ "warning": context["warning"] }));
    }
    let total = context["total"].as_u64().unwrap_or(0);
    if total == 0 {
        return None;
    }
    let list: Vec<Value> = context["memories"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|memory| {
            let mut row = json!({
                "number": memory["number"],
                "preview": memory["preview"],
                "createdAt": memory["createdAt"],
            });
            if let Some(name) = memory["rememberer"]["name"].as_str() {
                row["rememberer"] = json!(name);
            }
            let blocks: Vec<&str> = memory["anchors"].as_array().into_iter().flatten().filter_map(|anchor| anchor["blockId"].as_str()).collect();
            if !blocks.is_empty() {
                row["blockIds"] = json!(blocks);
            }
            row
        })
        .collect();
    let mut part = json!({ "total": total, "list": list });
    if total as usize > list.len() {
        part["more"] = json!("recall with this documentId lists them all");
    }
    Some(part)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_text_opens_and_ends_and_a_short_text_comes_whole() {
        let long = format!("{}{}{}", "a".repeat(175), "b".repeat(100), "c".repeat(25));
        let (opening, ending) = opening_and_ending(&long, 175, 25);
        assert_eq!(opening, "a".repeat(175));
        assert_eq!(ending.as_deref(), Some("c".repeat(25).as_str()));
        let (opening, ending) = opening_and_ending("  short text  ", 175, 25);
        assert_eq!(opening, "short text");
        assert_eq!(ending, None);
        // Characters, not bytes.
        let wide = "é".repeat(400);
        let (opening, ending) = opening_and_ending(&wide, 250, 50);
        assert_eq!(opening.chars().count(), 250);
        assert_eq!(ending.unwrap().chars().count(), 50);
    }

    #[test]
    fn a_heading_counts_the_words_of_its_section_with_subsections() {
        let block = |id: &str, kind: &str, level: Option<i64>, content: &str| BlockSnapshot {
            id: id.into(),
            block_type: kind.into(),
            content: content.into(),
            parent_id: None,
            order: 0.0,
            level,
            checked: None,
            language: None,
            marks: Vec::new(),
        };
        let blocks = vec![
            block("h1", "heading", Some(1), "One"),
            block("p1", "paragraph", None, "two words"),
            block("h2", "heading", Some(2), "Sub"),
            block("p2", "paragraph", None, "three more words"),
            block("h3", "heading", Some(1), "Next"),
            block("p3", "paragraph", None, "last"),
        ];
        let headings = outline(&blocks);
        let words: Vec<u64> = headings.iter().map(|heading| heading["words"].as_u64().unwrap()).collect();
        // "two words", the subheading "Sub", "three more words".
        assert_eq!(words, vec![6, 3, 1]);
        assert_eq!(headings[1]["blockId"], "h2");
        assert_eq!(headings[1]["level"], 2);
    }

    #[test]
    fn one_or_two_wires_come_whole_and_three_as_counts() {
        let wire = |direction: &str, predicate: &str| json!({ "id": "w", "direction": direction, "predicate": predicate, "otherTitle": "T" });
        assert!(wire_part(&[]).is_none());
        let two = wire_part(&[wire("outgoing", "supports"), wire("incoming", "grounds")]).unwrap();
        assert_eq!(two["list"].as_array().unwrap().len(), 2);
        assert_eq!(two["list"][0]["otherTitle"], "T");
        let three = wire_part(&[wire("outgoing", "supports"), wire("incoming", "supports"), wire("incoming", "grounds")]).unwrap();
        assert!(three.get("list").is_none());
        assert_eq!(three["total"], 3);
        assert_eq!(three["outgoing"], 1);
        assert_eq!(three["incoming"], 2);
        assert_eq!(three["byKind"]["supports"], json!({ "outgoing": 1, "incoming": 1 }));
        assert_eq!(three["byKind"]["grounds"], json!({ "incoming": 1 }));
    }

    #[test]
    fn memories_are_left_out_when_there_are_none_and_each_field_comes_once() {
        assert!(memory_part(json!({ "available": true, "memories": [], "total": 0 })).is_none());
        let part = memory_part(json!({
            "available": true, "total": 6, "truncated": true,
            "memories": [{ "number": 7, "preview": "p", "createdAt": "c",
                "rememberer": { "kind": "agent", "name": "gamma" },
                "anchors": [{ "documentId": "d", "blockId": "b1" }, { "documentId": "d" }] }],
        }))
        .unwrap();
        assert_eq!(part["total"], 6);
        assert_eq!(part["list"][0], json!({ "number": 7, "preview": "p", "createdAt": "c", "rememberer": "gamma", "blockIds": ["b1"] }));
        assert!(part["more"].is_string());
    }
}
