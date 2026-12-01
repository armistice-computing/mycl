//! Explicit Trello references only. No title matching or remote lookups.
use crate::{Board, Card};
use pulldown_cmark::{Event, Parser, Tag, TagEnd};
use std::{
    collections::{BTreeSet, HashMap},
    fmt::Write,
};

const FIELD: usize = 4096;
const HEADER: usize = 56 * 1024; // leave space for title and delimiters

pub(crate) struct CardLinks<'a> {
    board_id: &'a str,
    by_key: HashMap<&'a str, Option<&'a Card>>,
}

// Hex is reversible, contains no controls or YAML syntax, and cannot contain
// the separator. Check size before allocation (a board ID repeats per note).
fn qualified(board: &str, card: &str) -> Option<String> {
    if board.len() + card.len() > (FIELD - 10) / 2 {
        return None;
    }
    let mut out = String::from("trello:");
    for b in board.bytes() {
        write!(out, "{b:02x}").unwrap();
    }
    out.push(':');
    for b in card.bytes() {
        write!(out, "{b:02x}").unwrap();
    }
    Some(out)
}

fn key(url: &str) -> Option<&str> {
    if url.len() > FIELD
        || url
            .bytes()
            .any(|b| b.is_ascii_control() || b == b'\\' || b == b' ')
    {
        return None;
    }
    let prefix = "https://trello.com/";
    if !url.get(..prefix.len())?.eq_ignore_ascii_case(prefix) {
        return None;
    }
    let path = url[prefix.len()..].strip_prefix("c/")?;
    let path = path.split(['?', '#']).next()?;
    if path
        .split('/')
        .any(|s| s == "." || s == ".." || s.contains('%') && s.to_ascii_lowercase().contains("%2e"))
    {
        return None;
    }
    let token = path.split('/').next()?;
    (!token.is_empty()
        && token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'))
    .then_some(token)
}

fn scan(md: &str, visit: &mut impl FnMut(&str)) {
    if !md
        .as_bytes()
        .windows(5)
        .any(|w| w.eq_ignore_ascii_case(b"https"))
        && !md.contains('&')
        && !md.contains('\\')
    {
        return;
    }
    let mut skip = 0;
    for event in Parser::new(md) {
        match event {
            Event::Start(Tag::Link { dest_url, .. }) => {
                if skip == 0 {
                    visit(&dest_url);
                }
                skip += 1;
            }
            Event::Start(Tag::CodeBlock(_) | Tag::Image { .. } | Tag::HtmlBlock) => skip += 1,
            Event::End(TagEnd::CodeBlock | TagEnd::Link | TagEnd::Image | TagEnd::HtmlBlock) => {
                skip -= 1
            }
            Event::Text(s) if skip == 0 => {
                for word in s.split_whitespace() {
                    visit(
                        word.trim_start_matches(['(', '[', '"', '\''])
                            .trim_end_matches(['.', ',', ';', ':', '!', '?', ')', ']', '"', '\'']),
                    );
                }
            }
            _ => {}
        }
    }
}

impl<'a> CardLinks<'a> {
    pub(crate) fn new(board: &'a Board<'a>) -> Self {
        let mut by_key: HashMap<&str, Option<&Card>> = HashMap::new();
        for c in board.lists.iter().flat_map(|l| &l.cards) {
            for k in std::iter::once(c.id.as_str()).chain(c.short_link.as_deref()) {
                by_key
                    .entry(k)
                    .and_modify(|slot| {
                        if slot.is_some_and(|other| other.id != c.id) {
                            *slot = None;
                        }
                    })
                    .or_insert(Some(c));
            }
        }
        Self {
            board_id: &board.id,
            by_key,
        }
    }

    /// Empty means the caller must reject an unrepresentable export.
    pub(crate) fn header(&self, c: &Card) -> (String, usize) {
        let Some(id) = qualified(self.board_id, &c.id) else {
            return (String::new(), 0);
        };
        let mut out = format!("id: \"{id}\"\n");
        let mut seen = BTreeSet::new();
        let mut omitted = 0usize;
        let mut at_limit = false;
        let id_len = out.len();
        let mut visit = |url: &str| {
            let Some(t) = key(url).and_then(|k| self.by_key.get(k)).copied().flatten() else {
                return;
            };
            if t.id == c.id || !seen.insert(t.id.as_str()) {
                return;
            }
            if at_limit {
                omitted += 1;
                return;
            }
            let Some(target) = qualified(self.board_id, &t.id) else {
                omitted += 1;
                return;
            };
            let label = if !t.name.is_empty()
                && t.name.len() <= FIELD
                && !t.name.chars().any(char::is_control)
            {
                serde_json::to_string(&t.name).unwrap()
            } else {
                String::new()
            };
            let label = if label.is_empty() || label.len() > FIELD {
                format!("\"{target}\"")
            } else {
                label
            };
            let previous = out.len();
            if out.len() == id_len {
                out.push_str("wires:\n");
            }
            writeln!(
                out,
                "  - predicate: \"relatedTo\"\n    to: {label}\n    toId: \"{target}\""
            )
            .unwrap();
            if out.len() > HEADER {
                out.truncate(previous);
                at_limit = true;
                omitted += 1;
            }
        };
        scan(&c.desc, &mut visit);
        for comment in &c.comments {
            scan(&comment.text, &mut visit);
        }
        for item in c.checklists.iter().flat_map(|l| &l.check_items) {
            scan(&item.name, &mut visit);
        }
        for a in &c.attachments {
            visit(&a.url);
        }
        (out, omitted)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn destinations_only_and_unambiguous() {
        let mut cards = vec![json!({"id":"source","idList":"l","name":"s",
            "desc":"[good](https://trello.com/c/A/slug) <https://trello.com/c/B> (https://trello.com/c/C). [https://trello.com/c/H](https://example.com)\n\n`https://trello.com/c/H` ![https://trello.com/c/H](https://trello.com/c/H)\n\n```\nhttps://trello.com/c/H\n```\n\nhttps://trello.com/c/source https://trello.com/c/A https://trello.com/c/DUP https://trello.com/c/missing",
            "attachments":[{"id":"a","url":"https://trello.com/c/D"}]})];
        for (id, k) in [
            ("a", "A"),
            ("b", "B"),
            ("c", "C"),
            ("d", "D"),
            ("h", "H"),
            ("x", "DUP"),
            ("DUP", "y"),
        ] {
            cards.push(json!({"id":id,"shortLink":k,"idList":"l","name":"unsafe\ncontrol"}));
        }
        let bytes = serde_json::to_vec(
            &json!({"id":"board","name":"b","cards":cards,"lists":[{"id":"l","name":"l"}]}),
        )
        .unwrap();
        let b = crate::normalize(&bytes).unwrap();
        let links = CardLinks::new(&b);
        let (h, _) = links.header(b.lists[0].cards.iter().find(|c| c.id == "source").unwrap());
        assert_eq!(h.matches("  - predicate: \"relatedTo\"").count(), 4);
        for id in ["a", "b", "c", "d"] {
            assert!(h.contains(&format!(
                "    toId: \"{}\"\n",
                qualified("board", id).unwrap()
            )));
        }
        assert!(!h.contains("unsafe"));
    }
    #[test]
    fn strict_origin_and_qualified_identity() {
        for bad in [
            "http://trello.com/c/A",
            "https://trello.com.evil/c/A",
            "https://trello.com@evil.com/c/A",
            "https://trello.com:444/c/A",
            "https://trello.com/c/A/../../else",
            "https://trello.com/c/A/%2E.",
            "https://trello.com/c/A\\oops",
            "https://trello.com/c/A\n",
        ] {
            assert_eq!(key(bad), None);
        }
        assert_ne!(qualified("a:b", "c"), qualified("a", "b:c"));
        assert!(!qualified("a\n", "b\t")
            .unwrap()
            .chars()
            .any(char::is_control));
        assert!(qualified("b", &"x".repeat(FIELD)).is_none());
    }
}
