//! Trello prose shares a document with generated sections. A source fragment
//! must not leave an open delimiter or acquire new active markup when escaped.
use crate::vault::{prose, web_url};
use pulldown_cmark::{CodeBlockKind, Event, LinkType, Options, Parser, Tag, TagEnd};
use std::{fmt::Write, ops::Range};

fn options() -> Options {
    Options::ENABLE_TABLES
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_WIKILINKS
}

fn ordinary(s: &str) -> String {
    // A delimiter inside e.g. raw HTML can become active after escaping HTML.
    prose(s)
        .replace('`', "&#96;")
        .replace("~~~", "&#126;&#126;&#126;")
}

fn fenced(out: &mut String, code: &str, lang: &str) -> Range<usize> {
    // A fence using the less common delimiter stays small even for code
    // containing a long delimiter run. Count bytes once, not per candidate.
    let mut longest = [0; 2];
    let mut run = [0; 2];
    for b in code.bytes() {
        for (i, d) in [b'`', b'~'].iter().enumerate() {
            run[i] = if b == *d { run[i] + 1 } else { 0 };
            longest[i] = longest[i].max(run[i]);
        }
    }
    let i = usize::from(longest[1] < longest[0]);
    let fence = ["`", "~"][i].repeat(3.max(longest[i] + 1));
    out.push_str("\n\n");
    let start = out.len();
    writeln!(out, "{fence}{lang}").unwrap();
    out.push_str(code);
    if !code.is_empty() && !code.ends_with('\n') {
        out.push('\n');
    }
    out.push_str(&fence);
    let end = out.len();
    out.push_str("\n\n");
    start..end
}

#[derive(PartialEq)]
enum Kind {
    Block,
    Span,
    Link,
}

pub(super) fn markdown(s: &str) -> String {
    let mut out = String::new();
    let mut expected = Vec::new();
    let mut at = 0;
    let mut events = Parser::new_ext(s, options()).into_offset_iter();
    while let Some((event, r)) = events.next() {
        if r.start < at {
            continue;
        }
        match event {
            Event::Start(Tag::Image { .. }) => {
                // Do not promote a nested link in the alt text to a real link.
                out.push_str(&ordinary(&s[at..r.end]));
            }
            Event::Start(Tag::CodeBlock(kind)) => {
                let mut code = String::new();
                for (e, _) in events.by_ref() {
                    match e {
                        Event::Text(t) => code.push_str(&t),
                        Event::End(TagEnd::CodeBlock) => break,
                        _ => {}
                    }
                }
                let lang = match &kind {
                    CodeBlockKind::Fenced(info)
                        if info.len() <= 64
                            && info
                                .bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b"+#_-".contains(&b)) =>
                    {
                        info.as_ref()
                    }
                    _ => "",
                };
                out.push_str(&ordinary(&s[at..r.start]));
                expected.push((Kind::Block, fenced(&mut out, &code, lang)));
            }
            Event::Code(_) => {
                out.push_str(&ordinary(&s[at..r.start]));
                let start = out.len();
                out.push_str(&s[r.clone()]);
                expected.push((Kind::Span, start..out.len()));
            }
            Event::Start(Tag::Link {
                link_type: LinkType::Inline,
                dest_url,
                ..
            }) => {
                let Some((label, _)) = s[r.clone()]
                    .strip_prefix('[')
                    .and_then(|raw| raw.split_once("]("))
                else {
                    continue;
                };
                if label.contains(['[', ']', '\\', '<', '\n', '\r', '`']) {
                    continue;
                }
                let Some(url) = web_url(&dest_url) else {
                    continue;
                };
                out.push_str(&ordinary(&s[at..r.start]));
                let start = out.len();
                write!(
                    out,
                    "[{}](<{}>)",
                    ordinary(label),
                    url.as_str().replace('&', "&amp;")
                )
                .unwrap();
                expected.push((Kind::Link, start..out.len()));
            }
            _ => continue,
        }
        at = r.end;
    }
    out.push_str(&ordinary(&s[at..]));

    // Reject context shifts: e.g. a source link can become an image after
    // joining slices. Every active construct must match its emitted range.
    let mut expected = expected.into_iter();
    let valid = Parser::new_ext(&out, options())
        .into_offset_iter()
        .all(|(e, r)| {
            let kind = match e {
                Event::Start(Tag::CodeBlock(_)) => Kind::Block,
                Event::Code(_) => Kind::Span,
                Event::Start(Tag::Link {
                    link_type: LinkType::Inline,
                    ..
                }) => Kind::Link,
                Event::Start(Tag::Link { .. } | Tag::Image { .. } | Tag::HtmlBlock)
                | Event::InlineHtml(_)
                | Event::Html(_) => return false,
                _ => return true,
            };
            expected
                .next()
                .is_some_and(|(k, span)| k == kind && span == r)
        })
        && expected.next().is_none();
    if !valid {
        out.clear();
        fenced(&mut out, s, "");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn literal_code_and_following_generated_heading() {
        let literal = "[[target]] #tag {!4} & <x> ![embed](x)";
        for source in [
            format!("    {literal}\n    second"),
            format!("~~~rust\n{literal}"),
            format!("\n````md\n{literal}\n```\n````"),
        ] {
            let note = format!(
                "## Description\n\n{}\n\n## Generated\n\ntext",
                markdown(&source)
            );
            let ev: Vec<_> = Parser::new_ext(&note, options()).collect();
            assert!(ev
                .iter()
                .any(|e| matches!(e,Event::Text(t) if t.contains(literal))));
            assert!(ev
                .iter()
                .any(|e| matches!(e,Event::Text(t) if &**t == "Generated")));
            assert_eq!(
                ev.iter()
                    .filter(|e| matches!(e, Event::Start(Tag::Heading { .. })))
                    .count(),
                2
            );
            assert!(!ev
                .iter()
                .any(|e| matches!(e, Event::Start(Tag::Image { .. } | Tag::Link { .. }))));
            assert!(!ev.iter().any(|e|matches!(e,Event::Text(t) if t.starts_with("    ") || t.starts_with("~~~rust") || t.starts_with("\n````md"))));
        }
    }
    #[test]
    fn spans_links_and_malformed_markup() {
        let source="**bold** `[[x]] #tag {!4} <b>` [ok](https://example.org) [[x]] #tag ![embed](file:///x)\n\n<div>\n~~~\n";
        let body = markdown(source);
        assert!(body.contains("&#35;tag"));
        let note = format!("{body}\n\n## Generated");
        let events: Vec<_> = Parser::new_ext(&note, options()).collect();
        assert!(events
            .iter()
            .any(|e| matches!(e,Event::Code(t) if &**t=="[[x]] #tag {!4} <b>")));
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, Event::Start(Tag::Link { .. })))
                .count(),
            1
        );
        assert!(!events.iter().any(|e| matches!(
            e,
            Event::Start(Tag::Image { .. }) | Event::Html(_) | Event::InlineHtml(_)
        )));
        assert!(events
            .iter()
            .any(|e| matches!(e,Event::Text(t) if &**t=="Generated")));
    }

    #[test]
    fn nested_image_label_cannot_create_a_link() {
        let body = markdown("![see [target](https://example.org)](file:///x)");
        let note = format!("{body}\n\n## Generated");
        assert!(!Parser::new_ext(&note, options())
            .any(|event| matches!(event, Event::Start(Tag::Link { .. } | Tag::Image { .. }))));
    }
}
