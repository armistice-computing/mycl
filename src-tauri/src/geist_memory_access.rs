use crate::app_runtime::AppHandle;
use serde_json::Value;

const MEMORY_READ: &str = "memory.read";

pub(crate) fn prepare_tool_arguments(
    app: &AppHandle,
    name: &str,
    arguments: &Value,
    token_scopes: &[String],
) -> Result<Value, &'static str> {
    let mut arguments = arguments.clone();
    if token_scopes.iter().any(|scope| scope == MEMORY_READ)
        || !matches!(name, "search" | "search_blocks")
    {
        return Ok(arguments);
    }
    let graph_id =
        crate::mcp_utils::mcp_graph_id_or_default(app, &arguments).map_err(|_| MEMORY_READ)?;
    let graph_dir = crate::paths::existing_graph_dir(app, &graph_id).map_err(|_| MEMORY_READ)?;
    let queue_id =
        crate::geist_memory_queue::queue_document_id(&graph_dir).map_err(|_| MEMORY_READ)?;
    arguments["_excludeDocumentId"] = Value::from(queue_id);
    Ok(arguments)
}

pub(crate) fn protect_tool_response(
    app: &AppHandle,
    name: &str,
    arguments: &Value,
    token_scopes: &[String],
    value: &mut Value,
) -> Result<(), &'static str> {
    if token_scopes.iter().any(|scope| scope == MEMORY_READ) {
        return Ok(());
    }
    let direct = matches!(
        name,
        "read_document"
            | "document_digest"
            | "read_blocks"
            | "get_block"
            | "query_blocks"
            | "get_document_history"
            | "read_document_at_snapshot"
            | "get_wires"
            | "traverse_wires"
            | "find_replace"
    );
    let transforms = direct || matches!(name, "search" | "search_blocks" | "get_important_blocks");
    if !transforms {
        return Ok(());
    }
    let graph_id =
        crate::mcp_utils::mcp_graph_id_or_default(app, arguments).map_err(|_| MEMORY_READ)?;
    let graph_dir = crate::paths::existing_graph_dir(app, &graph_id).map_err(|_| MEMORY_READ)?;
    let queue_id =
        crate::geist_memory_queue::queue_document_id(&graph_dir).map_err(|_| MEMORY_READ)?;
    if direct
        && ["documentId", "document_id", "docFilter", "doc_filter"]
            .iter()
            .filter_map(|key| arguments.get(*key).and_then(Value::as_str))
            .any(|id| id == queue_id)
    {
        return Err(MEMORY_READ);
    }
    match name {
        "search" => remove_queue_hits_from_unified_search(value, &queue_id),
        "search_blocks" => remove_queue_hits(value, "results", &queue_id),
        "get_important_blocks" => remove_queue_hits(value, "blocks", &queue_id),
        "find_replace" => redact_find_replace_response(value, &queue_id),
        _ => redact_wire_snippets(value, &queue_id),
    }
    Ok(())
}

fn remove_queue_hits(value: &mut Value, field: &str, queue_id: &str) {
    let Some(rows) = value.get_mut(field).and_then(Value::as_array_mut) else {
        return;
    };
    rows.retain(|row| {
        ["documentId", "document_id"]
            .iter()
            .filter_map(|key| row.get(*key).and_then(Value::as_str))
            .all(|id| id != queue_id)
    });
    let remaining = rows.len();
    let previous = value
        .get("count")
        .and_then(Value::as_u64)
        .unwrap_or(remaining as u64);
    value["count"] = Value::from(remaining.min(previous as usize));
}

fn remove_queue_hits_from_unified_search(value: &mut Value, queue_id: &str) {
    let Some(rows) = value.get_mut("blocks").and_then(Value::as_array_mut) else {
        return;
    };
    rows.retain(|row| {
        ["documentId", "document_id"]
            .iter()
            .filter_map(|key| row.get(*key).and_then(Value::as_str))
            .all(|id| id != queue_id)
    });
}

fn redact_find_replace_response(value: &mut Value, queue_id: &str) {
    for field in ["documents", "titles", "comments", "unreached"] {
        let Some(rows) = value.get_mut(field).and_then(Value::as_array_mut) else {
            continue;
        };
        rows.retain(|row| {
            ["documentId", "document_id"]
                .iter()
                .filter_map(|key| row.get(*key).and_then(Value::as_str))
                .all(|id| id != queue_id)
        });
    }
    let documents = value["documents"].as_array().cloned().unwrap_or_default();
    let total: usize = documents
        .iter()
        .filter_map(|document| document["matchCount"].as_u64())
        .sum::<u64>() as usize;
    let listed: usize = documents
        .iter()
        .filter_map(|document| document["blocks"].as_array())
        .flatten()
        .filter_map(|block| block["matches"].as_array().map(Vec::len))
        .sum();
    value["totalMatches"] = Value::from(total);
    value["documentsWithMatches"] = Value::from(documents.len());
    value["listedMatches"] = Value::from(listed);
    value["truncated"] = Value::from(listed < total);
    if let Some(comments) = value.get("comments").and_then(Value::as_array) {
        let count: usize = comments
            .iter()
            .filter_map(|comment| comment["fields"].as_array())
            .flatten()
            .filter_map(|field| field["matches"].as_array().map(Vec::len))
            .sum();
        value["commentMatches"] = Value::from(count);
    }
    if let Some(geist) = value.get_mut("geist").and_then(Value::as_object_mut) {
        geist.insert("memories".into(), Value::Array(Vec::new()));
        geist.insert("memoryMatches".into(), Value::from(0));
    }
}

fn redact_wire_snippets(value: &mut Value, queue_id: &str) {
    match value {
        Value::Object(object) => {
            let source_is_queue = ["sourceDocumentId", "source_document_id"]
                .iter()
                .filter_map(|key| object.get(*key).and_then(Value::as_str))
                .any(|id| id == queue_id);
            let other_is_queue = ["otherDocumentId", "other_document_id"]
                .iter()
                .filter_map(|key| object.get(*key).and_then(Value::as_str))
                .any(|id| id == queue_id);
            let target_is_queue = ["targetDocumentId", "target_document_id"]
                .iter()
                .filter_map(|key| object.get(*key).and_then(Value::as_str))
                .any(|id| id == queue_id);
            if source_is_queue {
                object.remove("sourceText");
                object.remove("sourceSnippet");
            }
            if other_is_queue {
                object.remove("otherSnippet");
                object.remove("otherText");
            }
            if target_is_queue {
                object.remove("targetSnippet");
                object.remove("targetText");
            }
            for child in object.values_mut() {
                redact_wire_snippets(child, queue_id);
            }
        }
        Value::Array(rows) => {
            for row in rows {
                redact_wire_snippets(row, queue_id);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn snippets_are_redacted_without_erasing_wire_navigation() {
        let mut value = json!({"wires":[{
            "predicate":"recalls",
            "sourceDocumentId":"geist-memory-queue",
            "sourceText":"private memory",
            "targetDocumentId":"ordinary",
            "otherDocumentId":"geist-memory-queue",
            "otherSnippet":"private memory"
        }, {
            "predicate":"recalls",
            "sourceDocumentId":"ordinary",
            "targetDocumentId":"geist-memory-queue",
            "targetSnippet":"private memory"
        }]});
        redact_wire_snippets(&mut value, "geist-memory-queue");
        assert!(value["wires"][0].get("sourceText").is_none());
        assert!(value["wires"][0].get("otherSnippet").is_none());
        assert_eq!(value["wires"][0]["targetDocumentId"], "ordinary");
        assert!(value["wires"][1].get("targetSnippet").is_none());
        assert_eq!(value["wires"][1]["targetDocumentId"], "geist-memory-queue");
    }

    #[test]
    fn find_replace_previews_drop_queue_text_and_native_memories() {
        let mut value = json!({
            "documents": [
                {"documentId":"ordinary","matchCount":1,"blocks":[{"matches":[{"text":"kept"}]}]},
                {"documentId":"geist-memory-queue-native","matchCount":2,"blocks":[{"matches":[{"text":"removed"},{"text":"removed"}]}]}
            ],
            "titles": [{"documentId":"geist-memory-queue-native"}],
            "unreached": [{"documentId":"geist-memory-queue-native"}],
            "geist": {"memories":[{"content":"removed"}], "memoryMatches":1}
        });
        redact_find_replace_response(&mut value, "geist-memory-queue-native");
        assert_eq!(value["documents"].as_array().unwrap().len(), 1);
        assert_eq!(value["totalMatches"], 1);
        assert_eq!(value["documentsWithMatches"], 1);
        assert_eq!(value["listedMatches"], 1);
        assert_eq!(value["truncated"], false);
        assert!(value["titles"].as_array().unwrap().is_empty());
        assert!(value["unreached"].as_array().unwrap().is_empty());
        assert!(value["geist"]["memories"].as_array().unwrap().is_empty());
        assert_eq!(value["geist"]["memoryMatches"], 0);
    }

    #[test]
    fn native_memory_hits_are_removed_from_unified_search_results() {
        let mut value = json!({"blocks":[
            {"documentId":"ordinary","content":"kept"},
            {"documentId":"geist-memory-queue-native","content":"removed"}
        ], "moreBlocks":4});
        remove_queue_hits_from_unified_search(&mut value, "geist-memory-queue-native");
        assert_eq!(value["blocks"].as_array().unwrap().len(), 1);
        assert_eq!(value["blocks"][0]["documentId"], "ordinary");
        assert_eq!(value["moreBlocks"], 4);
    }

    #[test]
    fn native_memory_hits_are_removed_from_mixed_search_results() {
        let mut value = json!({"results":[
            {"documentId":"ordinary","content":"kept"},
            {"documentId":"geist-memory-queue-native","content":"removed"}
        ], "count":2});
        remove_queue_hits(&mut value, "results", "geist-memory-queue-native");
        assert_eq!(value["results"].as_array().unwrap().len(), 1);
        assert_eq!(value["results"][0]["documentId"], "ordinary");
        assert_eq!(value["count"], 1);
    }
}
