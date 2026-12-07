//! Parameters that only some keys may use.
//!
//! A key's profile already decides which TOOLS it has. This decides, for a
//! tool it has, which PARAMETERS it may use (Eschaton, 2026-12-04). A gated
//! parameter is not shown in the tool list to a key that cannot use it, and a
//! call that sends it anyway is refused by name: it is never silently dropped,
//! because a model that sent it believes it took effect.
//!
//! Who may use a gated parameter: the owner, and a developer key. The owner
//! is the caller with no key (the app's own token). A key with no profile is
//! not the owner: one made with custom scopes has none.
//!
//! One parameter is retired for every key: `force`. With no `expectedRevision`
//! the staleness check does not run, so `force` adds nothing a caller cannot
//! have by sending no revision. It is no longer shown; a call that still
//! sends it works as before.

use serde_json::Value;

/// When a gated parameter counts as used.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum When {
    /// Sent at all (and not null).
    Present,
    /// Sent as `false`. The default is `true`, and saying so is not a use.
    False,
    /// Names an author other than the key's own. A key that signs its own
    /// name has asked for nothing.
    AnotherAuthor,
}

/// (tool, or "*" for every tool; parameter; when it counts; why it is gated).
const GATED: &[(&str, &str, When, &str)] = &[
    ("*", "agent", When::AnotherAuthor, "it signs a write with another author's name"),
    // A comment carries its own author text beside the recorded writer.
    ("edit_comment", "author", When::AnotherAuthor, "it signs a comment with another author's name"),
    ("delete", "hard", When::False, "it keeps what a delete would remove"),
    ("*", "atMs", When::Present, "it sets the time a record claims"),
    ("*", "valuationEventId", When::Present, "it names a stored valuation event"),
    ("create_graph", "graphIncarnation", When::Present, "it sets a graph's identity"),
];

/// Where `agent` is not a signature: it chooses whose Diary to read.
const AGENT_IS_A_CHOICE: &[&str] = &["read_diary"];

/// Shown to no key, and still accepted.
const RETIRED: &[&str] = &["force"];

fn spelling_key(name: &str) -> String {
    name.chars().filter(|c| *c != '_').flat_map(char::to_lowercase).collect()
}

/// The owner (the caller with no key) and a developer key.
pub(crate) fn may_use_gated(grant_profile_id: Option<&str>, is_owner: bool) -> bool {
    is_owner || grant_profile_id == Some(crate::loopback_token_grants::DEVELOPER_PROFILE_ID)
}

fn gate_for(tool: &str, parameter: &str) -> Option<(When, &'static str)> {
    let key = spelling_key(parameter);
    if key == "agent" && AGENT_IS_A_CHOICE.contains(&tool) {
        return None;
    }
    GATED
        .iter()
        .find(|(gated_tool, gated, _, _)| (*gated_tool == "*" || *gated_tool == tool) && spelling_key(gated) == key)
        .map(|(_, _, when, why)| (*when, *why))
}

/// Take out of a shown schema what this key is not shown.
pub(crate) fn hide_from_list(tool: &str, schema: &mut Value, grant_profile_id: Option<&str>, is_owner: bool) {
    let open = may_use_gated(grant_profile_id, is_owner);
    let Some(properties) = schema.get_mut("properties").and_then(Value::as_object_mut) else {
        return;
    };
    properties.retain(|parameter, _| {
        let retired = RETIRED.iter().any(|name| spelling_key(name) == spelling_key(parameter));
        !retired && (open || gate_for(tool, parameter).is_none())
    });
}

/// Refuse a call that uses a parameter its key may not use. `own_name` is the
/// agent name the key writes as, when it has one. A gated parameter is looked
/// for in the call's own arguments and in each entry of a list of records
/// the call carries (`valuations`, `wires`, `records`), where a handler reads
/// the same name.
pub(crate) fn check_call(
    tool: &str,
    arguments: &Value,
    grant_profile_id: Option<&str>,
    is_owner: bool,
    own_name: Option<&str>,
) -> Result<(), String> {
    if may_use_gated(grant_profile_id, is_owner) {
        return Ok(());
    }
    check_object(tool, arguments, own_name)?;
    for entries in arguments.as_object().into_iter().flatten().filter_map(|(_, value)| value.as_array()) {
        for entry in entries.iter().filter(|entry| entry.is_object()) {
            check_object(tool, entry, own_name)?;
        }
    }
    Ok(())
}

fn check_object(tool: &str, arguments: &Value, own_name: Option<&str>) -> Result<(), String> {
    for (parameter, value) in arguments.as_object().into_iter().flatten() {
        let Some((when, why)) = gate_for(tool, parameter) else { continue };
        let used = match when {
            When::Present => !value.is_null(),
            When::False => value == &Value::Bool(false),
            // A name is a key's own whatever its capitals.
            When::AnotherAuthor => value
                .as_str()
                .map(str::trim)
                .is_some_and(|name| !name.is_empty() && !own_name.is_some_and(|own| own.eq_ignore_ascii_case(name))),
        };
        if used {
            let how = match when {
                When::AnotherAuthor => match own_name {
                    Some(own) => format!("This key writes as {own}; leave {parameter} out and the write is signed with that name."),
                    None => format!("Leave {parameter} out."),
                },
                _ => format!("Leave {parameter} out."),
            };
            return Err(format!(
                "{tool} was not run: {parameter} is for developer keys ({why}). {how} Nothing was changed."
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_the_owner_and_a_developer_key_use_a_gated_parameter() {
        assert!(may_use_gated(None, true), "the owner");
        assert!(may_use_gated(Some("developer"), false));
        assert!(!may_use_gated(None, false), "a key with no profile is not the owner");
        for profile in ["garden", "hivemind", "mu", "angel-graph", "read-only", "compact", "minimal"] {
            assert!(!may_use_gated(Some(profile), false), "{profile}");
        }
    }

    #[test]
    fn a_key_may_sign_its_own_name_and_no_other() {
        let own = Some("gamma");
        assert_eq!(check_call("write_document", &json!({"documentId": "d", "agent": "gamma"}), Some("hivemind"), false, own), Ok(()));
        assert_eq!(check_call("write_document", &json!({"documentId": "d", "agent": null}), Some("hivemind"), false, own), Ok(()));
        let refused = check_call("write_document", &json!({"documentId": "d", "agent": "beta"}), Some("hivemind"), false, own).unwrap_err();
        assert_eq!(
            refused,
            "write_document was not run: agent is for developer keys (it signs a write with another author's name). This key writes as gamma; leave agent out and the write is signed with that name. Nothing was changed."
        );
        // The owner and a developer key may, and the record keeps who it came through.
        assert_eq!(check_call("write_document", &json!({"agent": "beta"}), None, true, None), Ok(()));
        assert_eq!(check_call("write_document", &json!({"agent": "beta"}), Some("developer"), false, Some("rig")), Ok(()));
        // Whose Diary to read is a choice, not a signature.
        assert_eq!(check_call("read_diary", &json!({"agent": "mu"}), Some("hivemind"), false, own), Ok(()));
        assert!(check_call("diary", &json!({"entry": "x", "agent": "mu"}), Some("hivemind"), false, own).is_err());
    }

    #[test]
    fn the_other_gated_parameters_are_refused_by_name_in_either_spelling() {
        let own = Some("gamma");
        assert_eq!(check_call("delete", &json!({"type": "documents", "hard": true}), Some("garden"), false, own), Ok(()), "the default, said aloud");
        assert!(check_call("delete", &json!({"type": "documents", "hard": false}), Some("garden"), false, own).unwrap_err().contains("hard is for developer keys"));
        assert!(check_call("value", &json!({"importance": 3, "at_ms": 5}), Some("garden"), false, own).unwrap_err().contains("at_ms is for developer keys"));
        assert!(check_call("value", &json!({"importance": 3, "atMs": 5}), Some("garden"), false, own).is_err());
        assert!(check_call("value", &json!({"importance": 3, "valuationEventId": "e"}), Some("hivemind"), false, own).is_err());
        assert!(check_call("create_graph", &json!({"graphId": "g", "graph_incarnation": "i"}), Some("garden"), false, own).is_err());
        // `hard` on another tool is that tool's own business.
        assert_eq!(check_call("manage_graph", &json!({"hard": false}), Some("garden"), false, own), Ok(()));
        // Inside a list of records the call carries, the same names are gated.
        let nested = check_call("value", &json!({"valuations": [{"blockId": "b", "importance": 3, "valuation_event_id": "e"}]}), Some("hivemind"), false, own).unwrap_err();
        assert!(nested.contains("valuation_event_id is for developer keys"), "{nested}");
        assert_eq!(check_call("value", &json!({"valuations": [{"blockId": "b", "importance": 3}]}), Some("hivemind"), false, own), Ok(()));
        assert!(check_call("create_wires", &json!({"wires": [{"sourceDocumentId": "a", "agent": "beta"}]}), Some("hivemind"), false, own).is_err());
        // A key with no profile is held to the gate like any other key.
        assert!(check_call("value", &json!({"importance": 3, "atMs": 5}), None, false, own).is_err());
        // A comment's author text is the key's own name, whatever its capitals.
        assert_eq!(check_call("edit_comment", &json!({"action": "set", "author": "Gamma"}), Some("hivemind"), false, own), Ok(()));
        assert!(check_call("edit_comment", &json!({"action": "set", "author": "Eschaton"}), Some("hivemind"), false, own).unwrap_err().contains("author is for developer keys"));
        // The retired parameter is still accepted.
        assert_eq!(check_call("write_document", &json!({"force": true}), Some("garden"), false, own), Ok(()));
    }

    #[test]
    fn the_list_shows_a_key_only_what_it_may_use() {
        let schema = || json!({"properties": {"type": {}, "graphId": {}, "hard": {}, "cascade": {}, "expectedRevision": {}, "force": {}, "agent": {}}});
        let names = |schema: &Value| schema["properties"].as_object().unwrap().keys().cloned().collect::<Vec<_>>();
        let mut ordinary = schema();
        hide_from_list("delete", &mut ordinary, Some("garden"), false);
        assert_eq!(names(&ordinary), ["type", "graphId", "cascade", "expectedRevision"]);
        let mut developer = schema();
        hide_from_list("delete", &mut developer, Some("developer"), false);
        assert_eq!(names(&developer), ["type", "graphId", "hard", "cascade", "expectedRevision", "agent"], "force is shown to no one");
        let mut diary = json!({"properties": {"agent": {}, "limit": {}}});
        hide_from_list("read_diary", &mut diary, Some("hivemind"), false);
        assert_eq!(names(&diary), ["agent", "limit"]);
    }
}
