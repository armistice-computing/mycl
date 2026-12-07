use crate::app_runtime::AppHandle;
use crate::{
    active_documents::try_live_projection,
    document_block_projection::{block_json, block_matches_query},
    document_rendering::{document_blocks_for_read, render_block_content},
    document_service::{read_document, BlockSnapshot},
    mcp_utils::{
        mcp_arg_bool, mcp_arg_isize, mcp_arg_string, mcp_arg_usize, mcp_required_document_id,
        mcp_required_graph_id,
    },
};

async fn live_or_stored_blocks(
    app: &AppHandle,
    graph_id: &str,
    document_id: &str,
) -> Result<Vec<BlockSnapshot>, String> {
    if let Some(live) = try_live_projection(app, graph_id, document_id).await {
        return Ok(live.blocks);
    }
    let document = read_document(app.clone(), graph_id.to_string(), document_id.to_string())?;
    Ok(document_blocks_for_read(&document))
}

/// Chronicle stamp for block-level reads: the document revision to hand back
/// as `expectedRevision` on a surgical edit, and who last touched it. Read
/// cold (no Y.Doc hydration); a missing record yields nulls, never an error.
fn chronicle_stamp(app: &AppHandle, graph_id: &str, document_id: &str) -> serde_json::Value {
    match crate::document_service::read_document_cold(
        app.clone(),
        graph_id.to_string(),
        document_id.to_string(),
    ) {
        Ok(record) => serde_json::json!({
            "revision": record.revision,
            "updated_at": record.updated_at,
            "updatedAt": record.updated_at,
            "updated_by": record.chronicle.updated_by.as_ref().map(|actor| actor.label()),
            "updatedBy": record.chronicle.updated_by.as_ref().map(|actor| actor.label()),
        }),
        Err(_) => serde_json::json!({
            "revision": serde_json::Value::Null,
            "updated_at": serde_json::Value::Null,
            "updatedAt": serde_json::Value::Null,
            "updated_by": serde_json::Value::Null,
            "updatedBy": serde_json::Value::Null,
        }),
    }
}

fn with_chronicle_stamp(mut response: serde_json::Value, stamp: serde_json::Value) -> serde_json::Value {
    if let (Some(object), Some(fields)) = (response.as_object_mut(), stamp.as_object()) {
        for (key, value) in fields {
            object.insert(key.clone(), value.clone());
        }
    }
    response
}

/// block_read (the code's read_blocks): one tool for reading a document by
/// blocks (design note block-read-design-note-2026-12-04, Eschaton's word
/// 2026-12-04). What is sent chooses the mode:
/// - nothing more: a page of blocks (offset, negative from the end; or blockId
///   to start at), the way through a long document;
/// - blockId with limit 1: exactly that block;
/// - blockType, headingLevel, checked, textContains: the blocks that match,
///   paged over the matches (offset and nextOffset count matches);
/// - queries: several filters at once, one result per filter.
///
/// format text (the default) is the block's words; markdown and xml are the
/// editor's own, cut from the stored document, so XML read here can be
/// written back without losing a mark. get_block and query_blocks keep
/// their own handlers for callers that use those names.
pub(super) async fn mcp_local_read_blocks(
    app: AppHandle,
    arguments: &serde_json::Value,
) -> Result<serde_json::Value, String> {
    let graph_id = mcp_required_graph_id(arguments)?;
    let document_id = mcp_required_document_id(arguments)?;
    let format = mcp_arg_string(arguments, &["format"]).unwrap_or_else(|| "text".to_string());
    if !matches!(format.as_str(), "text" | "markdown" | "xml") {
        return Err(format!("format is text, markdown or xml, not {format}"));
    }
    // The editor's markdown and XML live in the stored record, so those
    // formats read blocks and rendering from that one record; text keeps the
    // open window's newer words when there are any. The saved record can
    // trail a window someone is typing in by a moment. The cold read: these
    // fields need no Y.Doc history.
    let (blocks, record) = if format == "text" {
        (live_or_stored_blocks(&app, &graph_id, &document_id).await?, None)
    } else {
        let record = crate::document_service::read_document_cold(app.clone(), graph_id.clone(), document_id.clone())?;
        (document_blocks_for_read(&record), Some(record))
    };
    let source = record.as_ref().map(|record| RenderSource {
        xml: record.tiptap_xml.as_str(),
        json: record.tiptap_json.as_ref(),
    });
    let mut response = block_read_view(&blocks, source, arguments, &format, &document_id)?;
    response["graph_id"] = serde_json::json!(graph_id);
    response["document_id"] = serde_json::json!(document_id);
    Ok(with_chronicle_stamp(response, chronicle_stamp(&app, &graph_id, &document_id)))
}

/// The filters block_read takes, alone or in each entry of `queries`.
const BLOCK_FILTER_KEYS: &[&str] = &["blockType", "headingLevel", "checked", "textContains"];

/// Where markdown and XML come from: the stored document's own XML and
/// TipTap JSON.
#[derive(Clone, Copy)]
pub(super) struct RenderSource<'a> {
    pub(super) xml: &'a str,
    pub(super) json: Option<&'a serde_json::Value>,
}

fn filter_from(
    object: &serde_json::Map<String, serde_json::Value>,
) -> serde_json::Map<String, serde_json::Value> {
    object
        .iter()
        .filter(|(key, value)| BLOCK_FILTER_KEYS.contains(&key.as_str()) && !value.is_null())
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect()
}

/// The response without the document's ids and revision stamp; pure, so the
/// modes can be tested without an app.
pub(super) fn block_read_view(
    blocks: &[BlockSnapshot],
    source: Option<RenderSource<'_>>,
    arguments: &serde_json::Value,
    format: &str,
    document_id: &str,
) -> Result<serde_json::Value, String> {
    let limit = mcp_arg_usize(arguments, &["limit"], 50).clamp(1, 200);
    let offset = mcp_arg_isize(arguments, &["offset"], 0);
    let include_ids = mcp_arg_bool(arguments, &["includeIds", "include_ids"], true);
    let detail = mcp_arg_bool(arguments, &["detail"], false);
    let object = arguments.as_object().cloned().unwrap_or_default();
    let filter = filter_from(&object);

    // An id the document does not have is an error, as in get_block.
    // Starting at the first block instead handed the reader other text
    // without a word. (Upstream gardend 524c824.)
    let from = match mcp_arg_string(arguments, &["blockId", "block_id"]) {
        Some(block_id) => Some(
            blocks
                .iter()
                .position(|block| block.id == block_id)
                .ok_or_else(|| format!("block {block_id} not found in document {document_id}"))?,
        ),
        None => None,
    };
    if from.is_some() && offset != 0 && filter.is_empty() && object.get("queries").is_none() {
        return Err("send blockId or offset to say where to start, not both".to_string());
    }

    let mut approximate = false;
    let mut render = |index: usize, block: &BlockSnapshot, shown: &serde_json::Map<String, serde_json::Value>| {
        let (content, exact) = render_block(block, format, source);
        approximate |= !exact;
        block_entry(blocks, index, block, content, include_ids, detail, shown)
    };

    if let Some(queries) = object.get("queries") {
        if !filter.is_empty() {
            return Err("with queries, put the filters inside each query".to_string());
        }
        let queries = queries.as_array().ok_or("queries is a list of filters")?;
        let mut results = Vec::with_capacity(queries.len());
        for (query_index, query) in queries.iter().enumerate() {
            let query = query.as_object().ok_or("each query is an object of filters")?;
            if let Some(key) = query.keys().find(|key| !BLOCK_FILTER_KEYS.contains(&key.as_str())) {
                return Err(format!(
                    "query {query_index} has '{key}'; a query takes {}",
                    BLOCK_FILTER_KEYS.join(", ")
                ));
            }
            let query = filter_from(query);
            let (page, total, next) = matching_page(blocks, from, &query, offset, limit)?;
            let entries = page.into_iter().map(|index| render(index, &blocks[index], &query)).collect::<Vec<_>>();
            results.push(serde_json::json!({
                "queryIndex": query_index,
                "count": entries.len(),
                "matches": total,
                "nextOffset": next,
                "blocks": entries,
            }));
        }
        let mut response = serde_json::json!({ "format": format, "mode": "batch", "results": results });
        if approximate {
            response["approximate"] = serde_json::json!(true);
        }
        return Ok(response);
    }

    if !filter.is_empty() {
        let (page, total, next) = matching_page(blocks, from, &filter, offset, limit)?;
        let entries = page.into_iter().map(|index| render(index, &blocks[index], &filter)).collect::<Vec<_>>();
        let mut response = serde_json::json!({
            "format": format,
            "mode": "filter",
            "blocks": entries,
            "matches": total,
            "total_blocks": blocks.len(),
            "totalBlocks": blocks.len(),
            "has_more": next.is_some(),
            "hasMore": next.is_some(),
            "next_offset": next,
            "nextOffset": next,
        });
        if approximate {
            response["approximate"] = serde_json::json!(true);
        }
        return Ok(response);
    }

    let total_blocks = blocks.len();
    let start = match from {
        Some(index) => index,
        None if offset < 0 => total_blocks.saturating_sub(offset.unsigned_abs()),
        None => offset as usize,
    }
    .min(total_blocks);
    let end = (start + limit).min(total_blocks);
    let empty = serde_json::Map::new();
    let entries = (start..end).map(|index| render(index, &blocks[index], &empty)).collect::<Vec<_>>();
    let mut response = serde_json::json!({
        "format": format,
        "offset": start,
        "limit": limit,
        "blocks": entries,
        "total_blocks": total_blocks,
        "totalBlocks": total_blocks,
        "has_more": end < total_blocks,
        "hasMore": end < total_blocks,
        // Both spellings: the kits read next_offset (machine view); agents
        // are told nextOffset, the one the agent view keeps.
        "next_offset": (end < total_blocks).then_some(end),
        "nextOffset": (end < total_blocks).then_some(end),
    });
    if approximate {
        response["approximate"] = serde_json::json!(true);
    }
    Ok(response)
}

/// The indexes of one page of the blocks matching `filter`, scanning from
/// `from` (a blockId's place) or the start; offset and the next offset count
/// matches, and a negative offset counts back from the last match.
fn matching_page(
    blocks: &[BlockSnapshot],
    from: Option<usize>,
    filter: &serde_json::Map<String, serde_json::Value>,
    offset: isize,
    limit: usize,
) -> Result<(Vec<usize>, usize, Option<usize>), String> {
    let mut matched = Vec::new();
    for (index, block) in blocks.iter().enumerate().skip(from.unwrap_or(0)) {
        if block_matches_query(block, filter)? {
            matched.push(index);
        }
    }
    let total = matched.len();
    let start = if offset < 0 {
        total.saturating_sub(offset.unsigned_abs())
    } else {
        (offset as usize).min(total)
    };
    let end = (start + limit).min(total);
    let next = (end < total).then_some(end);
    Ok((matched[start..end].to_vec(), total, next))
}

/// One block in block_read's one shape: index, id, type (when not a
/// paragraph) and content; with detail, also level, checked, language,
/// parent, marks, length and the neighbours' ids. A field a filter asked
/// about is shown even without detail.
fn block_entry(
    blocks: &[BlockSnapshot],
    index: usize,
    block: &BlockSnapshot,
    content: String,
    include_ids: bool,
    detail: bool,
    filter: &serde_json::Map<String, serde_json::Value>,
) -> serde_json::Value {
    let mut value = serde_json::json!({ "index": index, "content": content });
    if include_ids {
        value["block_id"] = serde_json::json!(block.id);
        value["blockId"] = serde_json::json!(block.id);
    }
    if block.block_type != "paragraph" {
        value["block_type"] = serde_json::json!(block.block_type);
        value["blockType"] = serde_json::json!(block.block_type);
    }
    if detail || filter.contains_key("headingLevel") {
        value["level"] = serde_json::json!(block.level);
    }
    if detail || filter.contains_key("checked") {
        value["checked"] = serde_json::json!(block.checked);
    }
    if detail {
        value["language"] = serde_json::json!(block.language);
        value["parentId"] = serde_json::json!(block.parent_id);
        value["marks"] = serde_json::json!(block.marks);
        value["length"] = serde_json::json!(block.content.chars().count());
        value["previousBlockId"] =
            serde_json::json!(index.checked_sub(1).and_then(|previous| blocks.get(previous)).map(|b| &b.id));
        value["nextBlockId"] = serde_json::json!(blocks.get(index + 1).map(|b| &b.id));
    }
    value
}

/// A block's content in `format`, and whether it is the editor's own. When the
/// stored document has no XML or JSON for the block (an old import), the
/// projection's approximation stands in and the result says so.
fn render_block(block: &BlockSnapshot, format: &str, source: Option<RenderSource<'_>>) -> (String, bool) {
    match format {
        "xml" => match source.and_then(|source| block_xml_slice(source.xml, &block.id)) {
            Some(xml) => (xml.to_string(), true),
            None => (render_block_content(block, "xml"), false),
        },
        "markdown" => match source.and_then(|source| source.json).and_then(|json| tiptap_node(json, &block.id)) {
            Some(node) => (
                crate::crdt_engine::markdown_export::tiptap_json_to_markdown(
                    &serde_json::json!({ "type": "doc", "content": [node] }),
                ),
                true,
            ),
            None => (block.content.clone(), false),
        },
        _ => (block.content.clone(), true),
    }
}

/// The TipTap JSON node that carries `block_id`, at any depth.
fn tiptap_node<'a>(node: &'a serde_json::Value, block_id: &str) -> Option<&'a serde_json::Value> {
    let attrs = node.get("attrs");
    let id = attrs
        .and_then(|attrs| attrs.get("data-block-id").or_else(|| attrs.get("blockId")))
        .and_then(serde_json::Value::as_str);
    if id == Some(block_id) {
        return Some(node);
    }
    node.get("content")?
        .as_array()?
        .iter()
        .find_map(|child| tiptap_node(child, block_id))
}

/// The element of the stored TipTap XML whose `data-block-id` is `block_id`,
/// exactly as the editor wrote it, marks and attributes included. The stored
/// XML escapes `<` in text and writes every element as an open/close pair
/// (projection::ydoc_to_tiptap_xml), so a `<` always opens a tag, and the
/// element ends where its own tag's nesting closes.
pub(super) fn block_xml_slice<'a>(xml: &'a str, block_id: &str) -> Option<&'a str> {
    let needle = format!("data-block-id=\"{}\"", crate::document_block_rendering::xml_escape(block_id));
    let mut search_from = 0;
    while let Some(found) = xml[search_from..].find(&needle) {
        let at = search_from + found;
        search_from = at + needle.len();
        // The id must sit inside a start tag, not in a paragraph's words.
        let Some(open) = xml[..at].rfind('<') else { continue };
        if xml[open..at].contains('>') {
            continue;
        }
        let name_end = open + 1 + xml[open + 1..].find([' ', '>'])?;
        let tag = &xml[open + 1..name_end];
        if tag.is_empty() || tag.starts_with('/') {
            continue;
        }
        let open_tag = format!("<{tag}");
        let close_tag = format!("</{tag}>");
        let mut depth = 0usize;
        let mut cursor = open;
        loop {
            let next_close = cursor + xml[cursor..].find(&close_tag)?;
            let next_open = next_start_tag(xml, cursor, &open_tag).filter(|index| *index < next_close);
            if let Some(index) = next_open {
                depth += 1;
                cursor = index + open_tag.len();
            } else {
                depth = depth.checked_sub(1)?;
                cursor = next_close + close_tag.len();
                if depth == 0 {
                    return Some(&xml[open..cursor]);
                }
            }
        }
    }
    None
}

/// The next `<tag` that is that tag's start (followed by a space or `>`), not
/// a longer name that begins the same way.
fn next_start_tag(xml: &str, from: usize, open_tag: &str) -> Option<usize> {
    let mut cursor = from;
    while let Some(found) = xml[cursor..].find(open_tag) {
        let index = cursor + found;
        let after = xml[index + open_tag.len()..].chars().next();
        if matches!(after, Some(' ') | Some('>')) {
            return Some(index);
        }
        cursor = index + open_tag.len();
    }
    None
}

pub(super) async fn mcp_local_get_block(
    app: AppHandle,
    arguments: &serde_json::Value,
) -> Result<serde_json::Value, String> {
    let graph_id = mcp_required_graph_id(arguments)?;
    let document_id = mcp_required_document_id(arguments)?;
    let block_id = mcp_arg_string(arguments, &["blockId", "block_id"])
        .ok_or_else(|| "blockId is required".to_string())?;
    let format = mcp_arg_string(arguments, &["format"]).unwrap_or_else(|| "xml".to_string());
    if !matches!(format.as_str(), "xml" | "markdown" | "text") {
        return Err(format!("unsupported get_block format: {format}"));
    }

    let blocks = live_or_stored_blocks(&app, &graph_id, &document_id).await?;
    let Some((index, block)) = blocks
        .iter()
        .enumerate()
        .find(|(_, block)| block.id == block_id)
    else {
        return Err(format!(
            "block {block_id} not found in document {document_id}"
        ));
    };

    let mut result = block_json(block, index, &blocks);
    result["format"] = serde_json::json!(format);
    match format.as_str() {
        "xml" => {
            result["xml"] = serde_json::json!(render_block_content(block, "xml"));
        }
        "markdown" => {
            result["markdown"] = serde_json::json!(render_block_content(block, "markdown"));
        }
        "text" => {
            result["text"] = serde_json::json!(render_block_content(block, "text"));
        }
        _ => {}
    }

    let stamp = chronicle_stamp(&app, &graph_id, &document_id);
    Ok(with_chronicle_stamp(
        serde_json::json!({
            "graph_id": graph_id,
            "document_id": document_id,
            "block": result,
        }),
        stamp,
    ))
}

pub(super) async fn mcp_local_query_blocks(
    app: AppHandle,
    arguments: &serde_json::Value,
) -> Result<serde_json::Value, String> {
    let graph_id = mcp_required_graph_id(arguments)?;
    let document_id = mcp_required_document_id(arguments)?;
    let blocks = live_or_stored_blocks(&app, &graph_id, &document_id).await?;
    let limit = mcp_arg_usize(arguments, &["limit"], 50).clamp(1, 200);

    let queries = if let Some(values) = arguments
        .get("queries")
        .and_then(serde_json::Value::as_array)
    {
        values
            .iter()
            .filter_map(serde_json::Value::as_object)
            .cloned()
            .collect::<Vec<_>>()
    } else {
        arguments
            .as_object()
            .cloned()
            .map(|object| vec![object])
            .unwrap_or_default()
    };

    let mut grouped = Vec::new();
    let mut total_matches = 0usize;
    for (query_index, query) in queries.iter().enumerate() {
        let mut matches = Vec::new();
        for (index, block) in blocks.iter().enumerate() {
            if !block_matches_query(block, query)? {
                continue;
            }
            matches.push(block_json(block, index, &blocks));
            total_matches += 1;
            if matches.len() >= limit {
                break;
            }
        }
        grouped.push(serde_json::json!({
            "query_index": query_index,
            "queryIndex": query_index,
            "count": matches.len(),
            "blocks": matches,
        }));
    }

    let stamp = chronicle_stamp(&app, &graph_id, &document_id);
    Ok(with_chronicle_stamp(
        serde_json::json!({
            "graph_id": graph_id,
            "document_id": document_id,
            "mode": if arguments.get("queries").is_some() { "batch" } else { "single" },
            "results": grouped,
            "total_matches": total_matches,
            "totalMatches": total_matches,
        }),
        stamp,
    ))
}

#[cfg(test)]
mod block_read_tests {
    use super::*;
    use serde_json::json;

    fn block(id: &str, block_type: &str, content: &str) -> BlockSnapshot {
        BlockSnapshot {
            id: id.to_string(),
            block_type: block_type.to_string(),
            content: content.to_string(),
            parent_id: None,
            order: 0.0,
            level: (block_type == "heading").then_some(2),
            checked: (block_type == "todo").then_some(id.ends_with("done")),
            language: None,
            marks: Vec::new(),
        }
    }

    const XML: &str = concat!(
        r#"<heading data-block-id="h1" level="2">Title</heading>"#,
        r#"<paragraph data-block-id="p1">plain data-block-id="p2" words &lt;b&gt;</paragraph>"#,
        r#"<listItem data-block-id="l1" indent="0" listType="bullet"><paragraph data-block-id="l1p">A <bold>bold</bold> and <link href="https://x.y">link</link></paragraph></listItem>"#,
        r#"<paragraphs data-block-id="odd">not a paragraph</paragraphs>"#,
        r#"<paragraph data-block-id="p2"><paragraph data-block-id="inner">nested</paragraph> after</paragraph>"#,
    );

    #[test]
    fn a_block_is_cut_from_the_editors_xml_whole() {
        assert_eq!(block_xml_slice(XML, "h1"), Some(r#"<heading data-block-id="h1" level="2">Title</heading>"#));
        assert_eq!(
            block_xml_slice(XML, "l1"),
            Some(r#"<listItem data-block-id="l1" indent="0" listType="bullet"><paragraph data-block-id="l1p">A <bold>bold</bold> and <link href="https://x.y">link</link></paragraph></listItem>"#),
            "marks and attributes come with it"
        );
        // The id written as words in p1 is not p2's element.
        assert_eq!(
            block_xml_slice(XML, "p2"),
            Some(r#"<paragraph data-block-id="p2"><paragraph data-block-id="inner">nested</paragraph> after</paragraph>"#),
            "nesting of the same tag closes at its own end"
        );
        assert_eq!(block_xml_slice(XML, "odd"), Some(r#"<paragraphs data-block-id="odd">not a paragraph</paragraphs>"#));
        assert_eq!(block_xml_slice(XML, "missing"), None);
    }

    #[test]
    fn markdown_and_xml_are_the_editors_and_say_when_they_are_not() {
        let json = json!({"type": "doc", "content": [
            {"type": "heading", "attrs": {"data-block-id": "h1", "level": 2}, "content": [{"type": "text", "text": "Title"}]},
            {"type": "paragraph", "attrs": {"data-block-id": "p1"}, "content": [
                {"type": "text", "text": "a "},
                {"type": "text", "text": "bold", "marks": [{"type": "bold"}]},
            ]},
        ]});
        let blocks = vec![block("h1", "heading", "Title"), block("p1", "paragraph", "a bold"), block("old", "paragraph", "no source")];
        let source = Some(RenderSource { xml: XML, json: Some(&json) });
        let page = block_read_view(&blocks, source, &json!({"limit": 2}), "markdown", "d").unwrap();
        assert_eq!(page["blocks"][0]["content"], "## Title");
        assert_eq!(page["blocks"][1]["content"], "a **bold**");
        assert!(page.get("approximate").is_none());
        let old = block_read_view(&blocks, source, &json!({"offset": -1}), "xml", "d").unwrap();
        assert_eq!(old["blocks"][0]["content"], r#"<paragraph data-block-id="old">no source</paragraph>"#);
        assert_eq!(old["approximate"], true, "a block the stored XML lacks says so");
    }

    #[test]
    fn a_filter_pages_over_its_matches() {
        let mut blocks = Vec::new();
        for n in 0..7 {
            blocks.push(block(&format!("h{n}"), "heading", &format!("Heading {n}")));
            blocks.push(block(&format!("p{n}"), "paragraph", "words"));
        }
        let first = block_read_view(&blocks, None, &json!({"headingLevel": 2, "limit": 3}), "text", "d").unwrap();
        assert_eq!(first["matches"], 7);
        assert_eq!(first["blocks"].as_array().unwrap().len(), 3);
        assert_eq!(first["next_offset"], 3);
        assert_eq!(first["blocks"][0]["level"], 2, "a field a filter names is shown");
        let third = block_read_view(&blocks, None, &json!({"blockType": "heading", "limit": 3, "offset": 6}), "text", "d").unwrap();
        assert_eq!(third["blocks"][0]["blockId"], "h6");
        assert_eq!(third["blocks"][0]["index"], 12);
        assert!(third["next_offset"].is_null());
        let from = block_read_view(&blocks, None, &json!({"blockType": "heading", "blockId": "p4"}), "text", "d").unwrap();
        assert_eq!(from["matches"], 2, "the search starts at blockId");
    }

    #[test]
    fn one_block_a_batch_and_the_refusals() {
        let blocks = vec![block("a", "paragraph", "one"), block("t-done", "todo", "done"), block("t", "todo", "open")];
        let one = block_read_view(&blocks, None, &json!({"blockId": "t-done", "limit": 1, "detail": true}), "text", "d").unwrap();
        assert_eq!(one["blocks"].as_array().unwrap().len(), 1);
        assert_eq!(one["blocks"][0]["previousBlockId"], "a");
        assert_eq!(one["blocks"][0]["nextBlockId"], "t");
        assert_eq!(one["blocks"][0]["checked"], true);
        let batch = block_read_view(
            &blocks,
            None,
            &json!({"queries": [{"checked": false}, {"textContains": "ONE"}]}),
            "text",
            "d",
        )
        .unwrap();
        assert_eq!(batch["results"][0]["blocks"][0]["blockId"], "t");
        assert_eq!(batch["results"][1]["blocks"][0]["blockId"], "a");
        let unknown = block_read_view(&blocks, None, &json!({"queries": [{"type": "todo"}]}), "text", "d").unwrap_err();
        assert!(unknown.contains("'type'"), "{unknown}");
        assert!(block_read_view(&blocks, None, &json!({"queries": [], "checked": true}), "text", "d").is_err());
        assert!(block_read_view(&blocks, None, &json!({"blockId": "a", "offset": 2}), "text", "d").is_err());
        assert!(block_read_view(&blocks, None, &json!({"blockId": "zz"}), "text", "d").is_err());
    }
}

#[cfg(test)]
pub(crate) async fn mcp_local_read_blocks_for_tests(
    app: AppHandle,
    arguments: &serde_json::Value,
) -> Result<serde_json::Value, String> {
    mcp_local_read_blocks(app, arguments).await
}
