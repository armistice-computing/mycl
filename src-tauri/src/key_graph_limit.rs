//! A connector key that works only in the graphs it was given.
//!
//! Until 2026-12 a key had a profile and scopes and no graph: its home graph
//! was a default, and nothing checked a call against it, so every key reached
//! every graph of the profile. A key's record may now carry `graphIds`. An
//! empty list is no limit, which is every key made before this.
//!
//! A limited key is held in three places, and all three read this module:
//!
//! 1. REST. It may cross the MCP entry and nothing else
//!    ([`rest_scope_refused`]). An agent's key needs no other route, and this
//!    closes the REST side without classifying every route a second time.
//! 2. Tool dispatch. Each call is checked by the class of its tool
//!    ([`authorize_call`]). The classes are the cell boundary's own
//!    (`cell_graph_boundary_policy.json`), which the parity gate keeps
//!    complete; a tool with no class is refused.
//! 3. What it is told. `list_graphs` names only its graphs and
//!    `get_user_location` names its home graph ([`shape_result`]); the tool
//!    list leaves out what it could never call ([`tool_visible`]).
//!
//! A refusal for a graph off the list reads the same as for a graph that does
//! not exist ([`graph_not_found`]): the key must not learn what else is here.
use serde_json::Value;

/// The cell boundary's classes, as a limited key meets them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum KeyToolClass {
    /// Touches no graph.
    Global,
    /// Works in the one graph its arguments name.
    GraphScoped,
    /// Graph-scoped, and some of its operations are profile-wide.
    OperationGuarded,
    /// Reads a job by id; the job's own graph decides.
    JobBound,
    /// Acts on the profile, not on a graph.
    ProfileWide,
}

/// The two profile-wide tools a limited key still has, with shaped results.
const SHAPED_PROFILE_TOOLS: [&str; 2] = ["list_graphs", "get_user_location"];

pub(crate) fn graph_not_found(graph_id: &str) -> String {
    format!("graph not found: {graph_id}")
}

fn outside_key(name: &str) -> String {
    format!("this key works only in its own graphs, and {name} is not one of its tools")
}

/// The list a new key is made with: trimmed, valid, existing, each once, in
/// the order given (the first is the key's first home graph).
pub(crate) fn normalize_graph_ids(
    requested: Option<Vec<String>>,
    graph_incarnation: impl Fn(&str) -> Result<Option<String>, String>,
) -> Result<Vec<(String, String)>, String> {
    let mut graph_ids: Vec<(String, String)> = Vec::new();
    for raw in requested.unwrap_or_default() {
        let graph_id = raw.trim();
        if graph_id.is_empty() {
            return Err("a key's graph list cannot hold an empty graph id".to_string());
        }
        crate::ids::validate_local_id(graph_id, "graph_id")?;
        // A graph with no incarnation cannot be told from the graph that
        // later takes its id, so no key is limited to one.
        let incarnation = graph_incarnation(graph_id)?
            .filter(|incarnation| !incarnation.trim().is_empty())
            .ok_or_else(|| format!("graph {graph_id} has no identity record, so a key cannot be limited to it"))?;
        if !graph_ids.iter().any(|(known, _)| known == graph_id) {
            graph_ids.push((graph_id.to_string(), incarnation));
        }
    }
    Ok(graph_ids)
}

/// A grant is for a graph, not for a graph id (Epsilon's review,
/// 2026-12-02): delete a graph and make another with the same id, and the old
/// key must not work in the new one. `granted` pairs each graph id with the
/// incarnation it had when the key was made; `current` answers what
/// incarnation that id has now (`None`: no such graph, or a graph with no
/// incarnation, which cannot be told from another). What comes back is the
/// list the key holds today. Empty means the key holds nothing, which is NOT
/// the same as a key with no limit: the caller must refuse such a key.
pub(crate) fn live_graph_ids(
    granted: &[(String, String)],
    current: impl Fn(&str) -> Option<String>,
) -> Vec<String> {
    granted
        .iter()
        .filter(|(graph_id, incarnation)| {
            !incarnation.is_empty() && current(graph_id).as_deref() == Some(incarnation.as_str())
        })
        .map(|(graph_id, _)| graph_id.clone())
        .collect()
}

/// Make the call name one concrete graph before it is checked, so that no
/// handler is ever left to choose a graph for a limited key (Epsilon's
/// review, 2026-12-02: `graphId: null` passed the injection, which tests for
/// the key, and the check, which skipped null, and the handler then fell back
/// to the profile's default graph).
///
/// Only the call's own graph argument is touched: a top-level `graphId` or
/// `graph_id` that names nothing is taken out, and a graph-scoped call with
/// no graph gets the key's home graph. Nothing deeper is rewritten: what sits
/// inside the arguments may be a document's own content. A selector anywhere
/// else that names nothing is refused by `authorize_call`.
pub(crate) fn resolve_graph(
    class: Option<KeyToolClass>,
    name: &str,
    arguments: &mut Value,
    graph_ids: &[String],
    home: Option<&str>,
    selector: Option<&'static str>,
) -> Result<(), String> {
    if graph_ids.is_empty() {
        return Ok(());
    }
    if !matches!(class, Some(KeyToolClass::GraphScoped | KeyToolClass::OperationGuarded)) {
        return Ok(());
    }
    let Some(object) = arguments.as_object_mut() else {
        return Err(format!("{name}: the arguments must be an object"));
    };
    // set_home_graph("") is how the choice is cleared; it is not a call in a graph.
    if name != "set_home_graph" {
        for key in ["graphId", "graph_id"] {
            let nothing = object
                .get(key)
                .is_some_and(|value| value.is_null() || value.as_str().is_some_and(|text| text.trim().is_empty()));
            if nothing {
                object.remove(key);
            }
        }
        if !object.contains_key("graphId") && !object.contains_key("graph_id") {
            let home = home_graph(graph_ids, home).ok_or_else(|| outside_key(name))?;
            object.insert(selector.unwrap_or("graphId").to_string(), Value::String(home));
        }
    }
    let named = ["graphId", "graph_id"]
        .iter()
        .filter_map(|key| object.get(*key))
        .collect::<Vec<_>>();
    if named.is_empty() || !named.iter().all(|value| value.is_string()) {
        return Err(format!("{name}: the graph must be named by its id"));
    }
    Ok(())
}

/// A limited key always has a home graph and it never expires: the stored one
/// while it is still on the list, else the first of the list.
pub(crate) fn home_graph(graph_ids: &[String], stored: Option<&str>) -> Option<String> {
    let stored = stored.map(str::trim).filter(|value| !value.is_empty());
    match stored {
        Some(stored) if graph_ids.iter().any(|graph_id| graph_id == stored) => {
            Some(stored.to_string())
        }
        _ => graph_ids.first().cloned(),
    }
}

/// Over REST a limited key may only reach its MCP tools.
pub(crate) fn rest_scope_refused(graph_ids: &[String], scope: &str) -> bool {
    !graph_ids.is_empty() && !matches!(scope, "mcp.tools.read" | "mcp.tools.call")
}

pub(crate) const REST_REFUSAL: &str =
    "this key works only through its MCP tools, in its own graphs";

/// Whether the tool list names this tool to a limited key.
pub(crate) fn tool_visible(class: Option<KeyToolClass>, name: &str, graph_ids: &[String]) -> bool {
    if graph_ids.is_empty() {
        return true;
    }
    match class {
        None => false,
        Some(KeyToolClass::JobBound) => false,
        Some(KeyToolClass::ProfileWide) => {
            // One graph: there is nothing to list. get_user_location stays.
            name == "get_user_location" || (name == "list_graphs" && graph_ids.len() > 1)
        }
        Some(_) => !(name == "set_home_graph" && graph_ids.len() == 1),
    }
}

/// Check one tool call of a limited key, after `resolve_graph` and before
/// any handler runs.
pub(crate) fn authorize_call(
    class: Option<KeyToolClass>,
    name: &str,
    arguments: &Value,
    graph_ids: &[String],
) -> Result<(), String> {
    if graph_ids.is_empty() {
        return Ok(());
    }
    let Some(class) = class else {
        return Err(outside_key(name));
    };
    if class == KeyToolClass::ProfileWide && !SHAPED_PROFILE_TOOLS.contains(&name) {
        return Err(outside_key(name));
    }
    // A job record names a graph id and not the incarnation it ran in, so a
    // job of a deleted graph could be read by a key for the graph that took
    // its id. Until a job carries its incarnation, a limited key has no job
    // tools. (No kit uses one.)
    if class == KeyToolClass::JobBound {
        return Err(outside_key(name));
    }
    // Every graph an argument names, at any depth, must be one of the key's.
    check_graph_selectors(name, arguments, graph_ids, 0)?;
    let object = arguments.as_object();
    match class {
        KeyToolClass::OperationGuarded => {
            let text = |key: &str| {
                object
                    .and_then(|object| object.get(key))
                    .and_then(Value::as_str)
                    .map(|value| value.trim().to_ascii_lowercase())
                    .unwrap_or_default()
            };
            if name == "delete" && matches!(text("type").as_str(), "graph" | "graphs") {
                return Err(outside_key("deleting a graph"));
            }
            if name == "crdt_operation" && text("kind") == "graph.importarchive" {
                return Err(outside_key("importing a graph"));
            }
        }
        KeyToolClass::GraphScoped
        | KeyToolClass::Global
        | KeyToolClass::ProfileWide
        | KeyToolClass::JobBound => {}
    }
    Ok(())
}

fn check_graph_selectors(
    tool: &str,
    value: &Value,
    graph_ids: &[String],
    depth: usize,
) -> Result<(), String> {
    if depth > 64 {
        return Err("the arguments are nested too deeply to check".to_string());
    }
    match value {
        Value::Object(object) => {
            for (key, nested) in object {
                let normalized: String = key
                    .chars()
                    .filter(char::is_ascii_alphanumeric)
                    .flat_map(char::to_lowercase)
                    .collect();
                match normalized.as_str() {
                    "newgraphid" => return Err(outside_key("making a graph")),
                    "graphid" | "sourcegraphid" | "targetgraphid" | "scenegraphid" => {
                        // A selector that names nothing is refused, not rewritten:
                        // only the call's own graph argument is filled in, by
                        // `resolve_graph`, and that has happened by now.
                        let Some(requested) = nested.as_str().map(str::trim) else {
                            return Err(format!("{key} must name a graph by its id, or be left out"));
                        };
                        // set_home_graph("") clears the choice; the key falls back to its first graph.
                        if requested.is_empty() {
                            if tool == "set_home_graph" && depth == 0 {
                                continue;
                            }
                            return Err(format!("{key} must name a graph by its id, or be left out"));
                        }
                        if !graph_ids.iter().any(|known| known == requested) {
                            return Err(graph_not_found(requested));
                        }
                    }
                    // A file under the owner's roots is the owner's, not a graph's.
                    "artifactpath" => {
                        return Err(
                            "this key cannot reach a file by its path; name the artifact by its id"
                                .to_string(),
                        )
                    }
                    _ if normalized.ends_with("graphid") || normalized.ends_with("graphids") => {
                        return Err(format!("{key} is not a graph selector this key can use"));
                    }
                    _ => {}
                }
                check_graph_selectors(tool, nested, graph_ids, depth + 1)?;
            }
        }
        Value::Array(values) => {
            for nested in values {
                check_graph_selectors(tool, nested, graph_ids, depth + 1)?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// What a limited key is told about the profile: only its graphs, and its
/// home graph as the place it is.
pub(crate) fn shape_result(name: &str, value: &mut Value, graph_ids: &[String], home: Option<&str>) {
    if graph_ids.is_empty() {
        return;
    }
    match name {
        "list_graphs" => {
            let Some(graphs) = value.get_mut("graphs").and_then(Value::as_array_mut) else {
                // An answer in a shape this does not know names nothing.
                *value = serde_json::json!({ "graphs": [], "count": 0 });
                return;
            };
            graphs.retain(|graph| {
                ["graph_id", "graphId", "id"]
                    .iter()
                    .filter_map(|key| graph.get(key).and_then(Value::as_str))
                    .any(|graph_id| graph_ids.iter().any(|known| known == graph_id))
            });
            let count = graphs.len();
            value["count"] = serde_json::json!(count);
        }
        "get_user_location" => {
            let home = home.map(str::to_string).or_else(|| graph_ids.first().cloned());
            if let Some(object) = value.as_object_mut() {
                for key in ["graph_id", "graphId"] {
                    if object.contains_key(key) {
                        object.insert(key.to_string(), serde_json::json!(home));
                    }
                }
                if !object.contains_key("graph_id") && !object.contains_key("graphId") {
                    object.insert("graph_id".to_string(), serde_json::json!(home));
                }
                object.insert("document_id".to_string(), Value::Null);
                object.insert("source".to_string(), serde_json::json!("key_home_graph"));
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn key(graphs: &[&str]) -> Vec<String> {
        graphs.iter().map(|graph| graph.to_string()).collect()
    }

    fn check(class: KeyToolClass, name: &str, arguments: Value, graphs: &[&str]) -> Result<(), String> {
        let mut arguments = arguments;
        resolve_graph(Some(class), name, &mut arguments, &key(graphs), None, Some("graphId"))?;
        authorize_call(Some(class), name, &arguments, &key(graphs))
    }

    #[test]
    fn a_key_with_no_list_is_not_limited_anywhere() {
        let none: Vec<String> = Vec::new();
        assert!(authorize_call(None, "anything", &json!({"graphId": "other"}), &none).is_ok());
        let mut untouched = json!({"graphId": null});
        resolve_graph(Some(KeyToolClass::GraphScoped), "read_document", &mut untouched, &none, None, None).unwrap();
        assert_eq!(untouched, json!({"graphId": null}), "an unlimited key's arguments are not rewritten");
        assert!(!rest_scope_refused(&none, "documents.write.crdt"));
        assert!(tool_visible(None, "create_graph", &none));
        let mut listed = json!({"graphs": [{"graph_id": "a"}, {"graph_id": "b"}], "count": 2});
        shape_result("list_graphs", &mut listed, &none, None);
        assert_eq!(listed["count"], 2);
        assert_eq!(home_graph(&none, Some("a")), None, "the unlimited key's home graph is not this module's");
    }

    #[test]
    fn a_graph_scoped_call_stays_in_the_keys_graphs() {
        assert!(check(KeyToolClass::GraphScoped, "read_document", json!({"graphId": "mine", "documentId": "d"}), &["mine"]).is_ok());
        assert!(check(KeyToolClass::GraphScoped, "read_document", json!({"graph_id": "also"}), &["mine", "also"]).is_ok());
        let refused = check(KeyToolClass::GraphScoped, "read_document", json!({"graphId": "other"}), &["mine"]).unwrap_err();
        assert_eq!(refused, "graph not found: other", "the refusal must read as a graph that is not there");
        // both spellings at once: neither may name another graph
        assert!(check(KeyToolClass::GraphScoped, "read_document", json!({"graphId": "mine", "graph_id": "other"}), &["mine"]).is_err());
        // surrounding spaces do not make a different graph
        assert!(check(KeyToolClass::GraphScoped, "read_document", json!({"graphId": " mine "}), &["mine"]).is_ok());
        assert!(check(KeyToolClass::GraphScoped, "read_document", json!({"graphId": 7}), &["mine"]).is_err());
    }

    #[test]
    fn a_second_graph_named_anywhere_in_the_arguments_is_checked() {
        for arguments in [
            json!({"graphId": "mine", "targetGraphId": "other"}),
            json!({"graphId": "mine", "target_graph_id": "other"}),
            json!({"graphId": "mine", "wires": [{"targetGraphId": "other", "targetDocumentId": "d"}]}),
            json!({"graphId": "mine", "payload": {"deep": [{"source_graph_id": "other"}]}}),
            json!({"graphId": "mine", "sceneGraphId": "other"}),
        ] {
            assert_eq!(
                check(KeyToolClass::GraphScoped, "create_wires", arguments.clone(), &["mine"]).unwrap_err(),
                "graph not found: other",
                "{arguments}"
            );
        }
        assert!(check(KeyToolClass::GraphScoped, "move_documents", json!({"graphId": "mine", "targetGraphId": "also"}), &["mine", "also"]).is_ok());
        // a selector this does not know is refused, never passed through
        assert!(check(KeyToolClass::GraphScoped, "x", json!({"graphId": "mine", "archiveGraphId": "mine"}), &["mine"]).is_err());
        assert!(check(KeyToolClass::GraphScoped, "x", json!({"graphId": "mine", "graphIds": ["mine"]}), &["mine"]).is_err());
        assert!(check(KeyToolClass::GraphScoped, "duplicate_graph", json!({"sourceGraphId": "mine", "newGraphId": "copy"}), &["mine"]).is_err());
    }

    #[test]
    fn a_file_named_by_path_is_not_a_graphs_file() {
        for arguments in [
            json!({"graphId": "mine", "artifactPath": "/Users/someone/notes.txt"}),
            json!({"graphId": "mine", "artifact_path": "notes.txt"}),
            json!({"graphId": "mine", "wires": [{"artifactPath": "notes.txt"}]}),
        ] {
            assert!(check(KeyToolClass::GraphScoped, "read_artifact", arguments, &["mine"]).unwrap_err().contains("by its path"));
        }
        assert!(check(KeyToolClass::GraphScoped, "read_artifact", json!({"graphId": "mine", "artifactId": "a1"}), &["mine"]).is_ok());
    }

    #[test]
    fn profile_wide_and_unclassified_tools_are_refused() {
        for tool in ["create_graph", "duplicate_graph", "manage_graph", "reference_artifact", "upload_artifact"] {
            assert!(check(KeyToolClass::ProfileWide, tool, json!({}), &["mine"]).is_err(), "{tool}");
        }
        assert!(check(KeyToolClass::ProfileWide, "list_graphs", json!({}), &["mine"]).is_ok());
        assert!(check(KeyToolClass::ProfileWide, "get_user_location", json!({}), &["mine"]).is_ok());
        assert!(authorize_call(None, "a_tool_added_later", &json!({"graphId": "mine"}), &key(&["mine"])).is_err());
        assert!(check(KeyToolClass::OperationGuarded, "delete", json!({"graphId": "mine", "type": "Graph"}), &["mine"]).is_err());
        assert!(check(KeyToolClass::OperationGuarded, "delete", json!({"graphId": "mine", "type": "documents", "documentIds": ["d"]}), &["mine"]).is_ok());
        assert!(check(KeyToolClass::OperationGuarded, "crdt_operation", json!({"graphId": "mine", "kind": "graph.importArchive"}), &["mine"]).is_err());
        assert!(check(KeyToolClass::OperationGuarded, "crdt_operation", json!({"graphId": "mine", "kind": "document.write", "payload": {"graphId": "other"}}), &["mine"]).is_err());
    }

    #[test]
    fn a_limited_key_has_no_job_tools() {
        for tool in ["get_job_status", "get_job_result", "get_restore_operation", "cancel_restore_operation"] {
            assert!(check(KeyToolClass::JobBound, tool, json!({"jobId": "any"}), &["mine"]).is_err(), "{tool}");
            assert!(!tool_visible(Some(KeyToolClass::JobBound), tool, &key(&["mine"])));
        }
    }

    /// Epsilon's first finding. A selector that names nothing must never
    /// reach a handler: the handler would choose a graph itself.
    #[test]
    fn a_call_is_resolved_to_one_concrete_graph_before_it_is_checked() {
        let graphs = key(&["mine", "also"]);
        let resolved = |mut arguments: Value, home: Option<&str>| {
            resolve_graph(Some(KeyToolClass::GraphScoped), "attune", &mut arguments, &graphs, home, Some("graphId")).map(|()| arguments)
        };
        for nothing in [json!({}), json!({"graphId": null}), json!({"graph_id": null}), json!({"graphId": ""}), json!({"graphId": "  ", "graph_id": null})] {
            assert_eq!(resolved(nothing.clone(), None).unwrap(), json!({"graphId": "mine"}), "{nothing}");
            assert_eq!(resolved(nothing.clone(), Some("also")).unwrap(), json!({"graphId": "also"}), "{nothing}");
            assert_eq!(resolved(nothing, Some("gone")).unwrap(), json!({"graphId": "mine"}), "a stored home that is off the list is not used");
        }
        // One spelling null, the other a graph: the null is taken out, the graph stays and is checked.
        assert_eq!(resolved(json!({"graphId": null, "graph_id": "also"}), None).unwrap(), json!({"graph_id": "also"}));
        assert!(check(KeyToolClass::GraphScoped, "attune", json!({"graphId": null, "graph_id": "other"}), &["mine"]).is_err());
        // Nothing deeper than the call's own graph argument is rewritten
        // (Epsilon's second review): it may be a document's own content.
        let deep = json!({"graphId": "mine", "targetGraphId": null, "tiptapJson": {"attrs": {"graphId": null, "graph_id": ""}}, "wires": [{"targetGraphId": null}]});
        assert_eq!(resolved(deep.clone(), None).unwrap(), deep, "resolve_graph changed data that is not the call's graph argument");
        // A selector elsewhere that names nothing is refused before anything runs.
        for arguments in [
            json!({"graphId": "mine", "targetGraphId": null}),
            json!({"graphId": "mine", "targetGraphId": ""}),
            json!({"graphId": "mine", "wires": [{"targetGraphId": null, "targetDocumentId": "d"}]}),
            json!({"graphId": "mine", "tiptapJson": {"attrs": {"graphId": null}}}),
        ] {
            let refused = check(KeyToolClass::GraphScoped, "create_wires", arguments.clone(), &["mine"]).unwrap_err();
            assert!(refused.contains("must name a graph by its id, or be left out"), "{arguments}: {refused}");
        }
        assert!(resolved(json!({"graphId": 7}), None).is_err());
        assert!(resolve_graph(Some(KeyToolClass::GraphScoped), "attune", &mut json!([]), &graphs, None, None).is_err());
        // The whole path, as dispatch runs it: null can no longer leave the key's graphs.
        for arguments in [json!({"graphId": null}), json!({"graph_id": null}), json!({})] {
            assert!(check(KeyToolClass::GraphScoped, "attune", arguments, &["mine"]).is_ok());
        }
    }

    /// Epsilon's second finding. A grant is for a graph, not for its id.
    #[test]
    fn a_grant_holds_only_while_the_graph_is_the_same_graph() {
        let granted = vec![("a".to_string(), "first".to_string()), ("b".to_string(), "b-one".to_string())];
        let now = |a: Option<&str>, b: Option<&str>| {
            live_graph_ids(&granted, |graph_id| match graph_id {
                "a" => a.map(str::to_string),
                "b" => b.map(str::to_string),
                _ => None,
            })
        };
        assert_eq!(now(Some("first"), Some("b-one")), ["a", "b"]);
        assert_eq!(now(Some("second"), Some("b-one")), ["b"], "the id was taken by another graph");
        assert_eq!(now(None, Some("b-one")), ["b"], "the graph is gone, or has no incarnation to know it by");
        assert!(now(None, None).is_empty(), "nothing left: the caller refuses the key");
        // A grant with no recorded incarnation holds nothing, whatever the graph is now
        // (Epsilon's second review: a missing incarnation must not match a missing one).
        let unrecorded = vec![("a".to_string(), String::new())];
        assert!(live_graph_ids(&unrecorded, |_| None).is_empty());
        assert!(live_graph_ids(&unrecorded, |_| Some(String::new())).is_empty());
        assert!(live_graph_ids(&unrecorded, |_| Some("first".to_string())).is_empty());
    }

    #[test]
    fn the_home_graph_is_always_one_of_the_keys_graphs() {
        let graphs = key(&["first", "second"]);
        assert_eq!(home_graph(&graphs, None).as_deref(), Some("first"));
        assert_eq!(home_graph(&graphs, Some("second")).as_deref(), Some("second"));
        assert_eq!(home_graph(&graphs, Some("gone")).as_deref(), Some("first"));
        assert_eq!(home_graph(&graphs, Some("  ")).as_deref(), Some("first"));
        assert!(check(KeyToolClass::GraphScoped, "set_home_graph", json!({"graph_id": "second"}), &["first", "second"]).is_ok());
        assert!(check(KeyToolClass::GraphScoped, "set_home_graph", json!({"graph_id": "other"}), &["first", "second"]).is_err());
        assert!(check(KeyToolClass::GraphScoped, "set_home_graph", json!({"graph_id": ""}), &["first"]).is_ok(), "clearing falls back to the first graph");
        // An empty selector names nothing: the call is in the home graph.
        assert!(check(KeyToolClass::GraphScoped, "read_document", json!({"graph_id": ""}), &["first"]).is_ok());
    }

    #[test]
    fn over_rest_a_limited_key_reaches_only_its_mcp_tools() {
        let graphs = key(&["mine"]);
        for scope in ["mcp.tools.read", "mcp.tools.call"] {
            assert!(!rest_scope_refused(&graphs, scope));
        }
        for scope in ["documents.read", "graphs.read", "rdf.query", "rdf.dump", "memory.read", "documents.write.crdt", "artifacts.read", "jobs.read"] {
            assert!(rest_scope_refused(&graphs, scope), "{scope}");
        }
    }

    #[test]
    fn a_limited_key_is_told_only_about_its_own_graphs() {
        let graphs = key(&["mine"]);
        let mut listed = json!({"graphs": [{"graph_id": "mine", "title": "Mine"}, {"graph_id": "other", "title": "Secret"}], "count": 2});
        shape_result("list_graphs", &mut listed, &graphs, Some("mine"));
        assert_eq!(listed, json!({"graphs": [{"graph_id": "mine", "title": "Mine"}], "count": 1}));
        let mut odd = json!({"items": [{"graph_id": "other"}]});
        shape_result("list_graphs", &mut odd, &graphs, None);
        assert_eq!(odd, json!({"graphs": [], "count": 0}));
        let mut place = json!({"graph_id": "other", "document_id": "doc-open-elsewhere", "display_name": "P", "source": "active_session"});
        shape_result("get_user_location", &mut place, &graphs, Some("mine"));
        assert_eq!(place["graph_id"], "mine");
        assert!(place["document_id"].is_null());
        assert!(!place.to_string().contains("other"));
    }

    #[test]
    fn the_tool_list_leaves_out_what_a_limited_key_cannot_call() {
        let one = key(&["mine"]);
        let two = key(&["mine", "also"]);
        assert!(!tool_visible(Some(KeyToolClass::ProfileWide), "create_graph", &one));
        assert!(!tool_visible(None, "a_tool_added_later", &one));
        assert!(!tool_visible(Some(KeyToolClass::ProfileWide), "list_graphs", &one));
        assert!(!tool_visible(Some(KeyToolClass::GraphScoped), "set_home_graph", &one));
        assert!(tool_visible(Some(KeyToolClass::ProfileWide), "list_graphs", &two));
        assert!(tool_visible(Some(KeyToolClass::GraphScoped), "set_home_graph", &two));
        assert!(tool_visible(Some(KeyToolClass::GraphScoped), "read_document", &one));
        assert!(tool_visible(Some(KeyToolClass::ProfileWide), "get_user_location", &one));
    }

    #[test]
    fn the_keys_graph_list_is_checked_when_the_key_is_made() {
        let exists = |graph_id: &str| if graph_id == "missing" { Err(format!("graph not found: {graph_id}")) } else { Ok(Some(format!("inc-{graph_id}"))) };
        assert!(normalize_graph_ids(None, exists).unwrap().is_empty());
        assert_eq!(
            normalize_graph_ids(Some(vec![" b ".into(), "a".into(), "b".into()]), exists).unwrap(),
            vec![("b".to_string(), "inc-b".to_string()), ("a".to_string(), "inc-a".to_string())]
        );
        // A graph that cannot be identified is not a graph a key can be limited to.
        for unknown in [None, Some(String::new()), Some("  ".to_string())] {
            let refused = normalize_graph_ids(Some(vec!["old".into()]), |_| Ok(unknown.clone())).unwrap_err();
            assert!(refused.contains("no identity record"), "{refused}");
        }
        assert!(normalize_graph_ids(Some(vec!["a".into(), "missing".into()]), exists).is_err());
        assert!(normalize_graph_ids(Some(vec!["".into()]), exists).is_err());
        assert!(normalize_graph_ids(Some(vec!["../escape".into()]), exists).is_err());
    }
}
