use crate::loopback_scopes::{
    crdt_operation_scope_rules, delete_scope_rules, mcp_tool_required_scope_mode, mcp_tool_scopes,
    MCP_TOKEN_SCOPE_MODE,
};
use crate::loopback_token_grants::mcp_tool_names_for_grant_profile;
use std::{collections::HashSet, sync::OnceLock};

/// True iff `name` is a registered MCP tool in the embedded catalog
/// (`mcp_tool_catalog.json`) — the closed set of tool identifiers this cell
/// actually exposes. Used by the Observatory Capture spine's `ToolName`
/// (`capture_event.rs`) so an aggregate `tool_name` field can only ever hold
/// a real tool name, never identifier-shaped free text (e.g. a diagnosis or
/// a person's name that happens to pass a permissive identifier regex).
///
/// Deliberately does NOT reuse `mcp_tools_list_result` — that re-parses the
/// full catalog (JSON Schemas, scope metadata) on every call, which would be
/// wasteful for what should be a cheap per-event membership check. This
/// parses the catalog once into a name-only set and caches it.
pub(crate) fn is_known_mcp_tool_name(name: &str) -> bool {
    static NAMES: OnceLock<HashSet<String>> = OnceLock::new();
    NAMES
        .get_or_init(|| {
            let catalog: serde_json::Value =
                serde_json::from_str(include_str!("mcp_tool_catalog.json"))
                    .expect("embedded MCP tool catalog must be valid JSON");
            catalog["tools"]
                .as_array()
                .expect("catalog tools array")
                .iter()
                .filter_map(|tool| tool["name"].as_str().map(str::to_string))
                .collect()
        })
        .contains(name)
}

/// Whether the public schema lets a caller select a graph for this tool.
/// This is used by the named-credential boundary to distinguish graph-bound
/// mutations from process-wide operations without maintaining a second list.
pub(super) fn mcp_tool_accepts_graph_selector(name: &str) -> bool {
    static NAMES: OnceLock<HashSet<String>> = OnceLock::new();
    NAMES
        .get_or_init(|| {
            let catalog: serde_json::Value =
                serde_json::from_str(include_str!("mcp_tool_catalog.json"))
                    .expect("embedded MCP tool catalog must be valid JSON");
            catalog["tools"]
                .as_array()
                .expect("catalog tools array")
                .iter()
                .filter(|tool| {
                    let properties = tool.pointer("/inputSchema/properties");
                    properties.is_some_and(|value| {
                        value.get("graph_id").is_some() || value.get("graphId").is_some()
                    })
                })
                .filter_map(|tool| tool["name"].as_str().map(str::to_string))
                .collect()
        })
        .contains(name)
}

/// The MCP `tools/list` result is intentionally a typed envelope that hands
/// the embedded catalog tools straight through. Each tool entry's `inputSchema`
/// is JSON Schema authored in `mcp_tool_catalog.json` (free-form by design),
/// and `_meta` keys carry dots (e.g. `sophia.local.requiredScopes`) which are
/// not valid Rust identifiers — so the inner tool shapes remain
/// `serde_json::Value`.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(super) struct McpToolsListResult {
    /// JSON-Schema tool descriptors loaded from `mcp_tool_catalog.json`. Kept
    /// as `serde_json::Value` because each `inputSchema` is free-form JSON
    /// Schema and `_meta` keys carry dots, which Rust struct fields cannot.
    tools: Vec<serde_json::Value>,
}

pub(super) fn mcp_tools_list_result() -> McpToolsListResult {
    // The catalog never spells a wire kind: it marks the places, and the
    // words come from the list the wire check itself reads.
    let catalog = include_str!("mcp_tool_catalog.json")
        .replace("{wire_kinds_by_question}", &crate::wire_predicates::wire_kinds_by_question())
        .replace("{wire_kind_names}", &crate::wire_predicates::wire_predicate_names());
    let mut envelope: McpToolsListResult =
        serde_json::from_str(&catalog).expect("embedded MCP tool catalog must be valid JSON");
    attach_mcp_scope_metadata(&mut envelope.tools);
    envelope
}

pub(super) fn mcp_tools_list_result_for_boundary(
    boundary: &crate::cell_graph_boundary::CellGraphBoundary,
    role: crate::cell_graph_boundary::CellRole,
    token_scopes: &[String],
    grant_profile_id: Option<&str>,
    key_graph_ids: &[String],
) -> McpToolsListResult {
    mcp_tools_list_result_for_caller(boundary, role, token_scopes, grant_profile_id, key_graph_ids, false)
}

/// The list one caller is shown. `is_owner` is true for the caller with no
/// key (the app's own token), who is shown the parameters kept for the owner
/// and developer keys (`mcp_parameter_gate`).
pub(super) fn mcp_tools_list_result_for_caller(
    boundary: &crate::cell_graph_boundary::CellGraphBoundary,
    role: crate::cell_graph_boundary::CellRole,
    token_scopes: &[String],
    grant_profile_id: Option<&str>,
    key_graph_ids: &[String],
    is_owner: bool,
) -> McpToolsListResult {
    let mut envelope = mcp_tools_list_result();
    envelope.tools.retain(|tool| {
        tool.get("name")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|name| {
                boundary.mcp_tool_visible_for_role(name, role)
                    && mcp_tool_allowed_for_grant_profile(name, grant_profile_id)
                    && mcp_tool_visible_for_scopes(name, token_scopes)
                    && crate::key_graph_limit::tool_visible(
                        boundary.key_tool_class(name),
                        name,
                        key_graph_ids,
                    )
            })
    });
    withhold_pointers_to_absent_tools(&mut envelope.tools);
    for tool in &mut envelope.tools {
        let name = tool.get("name").and_then(serde_json::Value::as_str).unwrap_or_default().to_string();
        if let Some(schema) = tool.get_mut("inputSchema") {
            show_one_spelling(schema);
            crate::mcp_parameter_gate::hide_from_list(&name, schema, grant_profile_id, is_owner);
        }
    }
    serve_in_reading_order(&mut envelope.tools);
    envelope
}

/// The order the tools are listed in: the Geist first, then finding, reading,
/// writing, wires, organizing, files and graphs, so tools about one thing
/// stand together and the list opens with who the reader is here. A tool not
/// named here keeps its catalog order, after these.
const READING_ORDER: &[&str] = &[
    "attune", "get_user_location", "music", "sing", "remember", "recall", "diary", "read_diary", "value",
    "get_important_blocks", "document_digest",
    "get_workspace", "list_documents", "search", "search_documents", "search_blocks",
    "read_document", "read_blocks", "get_block", "query_blocks", "get_document_history", "read_document_at_snapshot",
    "write_document", "create_document", "insert_blocks", "edit_block_text", "update_blocks", "delete_blocks",
    "find_replace", "edit_comment", "make_document_editable",
    "create_wires", "get_wires", "traverse_wires", "list_wire_predicates", "refresh_wires",
    "create_folder", "move_documents", "move_folder", "rename", "delete", "delete_document",
    "read_artifact", "reference_artifact", "upload_artifact", "ingest_artifact", "list_artifact_kinds",
    "list_graphs", "set_home_graph", "create_graph", "duplicate_graph",
];

fn serve_in_reading_order(tools: &mut [serde_json::Value]) {
    let place = |tool: &serde_json::Value| {
        let name = tool.get("name").and_then(serde_json::Value::as_str).unwrap_or_default();
        READING_ORDER.iter().position(|listed| *listed == name).unwrap_or(READING_ORDER.len())
    };
    // Stable: tools with no place keep the order the catalog gave them.
    tools.sort_by_key(place);
}

fn spelling_key(name: &str) -> String {
    name.chars().filter(|c| *c != '_').flat_map(char::to_lowercase).collect()
}

fn is_second_spelling(property: &serde_json::Value) -> bool {
    property.get("x-garden-alias-for").is_some()
        || property
            .get("description")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|text| text.starts_with("Compatibility spelling"))
}

/// The parameter this one is another word for: named by `x-garden-alias-for`,
/// or by a description that begins "Compatibility spelling of NAME".
fn alias_of(property: &serde_json::Value) -> Option<String> {
    if let Some(canonical) = property.get("x-garden-alias-for").and_then(serde_json::Value::as_str) {
        return Some(canonical.to_string());
    }
    let text = property.get("description")?.as_str()?.strip_prefix("Compatibility spelling of ")?;
    let name: String = text.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
    (!name.is_empty()).then_some(name)
}

/// The schema a client is SHOWN: each parameter under one spelling. The
/// catalog lists most parameters twice (`graphId` and `graph_id`), and a
/// third of the list was the second copies. Both spellings are still
/// accepted: validation and the handlers read the catalog, not this.
///
/// In each group of names that differ only by underscores and case, the
/// camelCase name is shown, with the schema of the member that is not marked
/// as a compatibility spelling. A parameter marked as an alias of another
/// (`attributes` for `attrs`) is not shown. `required` names what is shown.
/// Applied to nested objects and array items too.
fn show_one_spelling(schema: &mut serde_json::Value) {
    use serde_json::Value;
    let mut renamed: Vec<(String, String)> = Vec::new();
    if let Some(properties) = schema.get_mut("properties").and_then(Value::as_object_mut) {
        let names: Vec<String> = properties.keys().cloned().collect();
        let mut groups: Vec<Vec<String>> = Vec::new();
        for name in &names {
            match groups.iter_mut().find(|group| spelling_key(&group[0]) == spelling_key(name)) {
                Some(group) => group.push(name.clone()),
                None => groups.push(vec![name.clone()]),
            }
        }
        // The parameters are written out again in the order the catalog gave
        // them, each group at the place of its first member.
        let mut in_order = serde_json::Map::new();
        for group in &groups {
            let shown = group.iter().find(|name| !name.contains('_')).unwrap_or(&group[0]).clone();
            let source = group.iter().find(|name| !is_second_spelling(&properties[name.as_str()])).unwrap_or(&shown).clone();
            for name in group.iter().filter(|name| **name != shown) {
                renamed.push((name.clone(), shown.clone()));
            }
            in_order.insert(shown, properties[source.as_str()].clone());
        }
        *properties = in_order;
        // An alias under another word altogether, when its canonical name is there.
        let aliases: Vec<(String, String)> = properties
            .iter()
            .filter_map(|(name, property)| Some((name.clone(), alias_of(property)?)))
            .filter(|(_, canonical)| properties.contains_key(canonical) || renamed.iter().any(|(old, _)| old == canonical))
            .collect();
        properties.retain(|name, _| !aliases.iter().any(|(alias, _)| alias == name));
        for (name, canonical) in aliases {
            let shown = renamed.iter().find(|(old, _)| *old == canonical).map(|(_, new)| new.clone()).unwrap_or(canonical);
            renamed.push((name, shown));
        }
        for property in properties.values_mut() {
            show_one_spelling(property);
        }
    }
    let shown_names = |names: &[Value]| -> Vec<Value> {
        let mut shown: Vec<Value> = Vec::new();
        for entry in names {
            let name = entry.as_str().unwrap_or_default();
            let name = renamed.iter().find(|(old, _)| old == name).map(|(_, new)| new.as_str()).unwrap_or(name);
            if !shown.iter().any(|seen| seen == name) {
                shown.push(Value::String(name.to_string()));
            }
        }
        shown
    };
    // "One of these spellings is required" (`allOf` of `anyOf`/`oneOf`, as
    // write_document has) names what is shown too. A choice that is left with
    // one way to meet it is a plain requirement.
    let mut plainly_required: Vec<Value> = Vec::new();
    if let Some(all) = schema.get_mut("allOf").and_then(Value::as_array_mut) {
        for entry in all.iter_mut() {
            for keyword in ["anyOf", "oneOf"] {
                let Some(choices) = entry.get_mut(keyword).and_then(Value::as_array_mut) else { continue };
                let mut kept: Vec<Value> = Vec::new();
                for mut choice in choices.drain(..) {
                    if let Some(names) = choice.get("required").and_then(Value::as_array).map(|names| shown_names(names)) {
                        choice["required"] = Value::Array(names);
                    }
                    if !kept.contains(&choice) {
                        kept.push(choice);
                    }
                }
                *choices = kept;
            }
        }
        all.retain(|entry| {
            let only = ["anyOf", "oneOf"].iter().find_map(|keyword| entry.get(*keyword).and_then(Value::as_array)).filter(|choices| {
                entry.as_object().is_some_and(|object| object.len() == 1)
                    && choices.len() == 1
                    && choices[0].as_object().is_some_and(|choice| choice.len() == 1 && choice.contains_key("required"))
            });
            match only {
                Some(choices) => {
                    plainly_required.extend(choices[0]["required"].as_array().cloned().unwrap_or_default());
                    false
                }
                None => true,
            }
        });
    }
    if schema.get("allOf").and_then(Value::as_array).is_some_and(Vec::is_empty) {
        schema.as_object_mut().expect("a schema with allOf is an object").remove("allOf");
    }
    let required = schema.get("required").and_then(Value::as_array).cloned().unwrap_or_default();
    if schema.get("required").is_some() || !plainly_required.is_empty() {
        schema["required"] = Value::Array(shown_names(&[required, plainly_required].concat()));
    }
    if let Some(items) = schema.get_mut("items") {
        show_one_spelling(items);
    }
}

/// The names of the tools a key can call, for text that must not name others.
pub(super) fn mcp_tool_names_for_boundary(
    boundary: &crate::cell_graph_boundary::CellGraphBoundary,
    role: crate::cell_graph_boundary::CellRole,
    token_scopes: &[String],
    grant_profile_id: Option<&str>,
    key_graph_ids: &[String],
) -> std::collections::HashSet<String> {
    mcp_tools_list_result_for_boundary(boundary, role, token_scopes, grant_profile_id, key_graph_ids)
        .tools
        .iter()
        .filter_map(|tool| tool.get("name").and_then(serde_json::Value::as_str))
        .map(str::to_string)
        .collect()
}

/// `remember` points at the typed-claim tools. A key that was not given them
/// must not be sent to them.
const REMEMBER_TYPED_CLAIM_POINTER: &str =
    " Use remember_batch or emporium_write for explicitly typed claims.";

fn withhold_pointers_to_absent_tools(tools: &mut [serde_json::Value]) {
    let listed = |name: &str| {
        tools
            .iter()
            .any(|tool| tool.get("name").and_then(serde_json::Value::as_str) == Some(name))
    };
    if listed("remember_batch") || listed("emporium_write") {
        return;
    }
    for tool in tools.iter_mut() {
        if tool.get("name").and_then(serde_json::Value::as_str) != Some("remember") {
            continue;
        }
        if let Some(description) = tool
            .get_mut("description")
            .and_then(|value| value.as_str().map(str::to_string))
        {
            tool["description"] =
                serde_json::Value::String(description.replace(REMEMBER_TYPED_CLAIM_POINTER, ""));
        }
    }
}

pub(super) fn mcp_tool_allowed_for_grant_profile(
    name: &str,
    grant_profile_id: Option<&str>,
) -> bool {
    mcp_tool_names_for_grant_profile(grant_profile_id).is_none_or(|allowed| allowed.contains(&name))
}

/// A scoped connector must not learn about tools it cannot call. The dispatcher
/// repeats this check at call time, but filtering here prevents a client from
/// treating a deliberately withheld capability as part of its working surface.
pub(super) fn mcp_tool_visible_for_scopes(name: &str, token_scopes: &[String]) -> bool {
    // Listing is allowed with `mcp.tools.read`, but a listed tool is useful only
    // when the same credential may cross the call entry boundary.
    if !token_scopes.iter().any(|scope| scope == "mcp.tools.call") {
        return false;
    }
    if matches!(
        mcp_tool_required_scope_mode(name),
        "operation-kind" | "target-graph"
    ) {
        // Argument-sensitive tools are useful when the connector can perform
        // at least one declared operation; call-time checks reject the rest.
        return operation_scope_pairs(name).iter().any(|(_, scopes)| {
            scopes
                .iter()
                .all(|scope| token_scopes.iter().any(|granted| granted == scope))
        });
    }

    mcp_tool_scopes(name).iter().all(|scope| {
        token_scopes
            .iter()
            .any(|granted_scope| granted_scope == scope)
    })
}

fn attach_mcp_scope_metadata(tools: &mut [serde_json::Value]) {
    for tool in tools {
        let Some(name) = tool
            .get("name")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string)
        else {
            continue;
        };
        let scopes = mcp_tool_scopes(&name);
        if scopes.is_empty() {
            continue;
        }
        let required_scope_mode = mcp_tool_required_scope_mode(&name);
        let operation_scope_rules = operation_scope_pairs(&name);
        if let Some(tool_object) = tool.as_object_mut() {
            let mut meta = serde_json::json!({
                "sophia.local.requiredScopes": scopes,
                "sophia.local.scopeMode": MCP_TOKEN_SCOPE_MODE,
                "sophia.local.requiredScopeMode": required_scope_mode,
            });
            if !operation_scope_rules.is_empty() {
                meta["sophia.local.operationScopes"] = operation_scope_rules
                    .iter()
                    .map(|(kind, scopes)| (kind.to_string(), serde_json::json!(scopes)))
                    .collect::<serde_json::Map<String, serde_json::Value>>()
                    .into();
            }
            tool_object.insert("_meta".to_string(), meta);
        }
    }
}

fn operation_scope_pairs(name: &str) -> Vec<(&'static str, &'static [&'static str])> {
    match name {
        "move_documents" => crdt_operation_scope_rules()
            .iter()
            .filter(|rule| {
                matches!(
                    rule.kind,
                    "workspace.moveDocuments" | "workspace.moveDocumentsAcrossGraphs"
                )
            })
            .map(|rule| (rule.kind, rule.scopes))
            .collect(),
        "crdt_operation" => crdt_operation_scope_rules()
            .iter()
            .map(|rule| (rule.kind, rule.scopes))
            .collect(),
        "delete" => delete_scope_rules()
            .iter()
            .map(|rule| (rule.kind, rule.scopes))
            .collect(),
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::loopback_scope_catalog::loopback_scope_keys;
    use std::collections::BTreeSet;

    #[test]
    fn folder_only_credentials_still_see_move_documents() {
        assert!(mcp_tool_visible_for_scopes(
            "move_documents",
            &["mcp.tools.call".into(), "workspace.write.crdt".into()]
        ));
        assert!(!mcp_tool_visible_for_scopes(
            "move_documents",
            &["mcp.tools.call".into(), "documents.read".into()]
        ));
    }

    #[test]
    fn tool_registry_names_are_unique_and_schema_shaped() {
        let result = serde_json::to_value(mcp_tools_list_result())
            .expect("McpToolsListResult always serializes");
        let tools = result
            .get("tools")
            .and_then(serde_json::Value::as_array)
            .expect("tools array");
        assert_eq!(tools.len(), 84, "search joined 2026-12-04");

        let known_scopes = loopback_scope_keys()
            .into_iter()
            .collect::<BTreeSet<&'static str>>();
        let mut names = BTreeSet::new();
        for tool in tools {
            let name = tool
                .get("name")
                .and_then(serde_json::Value::as_str)
                .expect("tool name");
            assert!(names.insert(name.to_string()), "duplicate tool name {name}");
            assert!(
                tool.get("description")
                    .and_then(serde_json::Value::as_str)
                    .is_some_and(|description| !description.trim().is_empty()),
                "tool {name} must have a non-empty description"
            );
            assert_eq!(
                tool.pointer("/inputSchema/type")
                    .and_then(serde_json::Value::as_str),
                Some("object"),
                "tool {name} must declare an object input schema"
            );
            let scopes = tool
                .pointer("/_meta/sophia.local.requiredScopes")
                .and_then(serde_json::Value::as_array)
                .expect("scope metadata");
            assert!(!scopes.is_empty(), "tool {name} must declare local scopes");
            for scope in scopes {
                let scope = scope.as_str().expect("scope string");
                assert!(
                    known_scopes.contains(scope),
                    "tool {name} declared unknown scope {scope}"
                );
            }
            assert_eq!(
                tool.pointer("/_meta/sophia.local.scopeMode")
                    .and_then(serde_json::Value::as_str),
                Some(MCP_TOKEN_SCOPE_MODE),
                "tool {name} must declare scope mode"
            );
            assert_eq!(
                tool.pointer("/_meta/sophia.local.requiredScopeMode")
                    .and_then(serde_json::Value::as_str),
                Some(mcp_tool_required_scope_mode(name)),
                "tool {name} must declare required scope mode"
            );
            if mcp_tool_required_scope_mode(name) == "operation-kind" {
                let operation_scopes = tool
                    .pointer("/_meta/sophia.local.operationScopes")
                    .and_then(serde_json::Value::as_object)
                    .expect("argument-sensitive operation scopes");
                assert!(
                    !operation_scopes.is_empty(),
                    "{name} must expose operation scopes"
                );
                for (operation_kind, scopes) in operation_scopes {
                    let scopes = scopes.as_array().unwrap_or_else(|| {
                        panic!("operation {operation_kind} scopes must be an array")
                    });
                    assert!(
                        !scopes.is_empty(),
                        "operation {operation_kind} must have scopes"
                    );
                    for scope in scopes {
                        let scope = scope.as_str().expect("operation scope string");
                        assert!(
                            known_scopes.contains(scope),
                            "operation {operation_kind} declared unknown scope {scope}"
                        );
                    }
                }
            }
        }
        assert!(names.contains("list_graphs"));
        assert!(names.contains("write_document"));
        assert!(names.contains("source_pull"));
        assert!(names.contains("source_push"));
        assert!(names.contains("source_rebuild"));
    }

    #[test]
    fn is_known_mcp_tool_name_is_a_closed_allowlist() {
        assert!(is_known_mcp_tool_name("sparql_query"));
        assert!(is_known_mcp_tool_name("read_document"));
        assert!(is_known_mcp_tool_name("write_document"));
        // Identifier-shaped, but not a registered tool — must be rejected,
        // not merely "shape valid".
        assert!(!is_known_mcp_tool_name("MyPrivateDiagnosis"));
        assert!(!is_known_mcp_tool_name("sparql_query_but_typo"));
        assert!(!is_known_mcp_tool_name(""));
    }

    #[test]
    fn desktop_catalog_exposes_the_complete_agent_tool_surface() {
        let boundary = crate::cell_graph_boundary::CellGraphBoundary::for_test(None);
        let token_scopes = crate::loopback_scope_catalog::loopback_scope_keys()
            .into_iter()
            .map(str::to_string)
            .collect::<Vec<_>>();
        let result = serde_json::to_value(mcp_tools_list_result_for_boundary(
            &boundary,
            crate::cell_graph_boundary::CellRole::Owner,
            &token_scopes,
            None,
            &[],
        ))
        .expect("desktop tools list serializes");
        let tools = result["tools"].as_array().expect("tools");

        assert_eq!(tools.len(), 84, "search joined 2026-12-04");
        assert!(tools.iter().any(|tool| tool["name"] == "read_document"));
        assert!(tools.iter().any(|tool| tool["name"] == "write_document"));
    }

    #[test]
    fn cell_catalog_omits_profile_lifecycle_host_file_and_service_effect_tools() {
        let boundary = crate::cell_graph_boundary::CellGraphBoundary::for_test(Some("graph-a"));
        let token_scopes = crate::loopback_scope_catalog::loopback_scope_keys()
            .into_iter()
            .map(str::to_string)
            .collect::<Vec<_>>();
        let result = serde_json::to_value(mcp_tools_list_result_for_boundary(
            &boundary,
            crate::cell_graph_boundary::CellRole::Owner,
            &token_scopes,
            None,
            &[],
        ))
        .expect("cell tools list serializes");
        let names = result["tools"]
            .as_array()
            .expect("tools")
            .iter()
            .filter_map(|tool| tool["name"].as_str())
            .collect::<BTreeSet<_>>();

        // 73 since 2026-12-02: find_replace and refresh_wires had no class in
        // the boundary policy and were kept out of a cell as unclassified;
        // both are graph-scoped and are listed now.
        assert_eq!(names.len(), 74, "search joined 2026-12-04");
        assert!(names.contains("find_replace"));
        assert!(names.contains("refresh_wires"));
        for denied in [
            "create_graph",
            "duplicate_graph",
            "get_user_location",
            "list_graphs",
            "manage_graph",
            "upload_artifact",
        ] {
            assert!(!names.contains(denied));
        }
        assert!(names.contains("read_document"));
        assert!(names.contains("get_job_status"));
        assert!(names.contains("check_document"));
        assert!(names.contains("set_home_graph"));
    }

    #[test]
    fn named_sophia_profiles_match_day_one_tool_surfaces() {
        use crate::loopback_token_grants::{ANGEL_MCP_TOOLS, HIVEMIND_MCP_TOOLS, LITE_MCP_TOOLS};

        let boundary = crate::cell_graph_boundary::CellGraphBoundary::for_test(None);
        let grant = crate::loopback_token_grants::session_all_token_grant();
        for (profile_id, expected) in [
            ("read-only", LITE_MCP_TOOLS),
            ("angel-code", LITE_MCP_TOOLS),
            ("angel-graph", ANGEL_MCP_TOOLS),
            ("hivemind", HIVEMIND_MCP_TOOLS),
        ] {
            let profile = grant
                .grant_profiles
                .iter()
                .find(|profile| profile.id == profile_id)
                .expect("grant profile");
            let scopes = profile
                .scopes
                .iter()
                .map(|scope| (*scope).to_string())
                .collect::<Vec<_>>();
            let result = serde_json::to_value(mcp_tools_list_result_for_boundary(
                &boundary,
                crate::cell_graph_boundary::CellRole::Owner,
                &scopes,
                Some(profile_id),
                &[],
            ))
            .expect("tools list serializes");
            let actual = result["tools"]
                .as_array()
                .expect("tools")
                .iter()
                .filter_map(|tool| tool["name"].as_str())
                .collect::<BTreeSet<_>>();
            let expected = expected.iter().copied().collect::<BTreeSet<_>>();
            assert_eq!(actual, expected, "profile {profile_id}");
        }
    }

    /// What a key of this profile is shown.
    fn listed_for(profile_id: &str) -> Vec<serde_json::Value> {
        let boundary = crate::cell_graph_boundary::CellGraphBoundary::for_test(None);
        let grant = crate::loopback_token_grants::session_all_token_grant();
        let profile = grant.grant_profiles.iter().find(|profile| profile.id == profile_id).expect("grant profile");
        let scopes = profile.scopes.iter().map(|scope| (*scope).to_string()).collect::<Vec<_>>();
        mcp_tools_list_result_for_boundary(&boundary, crate::cell_graph_boundary::CellRole::Owner, &scopes, Some(profile_id), &[]).tools
    }

    /// Every schema object in a listed schema: (path, the object).
    fn schema_objects<'a>(schema: &'a serde_json::Value, path: String, out: &mut Vec<(String, &'a serde_json::Value)>) {
        if schema.get("properties").is_some() {
            out.push((path.clone(), schema));
        }
        for (name, property) in schema.get("properties").and_then(serde_json::Value::as_object).into_iter().flatten() {
            schema_objects(property, format!("{path}.{name}"), out);
        }
        if let Some(items) = schema.get("items") {
            schema_objects(items, format!("{path}[]"), out);
        }
    }

    #[test]
    fn a_listed_tool_shows_each_parameter_under_one_spelling() {
        let catalog = mcp_tools_list_result().tools;
        let listed = listed_for("developer");
        assert_eq!(listed.len(), catalog.len(), "the developer profile is shown every tool");
        let (mut shown, mut in_catalog) = (0usize, 0usize);
        for tool in &listed {
            let name = tool["name"].as_str().unwrap();
            let full = catalog.iter().find(|entry| entry["name"] == name).unwrap();
            in_catalog += full["inputSchema"]["properties"].as_object().map_or(0, |p| p.len());
            let mut objects = Vec::new();
            schema_objects(&tool["inputSchema"], name.to_string(), &mut objects);
            for (path, object) in objects {
                let properties = object["properties"].as_object().unwrap();
                let mut seen = BTreeSet::new();
                for (parameter, property) in properties {
                    assert!(seen.insert(spelling_key(parameter)), "{path}: {parameter} is shown under two spellings");
                    assert!(!is_second_spelling(property), "{path}.{parameter} is shown with a compatibility spelling's text");
                    assert!(property.get("x-garden-alias-for").is_none(), "{path}.{parameter} is an alias and is shown");
                }
                for required in object["required"].as_array().into_iter().flatten().filter_map(serde_json::Value::as_str) {
                    assert!(properties.contains_key(required), "{path}: required {required} is not a parameter that is shown");
                }
            }
            // Nothing is invented: every top-level name shown is a name the catalog accepts.
            for parameter in tool["inputSchema"]["properties"].as_object().into_iter().flatten().map(|(parameter, _)| parameter) {
                assert!(full["inputSchema"]["properties"].get(parameter).is_some(), "{name}.{parameter} is not in the catalog");
            }
            shown += tool["inputSchema"]["properties"].as_object().map_or(0, |p| p.len());
        }
        assert!(shown * 10 < in_catalog * 8, "second spellings were a quarter of the list: {shown} shown of {in_catalog}");
        // No name that is not shown appears anywhere in a listed schema, in any keyword.
        for tool in &listed {
            let shown: BTreeSet<&str> = tool["inputSchema"]["properties"].as_object().into_iter().flatten().map(|(name, _)| name.as_str()).collect();
            fn required_names<'a>(value: &'a serde_json::Value, out: &mut Vec<&'a str>) {
                match value {
                    serde_json::Value::Object(object) => {
                        for (key, inner) in object {
                            if key == "required" {
                                out.extend(inner.as_array().into_iter().flatten().filter_map(serde_json::Value::as_str));
                            } else if key != "properties" && key != "items" {
                                required_names(inner, out);
                            }
                        }
                    }
                    serde_json::Value::Array(items) => items.iter().for_each(|inner| required_names(inner, out)),
                    _ => {}
                }
            }
            let mut named = Vec::new();
            required_names(&tool["inputSchema"], &mut named);
            for name in named {
                assert!(shown.contains(name), "{}: a constraint names {name}, which is not shown", tool["name"]);
            }
        }
        // write_document said "graph_id or graphId", "document_id or documentId", "content or tiptapJson or tiptap_json".
        let write = &listed.iter().find(|tool| tool["name"] == "write_document").unwrap()["inputSchema"];
        assert_eq!(write["required"], serde_json::json!(["graphId", "documentId"]));
        assert_eq!(write["allOf"], serde_json::json!([{ "oneOf": [{ "required": ["content"] }, { "required": ["tiptapJson"] }] }]));
        // The parameters keep the order the catalog wrote them in.
        let wires = listed.iter().find(|tool| tool["name"] == "create_wires").unwrap();
        let order: Vec<&String> = wires["inputSchema"]["properties"].as_object().unwrap().keys().collect();
        assert_eq!(order[..4], ["graphId", "sourceDocumentId", "sourceBlockId", "sourceMarkId"], "{order:?}");
        // The spelling that was required under an underscore is shown, and required, in camelCase.
        let rename = listed.iter().find(|tool| tool["name"] == "rename").unwrap();
        assert_eq!(rename["inputSchema"]["required"], serde_json::json!(["graphId", "entityType", "newName"]));
        let update = listed.iter().find(|tool| tool["name"] == "update_blocks").unwrap();
        let edit = &update["inputSchema"]["properties"]["edits"]["items"];
        assert_eq!(edit["required"], serde_json::json!(["blockId", "attrs"]));
        assert!(edit["properties"].get("attributes").is_none() && edit["properties"].get("block_id").is_none(), "{edit}");
    }

    #[test]
    fn the_wire_kinds_are_written_in_one_place() {
        let kinds = crate::wire_predicates::builtin_wire_predicates();
        assert_eq!(kinds.len(), 14);
        // No source file that offers kinds to a model spells one out.
        for (file, text) in [("mcp_tool_catalog.json", include_str!("mcp_tool_catalog.json")), ("mcp_kits.rs", include_str!("mcp_kits.rs"))] {
            for (name, _, _) in &kinds {
                // Five of the names are words no description uses for anything
                // else, and a typed list of kinds would hold them. (requires,
                // contains and the like are ordinary English in many
                // descriptions; contradicts is also a field of a memory
                // record; relatedTo is named in prose as the fallback.)
                if !["flowsInto", "intensifiesWith", "consequenceOf", "exemplifies", "qualifies"].contains(name) {
                    continue;
                }
                let typed = text.match_indices(name).any(|(at, _)| {
                    let before = text[..at].chars().next_back();
                    let after = text[at + name.len()..].chars().next();
                    !before.is_some_and(|c| c.is_alphanumeric() || c == '_') && !after.is_some_and(|c| c.is_alphanumeric() || c == '_')
                });
                // The kits' own tests are below a marker and may name kinds.
                let in_tests_only = file == "mcp_kits.rs" && !text.split("#[cfg(test)]").next().unwrap_or_default().contains(name);
                assert!(!typed || in_tests_only, "{file} spells the wire kind {name}: take it from wire_predicates");
            }
        }
        // What is served names all fourteen, grouped as the central list groups them.
        let listed = listed_for("developer");
        let wires = listed.iter().find(|tool| tool["name"] == "create_wires").unwrap();
        let description = wires["description"].as_str().unwrap();
        assert!(!description.contains('{'), "a placeholder was left in: {description}");
        assert!(description.contains("What makes B real or possible? grounds, requires, enables, exemplifies."), "{description}");
        assert!(description.contains("How are A and B ordered or arranged? contains, precedes, consequenceOf."), "{description}");
        assert!(description.contains("Only when no closer word fits: relatedTo."), "{description}");
        let parameter = wires["inputSchema"]["properties"]["predicate"]["description"].as_str().unwrap();
        assert_eq!(parameter, format!("One of: {}. Absent means relatedTo.", crate::wire_predicates::wire_predicate_names()));
        for kit in [crate::mcp_kits::Kit::Minimal, crate::mcp_kits::Kit::Compact] {
            let tools = crate::mcp_kits::tools(kit, &[]);
            let link = tools.iter().find(|tool| tool["name"] == "wire_link").unwrap();
            assert!(link["description"].as_str().unwrap().ends_with(&crate::wire_predicates::wire_kinds_by_question()), "{link}");
            let offered: Vec<&str> = link["inputSchema"]["properties"]["kind"]["enum"].as_array().unwrap().iter().filter_map(serde_json::Value::as_str).collect();
            assert_eq!(offered, kinds.iter().map(|(name, _, _)| *name).collect::<Vec<_>>());
        }
    }

    #[test]
    fn a_key_is_shown_only_the_parameters_it_may_use() {
        let parameters = |profile: &str, tool: &str| -> Vec<String> {
            listed_for(profile).iter().find(|entry| entry["name"] == tool).unwrap()["inputSchema"]["properties"].as_object().unwrap().keys().cloned().collect()
        };
        let ordinary = parameters("garden", "delete");
        assert!(!ordinary.iter().any(|name| ["agent", "hard", "force"].contains(&name.as_str())), "{ordinary:?}");
        assert_eq!(ordinary.len(), 11, "{ordinary:?}");
        let developer = parameters("developer", "delete");
        assert!(developer.contains(&"agent".to_string()) && developer.contains(&"hard".to_string()) && !developer.contains(&"force".to_string()), "{developer:?}");
        assert!(parameters("hivemind", "read_diary").contains(&"agent".to_string()), "whose Diary to read is a choice");
        assert!(!parameters("hivemind", "value").iter().any(|name| name == "atMs" || name == "valuationEventId"));
        // No key is shown `force` on any tool.
        for tool in listed_for("developer") {
            assert!(tool["inputSchema"]["properties"].get("force").is_none(), "{}", tool["name"]);
        }
    }

    #[test]
    fn both_spellings_are_still_accepted_after_only_one_is_shown() {
        for arguments in [
            serde_json::json!({"graph_id": "g", "entity_type": "document", "entity_id": "d", "new_name": "n"}),
            serde_json::json!({"graphId": "g", "entityType": "document", "entityId": "d", "newName": "n"}),
        ] {
            assert_eq!(crate::mcp_argument_schema::validate_argument_values("rename", &arguments), Ok(()), "{arguments}");
        }
    }

    #[test]
    fn the_list_opens_with_the_geist_and_keeps_like_with_like() {
        let names: Vec<String> = listed_for("garden").iter().filter_map(|tool| tool["name"].as_str().map(str::to_string)).collect();
        let at = |name: &str| names.iter().position(|listed| listed == name).unwrap_or_else(|| panic!("{name} is listed"));
        assert_eq!(names[0], "attune");
        assert!(at("sing") < at("get_workspace") && at("get_workspace") < at("read_document"));
        assert!(at("read_document") < at("write_document") && at("write_document") < at("create_wires"));
        assert_eq!(at("get_wires"), at("create_wires") + 1, "tools about one thing stand together");
        // Every tool the profile had is still there, once.
        let unique: BTreeSet<&String> = names.iter().collect();
        assert_eq!(unique.len(), names.len());
        // A tool with no place in the order is not lost: it comes after the placed ones.
        let developer: Vec<String> = listed_for("developer").iter().filter_map(|tool| tool["name"].as_str().map(str::to_string)).collect();
        assert_eq!(developer.len(), mcp_tools_list_result().tools.len());
        assert!(developer.iter().position(|name| name == "sparql_query").unwrap() > developer.iter().position(|name| name == "duplicate_graph").unwrap());
    }

    #[test]
    fn named_profiles_repeat_the_allowlist_at_call_time() {
        assert!(mcp_tool_allowed_for_grant_profile(
            "read_document",
            Some("hivemind")
        ));
        assert!(mcp_tool_allowed_for_grant_profile(
            "delete",
            Some("hivemind")
        ));
        assert!(!mcp_tool_allowed_for_grant_profile(
            "crdt_operation",
            Some("hivemind")
        ));
        assert!(!mcp_tool_allowed_for_grant_profile(
            "rdf_load",
            Some("hivemind")
        ));
        assert!(mcp_tool_allowed_for_grant_profile("crdt_operation", None));
    }

    #[test]
    fn scoped_catalog_hides_ungranted_tools_but_keeps_allowed_reads() {
        let scopes = vec![
            "mcp.tools.read".to_string(),
            "mcp.tools.call".to_string(),
            "documents.read".to_string(),
        ];

        assert!(mcp_tool_visible_for_scopes("read_document", &scopes));
        assert!(!mcp_tool_visible_for_scopes("write_document", &scopes));
        assert!(!mcp_tool_visible_for_scopes("delete_document", &scopes));
    }

    #[test]
    fn catalog_is_empty_without_mcp_call_authority() {
        let scopes = vec!["mcp.tools.read".to_string(), "documents.read".to_string()];

        assert!(!mcp_tool_visible_for_scopes("read_document", &scopes));
    }

    #[test]
    fn crdt_operation_is_visible_only_when_a_full_operation_scope_set_is_granted() {
        let document_write = vec![
            "mcp.tools.call".to_string(),
            "documents.write.crdt".to_string(),
        ];
        let no_operation_authority =
            vec!["mcp.tools.call".to_string(), "documents.read".to_string()];

        assert!(mcp_tool_visible_for_scopes(
            "crdt_operation",
            &document_write
        ));
        assert!(!mcp_tool_visible_for_scopes(
            "crdt_operation",
            &no_operation_authority
        ));
    }
}
