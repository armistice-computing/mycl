//! Tag chips: the inline `tagChip` atom that Delta's editor writes (tag
//! rework, design "Tag rework — design (2026-12-04)", contract msg-59dfbd93).
//!
//! A chip carries `name` (normalized), `tagId` (the tag page's id, or null
//! until the host resolves the name), `date` (an open todo's due day,
//! YYYY-MM-DD) and `doneAt` (the day a todo was checked). The chip is the
//! truth for a block's tags; the block's data-tags, data-todo-due and
//! data-todo-done are derived from its chips.

/// The fixed id of the todo tag page.
pub(crate) const TODO_TAG_ID: &str = "tag-todo";
/// The fixed id of the done-todo tag page. Only checking a todo makes it.
pub(crate) const TODO_DONE_TAG_ID: &str = "tag-todo-done";

/// The two tag pages the editor names by fixed id. They cannot be deleted
/// or moved to another graph (Eschaton, 12/07): every todo chip points at
/// them. A folder delete leaves them, moved to the root.
pub(crate) fn is_fixed_tag_page(document_id: &str) -> bool {
    // Ignoring case: on a case-insensitive disk `Tag-Todo` is the same folder.
    document_id.eq_ignore_ascii_case(TODO_TAG_ID) || document_id.eq_ignore_ascii_case(TODO_DONE_TAG_ID)
}

/// The refusal for deleting or moving away a fixed tag page.
pub(crate) const FIXED_TAG_PAGE_KEPT: &str =
    "The todo and Done pages can't be deleted or moved to another graph: every todo points to them";

/// The workspace row `kind` of a tag page.
pub(crate) const TAG_PAGE_KIND: &str = "tag";
/// The title of the done-todo tag page.
pub(crate) const TODO_DONE_TITLE: &str = "Done";
/// The refusal for any change to a tag page's title.
pub(crate) const TAG_TITLE_LOCKED: &str =
    "A tag page's title is its tag, and tags can't be renamed";

/// Check a normalized tag name: not empty, no whitespace, at most 100
/// characters.
pub(crate) fn validate_tag_name(name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("a tag name must not be empty".to_string());
    }
    if name.chars().any(char::is_whitespace) {
        return Err(format!("a tag name must not contain spaces: {name:?}"));
    }
    if name.chars().count() > 100 {
        return Err("a tag name must be at most 100 characters".to_string());
    }
    Ok(())
}

/// Normalize a tag name the way the editor does: trim, drop one leading
/// `#`, lowercase.
pub(crate) fn normalize_tag_name(value: &str) -> String {
    let trimmed = value.trim();
    trimmed.strip_prefix('#').unwrap_or(trimmed).to_lowercase()
}

fn non_empty(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|v| !v.is_empty())
}

/// The searches a redaction makes of tag names. Case is always ignored (tag
/// names are lowercase). A tag name holds no spaces, so a find with spaces
/// is also tried with each run of spaces as '-' and as '_': a redaction of
/// "John Smith" reaches #john-smith (review 3). A regex is taken as given.
pub(crate) fn tag_name_specs(
    find: &str,
    regex: bool,
    whole_word: bool,
) -> Result<Vec<crate::find_replace_text::FindSpec>, String> {
    let mut finds = vec![find.to_string()];
    if !regex && find.trim().chars().any(char::is_whitespace) {
        for joiner in ["-", "_"] {
            finds.push(find.trim().split_whitespace().collect::<Vec<_>>().join(joiner));
        }
    }
    finds
        .iter()
        .map(|find| crate::find_replace_text::FindSpec::new(find, regex, false, whole_word))
        .collect()
}

/// What a redaction makes of a tag name (Eschaton, 12/07): the word is
/// replaced inside the name, and the result is made a valid tag again
/// (lowercase, spaces to hyphens, no leading '#', no hyphen or underscore
/// at either end, at most 100 characters; "redacted" if nothing is left).
/// None when the name holds no match. The same function names the tag page
/// and every chip, so they stay one tag.
pub(crate) fn redacted_tag_name(
    specs: &[crate::find_replace_text::FindSpec],
    name: &str,
    replacement: &str,
) -> Option<String> {
    if !specs.iter().any(|spec| spec.is_match(name)) {
        return None;
    }
    let mut replaced = name.to_string();
    for spec in specs {
        if spec.is_match(&replaced) {
            replaced = spec.replace_all(&replaced, replacement);
        }
    }
    let mut out = String::new();
    let mut gap = false;
    for ch in normalize_tag_name(&replaced).chars() {
        if ch.is_whitespace() {
            gap = !out.is_empty();
            continue;
        }
        if gap {
            out.push('-');
            gap = false;
        }
        out.push(ch);
    }
    let out: String = out.trim_matches(|c| c == '-' || c == '_').chars().take(100).collect();
    if validate_tag_name(&out).is_err() {
        return Some("redacted".to_string());
    }
    Some(out)
}

/// A tag page id: one of the two fixed ids, or `tag-` and twelve hex digits
/// (as candidateTagId makes them). Never a person's words.
fn looks_like_tag_id(value: &str) -> bool {
    if value == TODO_TAG_ID || value == TODO_DONE_TAG_ID {
        return true;
    }
    value
        .strip_prefix("tag-")
        .is_some_and(|rest| rest.len() == 12 && rest.chars().all(|c| c.is_ascii_hexdigit()))
}

/// Redact the names in a block's legacy or derived tag attributes:
/// `data-tags` (a JSON array of ids or names) and `data-tag-expirations`
/// (a JSON object keyed by name). Ids are left alone. Returns the new values
/// of the attributes that changed.
pub(crate) fn redact_tag_attr_values(
    specs: &[crate::find_replace_text::FindSpec],
    replacement: &str,
    data_tags: Option<&str>,
    expirations: Option<&str>,
) -> Vec<(&'static str, String)> {
    let mut changed = Vec::new();
    if let Some(Ok(tags)) = data_tags.map(serde_json::from_str::<Vec<String>>) {
        let mut out: Vec<String> = Vec::new();
        let mut any = false;
        for tag in tags {
            let next = if looks_like_tag_id(&tag) { None } else { redacted_tag_name(specs, &tag, replacement) };
            any |= next.is_some();
            let value = next.unwrap_or(tag);
            if !out.contains(&value) {
                out.push(value);
            }
        }
        if any {
            changed.push(("data-tags", serde_json::to_string(&out).unwrap_or_default()));
        }
    }
    if let Some(Ok(map)) = expirations.map(serde_json::from_str::<serde_json::Map<String, serde_json::Value>>) {
        let mut out = serde_json::Map::new();
        let mut any = false;
        for (key, value) in map {
            let next = redacted_tag_name(specs, &key, replacement);
            any |= next.is_some();
            out.insert(next.unwrap_or(key), value);
        }
        if any {
            changed.push(("data-tag-expirations", serde_json::Value::Object(out).to_string()));
        }
    }
    changed
}

/// A redaction in one document (the internal block.redactTagNames op), at
/// every depth (a quote's or a table's paragraphs included, review 3): every
/// chip whose name matches takes the redacted name; every element's tag
/// attributes are redacted; an element whose attributes changed and that
/// holds chips derives them again. Returns how many names changed.
pub(crate) fn redact_tag_names_in_fragment(
    txn: &mut yrs::TransactionMut<'_>,
    fragment: &yrs::XmlFragmentRef,
    specs: &[crate::find_replace_text::FindSpec],
    replacement: &str,
) -> usize {
    use yrs::types::xml::{Xml, XmlFragment, XmlOut};
    let mut elements: Vec<yrs::XmlElementRef> = Vec::new();
    let mut stack: Vec<XmlOut> = fragment.children(txn).collect();
    while let Some(node) = stack.pop() {
        if let XmlOut::Element(element) = node {
            stack.extend(element.children(txn));
            elements.push(element);
        }
    }
    let mut changed = 0;
    for element in &elements {
        if element.tag().as_ref() == "tagChip" {
            let name = string_attr(txn, element, "name").unwrap_or_default();
            if let Some(next) = redacted_tag_name(specs, &name, replacement) {
                element.insert_attribute(txn, "name", next);
                changed += 1;
            }
        }
    }
    for element in &elements {
        let data_tags = string_attr(txn, element, "data-tags");
        let expirations = string_attr(txn, element, "data-tag-expirations");
        let mut touched = false;
        for (key, value) in redact_tag_attr_values(specs, replacement, data_tags.as_deref(), expirations.as_deref()) {
            element.insert_attribute(txn, key, value);
            changed += 1;
            touched = true;
        }
        if touched && block_has_chips(txn, element) {
            derive_block_tag_attrs(txn, element);
        }
    }
    changed
}

/// Is this chip an open todo (by id, or by name before the id is known)?
pub(crate) fn is_open_todo(name: Option<&str>, tag_id: Option<&str>) -> bool {
    match non_empty(tag_id) {
        Some(id) => id == TODO_TAG_ID,
        None => normalize_tag_name(name.unwrap_or("")) == "todo",
    }
}

/// Is this chip the done form of a todo?
pub(crate) fn is_done_todo(tag_id: Option<&str>) -> bool {
    non_empty(tag_id) == Some(TODO_DONE_TAG_ID)
}

/// How a chip reads as text, for agents, search and Markdown: `#name`, an
/// open todo with a due day as `#todo:2026-12-20`, and a done todo struck
/// through as `~~#todo~~`, the way the editor draws it.
pub(crate) fn tag_chip_text(name: Option<&str>, tag_id: Option<&str>, date: Option<&str>) -> String {
    let name = normalize_tag_name(name.unwrap_or(""));
    if is_done_todo(tag_id) {
        let label = if name.is_empty() { "todo".to_string() } else { name };
        return format!("~~#{label}~~");
    }
    if name.is_empty() {
        return String::new();
    }
    match non_empty(date) {
        Some(day) if is_open_todo(Some(&name), tag_id) => format!("#{name}:{day}"),
        _ => format!("#{name}"),
    }
}

/// The person's local day, YYYY-MM-DD, as the editor stamps it (todayKey).
/// gardend runs on the person's own computer, so its local zone is theirs.
pub(crate) fn local_today() -> String {
    chrono::Local::now().format("%Y-%m-%d").to_string()
}

const LIST_CONTAINERS: &[&str] = &["bulletList", "orderedList", "taskList"];

/// Every tagChip element in a block, in document order. A nested list's
/// items are blocks of their own and are skipped, as the editor does.
fn chips_in_block<T: yrs::ReadTxn>(txn: &T, block: &yrs::XmlElementRef) -> Vec<yrs::XmlElementRef> {
    use yrs::types::xml::{XmlFragment, XmlOut};
    let mut chips = Vec::new();
    let mut stack: Vec<XmlOut> = block.children(txn).collect();
    stack.reverse();
    while let Some(node) = stack.pop() {
        if let XmlOut::Element(element) = node {
            let tag = element.tag().to_string();
            if LIST_CONTAINERS.contains(&tag.as_str()) {
                continue;
            }
            if tag == "tagChip" {
                chips.push(element);
                continue;
            }
            let mut children: Vec<XmlOut> = element.children(txn).collect();
            children.reverse();
            stack.extend(children);
        }
    }
    chips
}

fn string_attr<T: yrs::ReadTxn>(txn: &T, element: &yrs::XmlElementRef, key: &str) -> Option<String> {
    use yrs::types::xml::Xml;
    use yrs::Out;
    match element.get_attribute(txn, key)? {
        Out::Any(yrs::Any::String(value)) => Some(value.trim().to_string()).filter(|v| !v.is_empty()),
        _ => None,
    }
}

/// The block attributes derived from chips. Nobody sets them directly.
pub(crate) const DERIVED_TAG_ATTRS: &[&str] = &["data-tags", "data-todo-due", "data-todo-done"];

/// Does this block hold any tag chip?
pub(crate) fn block_has_chips<T: yrs::ReadTxn>(txn: &T, block: &yrs::XmlElementRef) -> bool {
    !chips_in_block(txn, block).is_empty()
}

/// Does this block hold an open or a done todo chip?
pub(crate) fn block_holds_todo<T: yrs::ReadTxn>(txn: &T, block: &yrs::XmlElementRef) -> bool {
    chips_in_block(txn, block).iter().any(|chip| {
        let tag_id = string_attr(txn, chip, "tagId");
        is_done_todo(tag_id.as_deref())
            || is_open_todo(string_attr(txn, chip, "name").as_deref(), tag_id.as_deref())
    })
}

/// Checking is the act (Delta, msg-59dfbd93): checked moves each open todo
/// chip to the done tag and stamps doneAt with `today`; unchecked moves each
/// done chip back and clears doneAt. A chip keeps its due date. Returns
/// whether any chip moved to done.
pub(crate) fn move_todo_chips(
    txn: &mut yrs::TransactionMut<'_>,
    block: &yrs::XmlElementRef,
    checked: bool,
    today: &str,
) -> bool {
    use yrs::types::xml::Xml;
    let mut moved_to_done = false;
    for chip in chips_in_block(txn, block) {
        let tag_id = string_attr(txn, &chip, "tagId");
        let name = string_attr(txn, &chip, "name");
        if checked && is_open_todo(name.as_deref(), tag_id.as_deref()) {
            chip.insert_attribute(txn, "tagId", TODO_DONE_TAG_ID);
            chip.insert_attribute(txn, "doneAt", today);
            moved_to_done = true;
        } else if !checked && is_done_todo(tag_id.as_deref()) {
            chip.insert_attribute(txn, "tagId", TODO_TAG_ID);
            chip.remove_attribute(txn, &"doneAt");
            // Eschaton, 12/07 (Delta msg-9f1d0f44): a todo reopened after its
            // due day comes back undated, a fresh open todo, not straight
            // into Expired. A day still ahead is kept.
            if string_attr(txn, &chip, "date").is_some_and(|due| due.as_str() < today) {
                chip.remove_attribute(txn, &"date");
            }
        }
    }
    moved_to_done
}

/// Derive the block's data-tags, data-todo-due and data-todo-done from its
/// chips, as the editor's collectChipsFromBlock does: data-tags is a JSON
/// array of tag ids (or names, until resolved), in order; data-todo-due
/// comes from an open todo; data-todo-done from a done one. An attribute
/// with nothing to say is removed.
pub(crate) fn derive_block_tag_attrs(txn: &mut yrs::TransactionMut<'_>, block: &yrs::XmlElementRef) {
    use yrs::types::xml::Xml;
    let mut tags: Vec<String> = Vec::new();
    let mut due: Option<String> = None;
    let mut done: Option<String> = None;
    for chip in chips_in_block(txn, block) {
        let name = normalize_tag_name(&string_attr(txn, &chip, "name").unwrap_or_default());
        let tag_id = string_attr(txn, &chip, "tagId");
        let key = tag_id.clone().unwrap_or_else(|| name.clone());
        if key.is_empty() {
            continue;
        }
        if !tags.contains(&key) {
            tags.push(key);
        }
        if is_done_todo(tag_id.as_deref()) {
            done = string_attr(txn, &chip, "doneAt").or(done);
        } else if is_open_todo(Some(&name), tag_id.as_deref()) {
            due = string_attr(txn, &chip, "date").or(due);
        }
    }
    // Write only what changes, so a repeated check makes no CRDT churn.
    let set = |txn: &mut yrs::TransactionMut<'_>, key: &str, value: Option<String>| {
        let current = match block.get_attribute(txn, key) {
            Some(yrs::Out::Any(yrs::Any::String(text))) => Some(text.to_string()),
            Some(_) => Some(String::new()),
            None => None,
        };
        match value {
            Some(value) if current.as_deref() != Some(value.as_str()) => {
                block.insert_attribute(txn, key.to_string(), value);
            }
            None if current.is_some() => block.remove_attribute(txn, &key),
            _ => {}
        }
    };
    let tags = (!tags.is_empty()).then(|| serde_json::to_string(&tags).unwrap_or_default());
    set(txn, "data-tags", tags);
    set(txn, "data-todo-due", due);
    set(txn, "data-todo-done", done);
}

/// The same derivation on TipTap JSON, for content an agent writes
/// (document.write, block.insert) before it reaches the CRDT. Only a node
/// that holds a chip is touched, so a legacy data-tags without chips stays.
pub(crate) fn derive_tag_attrs_json(node: &mut serde_json::Value) {
    fn chips<'a>(node: &'a serde_json::Value, out: &mut Vec<&'a serde_json::Map<String, serde_json::Value>>) {
        let Some(children) = node.get("content").and_then(serde_json::Value::as_array) else { return };
        for child in children {
            let kind = child.get("type").and_then(serde_json::Value::as_str).unwrap_or("");
            if LIST_CONTAINERS.contains(&kind) {
                continue;
            }
            if kind == "tagChip" {
                if let Some(attrs) = child.get("attrs").and_then(serde_json::Value::as_object) {
                    out.push(attrs);
                }
                continue;
            }
            chips(child, out);
        }
    }
    let attr = |attrs: &serde_json::Map<String, serde_json::Value>, key: &str| {
        attrs.get(key).and_then(serde_json::Value::as_str).map(str::trim).filter(|v| !v.is_empty()).map(str::to_string)
    };
    let mut found = Vec::new();
    chips(node, &mut found);
    if found.is_empty() {
        return;
    }
    let (mut tags, mut due, mut done): (Vec<String>, Option<String>, Option<String>) = (Vec::new(), None, None);
    for chip in found {
        let name = normalize_tag_name(&attr(chip, "name").unwrap_or_default());
        let tag_id = attr(chip, "tagId");
        let key = tag_id.clone().unwrap_or_else(|| name.clone());
        if key.is_empty() {
            continue;
        }
        if !tags.contains(&key) {
            tags.push(key);
        }
        if is_done_todo(tag_id.as_deref()) {
            done = attr(chip, "doneAt").or(done);
        } else if is_open_todo(Some(&name), tag_id.as_deref()) {
            due = attr(chip, "date").or(due);
        }
    }
    let Some(object) = node.as_object_mut() else { return };
    let attrs = object
        .entry("attrs")
        .or_insert_with(|| serde_json::Value::Object(Default::default()));
    let Some(attrs) = attrs.as_object_mut() else { return };
    let mut put = |key: &str, value: Option<String>| match value {
        Some(value) => {
            attrs.insert(key.to_string(), serde_json::Value::String(value));
        }
        None => {
            attrs.remove(key);
        }
    };
    put("data-tags", (!tags.is_empty()).then(|| serde_json::to_string(&tags).unwrap_or_default()));
    put("data-todo-due", due);
    put("data-todo-done", done);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chip_text_reads_as_the_editor_draws_it() {
        assert_eq!(tag_chip_text(Some("555"), Some("tag-ab12"), None), "#555");
        assert_eq!(tag_chip_text(Some("todo"), Some(TODO_TAG_ID), None), "#todo");
        assert_eq!(
            tag_chip_text(Some("todo"), Some(TODO_TAG_ID), Some("2026-12-20")),
            "#todo:2026-12-20"
        );
        // A todo chip whose id is not resolved yet is still a todo by name.
        assert_eq!(tag_chip_text(Some("todo"), None, Some("2026-12-20")), "#todo:2026-12-20");
        assert_eq!(
            tag_chip_text(Some("todo"), Some(TODO_DONE_TAG_ID), Some("2026-12-20")),
            "~~#todo~~"
        );
        // A date on an ordinary tag is not a due day.
        assert_eq!(tag_chip_text(Some("event"), Some("tag-cd34"), Some("2026-12-20")), "#event");
        assert_eq!(tag_chip_text(Some("  #Todo "), None, None), "#todo");
        assert_eq!(tag_chip_text(None, None, None), "");
    }

    /// Before the rework gardend did not know tagChip: an agent's XML write
    /// dropped the chip, and the projection gave it no text.
    #[test]
    fn a_chip_survives_xml_write_ydoc_and_projection() {
        use crate::crdt_engine::{builder, content_parse, projection};
        let xml = r#"<paragraph data-block-id="b1">Buy milk <tagChip name="todo" tagId="tag-todo" date="2026-12-20"/> and <tagChip name="555" tagId="tag-ab12"/></paragraph><paragraph data-block-id="b2">Paid rent <tagChip name="todo" tagId="tag-todo-done" doneAt="2026-12-07"/></paragraph>"#;
        let parsed = content_parse::tiptap_xml_to_tiptap_json(xml).unwrap();
        let chip = &parsed["content"][0]["content"][1];
        assert_eq!(chip["type"], "tagChip");
        assert_eq!(chip["attrs"]["tagId"], "tag-todo");
        assert_eq!(chip["attrs"]["date"], "2026-12-20");

        let doc = builder::ydoc_from_tiptap_json(&parsed);
        let back = projection::ydoc_to_tiptap_xml(&doc);
        assert!(back.contains("<tagChip"), "{back}");
        assert!(back.contains(r#"tagId="tag-todo-done""#), "{back}");
        assert!(back.contains(r#"doneAt="2026-12-07""#), "{back}");

        let snapshot = projection::materialize_ydoc(&doc, "d1");
        assert!(snapshot.body.contains("Buy milk #todo:2026-12-20 and #555"), "{}", snapshot.body);
        assert!(snapshot.body.contains("Paid rent ~~#todo~~"), "{}", snapshot.body);
    }
}
