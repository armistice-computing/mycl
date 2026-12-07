//! Local board-JSON adapter for the folder importer. No network or graph writes.
use crate::{normalize, Card, MAX_BYTES};
use serde_json::json;
use std::{
    fmt::Write as _,
    fs,
    io::{self, Read},
    path::Path,
};

const MAX_ENTRIES: usize = 10_000;
const MAX_OUTPUT: usize = 64 * 1024 * 1024;
fn limit() -> io::Error {
    io::Error::other("vault limit exceeded")
}

fn slug(s: &str) -> String {
    let mut out = String::new();
    for ch in s.chars() {
        let ch = if ch.is_control() || "<>:\"/\\|?*".contains(ch) {
            '_'
        } else {
            ch
        };
        if out.len() + ch.len_utf8() > 96 {
            break;
        }
        out.push(ch);
    }
    let out = out.trim_matches([' ', '.']);
    if out.is_empty() {
        "untitled".into()
    } else {
        out.into()
    }
}

// Keep prose Markdown, but do not turn source brackets, HTML, or valuation
// markers into graph commands, embeds, or links. Originals stay byte-exact.
pub(crate) fn prose(s: &str) -> String {
    let mut safe = String::new();
    let mut chars = s.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '#'
            && chars
                .peek()
                .is_some_and(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '/'))
        {
            safe.push_str("&#35;");
        } else if ch == '&' {
            safe.push_str("&amp;");
        } else {
            safe.push(ch);
        }
    }
    safe.replace('<', "&lt;")
        .replace('[', "&#91;")
        .replace(']', "&#93;")
        .replace("{!", "{ !")
}
pub(crate) fn web_url(s: &str) -> Option<url::Url> {
    if s.chars()
        .any(|c| c.is_whitespace() || c.is_control() || "\\<>`".contains(c))
    {
        return None;
    }
    let u = url::Url::parse(s).ok()?;
    (matches!(u.scheme(), "http" | "https")
        && u.has_host()
        && u.username().is_empty()
        && u.password().is_none())
    .then_some(u)
}

use crate::markdown::markdown;
fn line(s: &str) -> String {
    prose(s).replace(['\r', '\n'], " ")
}

fn note(c: &Card, archived_list: bool, header: &str) -> io::Result<String> {
    let shortened = c.name.chars().nth(512).is_some();
    let display = if shortened {
        c.name.chars().take(511).chain(['…']).collect()
    } else if c.name.trim().is_empty() {
        "Untitled card".to_owned()
    } else {
        c.name.clone()
    };
    let title = serde_json::to_string(&display)?;
    let mut out = format!("---\ntitle: {title}\nimporter: \"trello-import {}\"\n{header}---\n\n## Trello status\n\nCard ID: {}\n\nCard archived: {}\n\nList archived: {}\n", env!("CARGO_PKG_VERSION"), line(&c.id), c.closed, archived_list);
    if shortened {
        out.push_str("\nFull Trello title:\n\n");
        // CommonMark treats bare CR as a line break, unlike str::lines.
        for source_line in c.name.replace("\r\n", "\n").replace('\r', "\n").lines() {
            writeln!(out, "    {source_line}").unwrap();
        }
    }
    if let Some(due) = &c.due {
        writeln!(out, "\nDue: {}", line(due)).unwrap();
    }
    if let Some(done) = c.due_complete {
        writeln!(out, "\nDue complete: {done}").unwrap();
    }
    for label in &c.labels {
        writeln!(
            out,
            "\nLabel: {}",
            line(if label.name.is_empty() {
                label.color.as_deref().unwrap_or("Unnamed")
            } else {
                &label.name
            })
        )
        .unwrap();
    }
    out.push_str("\n---\n\n");
    if !c.desc.is_empty() {
        writeln!(out, "{}", markdown(&c.desc)).unwrap();
    }
    for list in &c.checklists {
        writeln!(out, "\n## {}\n", line(&list.name)).unwrap();
        for item in &list.check_items {
            writeln!(
                out,
                "- [{}] {}",
                if item.state == "complete" { "x" } else { " " },
                line(&item.name)
            )
            .unwrap();
        }
    }
    for comment in &c.comments {
        let author = comment.author.as_ref();
        let by = author
            .and_then(|a| {
                a.full_name
                    .as_deref()
                    .or(a.username.as_deref())
                    .or(a.id.as_deref())
            })
            .or(comment.author_id.as_deref())
            .unwrap_or("Unknown author");
        writeln!(
            out,
            "\n## Exported comment\n\n{} | {}\n\n{}",
            line(by),
            line(comment.date.as_deref().unwrap_or("Undated")),
            markdown(&comment.text)
        )
        .unwrap();
    }
    for a in &c.attachments {
        writeln!(
            out,
            "\nAttachment: {}",
            line(a.name.as_deref().unwrap_or("Unnamed"))
        )
        .unwrap();
        // Indented code is literal: no Markdown destination or active embed.
        if web_url(&a.url).is_some() {
            writeln!(out, "\n    {}", a.url).unwrap();
        } else {
            out.push_str("\nURL omitted; see original.json.\n");
        }
    }
    Ok(out)
}

fn order_manifest(order: &[String], limit: usize) -> io::Result<(Vec<u8>, bool)> {
    let bytes =
        serde_json::to_vec(&json!({"format":"mycl-markdown-folder","version":1,"order":order}))?;
    if bytes.len() <= limit {
        Ok((bytes, false))
    } else {
        Ok((
            serde_json::to_vec(&json!({"format":"mycl-markdown-folder","version":1}))?,
            true,
        ))
    }
}

/// Convert bounded input into a new directory. Stage on the same filesystem
/// and publish exclusively; a concurrent winner (even an empty dir) is intact.
pub fn write_vault(input: impl Read, dest: &Path) -> io::Result<()> {
    write_vault_summary(input, dest).map(|_| ())
}

pub struct SourceCounts {
    pub lists: usize,
    pub cards: usize,
    pub checklist_items: usize,
    pub comments: usize,
    pub attachments: usize,
}

pub fn write_vault_summary(input: impl Read, dest: &Path) -> io::Result<SourceCounts> {
    write_bounded(input, dest, MAX_OUTPUT)
}

fn write_bounded(input: impl Read, dest: &Path, budget: usize) -> io::Result<SourceCounts> {
    let mut bytes = Vec::new();
    input.take(MAX_BYTES as u64 + 1).read_to_end(&mut bytes)?;
    let b = normalize(&bytes)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("invalid board: {e:?}")))?;
    let links = crate::wires::CardLinks::new(&b);
    let cards: usize = b.lists.iter().map(|l| l.cards.len()).sum();
    if 5 + b.lists.len() + cards > MAX_ENTRIES {
        return Err(limit());
    }
    let parent = dest
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let stage = tempfile::Builder::new()
        .prefix(".trello-stage-")
        .tempdir_in(parent)?;
    let mut remaining = budget;
    let mut put = |path: &Path, data: &[u8]| {
        remaining = remaining.checked_sub(data.len()).ok_or_else(limit)?;
        fs::write(path, data)
    };
    put(&stage.path().join("original.json"), b.original)?;
    let board_name = format!("board-{}", slug(&b.name));
    let board_dir = stage.path().join(&board_name);
    fs::create_dir(&board_dir)?;
    let mut lists = Vec::new();
    let mut omitted_wires = 0usize;
    let mut shortened_titles = 0usize;
    let mut order = vec![board_name.clone()];
    let mut used = std::collections::HashSet::new();
    let mut next_suffix = std::collections::HashMap::new();
    for l in &b.lists {
        let base = format!(
            "{}{}",
            slug(&l.name),
            if l.closed { "-archived" } else { "" }
        );
        let mut name = base.clone();
        // Reserve portable comparison keys, including case and canonical equivalence.
        use caseless::Caseless;
        use unicode_normalization::UnicodeNormalization;
        let suffix = next_suffix
            .entry(base.nfc().default_case_fold().nfc().collect::<String>())
            .or_insert(2);
        loop {
            if used.insert(name.nfc().default_case_fold().nfc().collect::<String>()) {
                break;
            }
            name = format!("{base} ({suffix})");
            *suffix += 1;
        }
        let relative = format!("{board_name}/{name}");
        order.push(relative.clone());
        let dir = board_dir.join(&name);
        fs::create_dir(&dir)?;
        let mut notes = Vec::new();
        for (j, c) in l.cards.iter().enumerate() {
            let file = format!("{:05}-card.md", j + 1);
            order.push(format!("{relative}/{file}"));
            let (header, skipped) = links.header(c);
            omitted_wires += skipped;
            let shortened = c.name.chars().nth(512).is_some();
            shortened_titles += usize::from(shortened);
            if header.is_empty() || header.len() + 4200 > 65536 {
                return Err(limit());
            }
            put(&dir.join(&file), note(c, l.closed, &header)?.as_bytes())?;
            notes.push(json!({"file":file,"card_id":c.id,"wires_omitted":skipped,"title_shortened":shortened}));
        }
        lists.push(json!({"directory":name,"id":l.id,"name":l.name,"archived":l.closed,"cards":l.cards.len(),"notes":notes}));
    }
    // Remain importable by the first desktop release too (64 KiB manifest).
    // Order is optional; the native format marker and card wires are not.
    let (manifest, order_omitted) = order_manifest(&order, 65536)?;
    put(&stage.path().join("graph.json"), &manifest)?;
    let config: serde_json::Value =
        serde_json::from_str(include_str!("../../../src-tauri/tauri.conf.json"))?;
    let reader = include_str!("../Cargo.lock")
        .split("[[package]]")
        .find(|s| s.lines().any(|l| l == "name = \"serde_json\""))
        .and_then(|s| s.lines().find_map(|l| l.strip_prefix("version = ")))
        .expect("serde_json in importer lock")
        .trim_matches('"');
    let made_on = chrono::Utc::now().to_rfc3339();
    let report = json!({"how_this_was_made":{"importer":concat!("trello-import ",env!("CARGO_PKG_VERSION")),"reader":format!("serde_json {reader}"),"mycl_version_importer_built_with":config["version"],"made_on_utc":made_on},"board_directory":board_name,"board_id":b.id,"board_name":b.name,"cards":cards,"lists":lists,"ignored_actions":b.ignored_actions,"orphan_comments":b.orphan_comments,"malformed_comments":b.malformed_comments,"order_omitted":order_omitted,"wires_omitted":omitted_wires,"titles_shortened":shortened_titles,"limitations":["Simple inline HTTP(S) links are retained; only unambiguous links to included Trello cards produce wires. Attachments are not fetched.","Only exported comments are available. Unknown fields and original markup remain in original.json."]});
    put(
        &stage.path().join("report.json"),
        &serde_json::to_vec_pretty(&report)?,
    )?;
    let human = format!("---\ntitle: \"Trello import report\"\nid: \"trello-import-report\"\nimporter: \"trello-import {}\"\n---\n\nConverted {cards} cards in {} lists. The original export is preserved in original.json.\n\n## What was not carried over\n\n- Display titles shortened (full title kept in note): {shortened_titles}.\n- Card links left unwired: {omitted_wires}.\n- Comments whose card is absent: {}.\n- Comments without usable data: {}.\n- Non-comment activity records not converted: {}.\n- Manual ordering: {}.\n- Board exports contain at most the last 1,000 actions, so earlier comments may be absent. Attachment references are not downloaded.\n\n## How this was made\n\n- Importer: trello-import {}\n- Reader: serde_json {reader}\n- Mycl version the importer was built with: {}\n- Made on (UTC): {made_on}\n", env!("CARGO_PKG_VERSION"), b.lists.len(), b.orphan_comments, b.malformed_comments, b.ignored_actions, if order_omitted {"omitted to keep the vault compatible; report.json retains the source sequence"} else {"included in graph.json"}, env!("CARGO_PKG_VERSION"), config["version"].as_str().unwrap_or("unknown"));
    put(
        &stage.path().join("Trello import report.md"),
        human.as_bytes(),
    )?;
    #[cfg(unix)]
    rustix::fs::renameat_with(
        rustix::fs::CWD,
        stage.path(),
        rustix::fs::CWD,
        dest,
        rustix::fs::RenameFlags::NOREPLACE,
    )
    .map_err(std::io::Error::from)?;
    // Off Unix there is no rename that refuses to replace: on current
    // Windows `std::fs::rename` replaces an empty directory, as on Unix. So
    // the move is refused there until one exists (collection imports are
    // refused on Windows anyway).
    #[cfg(not(unix))]
    {
        let _ = dest;
        return Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "writing an import folder is not yet supported on this platform",
        )
        .into());
    }
    let card_iter = || b.lists.iter().flat_map(|list| &list.cards);
    Ok(SourceCounts {
        lists: b.lists.len(),
        cards,
        checklist_items: card_iter()
            .flat_map(|card| &card.checklists)
            .map(|list| list.check_items.len())
            .sum(),
        attachments: card_iter().map(|card| card.attachments.len()).sum(),
        comments: card_iter().map(|card| card.comments.len()).sum(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expanded_budget_includes_original_and_report() {
        let tmp = tempfile::tempdir().unwrap();
        let raw = br#"{"id":"b","name":"Board","lists":[],"cards":[]}"#;
        assert!(write_bounded(&raw[..], &tmp.path().join("vault"), raw.len()).is_err());
        assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 0);
    }
}

#[cfg(test)]
#[test]
fn large_order_falls_back_to_native_manifest() {
    let (data, omitted) = order_manifest(&["x".repeat(65536)], 65536).unwrap();
    assert!(omitted);
    let manifest: serde_json::Value = serde_json::from_slice(&data).unwrap();
    assert_eq!(manifest["format"], "mycl-markdown-folder");
    assert_eq!(manifest["version"], 1);
    assert!(manifest.get("order").is_none());
}
