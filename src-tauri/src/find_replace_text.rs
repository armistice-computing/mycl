//! Finding and replacing text inside one block's text, for find and replace
//! across a graph (contract: graph document "Find and replace across a graph
//! — backend contract (2026-11-24)").
//!
//! This module knows nothing of documents or the CRDT. It takes the text of a
//! block and says where the matches are and what each becomes. Positions are
//! UTF-16 code units, because that is what the block editor's insert and
//! delete operations count in.

use regex::{Regex, RegexBuilder};
use serde::Serialize;
use serde_json::{json, Value};

/// The longest pattern accepted, in bytes.
const MAX_PATTERN_BYTES: usize = 2_000;
/// The compiled-size limit handed to the regex engine. A pattern that needs
/// more is refused with the engine's own message.
const REGEX_SIZE_LIMIT: usize = 4 * 1024 * 1024;

/// What to look for.
#[derive(Debug, Clone)]
pub(crate) struct FindSpec {
    regex: Regex,
    /// The same pattern for searching bytes that are not all text (a saved
    /// state, a store's file). It matches the same words wherever the bytes
    /// are valid UTF-8.
    bytes: regex::bytes::Regex,
    /// True when the pattern was given as a regular expression. A literal
    /// pattern's replacement is used as written; a regular expression's
    /// replacement may name groups (`$1`, `${name}`).
    is_regex: bool,
}

/// One match in a block's text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TextMatch {
    /// Start of the match, in UTF-16 code units from the start of the block.
    pub(crate) offset: usize,
    /// Length of the match, in UTF-16 code units.
    pub(crate) length: usize,
    /// The matched text.
    pub(crate) text: String,
    /// What the match becomes, when a replacement was given.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) replacement: Option<String>,
    /// Up to 40 characters before the match.
    pub(crate) before: String,
    /// Up to 40 characters after the match.
    pub(crate) after: String,
}

impl FindSpec {
    /// Build a spec. A literal `find` matches exactly what it says. With
    /// `whole_word`, a match must begin and end at a word boundary.
    ///
    /// The engine is the Rust `regex` crate: its running time is linear in
    /// the text, and it has no look-around and no backreferences.
    pub(crate) fn new(
        find: &str,
        is_regex: bool,
        case_sensitive: bool,
        whole_word: bool,
    ) -> Result<Self, String> {
        if find.is_empty() {
            return Err("find_replace: find must not be empty".to_string());
        }
        if find.len() > MAX_PATTERN_BYTES {
            return Err(format!(
                "find_replace: find is longer than {MAX_PATTERN_BYTES} bytes"
            ));
        }
        let core = if is_regex {
            find.to_string()
        } else {
            regex::escape(find)
        };
        let pattern = if whole_word {
            format!(r"\b(?:{core})\b")
        } else {
            core
        };
        let regex = RegexBuilder::new(&pattern)
            .case_insensitive(!case_sensitive)
            .multi_line(true)
            .size_limit(REGEX_SIZE_LIMIT)
            .build()
            .map_err(|error| format!("find_replace: the pattern is not valid: {error}"))?;
        if regex.is_match("") {
            return Err(
                "find_replace: the pattern matches empty text, so it would match everywhere"
                    .to_string(),
            );
        }
        let bytes = regex::bytes::RegexBuilder::new(&pattern)
            .case_insensitive(!case_sensitive)
            .multi_line(true)
            .size_limit(REGEX_SIZE_LIMIT)
            .build()
            .map_err(|error| format!("find_replace: the pattern is not valid: {error}"))?;
        Ok(Self { regex, bytes, is_regex })
    }

    /// How many matches `bytes` holds. For the proof search, which reads
    /// files whole and does not need to know where a match is.
    pub(crate) fn count_in_bytes(&self, bytes: &[u8]) -> usize {
        self.bytes.find_iter(bytes).count()
    }

    /// How many matches `text` holds.
    pub(crate) fn count_in_text(&self, text: &str) -> usize {
        self.regex.find_iter(text).count()
    }

    /// Whether `text` holds a match. For picking candidate documents.
    pub(crate) fn is_match(&self, text: &str) -> bool {
        self.regex.is_match(text)
    }

    /// `text` with every match replaced. For a single line such as a title.
    pub(crate) fn replace_all(&self, text: &str, replacement: &str) -> String {
        if self.is_regex {
            self.regex.replace_all(text, replacement).into_owned()
        } else {
            self.regex.replace_all(text, regex::NoExpand(replacement)).into_owned()
        }
    }

    /// Every match in `text`, in order, none overlapping. With a
    /// `replacement`, each match also says what it becomes.
    pub(crate) fn matches(&self, text: &str, replacement: Option<&str>) -> Vec<TextMatch> {
        let mut found = Vec::new();
        // UTF-16 position of `byte_cursor`, advanced as matches are met, so
        // the whole pass counts each character once.
        let mut byte_cursor = 0usize;
        let mut utf16_cursor = 0usize;
        for captures in self.regex.captures_iter(text) {
            let Some(whole) = captures.get(0) else { continue };
            if whole.as_str().is_empty() {
                continue;
            }
            utf16_cursor += utf16_len(&text[byte_cursor..whole.start()]);
            let offset = utf16_cursor;
            let length = utf16_len(whole.as_str());
            utf16_cursor += length;
            byte_cursor = whole.end();
            let replacement = replacement.map(|replacement| {
                if self.is_regex {
                    let mut expanded = String::new();
                    captures.expand(replacement, &mut expanded);
                    expanded
                } else {
                    replacement.to_string()
                }
            });
            found.push(TextMatch {
                offset,
                length,
                text: whole.as_str().to_string(),
                replacement,
                before: last_chars(&text[..whole.start()], 40),
                after: first_chars(&text[whole.end()..], 40),
            });
        }
        found
    }
}

/// The block editor's operations that carry out `matches`, as the JSON list
/// `block.editText` takes. Each match is one delete and one insert at the
/// same place; the insert takes the formatting of the text it replaces. The
/// editor applies a list from the highest offset down, so earlier positions
/// stay true while later ones are changed.
pub(crate) fn edit_operations(matches: &[TextMatch]) -> Value {
    let mut operations = Vec::with_capacity(matches.len() * 2);
    for found in matches {
        let Some(replacement) = found.replacement.as_deref() else {
            continue;
        };
        if !replacement.is_empty() {
            operations.push(json!({
                "type": "insert",
                "offset": found.offset,
                "text": replacement,
                "inheritFormat": true,
            }));
        }
        operations.push(json!({
            "type": "delete",
            "offset": found.offset,
            "length": found.length,
        }));
    }
    Value::Array(operations)
}

fn utf16_len(text: &str) -> usize {
    text.chars().map(char::len_utf16).sum()
}

fn first_chars(text: &str, count: usize) -> String {
    text.chars().take(count).collect()
}

fn last_chars(text: &str, count: usize) -> String {
    let total = text.chars().count();
    text.chars().skip(total.saturating_sub(count)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(find: &str, is_regex: bool, case_sensitive: bool, whole_word: bool) -> FindSpec {
        FindSpec::new(find, is_regex, case_sensitive, whole_word).unwrap()
    }

    /// Apply matches to a string the way the editor would, to check that
    /// offsets and lengths are right. Works in UTF-16 units.
    fn apply(text: &str, matches: &[TextMatch]) -> String {
        let mut units: Vec<u16> = text.encode_utf16().collect();
        for found in matches.iter().rev() {
            let replacement: Vec<u16> =
                found.replacement.as_deref().unwrap_or("").encode_utf16().collect();
            units.splice(found.offset..found.offset + found.length, replacement);
        }
        String::from_utf16(&units).unwrap()
    }

    #[test]
    fn a_literal_is_found_without_regard_to_case_by_default() {
        let found = spec("web01", false, false, false).matches("Web01 and WEB01, not web02", Some("db7"));
        assert_eq!(found.len(), 2);
        assert_eq!((found[0].offset, found[0].length), (0, 5));
        assert_eq!(found[0].text, "Web01");
        assert_eq!(found[1].offset, 10);
        assert_eq!(apply("Web01 and WEB01, not web02", &found), "db7 and db7, not web02");
    }

    #[test]
    fn case_sensitive_and_whole_word_narrow_the_matches() {
        let text = "host hosts Host ghost";
        assert_eq!(spec("host", false, false, false).matches(text, None).len(), 4);
        assert_eq!(spec("host", false, true, false).matches(text, None).len(), 3);
        assert_eq!(spec("host", false, false, true).matches(text, None).len(), 2);
        assert_eq!(spec("host", false, true, true).matches(text, None).len(), 1);
    }

    #[test]
    fn a_literal_with_regex_characters_matches_itself_and_its_replacement_is_not_expanded() {
        let found = spec("a.b(c)", false, true, false).matches("a.b(c) axb(c)", Some("$1"));
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].replacement.as_deref(), Some("$1"));
    }

    #[test]
    fn a_regex_replacement_names_its_groups() {
        let found = spec(r"(\d+)\.(\d+)\.(\d+)\.(\d+)", true, true, false)
            .matches("from 10.0.0.7 to 10.0.0.9", Some("$1.$2.x.x"));
        assert_eq!(found.len(), 2);
        assert_eq!(apply("from 10.0.0.7 to 10.0.0.9", &found), "from 10.0.x.x to 10.0.x.x");
    }

    #[test]
    fn offsets_count_utf16_units_past_astral_and_accented_characters() {
        // An emoji is two UTF-16 units and four bytes; é is one unit, two bytes.
        let text = "😀 café name 😀 name";
        let found = spec("name", false, true, false).matches(text, Some("[redacted]"));
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].offset, 8);
        assert_eq!(found[1].offset, 16);
        assert_eq!(apply(text, &found), "😀 café [redacted] 😀 [redacted]");
    }

    #[test]
    fn replace_all_expands_groups_only_for_a_regular_expression() {
        assert_eq!(spec("web01", false, false, false).replace_all("Web01 notes", "$1"), "$1 notes");
        assert_eq!(spec(r"web(\d+)", true, false, false).replace_all("Web01 notes", "db$1"), "db01 notes");
    }

    #[test]
    fn context_is_given_on_both_sides() {
        let found = spec("needle", false, true, false).matches("hay before needle hay after", None);
        assert_eq!(found[0].before, "hay before ");
        assert_eq!(found[0].after, " hay after");
        assert_eq!(found[0].replacement, None);
    }

    #[test]
    fn bad_patterns_are_refused_with_a_reason() {
        assert!(FindSpec::new("", false, false, false).is_err());
        assert!(FindSpec::new("(unclosed", true, false, false).unwrap_err().contains("not valid"));
        assert!(FindSpec::new("a*", true, false, false).unwrap_err().contains("empty text"));
        assert!(FindSpec::new(r"(a)\1", true, false, false).is_err());
        assert!(FindSpec::new(&"a".repeat(MAX_PATTERN_BYTES + 1), false, false, false).is_err());
    }

    #[test]
    fn edit_operations_delete_each_match_and_insert_its_replacement() {
        let found = spec("b", false, true, false).matches("abcb", Some("XY"));
        let operations = edit_operations(&found);
        let list = operations.as_array().unwrap();
        assert_eq!(list.len(), 4);
        assert_eq!(list[0], json!({"type": "insert", "offset": 1, "text": "XY", "inheritFormat": true}));
        assert_eq!(list[1], json!({"type": "delete", "offset": 1, "length": 1}));
        // An empty replacement is a plain delete.
        let removed = spec("b", false, true, false).matches("abcb", Some(""));
        assert_eq!(edit_operations(&removed).as_array().unwrap().len(), 2);
        // A preview without a replacement makes no operations.
        let preview = spec("b", false, true, false).matches("abcb", None);
        assert!(edit_operations(&preview).as_array().unwrap().is_empty());
    }
}
