//! Each field once, for agents (main-toolkit-rework-proposal-2026-12-03,
//! steps 1b and 1c). Presentation only, like the rest of the agent view: the
//! machine view, which the window and scripts read, is unchanged.
//!
//! 1b: a field sent under two spellings is sent once, in camelCase: a
//! snake_case key whose camelCase twin holds the same value is dropped, and,
//! in the envelope only (ENVELOPE_KEYS), a snake_case key with no twin is
//! renamed. Two spellings that disagree are both kept (divergence is
//! evidence). One value under two names goes where the catalog found it (id
//! beside folderId, a block's text beside its content); a wire's predicate
//! is the short name a call accepts, and its label is dropped.
//!
//! 1c: fields that say nothing to an agent are left out (cloud-era job and
//! graph fields, empty block attributes, a write record nobody forced).
//!
//! Never applied to a tool whose result is raw data (SPARQL bindings, RDF,
//! stored objects), and never inside the keys that hold a person's content.
use serde_json::{Map, Value};

/// Keys whose value is a person's content, stored data, or a map whose keys
/// are identifiers (wire kinds, weight names): never entered.
const CONTENT_KEYS: &[&str] = &[
    "tiptapJson", "tiptap_json", "tree", "attrs", "marks", "payload", "properties",
    "metadata", "frontmatter", "bindings", "details", "content", "weights", "byKind",
    "result_inline", "resultInline", "result", "value",
];

/// The envelope: the parts of a result whose keys are field names. Only
/// here is a snake_case key with no twin renamed; elsewhere a key may be an
/// identifier an agent sends back, so only an equal twin is dropped.
const ENVELOPE_KEYS: &[&str] = &[
    "block", "blocks", "wires", "hops", "paths", "snapshots", "documents", "deleted", "graph",
    "stats", "detail", "progress", "headings", "results", "memories", "artifact", "list",
];

/// Cloud-era fields of the job tools: no local reader.
const JOB_FIELDS_GONE: &[&str] = &[
    "ownerPrincipal", "initiatorPrincipal", "submittedRole", "policyRevision", "graphGeneration",
    "userId", "links",
];
/// Cloud-era fields of the graph tools: no local reader.
const GRAPH_FIELDS_GONE: &[&str] = &[
    "s3ObjectsCopied", "graphUri", "tripleCount", "lastQueryAt", "lastUpdateAt", "ownerUserId",
    "role",
];

pub(super) fn tidy(tool: &str, value: &mut Value) {
    if crate::mcp_agent_timestamps::is_raw_result(tool) || matches!(tool, "read_artifact" | "sparql_update") {
        return;
    }
    one_spelling(value, true);
    match tool {
        "get_block" => {
            if let Some(block) = value.get_mut("block") {
                block_fields(block);
            }
        }
        "read_blocks" | "query_blocks" => {
            each(value, "blocks", block_fields);
            if let Some(groups) = value.get_mut("results").and_then(Value::as_array_mut) {
                for group in groups {
                    each(group, "blocks", block_fields);
                }
            }
        }
        "create_wires" => each(value, "wires", wire_fields),
        "get_wires" => each(value, "wires", wire_fields),
        "traverse_wires" => {
            if let Some(paths) = value.get_mut("paths").and_then(Value::as_array_mut) {
                for path in paths {
                    each(path, "hops", wire_fields);
                }
            }
        }
        "read_document" => {
            let edited = was_edited(value);
            unedited(value);
            if let Some(chronicle) = value.get_mut("chronicle") {
                chronicle_fields(chronicle, edited);
            }
            remove(value, &["rdfTripleCount", "schemaVersion"]);
        }
        "list_documents" => each(value, "documents", |document| {
            unedited(document);
            remove(document, &["rdfTripleCount", "schemaVersion"]);
        }),
        "get_workspace" => {
            for key in ["artifacts", "wires"] {
                if value.get(key).and_then(Value::as_array).is_some_and(Vec::is_empty) {
                    remove(value, &[key]);
                }
            }
        }
        "create_folder" | "move_folder" => same_value(value, "id", "folderId"),
        "list_wire_predicates" => each(value, "predicates", |predicate| same_value(predicate, "label", "name")),
        "get_job_status" => {
            remove_everywhere(value, JOB_FIELDS_GONE);
            // job_read: the result is at the top; the same value inside
            // detail would be read twice.
            if value.get("result").is_some() {
                if let Some(detail) = value.get_mut("detail").and_then(Value::as_object_mut) {
                    detail.remove("result_inline");
                    detail.remove("resultInline");
                }
            }
        }
        "upload_artifact" | "ingest_artifact" => remove_everywhere(value, JOB_FIELDS_GONE),
        "create_graph" | "duplicate_graph" | "manage_graph" | "list_graphs" => remove_everywhere(value, GRAPH_FIELDS_GONE),
        _ => {}
    }
}

/// `a_b_c` -> `aBC`. A key with no underscore inside it is its own.
fn camel(key: &str) -> Option<String> {
    let trimmed = key.trim_start_matches('_');
    if !trimmed.contains('_') || trimmed.len() != key.len() {
        return None;
    }
    let mut out = String::with_capacity(key.len());
    for (index, part) in trimmed.split('_').filter(|part| !part.is_empty()).enumerate() {
        let mut chars = part.chars();
        match (index, chars.next()) {
            (0, Some(first)) => {
                out.push(first);
                out.extend(chars);
            }
            (_, Some(first)) => {
                out.extend(first.to_uppercase());
                out.extend(chars);
            }
            _ => {}
        }
    }
    Some(out)
}

/// `rename`: this object is part of the envelope (see ENVELOPE_KEYS).
fn one_spelling(value: &mut Value, rename: bool) {
    match value {
        Value::Array(items) => items.iter_mut().for_each(|item| one_spelling(item, rename)),
        Value::Object(object) => {
            for (key, child) in object.iter_mut() {
                if !CONTENT_KEYS.contains(&key.as_str()) {
                    one_spelling(child, ENVELOPE_KEYS.contains(&key.as_str()));
                }
            }
            // Rebuilt in place so the order of fields is kept.
            let old = std::mem::take(object);
            let names: Vec<String> = old.keys().cloned().collect();
            let mut rebuilt = Map::new();
            for (key, child) in old.iter() {
                match camel(key) {
                    Some(twin) if names.contains(&twin) => {
                        if old.get(&twin) != Some(child) {
                            rebuilt.insert(key.clone(), child.clone()); // they disagree: both stay
                        }
                    }
                    Some(twin) if rename => {
                        rebuilt.insert(twin, child.clone());
                    }
                    Some(_) => {
                        rebuilt.insert(key.clone(), child.clone());
                    }
                    None => {
                        rebuilt.insert(key.clone(), child.clone());
                    }
                }
            }
            *object = rebuilt;
        }
        _ => {}
    }
}

fn each(value: &mut Value, key: &str, mut apply: impl FnMut(&mut Value)) {
    if let Some(items) = value.get_mut(key).and_then(Value::as_array_mut) {
        items.iter_mut().for_each(&mut apply);
    }
}

fn remove(value: &mut Value, keys: &[&str]) {
    if let Some(object) = value.as_object_mut() {
        for key in keys {
            object.remove(*key);
        }
    }
}

fn remove_everywhere(value: &mut Value, keys: &[&str]) {
    match value {
        Value::Array(items) => items.iter_mut().for_each(|item| remove_everywhere(item, keys)),
        Value::Object(object) => {
            for key in keys {
                object.remove(*key);
            }
            for (key, child) in object.iter_mut() {
                if !CONTENT_KEYS.contains(&key.as_str()) {
                    remove_everywhere(child, keys);
                }
            }
        }
        _ => {}
    }
}

/// Drops `redundant` when it holds the same value as `kept`.
fn same_value(value: &mut Value, redundant: &str, kept: &str) {
    if let Some(object) = value.as_object_mut() {
        if object.get(kept).is_some() && object.get(redundant) == object.get(kept) {
            object.remove(redundant);
        }
    }
}

fn remove_null(value: &mut Value, keys: &[&str]) {
    if let Some(object) = value.as_object_mut() {
        for key in keys {
            if object.get(*key).is_some_and(Value::is_null) {
                object.remove(*key);
            }
        }
    }
}

/// A block's attributes only where it has them (a heading its level, a todo
/// its checked), and its words once.
fn block_fields(block: &mut Value) {
    remove_null(block, &["checked", "language", "level", "parentId"]);
    if block.get("marks").and_then(Value::as_array).is_some_and(Vec::is_empty) {
        remove(block, &["marks"]);
    }
    same_value(block, "textContent", "content");
    same_value(block, "blockType", "type");
}

/// A wire as read_document lists it: the predicate by the short name the
/// wire tools accept (never the label: "flows into" is not a kind a call
/// can name), and only the fields that are set.
fn wire_fields(wire: &mut Value) {
    if let Some(object) = wire.as_object_mut() {
        if let Some(predicate) = object.get("predicate").and_then(Value::as_str) {
            let short = crate::wire_predicates::predicate_short_name(predicate);
            object.insert("predicate".to_string(), Value::String(short));
        }
        object.remove("predicateLabel");
        object.retain(|_, field| !field.is_null());
    }
}

/// The write record: forced-write fields only when a write was forced, and
/// a clock's empty readings left out.
fn chronicle_fields(chronicle: &mut Value, edited: bool) {
    let forced = chronicle.get("forcedWrites").and_then(Value::as_u64).unwrap_or(0) > 0;
    if !forced {
        remove(chronicle, &["lastForcedAt", "lastForcedBy", "forcedWrites"]);
    }
    // createdAtSource stays: it says a creation time came from an archive or
    // an import, not from when the words were written.
    if !edited {
        remove(chronicle, &["updatedBy", "updatedClock"]);
    }
    for clock in ["createdClock", "updatedClock"] {
        if let Some(reading) = chronicle.get_mut(clock) {
            remove_null(reading, &["watch", "watchHex", "measure"]);
        }
    }
    remove_null(chronicle, &["createdClock", "updatedClock", "createdBy", "updatedBy"]);
    if chronicle.get("recentAuthors").and_then(Value::as_array).is_some_and(Vec::is_empty) {
        remove(chronicle, &["recentAuthors"]);
    }
}

/// Changed after it was made: its update time is not its creation time. (Not
/// the revision: an import starts at revision 0 with its own update time.)
fn was_edited(value: &Value) -> bool {
    match (value.get("createdAt"), value.get("updatedAt")) {
        (Some(created), Some(updated)) => created != updated,
        _ => true,
    }
}

/// A document nobody changed after making it: its "updated" fields repeat
/// the "created" ones, so they are left out.
fn unedited(value: &mut Value) {
    if !was_edited(value) {
        remove(value, &["updatedAt", "updatedBy", "updatedClock"]);
    } else {
        remove_null(value, &["updatedBy"]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn job_read_shows_its_result_once() {
        let mut done = json!({"status": "succeeded", "result": {"ok": true}, "detail": {"result_inline": {"ok": true}, "graph_id": "g"}, "userId": "u"});
        tidy("get_job_status", &mut done);
        assert_eq!(done["result"], json!({"ok": true}));
        assert!(done["detail"].get("result_inline").is_none(), "{done}");
        assert!(done.get("userId").is_none());
    }

    #[test]
    fn camel_case_names() {
        assert_eq!(camel("graph_id").as_deref(), Some("graphId"));
        assert_eq!(camel("result_inline").as_deref(), Some("resultInline"));
        assert_eq!(camel("graphId"), None);
        assert_eq!(camel("_private_key"), None, "a leading underscore is not ours to rename");
    }

    #[test]
    fn each_field_once_in_order_and_disagreement_kept() {
        let mut value = json!({"graph_id": "g", "graphId": "g", "created_count": 1, "a_b": 1, "aB": 2, "kept": true});
        one_spelling(&mut value, true);
        assert_eq!(serde_json::to_string(&value).unwrap(), r#"{"graphId":"g","createdCount":1,"a_b":1,"aB":2,"kept":true}"#);
    }

    #[test]
    fn content_and_identifier_maps_are_never_renamed() {
        let mut value = json!({
            "tiptapJson": {"attrs": {"block_id": "x", "blockId": "x"}},
            "metadata": {"source_file": "a"},
            "weights": {"importance_weight": 1.0, "half_life_days": 30},
            "wires": {"byKind": {"cites_for": {"outgoing": 1}, "citesFor": {"outgoing": 1}}},
            "detail": {"graph_id": "g", "graphId": "g", "result_inline": {"user_field": 1, "links": [1]}},
        });
        tidy("get_values", &mut value);
        assert_eq!(value["tiptapJson"]["attrs"]["block_id"], "x", "a person's content is not entered");
        assert_eq!(value["metadata"]["source_file"], "a");
        assert_eq!(value["weights"]["importance_weight"], 1.0, "weight names are what revaluate accepts");
        assert_eq!(value["wires"]["byKind"]["cites_for"]["outgoing"], 1, "wire kinds are identifiers");
        // The envelope's own field is renamed; what the job returned is not entered.
        assert_eq!(value["detail"], json!({"graphId": "g", "resultInline": {"user_field": 1, "links": [1]}}));
        // Outside the envelope a lone snake_case key keeps its name.
        let mut outside = json!({"config": {"half_life_days": 30}});
        tidy("get_values", &mut outside);
        assert_eq!(outside["config"]["half_life_days"], 30);
    }

    #[test]
    fn a_wire_kind_is_the_name_a_call_accepts() {
        for tool in ["create_wires", "get_wires"] {
            let mut wires = json!({"wires": [
                {"predicate": "http://mnemosyne.ai/vocab#flowsInto", "predicate_label": "flows into"},
                {"predicate": "relatedTo", "predicateLabel": "is related to", "predicateUri": "http://mnemosyne.ai/vocab#relatedTo"},
            ]});
            tidy(tool, &mut wires);
            assert_eq!(wires["wires"][0], json!({"predicate": "flowsInto"}), "{tool}");
            assert_eq!(wires["wires"][1]["predicate"], "relatedTo", "{tool}");
            assert!(wires["wires"][1].get("predicateLabel").is_none(), "{tool}");
        }
        let mut hops = json!({"paths": [{"hops": [{"predicate": "intensifiesWith", "predicateLabel": "intensifies with"}]}]});
        tidy("traverse_wires", &mut hops);
        assert_eq!(hops["paths"][0]["hops"][0], json!({"predicate": "intensifiesWith"}));
    }

    #[test]
    fn the_catalogued_doubles_go() {
        // get_block, as the catalog recorded it.
        let mut block = json!({"graph_id": "g", "document_id": "d", "block": {"block_id": "b", "blockId": "b", "index": 1, "type": "paragraph", "block_type": "paragraph", "blockType": "paragraph", "content": "Grace.", "text_content": "Grace.", "textContent": "Grace.", "parent_id": null, "parentId": null, "order": 1.0, "level": null, "checked": null, "language": null, "marks": [], "text_length": 6, "textLength": 6}, "revision": 2, "updated_at": "t", "updatedAt": "t"});
        tidy("get_block", &mut block);
        assert_eq!(block, json!({"graphId": "g", "documentId": "d", "block": {"blockId": "b", "index": 1, "type": "paragraph", "content": "Grace.", "order": 1.0, "textLength": 6}, "revision": 2, "updatedAt": "t"}));

        // create_wires: the shape of get_wires.
        let mut wires = json!({"success": true, "graph_id": "g", "graphId": "g", "wires": [{"id": "w", "source_document_id": "h", "source_block_id": null, "target_document_id": "gr", "predicate": "http://mnemosyne.ai/vocab#grounds", "predicate_label": "grounds", "bidirectional": false, "file_hash": null}], "count": 1, "created_count": 1, "createdCount": 1});
        tidy("create_wires", &mut wires);
        assert_eq!(wires, json!({"success": true, "graphId": "g", "wires": [{"id": "w", "sourceDocumentId": "h", "targetDocumentId": "gr", "predicate": "grounds", "bidirectional": false}], "count": 1, "createdCount": 1}));

        // Job and graph tools lose their cloud-era fields.
        let mut job = json!({"job_id": "j", "status": "succeeded", "user_id": "default", "owner_principal": null, "detail": {"graphId": "g", "graph_id": "g", "links": {"status": "/x"}}});
        tidy("get_job_status", &mut job);
        assert_eq!(job, json!({"jobId": "j", "status": "succeeded", "detail": {"graphId": "g"}}));
        let mut result = json!({"graph_id": "g", "graphId": "g", "role": "a field of the result"});
        let before = result.clone();
        tidy("get_job_result", &mut result);
        assert_eq!(result, before, "a job's result is raw");
        let mut graph = json!({"graph_uri": "u", "graph_id": "g", "title": "T", "role": "owner", "owner_user_id": "default", "triple_count": null, "graph_incarnation": "i", "graphIncarnation": "i"});
        tidy("create_graph", &mut graph);
        assert_eq!(graph, json!({"graphId": "g", "title": "T", "graphIncarnation": "i"}));
    }

    #[test]
    fn a_document_says_what_changed_and_who_forced_nothing() {
        let mut read = json!({"revision": 1, "createdAt": "a", "updatedAt": "a", "createdBy": "agent:x", "updatedBy": "agent:x", "rdfTripleCount": 9, "schemaVersion": 1,
            "chronicle": {"createdBy": "agent:x", "updatedBy": "agent:x", "recentAuthors": [], "createdAtSource": "s", "lastForcedAt": null, "lastForcedBy": null, "forcedWrites": 0,
                "createdClock": {"day": "d", "watch": null, "watchHex": null, "measure": null}, "updatedClock": null}});
        tidy("read_document", &mut read);
        assert_eq!(read, json!({"revision": 1, "createdAt": "a", "createdBy": "agent:x", "chronicle": {"createdBy": "agent:x", "createdAtSource": "s", "createdClock": {"day": "d"}}}));
        let mut edited = json!({"revision": 3, "createdAt": "a", "updatedAt": "b", "updatedBy": "agent:y", "chronicle": {"forcedWrites": 2, "lastForcedAt": "t", "lastForcedBy": "agent:y"}});
        tidy("read_document", &mut edited);
        assert_eq!(edited["updatedAt"], "b");
        assert_eq!(edited["chronicle"]["forcedWrites"], 2, "a forced write is still told");
        // An import starts at revision 0 with its own update time, and keeps it.
        let mut imported = json!({"documents": [{"revision": 0, "createdAt": "2019", "updatedAt": "2021", "updatedBy": "human:owner"}]});
        tidy("list_documents", &mut imported);
        assert_eq!(imported["documents"][0]["updatedAt"], "2021");
        assert_eq!(imported["documents"][0]["updatedBy"], "human:owner");
    }

    #[test]
    fn raw_results_are_left_alone() {
        let mut bindings = json!({"results": {"bindings": [{"doc_id": {"value": "x"}}]}, "graph_id": "g"});
        let before = bindings.clone();
        tidy("sparql_query", &mut bindings);
        assert_eq!(bindings, before);
    }
}
