//! Geist defaults per grant profile ("Sophia Mu — spec (2026-09-30)"): an agent
//! level's reading budget belongs to its credential, not to what its prompt
//! remembers to pass. The dispatcher applies these before a handler runs.
//! Each is a default only: a caller that asks for another number gets it
//! (Eschaton, 2026-12-04: Mu's numbers were ceilings until then).
use serde_json::{json, Value};

struct GeistDefault {
    profile: &'static str,
    tool: &'static str,
    /// Accepted spellings; the first is canonical.
    keys: &'static [&'static str],
    /// Used when the caller passes nothing.
    value: u64,
}

/// Mu's numbers are guesses on the record (the spec), to tune after a week of
/// Mu reads.
const GEIST_DEFAULTS: &[GeistDefault] = &[
    GeistDefault { profile: "mu", tool: "recall", keys: &["limit"], value: 2 },
    GeistDefault { profile: "mu", tool: "recall", keys: &["diaryLimit", "diary_limit"], value: 8 },
    // 0.75 stanza: her Diary is read by when it was written, in house tokens.
    GeistDefault { profile: "mu", tool: "recall", keys: &["diaryWindowTokens"], value: 750_000 },
    GeistDefault { profile: "mu", tool: "get_important_blocks", keys: &["limit"], value: 5 },
    GeistDefault { profile: "mu", tool: "attune", keys: &["recallLimit"], value: 2 },
    GeistDefault { profile: "mu", tool: "attune", keys: &["diaryLimit"], value: 8 },
    GeistDefault { profile: "mu", tool: "attune", keys: &["diaryWindowTokens"], value: 750_000 },
    GeistDefault { profile: "mu", tool: "attune", keys: &["importantLimit"], value: 5 },
    // How many notes recall shows when not told (Eschaton, 2026-12-04): the
    // full list 8 (the tool's own default), compact 6, minimal 4.
    // attune shows as many as recall, in each instance (Mu: 2 and 2 above).
    GeistDefault { profile: "compact", tool: "recall", keys: &["limit"], value: 6 },
    GeistDefault { profile: "compact", tool: "attune", keys: &["recallLimit"], value: 6 },
    GeistDefault { profile: "minimal", tool: "recall", keys: &["limit"], value: 4 },
    GeistDefault { profile: "minimal", tool: "attune", keys: &["recallLimit"], value: 4 },
];

pub(crate) fn apply_profile_geist_defaults(
    tool: &str,
    arguments: &mut Value,
    grant_profile_id: Option<&str>,
) {
    let Some(profile) = grant_profile_id else {
        return;
    };
    let Some(object) = arguments.as_object_mut() else {
        return;
    };
    for rule in GEIST_DEFAULTS
        .iter()
        .filter(|rule| rule.profile == profile && rule.tool == tool)
    {
        // Only a caller that asked for nothing (no spelling, or null) gets the
        // default. Anything asked is left as sent, so a wrong value or two
        // spellings that disagree are refused by name like on any other key.
        let asked = rule.keys.iter().any(|key| object.get(*key).is_some_and(|value| !value.is_null()));
        if !asked {
            for key in rule.keys {
                object.remove(*key);
            }
            object.insert(rule.keys[0].to_string(), json!(rule.value));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mu_gets_its_reading_budget_by_default() {
        let mut recall = json!({"graph_id": "g"});
        apply_profile_geist_defaults("recall", &mut recall, Some("mu"));
        assert_eq!(recall, json!({"graph_id": "g", "limit": 2, "diaryLimit": 8, "diaryWindowTokens": 750_000}));
        let mut blocks = json!({});
        apply_profile_geist_defaults("get_important_blocks", &mut blocks, Some("mu"));
        assert_eq!(blocks["limit"], 5);
    }

    #[test]
    fn a_kit_reads_fewer_notes_unless_it_asks_for_more() {
        for (profile, shown) in [("compact", 6), ("minimal", 4)] {
            let mut recall = json!({});
            apply_profile_geist_defaults("recall", &mut recall, Some(profile));
            assert_eq!(recall["limit"], shown, "{profile}");
            let mut more = json!({"limit": 12});
            apply_profile_geist_defaults("recall", &mut more, Some(profile));
            assert_eq!(more["limit"], 12, "{profile}");
        }
        for profile in [None, Some("garden"), Some("hivemind")] {
            let mut recall = json!({});
            apply_profile_geist_defaults("recall", &mut recall, profile);
            assert!(recall.get("limit").is_none(), "{profile:?}: the tool's own 8");
        }
    }

    #[test]
    fn what_is_asked_is_left_as_sent() {
        let mut narrow = json!({"limit": 1, "diary_limit": 3});
        apply_profile_geist_defaults("recall", &mut narrow, Some("mu"));
        assert_eq!(narrow, json!({"limit": 1, "diary_limit": 3, "diaryWindowTokens": 750_000}));
        let mut wide = json!({"limit": 50, "diaryLimit": 40});
        apply_profile_geist_defaults("recall", &mut wide, Some("mu"));
        assert_eq!(wide, json!({"limit": 50, "diaryLimit": 40, "diaryWindowTokens": 750_000}), "Mu may ask for more");
        // A wrong value, or two spellings that disagree, reach validation as sent.
        for sent in [json!({"limit": "eight"}), json!({"limit": -1}), json!({"diaryLimit": 40, "diary_limit": 20})] {
            let mut call = sent.clone();
            apply_profile_geist_defaults("recall", &mut call, Some("mu"));
            for (key, value) in sent.as_object().unwrap() {
                assert_eq!(&call[key], value, "{sent}");
            }
        }
        // null is a placeholder: the default.
        let mut placeholder = json!({"limit": null});
        apply_profile_geist_defaults("recall", &mut placeholder, Some("mu"));
        assert_eq!(placeholder["limit"], 2);
    }

    #[test]
    fn other_profiles_and_tools_are_untouched() {
        for profile in [None, Some("hivemind"), Some("read-only")] {
            let mut recall = json!({"limit": 50});
            apply_profile_geist_defaults("recall", &mut recall, profile);
            assert_eq!(recall, json!({"limit": 50}));
        }
        let mut read = json!({"limit": 50});
        apply_profile_geist_defaults("read_blocks", &mut read, Some("mu"));
        assert_eq!(read, json!({"limit": 50}));
    }
}
