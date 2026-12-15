//! The compact and minimal kits: Mycl's tools for small models.
//!
//! A key with the `compact` or `minimal` profile is shown the kit's own short
//! tool list and not the catalog (Eschaton, 2026-12-02). The full list costs a
//! small model most of its window (about 14,000 tokens for an agent's
//! profile; a kit is 1,000 to 2,000), and its results are large JSON
//! envelopes. A kit tool has one to five flat parameters and a bounded answer.
//! The compact kit answers in small JSON objects with named fields (Eschaton,
//! 2026-12-10: a model trained for tools tells a title from a block id more
//! surely by its field than by a heading): a tool's own shape, or
//! {"ok", "message", "next"}, or {"error"}. The minimal kit answers in plain
//! text.
//!
//! Every kit tool is an adapter: it calls full tools through
//! `mcp_tool_dispatch::run_mcp_tool`, so scopes, the key's graph limit,
//! argument checks and Chronicle apply to it as to any call. A kit holds no
//! logic of its own about documents; it names things simply and writes the
//! answers out.
//!
//! What was learned by testing on Gemma 4 E4B and 26B, and is built in:
//! - The names carry the work. `attune`, `sing` and `diary_write` name
//!   an act with a moment; a model given only storage verbs did not use them.
//! - A document is named by its title or its id. A title that two pages share
//!   means the page last shown; an id is printed only when a title is not
//!   enough. Block ids are printed whole and looked up in the document's real
//!   list: a shortened id once forked the valuations (memory 814).
//! - A result may end with the next step ("(Next: ...)"). After reading a
//!   second page, and after writing a page, that is a reminder to wire.
//! - A refusal names the bad value, says nothing was done, and gives the way
//!   out. It is a tool result (`isError`), never a protocol error.
use crate::{
    loopback_state::LoopbackState,
    loopback_token_grants::{COMPACT_PROFILE_ID, MINIMAL_PROFILE_ID},
    mcp_tool_dispatch::{run_mcp_tool, McpCaller},
};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kit {
    Minimal,
    Compact,
}

/// A kit tool that did not do its work: one plain sentence for the model.
#[derive(Debug)]
pub(crate) enum KitError {
    Told(String),
    #[allow(dead_code)]
    Refused(crate::mcp_tool_dispatch::ToolRefusal),
}

type Told<T> = Result<T, String>;

/// The kinds a wire may take, and the sentence that offers them, both from
/// the list the wire check reads (`wire_predicates`). A kit never spells one.
fn wire_kinds() -> Vec<&'static str> {
    crate::wire_predicates::builtin_wire_predicates().into_iter().map(|(name, _, _)| name).collect()
}

fn kinds_help() -> String {
    format!("A is the first document and B the second. {}", crate::wire_predicates::wire_kinds_by_question())
}

/// Characters of document text in one page of `doc_read`.
const PAGE: usize = 6000;
const NEXT_AFTER_ATTUNE: &str = "(Next: read your own documents, then go on: doc_list to browse, or search to follow an idea.)";

impl Kit {
    pub(crate) fn for_profile(grant_profile_id: Option<&str>) -> Option<Self> {
        match grant_profile_id {
            Some(MINIMAL_PROFILE_ID) => Some(Self::Minimal),
            Some(COMPACT_PROFILE_ID) => Some(Self::Compact),
            _ => None,
        }
    }

    fn compact(self) -> bool {
        self == Self::Compact
    }
}

pub(crate) fn text_result(text: &str, is_error: bool) -> Value {
    json!({ "content": [{ "type": "text", "text": text }], "isError": is_error })
}

// ---------------------------------------------------------------- the lists

fn tool(name: &str, description: &str, required: &[&str], properties: Value) -> Value {
    json!({
        "name": name,
        "description": description,
        "inputSchema": { "type": "object", "properties": properties, "required": required, "additionalProperties": false },
    })
}

/// important_blocks in a kit: how many passages unless asked, and the most.
const IMPORTANT_DEFAULT: u64 = 5;
const IMPORTANT_MOST: u64 = 15;

fn doc_param() -> Value {
    json!({ "type": "string", "description": "A document's title or id." })
}

fn block_param() -> Value {
    json!({ "type": "string", "description": "A block id such as block-1a2b3c4d, as doc_read shows it." })
}

/// The kit's tools, in the order they are served: Geist first, then reading,
/// writing, wiring, organizing. `graph_list` and `graph_switch` are there only
/// for a key that has more than one graph.
pub(crate) fn tools(kit: Kit, key_graph_ids: &[String]) -> Vec<Value> {
    let compact = kit.compact();
    let text = || json!({ "type": "string" });
    let mut list = Vec::new();
    list.push(tool(
        "attune",
        if compact {
            "Always call this first, in every session. Who am I here, and what did I leave? It returns a summary of the graph, the Song, your Diary, your notes and the most valued passages."
        } else {
            "Always call this first, in every session. Who am I here, and what did I leave? It returns a summary of the graph, the Song, your notes and the folders."
        },
        &[],
        json!({}),
    ));
    if compact {
        list.push(tool("music", "Read the Song: this graph's short poem of how the work has felt so far.", &[], json!({})));
    }
    list.push(tool(
        "sing",
        if compact {
            "Add a verse to the Song when the work changes how you see it, and at the end of a session. At most 14 short lines, one line of verse per line, a blank line between stanzas. The oldest verse retires. Read the Song with music first."
        } else {
            "Add a verse to the Song when the work changes how you see it, and at the end of a session. At most 14 short lines, one line of verse per line, a blank line between stanzas. The oldest verse retires. attune shows the Song."
        },
        &["verse"],
        json!({ "verse": text() }),
    ));
    if compact {
        list.push(tool(
            "diary_write",
            "One entry at the end of a session, for whoever continues: what happened and what is next, at most four sentences.",
            &["entry"],
            json!({ "entry": text() }),
        ));
    }
    list.push(tool(
        "remember",
        "Save a short note for your next session: what you did, found, or mean to do next. Not for long writing: use doc_write.",
        &["text"],
        json!({ "text": text() }),
    ));
    list.push(tool(
        "recall",
        "What did I note? Reads your recent notes, or the notes that hold a word. Not for passages in documents: use search.",
        &[],
        json!({ "query": { "type": "string", "description": "Optional word or phrase." } }),
    ));
    if compact {
        list.push(tool(
            "value",
            "Does this passage matter? Choose one block and mark it when it lands, while you read. importance 0 to 5; valence -5 (wound, open question) to 5 (arrival, resolution).",
            &["document", "block", "importance"],
            json!({
                "document": doc_param(), "block": block_param(),
                "importance": { "type": "integer", "minimum": 0, "maximum": 5 },
                "valence": { "type": "integer", "minimum": -5, "maximum": 5 },
            }),
        ));
        list.push(tool(
            "important_blocks",
            "What matters most here? Lists the most valued passages in the graph: good leads for where to read next.",
            &[],
            json!({ "limit": { "type": "integer", "minimum": 1, "maximum": IMPORTANT_MOST, "description": "How many passages, 1 to 15. Leave out for 5." } }),
        ));
    }
    list.push(tool(
        "doc_list",
        "What is in this graph? Lists the folders, or the documents inside one folder. Not for finding a passage: use search.",
        &[],
        json!({ "folder": { "type": "string", "description": "A folder's name. Leave out to list the folders." } }),
    ));
    list.push(tool(
        "search",
        "Where else is this said? Finds pages and passages about an idea, even under other words, and documents by title. Use it to follow an idea across folders. Not for your own notes: use recall.",
        &["query"],
        json!({ "query": { "type": "string", "description": "A few words or a phrase, for example: shame and subjectivity." } }),
    ));
    if compact {
        list.push(tool(
            "doc_digest",
            "What is in this document, before you read it? Its size, how it opens and ends, its headings with their block ids, its wire links, its valued blocks and comments, at a small part of the cost of doc_read.",
            &["document"],
            json!({ "document": doc_param() }),
        ));
    }
    list.push(tool(
        "doc_read",
        if compact {
            "What does this document say? Name it by its title, as search and doc_list show it, or by its id. Each block starts with its id in brackets, for wire_link, block_comment and value. Long documents come in pages."
        } else {
            "What does this document say? Name it by its title, as search and doc_list show it, or by its id. Long documents come in pages."
        },
        &["document"],
        json!({ "document": doc_param(), "page": { "type": "integer", "description": "Page number, starting at 1." } }),
    ));
    list.push(tool(
        "doc_write",
        "Create a document of your own. With the title of an existing document it REPLACES the whole text: to add to a document use doc_append. Markdown.",
        &["title", "content"],
        json!({ "title": text(), "content": text(), "folder": { "type": "string", "description": "A folder's name. Optional." } }),
    ));
    list.push(tool(
        "doc_append",
        "Add text at the end of a document and keep what is there. Markdown.",
        &["document", "content"],
        json!({ "document": doc_param(), "content": text() }),
    ));
    if compact {
        list.push(tool(
            "block_insert_after",
            "Add text after one block of a document. Markdown.",
            &["document", "block", "content"],
            json!({ "document": doc_param(), "block": block_param(), "content": text() }),
        ));
        list.push(tool(
            "doc_replace_text",
            "Change a few words in one document: replace an exact piece of text with another.",
            &["document", "find", "replace"],
            json!({ "document": doc_param(), "find": text(), "replace": text() }),
        ));
        list.push(tool(
            "block_comment",
            "What do I think of this passage? Leaves a comment on one block. The document's text does not change. Use it on pages that are not yours.",
            &["document", "block", "text"],
            json!({ "document": doc_param(), "block": block_param(), "text": text() }),
        ));
    }
    let mut wire = json!({
        "from_document": doc_param(), "to_document": doc_param(),
        "kind": { "type": "string", "enum": wire_kinds() },
    });
    let wire_description = if compact {
        let block = json!({ "type": "string", "description": "A block id from doc_read, such as block-1a2b3c4d. Leave out to link whole documents." });
        wire["from_block"] = block.clone();
        wire["to_block"] = block;
        format!("How does one document bear on another? Links the first to the second with a typed wire. When the pages relate as wholes, give only the two documents. When one specific passage makes the point, add its block. Read both first. {}", kinds_help())
    } else {
        format!("How does one document bear on another? Links the first to the second with a typed wire. Read both first. {}", kinds_help())
    };
    list.push(tool("wire_link", &wire_description, &["from_document", "to_document", "kind"], wire));
    if compact {
        list.push(tool("folder_create", "Create a folder.", &["name"], json!({ "name": text() })));
        list.push(tool("doc_move", "Move a document into a folder.", &["document", "folder"], json!({ "document": doc_param(), "folder": text() })));
        list.push(tool("doc_rename", "Give a document a new title.", &["document", "new_title"], json!({ "document": doc_param(), "new_title": text() })));
        list.push(tool("doc_delete", "Delete a document. Only your own, or when asked.", &["document"], json!({ "document": doc_param() })));
    }
    if key_graph_ids.len() > 1 {
        list.push(tool("graph_list", "Which graphs can I work in? Lists them and says which one you are in.", &[], json!({})));
        list.push(tool(
            "graph_switch",
            "Go to another of your graphs. Each graph has its own Song and notes: call attune after switching.",
            &["graph"],
            json!({ "graph": { "type": "string", "description": "A graph's title or id, as graph_list shows it." } }),
        ));
    }
    list
}

/// What the server says of itself to a kit key at `initialize`.
/// The full tools a kit tool calls. A key must hold the scopes of every one
/// of them to be shown the kit tool: a tool that is shown is a tool that
/// works. (The call itself is checked again, tool by tool, where it runs.)
fn calls(kit: Kit, kit_tool: &str) -> &'static [&'static str] {
    match kit_tool {
        "attune" if kit.compact() => &["music", "recall", "get_workspace", "get_important_blocks"],
        "attune" => &["music", "recall", "get_workspace"],
        "music" => &["music"],
        "sing" => &["music", "sing"],
        "diary_write" => &["diary"],
        "remember" => &["remember"],
        "recall" => &["recall"],
        "value" => &["value", "get_workspace", "read_blocks"],
        "important_blocks" => &["get_important_blocks"],
        "doc_list" => &["get_workspace"],
        "search" => &["search", "get_workspace"],
        "doc_digest" => &["document_digest", "get_workspace"],
        "doc_read" => &["read_document", "read_blocks", "get_workspace"],
        "doc_write" => &["write_document", "read_document", "get_workspace"],
        "doc_append" => &["insert_blocks", "get_workspace"],
        "block_insert_after" => &["insert_blocks", "read_blocks", "get_workspace"],
        "doc_replace_text" => &["find_replace", "get_workspace"],
        "block_comment" => &["edit_comment", "read_blocks", "get_workspace"],
        "wire_link" => &["create_wires", "read_blocks", "get_workspace"],
        "folder_create" => &["create_folder", "get_workspace"],
        "doc_move" => &["move_documents", "get_workspace"],
        "doc_rename" => &["rename", "get_workspace"],
        "doc_delete" => &["delete", "get_workspace"],
        "graph_list" => &["list_graphs"],
        "graph_switch" => &["list_graphs", "set_home_graph"],
        _ => &[],
    }
}

/// The kit tools that change nothing in a graph. (`graph_switch` moves the
/// key's own starting graph, which is kept with the key, not in a graph.)
const READING_TOOLS: &[&str] = &["attune", "music", "recall", "important_blocks", "doc_list", "search", "doc_digest", "doc_read", "graph_list", "graph_switch"];

/// May a key with these scopes use this kit tool? (`loopback_token_grants`:
/// a kit key's access level is a set of scopes.)
pub(crate) fn may_use(kit: Kit, kit_tool: &str, scopes: &[String]) -> bool {
    let holds = |scope: &str| scopes.iter().any(|held| held == scope);
    let needed = calls(kit, kit_tool);
    !needed.is_empty()
        && needed.iter().all(|full| match *full {
            // A kit deletes pages only, and moves a page inside one graph
            // (`kit_tool_scopes`): the full tools list more than that.
            "delete" => crate::loopback_scopes::delete_scopes("documents").is_some_and(|scopes| scopes.iter().all(|scope| holds(scope))),
            "move_documents" => holds("workspace.write.crdt"),
            full => crate::loopback_scopes::mcp_tool_scopes(full).iter().all(|scope| holds(scope)),
        })
}

/// The kit as one key is shown it: the tools its scopes let it use.
pub(crate) fn tools_for(kit: Kit, key_graph_ids: &[String], scopes: &[String]) -> Vec<Value> {
    tools(kit, key_graph_ids).into_iter().filter(|tool| may_use(kit, tool["name"].as_str().unwrap_or_default(), scopes)).collect()
}

/// What the key's level is called in a sentence.
fn level_in_words(kit: Kit, scopes: &[String]) -> &'static str {
    let profile = if kit.compact() { crate::loopback_token_grants::COMPACT_PROFILE_ID } else { crate::loopback_token_grants::MINIMAL_PROFILE_ID };
    // A key that has every tool of its kit is not limited, whatever its scopes are called.
    if tools(kit, &[]).iter().all(|tool| may_use(kit, tool["name"].as_str().unwrap_or_default(), scopes)) {
        return "not limited";
    }
    match crate::loopback_token_grants::kit_access_of(Some(profile), scopes) {
        Some("read") => "read only",
        Some("write") if kit.compact() => "read and write, with no deleting",
        Some("custom") => "limited to the tools listed",
        _ => "not limited",
    }
}

/// The instructions a kit sends at connection, with every tool.
pub(crate) fn instructions(kit: Kit) -> String {
    let all: Vec<String> = tools(kit, &[]).iter().filter_map(|tool| tool["name"].as_str().map(str::to_string)).collect();
    instructions_naming(kit, &|tool| all.iter().any(|name| name == tool))
}

/// The instructions for one key: they name only tools the key has, so a
/// read-only key is not told to write.
pub(crate) fn instructions_for(kit: Kit, scopes: &[String]) -> String {
    instructions_naming(kit, &|tool| may_use(kit, tool, scopes) && tools(kit, &[]).iter().any(|listed| listed["name"] == tool))
}

fn instructions_naming(kit: Kit, has: &dyn Fn(&str) -> bool) -> String {
    let mut text = String::from(
        "Mycl is a knowledge graph a person and their agents write in together: documents in folders, joined by typed wire links. The wires are the real structure. You forget everything between sessions; only the graph remembers.\n",
    );
    if has("attune") {
        text.push_str("\nFirst, in every session: call attune.\n");
    }
    text.push_str("\nHow the work goes:\n");
    if has("search") && has("doc_read") {
        text.push_str("- An idea returns under another name -> search for it -> doc_read what you find.\n");
    }
    let mut line = |words: String| {
        text.push_str("- ");
        text.push_str(&words);
        text.push('\n');
    };
    if has("wire_link") {
        line("Two pages are about the same thing -> read both -> wire_link them with the most specific kind.".into());
        if kit.compact() {
            line("One passage answers a passage in another page -> wire_link those two blocks.".into());
        }
    }
    match (has("value"), has("block_comment")) {
        (true, true) => line("A passage strikes you -> value it then, and block_comment on it with what you think.".into()),
        (true, false) => line("A passage strikes you -> value it then.".into()),
        (false, true) => line("A passage strikes you -> block_comment on it with what you think.".into()),
        (false, false) => {}
    }
    if has("doc_append") {
        line(format!(
            "A thought of your own -> doc_append in one of your documents{}.",
            if has("wire_link") { " -> wire_link it to the page it is about" } else { "" }
        ));
    }
    if has("sing") {
        line(if has("music") && kit.compact() { "The work changes how you see it -> music, then sing a verse.".into() } else { "The work changes how you see it -> sing a verse.".into() });
    }
    if has("diary_write") {
        line("Before the session ends -> diary_write.".into());
    } else if has("remember") {
        line("Before the session ends -> remember what you did and what is next.".into());
    }
    // Read only is said only of a key that has no tool that changes a graph.
    let writes = tools(kit, &[]).iter().filter_map(|tool| tool["name"].as_str()).any(|tool| !READING_TOOLS.contains(&tool) && has(tool));
    if !writes {
        line("This key is read only: you can read and search, and you change nothing. Tell the person what you find. You keep no notes between sessions, so say what matters before the session ends.".into());
    }
    text.push_str("\nDo not say you did something you did not do with a tool.");
    if has("doc_write") {
        text.push_str(" Do not replace a whole document when you mean to add to it.");
    }
    text.push_str(if has("doc_delete") { " The graph belongs to the person: ask before you delete." } else { " The graph belongs to the person." });
    text
}

// ------------------------------------------------------------- the session

/// What a kit remembers about one key between calls, in memory only: which
/// page it last showed under each title, the last pages read (for the wiring
/// reminder), and the graph's titles for a few seconds.
#[derive(Default)]
struct Session {
    seen: HashMap<String, String>,
    read: Vec<String>,
    titles: Option<(Instant, String, Vec<(String, String)>)>,
    /// Where each page of a document begins, by document id, so that reading
    /// page 7 does not read pages 1 to 6 again. Good for one revision only.
    layouts: HashMap<String, Layout>,
}

/// A document cut into pages of whole blocks.
#[derive(Clone)]
struct Layout {
    revision: u64,
    blocks: u64,
    /// The index of the first block of each page.
    starts: Vec<u64>,
    /// False when the document is longer than `LAYOUT_BLOCKS`: the pages
    /// cover only its beginning, and the reader is told so.
    complete: bool,
}

/// The most blocks of one document that `doc_read` lays out into pages.
const LAYOUT_BLOCKS: u64 = 20_000;

fn block_line(block: &Value) -> String {
    format!("[{}] {}", block["blockId"].as_str().unwrap_or_default(), block["content"].as_str().unwrap_or_default())
}

fn sessions() -> &'static Mutex<HashMap<String, Session>> {
    static SESSIONS: OnceLock<Mutex<HashMap<String, Session>>> = OnceLock::new();
    SESSIONS.get_or_init(Default::default)
}

fn with_session<T>(key: &str, f: impl FnOnce(&mut Session) -> T) -> T {
    let mut all = sessions().lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if all.len() > 256 && !all.contains_key(key) {
        all.clear();
    }
    f(all.entry(key.to_string()).or_default())
}

// --------------------------------------------------------------- the calls

struct Run<'a> {
    state: &'a LoopbackState,
    caller: &'a McpCaller<'a>,
    kit: Kit,
    /// The key and the graph it is in: a session is per key per graph.
    session: String,
    graph: String,
}

pub(crate) async fn call(
    state: &LoopbackState,
    caller: &McpCaller<'_>,
    kit: Kit,
    name: &str,
    arguments: Value,
) -> Result<String, KitError> {
    let graph = caller.home_graph_id.unwrap_or_default().to_string();
    let run = Run {
        state,
        caller,
        kit,
        session: format!("{}\u{1f}{graph}", caller.token_id.unwrap_or("owner")),
        graph,
    };
    let told = run.dispatch(name, &arguments).await;
    if !kit.compact() {
        return told.map_err(KitError::Told);
    }
    // Compact answers in JSON (Eschaton, 2026-12-10): a model trained for
    // tools reads named fields more surely than headings. A tool with a
    // shape of its own marks its answer; any other answer is a message.
    match told {
        Ok(text) => Ok(match text.strip_prefix(JSON_MARK) {
            Some(json) => json.to_string(),
            None => {
                let (message, next) = split_next(&text);
                let mut answer = json!({ "ok": true, "message": message });
                if let Some(next) = next {
                    answer["next"] = json!(next);
                }
                pretty(&answer)
            }
        }),
        Err(text) => Err(KitError::Told(pretty(&json!({ "error": text })))),
    }
}

/// The valued passages of a get_important_blocks answer, for a compact answer.
fn important_passages(found: &Value, limit: u64) -> Vec<Value> {
    found["blocks"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|block| !is_derived(block["documentId"].as_str().unwrap_or_default()))
        .take(limit as usize)
        .map(|block| {
            let mut passage = doc_ref(block["documentId"].as_str().unwrap_or_default(), block["document"].as_str().unwrap_or_default());
            passage["block"] = json!(block["blockId"].as_str().unwrap_or_default());
            passage["importance"] = json!((block["importance"].as_f64().unwrap_or(0.0) * 10.0).round() / 10.0);
            passage["text"] = json!(cut(block["content"].as_str().unwrap_or_default(), 300));
            passage
        })
        .collect()
}

/// The notes of a recall answer, for a compact answer.
fn notes_of(recalled: &Value, limit: usize) -> Vec<Value> {
    recalled["memories"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|note| {
            json!({
                "number": note["number"],
                "date": note["createdAt"].as_str().unwrap_or_default().chars().take(10).collect::<String>(),
                "text": cut(note["content"].as_str().unwrap_or_default(), limit),
            })
        })
        .collect()
}

/// One wire as read_document lists it, seen from this document, for a
/// compact answer: "this <kind> other" when it goes out, "other <kind> this"
/// when it comes in.
fn wire_json(wire: &Value) -> Value {
    let outgoing = wire["direction"] == "outgoing";
    let mut out = json!({
        "direction": if outgoing { "out" } else { "in" },
        "kind": wire["predicate"].as_str().unwrap_or("relatedTo"),
        "other": wire["otherTitle"].as_str().unwrap_or_default(),
        "otherId": wire["otherDocumentId"].as_str().unwrap_or_default(),
    });
    if let Some(block) = wire["blockId"].as_str() {
        out["block"] = json!(block);
    }
    if let Some(block) = wire["otherBlockId"].as_str() {
        out["otherBlock"] = json!(block);
    }
    if let Some(snippet) = wire["otherSnippet"].as_str() {
        out["otherText"] = json!(cut(snippet, 80));
    }
    out
}

/// A document in a compact answer: its title, and its id beside it.
fn doc_ref(id: &str, title: &str) -> Value {
    json!({ "document": title, "documentId": id })
}

/// Marks a compact answer that is already JSON, so `call` passes it on.
const JSON_MARK: char = '\u{1e}';

fn pretty(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string())
}

/// A compact tool's own JSON answer.
fn json_answer(value: Value) -> String {
    format!("{JSON_MARK}{}", pretty(&value))
}

/// A message and the step after it: "Created X. Next: wire it." or
/// "Done.\n\n(Next: wire it.)" give ("Created X.", "wire it.").
fn split_next(text: &str) -> (String, Option<String>) {
    let text = text.trim();
    if let Some(at) = text.rfind("(Next: ") {
        if let Some(inner) = text[at + 7..].strip_suffix(')') {
            return (text[..at].trim().to_string(), Some(inner.trim().to_string()));
        }
    }
    if let Some(at) = text.rfind(" Next: ") {
        return (text[..at].trim().to_string(), Some(text[at + 7..].trim().to_string()));
    }
    (text.to_string(), None)
}

fn squeeze(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn cut(text: &str, limit: usize) -> String {
    let text = squeeze(text);
    if text.chars().count() <= limit {
        return text;
    }
    let mut out: String = text.chars().take(limit.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// The words around the first place the query matches; the opening words when
/// it matched by meaning.
fn around(text: &str, query: &str, limit: usize) -> String {
    let chars: Vec<char> = squeeze(text).chars().collect();
    if chars.len() <= limit {
        return chars.into_iter().collect();
    }
    let low: Vec<char> = chars.iter().flat_map(|c| c.to_lowercase().take(1)).collect();
    let first = query
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric() && c != '\'')
        .filter(|word| word.chars().count() >= 4)
        .filter_map(|word| {
            let word: Vec<char> = word.chars().collect();
            low.windows(word.len()).position(|window| window == word.as_slice())
        })
        .min();
    match first {
        Some(at) if at >= limit / 2 => {
            let start = at.saturating_sub(limit / 3).min(chars.len() - limit);
            let end = (start + limit - 2).min(chars.len());
            let mut out = String::from("…");
            out.extend(&chars[start..end]);
            if end < chars.len() {
                out.push('…');
            }
            out
        }
        _ => {
            let mut out: String = chars[..limit - 1].iter().collect();
            out.push('…');
            out
        }
    }
}

fn text_arg<'v>(arguments: &'v Value, key: &str) -> Option<&'v str> {
    arguments.get(key).and_then(Value::as_str).map(str::trim).filter(|value| !value.is_empty())
}

/// The arguments with every value checked against its parameter's kind.
/// Text must be text. A whole number may come as a number or as its digits
/// in text (small models write "2"), and leaves as a number. A null is taken
/// as left out. Anything else is refused by name and nothing runs.
fn typed(name: &str, properties: &serde_json::Map<String, Value>, given: &serde_json::Map<String, Value>) -> Told<Value> {
    let mut out = serde_json::Map::new();
    let mut wrong = Vec::new();
    for (key, value) in given {
        if value.is_null() {
            continue;
        }
        if properties[key]["type"] == "integer" {
            let number = match value {
                Value::Number(number) => number
                    .as_i64()
                    // 3.0 is 3. A number too large to be a whole number exactly is refused, not rounded.
                    .or_else(|| number.as_f64().filter(|f| f.fract() == 0.0 && f.abs() < 9_007_199_254_740_992.0).map(|f| f as i64)),
                Value::String(text) => text.trim().parse::<i64>().ok(),
                _ => None,
            };
            match number {
                Some(number) => {
                    out.insert(key.clone(), json!(number));
                }
                None => wrong.push(format!("{key} must be a whole number")),
            }
        } else if value.is_string() {
            out.insert(key.clone(), value.clone());
        } else {
            wrong.push(format!("{key} must be text in quotes"));
        }
    }
    if wrong.is_empty() {
        Ok(Value::Object(out))
    } else {
        Err(format!("{name} was not run ({}). Nothing changed.", wrong.join("; ")))
    }
}

fn is_derived(document_id: &str) -> bool {
    // The app's own pages (the Song, the Diary and Important Blocks views)
    // repeat other pages' words and cannot be written to.
    document_id.starts_with("geist-")
}

impl Run<'_> {
    /// Call a full tool as this key. A refusal becomes its message.
    async fn real(&self, name: &str, arguments: Value) -> Told<Value> {
        // A refusal names tools as lists do (most kit names are those names).
        run_mcp_tool(self.state, self.caller, name, arguments)
            .await
            .map_err(|refusal| crate::mcp_tool_names::in_prose(&refusal.message))
    }

    fn compact(&self) -> bool {
        self.kit.compact()
    }

    async fn dispatch(&self, name: &str, arguments: &Value) -> Told<String> {
        // The Geist tools carried a prefix for two days (2026-12-02 to 12-04).
        // A prompt written then still works.
        let name = match name {
            "song_read" => "music",
            "song_sing" => "sing",
            "memory_remember" => "remember",
            "memory_recall" => "recall",
            "block_value" => "value",
            "block_list_important" => "important_blocks",
            other => other,
        };
        let listed = tools_for(self.kit, self.caller.key_graph_ids, self.caller.token_scopes);
        let Some(schema) = listed.iter().find(|tool| tool["name"] == name) else {
            let names: Vec<&str> = listed.iter().filter_map(|tool| tool["name"].as_str()).collect();
            // A tool of the kit that this key's level leaves out: say which level, in plain words.
            if tools(self.kit, self.caller.key_graph_ids).iter().any(|tool| tool["name"] == name) {
                return Err(format!(
                    "{name} was not run: this key is {}. Nothing changed. Its tools are: {}.",
                    level_in_words(self.kit, self.caller.token_scopes),
                    names.join(", ")
                ));
            }
            return Err(format!("There is no tool named {name}. The tools are: {}.", names.join(", ")));
        };
        let Some(given) = arguments.as_object() else {
            return Err("The arguments must be a JSON object.".to_string());
        };
        let properties = schema["inputSchema"]["properties"].as_object().cloned().unwrap_or_default();
        let unknown: Vec<&str> = given.keys().map(String::as_str).filter(|key| !properties.contains_key(*key)).collect();
        let missing: Vec<&str> = schema["inputSchema"]["required"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter(|key| given.get(*key).is_none_or(|value| value.is_null() || value.as_str().is_some_and(|text| text.trim().is_empty())))
            .collect();
        if !unknown.is_empty() || !missing.is_empty() {
            let mut parts = Vec::new();
            if !missing.is_empty() {
                parts.push(format!("missing: {}", missing.join(", ")));
            }
            if !unknown.is_empty() {
                parts.push(format!("not a parameter: {}", unknown.join(", ")));
            }
            let all: Vec<&str> = properties.keys().map(String::as_str).collect();
            return Err(format!(
                "{name} was not run ({}). Its parameters are: {}.",
                parts.join("; "),
                if all.is_empty() { "none".to_string() } else { all.join(", ") }
            ));
        }
        // Every value has the kind its parameter names, before any tool runs:
        // a number where text belongs would otherwise read as empty text.
        let arguments = typed(name, &properties, given)?;
        let a = &arguments;
        let s = |key: &str| text_arg(a, key).unwrap_or_default();
        match name {
            "attune" => self.attune().await,
            "music" => self.song().await,
            "sing" => self.sing(s("verse")).await,
            "diary_write" => self.diary(s("entry")).await,
            "remember" => self.remember(s("text")).await,
            "recall" => self.recall(text_arg(a, "query")).await,
            "value" => self.value(s("document"), s("block"), a.get("importance"), a.get("valence")).await,
            "important_blocks" => self.important(a.get("limit")).await,
            "doc_list" => self.list(text_arg(a, "folder")).await,
            "search" => self.search(s("query")).await,
            "doc_digest" => self.digest(s("document")).await,
            "doc_read" => {
                // A page number is 1 or more, and small enough that its place in the text can be counted.
                let page = a.get("page").and_then(Value::as_i64).unwrap_or(1);
                let Some(page) = usize::try_from(page).ok().filter(|page| *page >= 1 && page.checked_mul(PAGE).is_some() && *page <= 1_000_000) else {
                    return Err(format!("doc_read was not run (page {page} is not a page number: pages start at 1)."));
                };
                self.read(s("document"), page).await
            }
            "doc_write" => self.write(s("title"), s("content"), text_arg(a, "folder")).await,
            "doc_append" => self.append(s("document"), s("content")).await,
            "block_insert_after" => self.insert_after(s("document"), s("block"), s("content")).await,
            "doc_replace_text" => self.replace_text(s("document"), a.get("find").and_then(Value::as_str).unwrap_or_default(), a.get("replace").and_then(Value::as_str).unwrap_or_default()).await,
            "block_comment" => self.comment(s("document"), s("block"), s("text")).await,
            "wire_link" => self.wire(s("from_document"), s("to_document"), s("kind"), text_arg(a, "from_block"), text_arg(a, "to_block")).await,
            "folder_create" => self.folder_create(s("name")).await,
            "doc_move" => self.doc_move(s("document"), s("folder")).await,
            "doc_rename" => self.doc_rename(s("document"), s("new_title")).await,
            "doc_delete" => self.doc_delete(s("document")).await,
            "graph_list" => self.graph_list().await,
            "graph_switch" => self.graph_switch(s("graph")).await,
            _ => Err(format!("There is no tool named {name}.")),
        }
    }

    // ---- naming things

    /// Every document of the graph as (id, title), kept for a few seconds.
    async fn titles(&self) -> Told<Vec<(String, String)>> {
        let fresh = with_session(&self.session, |session| {
            session.titles.as_ref().and_then(|(at, graph, titles)| {
                (at.elapsed() < Duration::from_secs(20) && *graph == self.graph).then(|| titles.clone())
            })
        });
        if let Some(titles) = fresh {
            return Ok(titles);
        }
        let mut titles = Vec::new();
        let mut cursor = Value::Null;
        for _ in 0..200 {
            let mut arguments = json!({ "depth": 0, "limit": 200 });
            if !cursor.is_null() {
                arguments["cursor"] = cursor.clone();
            }
            let page = self.real("get_workspace", arguments).await?;
            for document in page["documents"].as_array().into_iter().flatten() {
                if let (Some(id), Some(title)) = (document["id"].as_str(), document["title"].as_str()) {
                    if !is_derived(id) {
                        titles.push((id.to_string(), title.to_string()));
                    }
                }
            }
            cursor = page["page"]["nextCursor"].clone();
            if cursor.is_null() {
                break;
            }
        }
        with_session(&self.session, |session| {
            session.titles = Some((Instant::now(), self.graph.clone(), titles.clone()));
        });
        Ok(titles)
    }

    fn forget_titles(&self) {
        with_session(&self.session, |session| session.titles = None);
    }

    /// How a document is written in a result: its title, and its id only when
    /// the title is not enough. Being listed is not being chosen: only a page
    /// that was read or written is remembered (`Session::seen`).
    fn shown(&self, titles: &[(String, String)], id: &str, title: &str) -> String {
        let key = title.trim().to_lowercase();
        let shared = titles.iter().filter(|(_, other)| other.trim().to_lowercase() == key).count() > 1;
        if title.chars().count() > 60 {
            let chars: Vec<char> = title.chars().collect();
            let head: String = chars[..34].iter().collect();
            let tail: String = chars[chars.len() - 20..].iter().collect();
            format!("\"{head}…{tail}\" (id {id})")
        } else if shared || title.trim().is_empty() {
            format!("\"{title}\" (id {id})")
        } else {
            format!("\"{title}\"")
        }
    }

    /// A document as the model named it, for reading only: by id, or by
    /// title. A title two pages share means the one this key last read or
    /// wrote.
    async fn doc(&self, reference: &str) -> Told<(String, String)> {
        self.resolve(reference, true).await
    }

    /// A document that the call will leave a mark on: its text, name or
    /// place changes, it is deleted, or a wire, a comment or a value is put
    /// on it. Those last three are lasting judgments, and a kit cannot take
    /// a wire back. The titles are read fresh, and a title two pages share
    /// is never enough: the id is asked for.
    async fn doc_to_change(&self, reference: &str) -> Told<(String, String)> {
        self.forget_titles();
        self.resolve(reference, false).await
    }

    async fn resolve(&self, reference: &str, last_read_decides: bool) -> Told<(String, String)> {
        let reference = reference.trim().trim_matches('"');
        if reference.is_empty() {
            return Err("Name the document by its title or its id.".to_string());
        }
        let titles = self.titles().await?;
        if let Some((id, title)) = titles.iter().find(|(id, _)| id == reference) {
            return Ok((id.clone(), title.clone()));
        }
        let wanted = reference.to_lowercase();
        let mut exact: Vec<&(String, String)> =
            titles.iter().filter(|(_, title)| title.trim().to_lowercase() == wanted).collect();
        if exact.len() > 1 && last_read_decides {
            // Two pages share the title: the one last read is the one meant.
            let last = with_session(&self.session, |session| session.seen.get(&wanted).cloned());
            if let Some(last) = last {
                if let Some(found) = exact.iter().find(|(id, _)| *id == last) {
                    exact = vec![*found];
                }
            }
        }
        match exact.as_slice() {
            [(id, title)] => Ok((id.clone(), title.clone())),
            [] => {
                let near: Vec<String> = titles
                    .iter()
                    .filter(|(_, title)| {
                        let title = title.trim().to_lowercase();
                        !title.is_empty() && (title.contains(&wanted) || wanted.contains(&title))
                    })
                    .take(5)
                    .map(|(id, title)| self.shown(&titles, id, title))
                    .collect();
                if near.is_empty() {
                    Err(format!("No document is named \"{reference}\". Use search or doc_list to find it."))
                } else {
                    Err(format!("No document is named exactly \"{reference}\". The closest are: {}.", near.join("; ")))
                }
            }
            several => Err(format!(
                "{} documents are titled \"{reference}\", so the title is not enough{}. Call again with one of these ids in place of the title: {}.",
                several.len(),
                if last_read_decides { "" } else { " and nothing changed" },
                several.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>().join(", ")
            )),
        }
    }

    async fn folders(&self) -> Told<Vec<(String, String)>> {
        let found = self.real("get_workspace", json!({ "foldersOnly": true, "depth": 0, "limit": 200 })).await?;
        Ok(found["folders"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|folder| Some((folder["id"].as_str()?.to_string(), folder["title"].as_str()?.to_string())))
            .collect())
    }

    async fn folder(&self, name: &str) -> Told<(String, String)> {
        let folders = self.folders().await?;
        let wanted = name.trim().to_lowercase();
        if let Some(by_id) = folders.iter().find(|(id, _)| id == name.trim()) {
            return Ok(by_id.clone());
        }
        let named: Vec<&(String, String)> = folders.iter().filter(|(_, title)| title.trim().to_lowercase() == wanted).collect();
        if named.len() > 1 {
            return Err(format!(
                "{} folders are named \"{name}\", so the name is not enough and nothing changed. Call again with one of these ids in place of the name: {}.",
                named.len(),
                named.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>().join(", ")
            ));
        }
        named
            .first()
            .map(|found| (*found).clone())
            .ok_or_else(|| {
                let names: Vec<&str> = folders.iter().take(40).map(|(_, title)| title.as_str()).collect();
                if names.is_empty() {
                    format!("No folder is named \"{name}\". There are no folders yet: make one with folder_create, or leave the folder out.")
                } else {
                    format!("No folder is named \"{name}\". The folders are: {}.", names.join(", "))
                }
            })
    }

    /// The ids of a document's blocks, in order.
    async fn block_ids(&self, document_id: &str) -> Told<Vec<String>> {
        let mut ids = Vec::new();
        let mut offset = 0u64;
        for _ in 0..500 {
            let page = self.real("read_blocks", json!({ "documentId": document_id, "offset": offset, "limit": 200 })).await?;
            ids.extend(page["blocks"].as_array().into_iter().flatten().filter_map(|block| block["blockId"].as_str().map(str::to_string)));
            if page["has_more"] != true {
                break;
            }
            offset = page["next_offset"].as_u64().unwrap_or(offset + 200);
        }
        Ok(ids)
    }

    /// A block id as the model gave it, looked up in the document's real
    /// list. A missing "block-" prefix is forgiven only when that makes the
    /// id of a block that is there.
    async fn block(&self, document_id: &str, title: &str, reference: &str) -> Told<String> {
        let reference = reference.trim().trim_matches(|c| c == '[' || c == ']');
        let ids = self.block_ids(document_id).await?;
        for candidate in [reference.to_string(), format!("block-{reference}")] {
            if ids.contains(&candidate) {
                return Ok(candidate);
            }
        }
        Err(format!(
            "\"{title}\" has no block {reference}. Read the document again and copy the id in brackets, for example {}.",
            ids.first().map(String::as_str).unwrap_or("block-...")
        ))
    }

    // ---- Geist

    async fn summary(&self) -> Told<String> {
        let workspace = self.real("get_workspace", json!({ "depth": 1, "limit": 1 })).await?;
        let counts = &workspace["counts"];
        Ok(format!(
            "Graph \"{}\": {} documents in {} folders, {} wire links.",
            workspace["title"].as_str().unwrap_or(&self.graph),
            counts["documents"].as_u64().unwrap_or(0),
            counts["folders"].as_u64().unwrap_or(0),
            counts["wires"].as_u64().unwrap_or(0),
        ))
    }

    async fn song_verses(&self) -> Told<Vec<String>> {
        let song = self.real("music", json!({})).await?;
        Ok(song["verses"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(|verse| verse.replace("# The Song\n\n", ""))
            .collect())
    }

    async fn song(&self) -> Told<String> {
        let verses = self.song_verses().await?;
        if self.compact() {
            let mut answer = json!({ "verses": verses });
            if verses.is_empty() {
                answer["next"] = json!("The Song is empty. Sing its first verse when the work has a shape.");
            }
            return Ok(json_answer(answer));
        }
        if verses.is_empty() {
            return Ok("The Song is empty. Sing its first verse when the work has a shape.".to_string());
        }
        Ok(verses.join("\n\n").chars().take(3500).collect())
    }

    async fn attune(&self) -> Told<String> {
        if self.compact() {
            let workspace = self.real("get_workspace", json!({ "depth": 1, "limit": 1 })).await?;
            let counts = &workspace["counts"];
            let recalled = self.real("recall", json!({ "diaryLimit": 3 })).await?;
            let diary: Vec<Value> = recalled["diary"]["entries"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|entry| {
                    json!({
                        "date": entry["createdAt"].as_str().unwrap_or_default().chars().take(10).collect::<String>(),
                        "text": cut(entry["text"].as_str().unwrap_or_default(), 500),
                    })
                })
                .collect();
            let found = self.real("get_important_blocks", json!({ "limit": IMPORTANT_DEFAULT + 3 })).await?;
            return Ok(json_answer(json!({
                "graph": {
                    "title": workspace["title"].as_str().unwrap_or(&self.graph),
                    "documents": counts["documents"].as_u64().unwrap_or(0),
                    "folders": counts["folders"].as_u64().unwrap_or(0),
                    "wireLinks": counts["wires"].as_u64().unwrap_or(0),
                },
                "song": { "about": "who you are here", "verses": self.song_verses().await? },
                "diary": { "about": "what your last session left you", "entries": diary },
                "notes": { "about": "what you were thinking about", "entries": notes_of(&recalled, 400) },
                "valued": { "about": "what you value most", "passages": important_passages(&found, IMPORTANT_DEFAULT) },
                "next": split_next(NEXT_AFTER_ATTUNE).1,
            })));
        }
        let mut parts = vec![format!("Attuning to this graph...\n{}", self.summary().await?)];
        parts.push(format!("THE SONG (who you are here)\n{}", self.song().await?));
        // How many notes: the key's profile decides (mcp_profile_defaults).
        let recalled = self.real("recall", json!({ "diaryLimit": if self.compact() { 3 } else { 0 } })).await?;
        if self.compact() {
            let entries: Vec<String> = recalled["diary"]["entries"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|entry| format!("{}: {}", entry["createdAt"].as_str().unwrap_or_default().chars().take(10).collect::<String>(), cut(entry["text"].as_str().unwrap_or_default(), 500)))
                .collect();
            if !entries.is_empty() {
                parts.push(format!("YOUR DIARY (what your last session left you)\n{}", entries.join("\n")));
            }
        }
        let notes: Vec<String> = recalled["memories"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|note| format!("note {}: {}", note["number"], cut(note["content"].as_str().unwrap_or_default(), 400)))
            .collect();
        if !notes.is_empty() {
            parts.push(format!("WHAT YOU WERE THINKING ABOUT (your notes)\n{}", notes.join("\n")));
        }
        if self.compact() {
            parts.push(format!("WHAT YOU VALUE MOST\n{}", self.important(None).await?));
        } else {
            let folders = self.folders().await?;
            if !folders.is_empty() {
                parts.push(format!("WHAT IS HERE (folders)\n{}", folders.iter().map(|(_, title)| title.as_str()).collect::<Vec<_>>().join(", ")));
            }
        }
        parts.push(NEXT_AFTER_ATTUNE.to_string());
        Ok(parts.join("\n\n"))
    }

    async fn sing(&self, verse: &str) -> Told<String> {
        let newest = self.real("music", json!({})).await?;
        let newest = newest["verses"][0].as_str().unwrap_or_default();
        if !squeeze(verse).is_empty() && squeeze(newest).contains(&squeeze(verse)) {
            return Err("That verse is already the newest verse of the Song, so it was not sung again. Sing only when the work has changed how you see it.".to_string());
        }
        let sung = self.real("sing", json!({ "verse": verse })).await?;
        Ok(format!("Sung: {} lines in {} stanza(s).", sung["lineCount"], sung["stanzaCount"]))
    }

    async fn diary(&self, entry: &str) -> Told<String> {
        match self.real("diary", json!({ "entry": entry })).await {
            Ok(_) => Ok("Diary entry written.".to_string()),
            Err(error) if error.contains("sentences") => {
                Err("An entry is at most four sentences, so this one was not written. Shorten it and call diary_write again.".to_string())
            }
            Err(error) => Err(error),
        }
    }

    async fn remember(&self, text: &str) -> Told<String> {
        let saved = self.real("remember", json!({ "content": text })).await?;
        Ok(format!("Saved as note {}.", saved["number"]))
    }

    async fn recall(&self, query: Option<&str>) -> Told<String> {
        let mut arguments = json!({ "diaryLimit": 0 });
        if let Some(query) = query {
            arguments["query"] = json!(query);
        }
        let recalled = self.real("recall", arguments).await?;
        if self.compact() {
            let notes = notes_of(&recalled, 500);
            let mut answer = json!({ "notes": notes });
            if notes.is_empty() {
                answer["message"] = json!(match query {
                    Some(query) => format!("No note holds \"{query}\"."),
                    None => "No notes yet.".to_string(),
                });
            }
            return Ok(json_answer(answer));
        }
        let notes: Vec<String> = recalled["memories"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|note| {
                format!(
                    "note {} ({}): {}",
                    note["number"],
                    note["createdAt"].as_str().unwrap_or_default().chars().take(10).collect::<String>(),
                    cut(note["content"].as_str().unwrap_or_default(), 500)
                )
            })
            .collect();
        Ok(match (notes.is_empty(), query) {
            (false, _) => notes.join("\n"),
            (true, Some(query)) => format!("No note holds \"{query}\"."),
            (true, None) => "No notes yet.".to_string(),
        })
    }

    async fn value(&self, document: &str, block: &str, importance: Option<&Value>, valence: Option<&Value>) -> Told<String> {
        let (id, title) = self.doc_to_change(document).await?;
        let block = self.block(&id, &title, block).await?;
        let mut arguments = json!({ "documentId": id, "blockId": block, "importance": importance });
        if let Some(valence) = valence.filter(|valence| !valence.is_null()) {
            arguments["valence"] = valence.clone();
        }
        self.real("value", arguments).await?;
        Ok(format!("Valued {block} in \"{title}\"."))
    }

    async fn important(&self, limit: Option<&Value>) -> Told<String> {
        // Her numbers (2026-12-09): 5 unless asked, 15 at most, so one call
        // cannot fill a small model's context.
        let asked = limit.and_then(Value::as_i64).unwrap_or(IMPORTANT_DEFAULT as i64);
        if asked < 1 {
            return Err(format!("important_blocks was not run (limit {asked}: ask for 1 to {IMPORTANT_MOST})."));
        }
        let limit = (asked as u64).min(IMPORTANT_MOST);
        // A few extra, since the app's own views are dropped before counting.
        let found = self.real("get_important_blocks", json!({ "limit": limit + 3 })).await?;
        if self.compact() {
            let mut answer = json!({ "passages": important_passages(&found, limit) });
            if asked as u64 > IMPORTANT_MOST {
                answer["note"] = json!(format!("The most it lists at once is {IMPORTANT_MOST}."));
            }
            return Ok(json_answer(answer));
        }
        let titles = self.titles().await?;
        let lines: Vec<String> = found["blocks"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|block| !is_derived(block["documentId"].as_str().unwrap_or_default()))
            .take(limit as usize)
            .map(|block| {
                format!(
                    "{} [{}] importance {:.1}: {}",
                    self.shown(&titles, block["documentId"].as_str().unwrap_or_default(), block["document"].as_str().unwrap_or_default()),
                    block["blockId"].as_str().unwrap_or_default(),
                    block["importance"].as_f64().unwrap_or(0.0),
                    cut(block["content"].as_str().unwrap_or_default(), 300)
                )
            })
            .collect();
        if lines.is_empty() {
            return Ok("Nothing is valued yet.".to_string());
        }
        let mut out = lines.join("\n");
        if asked as u64 > IMPORTANT_MOST {
            out.push_str(&format!("\n\n(The most it lists at once is {IMPORTANT_MOST}.)"));
        }
        Ok(out)
    }

    // ---- reading

    async fn list(&self, folder: Option<&str>) -> Told<String> {
        let titles = self.titles().await?;
        let (heading, arguments, inside) = match folder {
            None => (String::new(), json!({ "depth": 1, "limit": 200 }), None),
            Some(folder) => {
                let (id, title) = self.folder(folder).await?;
                (format!("Folder \"{title}\":\n"), json!({ "folderId": id, "depth": 1, "limit": 200 }), Some(title))
            }
        };
        let workspace = self.real("get_workspace", arguments).await?;
        if self.compact() {
            let folders: Vec<Value> = workspace["folders"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|entry| {
                    let mut folder = json!({ "folder": entry["title"].as_str().unwrap_or_default() });
                    if let Some(count) = entry["collapsed"]["documents"].as_u64() {
                        folder["documents"] = json!(count);
                    }
                    folder
                })
                .collect();
            let documents: Vec<Value> = workspace["documents"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|document| !is_derived(document["id"].as_str().unwrap_or_default()))
                .take(120)
                .map(|document| doc_ref(document["id"].as_str().unwrap_or_default(), document["title"].as_str().unwrap_or_default()))
                .collect();
            return Ok(json_answer(match inside {
                Some(title) => json!({ "in": title, "folders": folders, "documents": documents }),
                None => json!({ "folders": folders, "documents": documents }),
            }));
        }
        let mut lines: Vec<String> = workspace["folders"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|entry| match entry["collapsed"]["documents"].as_u64() {
                Some(count) => format!("folder \"{}\" ({count} documents)", entry["title"].as_str().unwrap_or_default()),
                None => format!("folder \"{}\"", entry["title"].as_str().unwrap_or_default()),
            })
            .collect();
        lines.extend(
            workspace["documents"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|document| !is_derived(document["id"].as_str().unwrap_or_default()))
                .take(120)
                .map(|document| self.shown(&titles, document["id"].as_str().unwrap_or_default(), document["title"].as_str().unwrap_or_default())),
        );
        if lines.is_empty() {
            return Ok(format!("{heading}(empty)"));
        }
        Ok(format!("{heading}{}", lines.join("\n")))
    }

    async fn search(&self, query: &str) -> Told<String> {
        let titles = self.titles().await?;
        // Her limits by kit (2026-12-04): compact 4 titles and 6 blocks,
        // minimal 3 and 4.
        let (document_limit, block_limit) = if self.compact() { (4, 6) } else { (3, 4) };
        // A few extra, since the kit drops the Song and Diary views and weak
        // title matches before it counts what it shows.
        let found = self
            .real("search", json!({ "query": query, "documentLimit": document_limit + 4, "blockLimit": block_limit + 4 }))
            .await?;
        let strong_titles: Vec<&Value> = found["documents"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|hit| {
                hit["score"].as_f64().unwrap_or(0.0) >= 0.5
                    && !is_derived(hit["documentId"].as_str().unwrap_or_default())
            })
            .collect();
        let kept_blocks: Vec<&Value> = found["blocks"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|hit| !is_derived(hit["documentId"].as_str().unwrap_or_default()))
            .collect();
        // "More" only for what this kit would show: titles it kept past its
        // number, or blocks with the words past its number.
        let more_titles = strong_titles.len().saturating_sub(document_limit);
        let more_blocks = kept_blocks.len() > block_limit || found["moreBlocks"].as_u64().unwrap_or(0) > 0;
        let by_title: Vec<&Value> = strong_titles.into_iter().take(document_limit).collect();
        let passages: Vec<&Value> = kept_blocks.into_iter().take(block_limit).collect();
        if self.compact() {
            let mut answer = json!({
                "query": query,
                "titles": by_title.iter().map(|hit| doc_ref(hit["documentId"].as_str().unwrap_or_default(), hit["title"].as_str().unwrap_or_default())).collect::<Vec<_>>(),
                "passages": passages.iter().map(|hit| {
                    let mut passage = doc_ref(hit["documentId"].as_str().unwrap_or_default(), hit["title"].as_str().unwrap_or_default());
                    passage["block"] = json!(hit["blockId"].as_str().unwrap_or_default());
                    passage["text"] = json!(around(hit["text"].as_str().unwrap_or_default(), query, 170));
                    passage
                }).collect::<Vec<_>>(),
            });
            if more_titles > 0 || more_blocks {
                answer["more"] = json!("More match. Search again with more exact words.");
            }
            if found.get("semanticError").is_some_and(|error| !error.is_null()) {
                answer["note"] = json!("Searched by words only: this graph's meaning index is not built yet.");
            }
            answer["next"] = json!(if by_title.is_empty() && passages.is_empty() {
                "Nothing matched. Try fewer or other words."
            } else {
                "To read one: doc_read with its document title."
            });
            return Ok(json_answer(answer));
        }
        if by_title.is_empty() && passages.is_empty() {
            return Ok(format!("Nothing matches \"{query}\". Try fewer or other words."));
        }
        let mut out = Vec::new();
        if !by_title.is_empty() {
            out.push("DOCUMENTS WITH THIS IN THE TITLE".to_string());
            out.extend(by_title.iter().map(|hit| format!("- {}", self.shown(&titles, hit["documentId"].as_str().unwrap_or_default(), hit["title"].as_str().unwrap_or_default()))));
        }
        if !passages.is_empty() {
            // Small models read the shape of a line better than a rule
            // stated elsewhere, so the heading says what each part is.
            let shape = if self.compact() { "the document, [block id], then the words" } else { "the document, then the words" };
            out.push(format!("{}PASSAGES ({shape})", if out.is_empty() { "" } else { "\n" }));
        }
        let width = if self.compact() { 170 } else { 110 };
        for hit in passages {
            let mut place = self.shown(&titles, hit["documentId"].as_str().unwrap_or_default(), hit["title"].as_str().unwrap_or_default());
            if self.compact() {
                place.push_str(&format!(" [{}]", hit["blockId"].as_str().unwrap_or_default()));
            }
            out.push(format!("- {place}: {}", around(hit["text"].as_str().unwrap_or_default(), query, width)));
        }
        out.push("\nTo read one: doc_read with its title, as written here in quotes.".to_string());
        if more_titles > 0 || more_blocks {
            out.push(format!(
                "\n(More match{}. Search again with more exact words.)",
                if more_titles > 0 { format!(": {more_titles} more titles") } else { String::new() }
            ));
        }
        if found.get("semanticError").is_some_and(|error| !error.is_null()) {
            out.push("\n(Searched by words only: this graph's meaning index is not built yet.)".to_string());
        }
        Ok(out.join("\n"))
    }

    async fn wire_lines(&self, document_id: &str, titles: &[(String, String)]) -> Told<Vec<String>> {
        let read = self.real("read_document", json!({ "documentId": document_id, "format": "markdown", "maxChars": 1 })).await?;
        Ok(read["wires"].as_array().into_iter().flatten().map(|wire| self.wire_line(wire, titles)).collect())
    }

    /// One wire as read_document lists it, seen from this document.
    fn wire_line(&self, wire: &Value, titles: &[(String, String)]) -> String {
        let other = self.shown(titles, wire["otherDocumentId"].as_str().unwrap_or_default(), wire["otherTitle"].as_str().unwrap_or_default());
        let kind = wire["predicate"].as_str().unwrap_or("relatedTo");
        let mut line = if wire["direction"] == "outgoing" { format!("this {kind} {other}") } else { format!("{other} {kind} this") };
        if self.compact() {
            let here = wire["blockId"].as_str();
            let there = wire["otherBlockId"].as_str();
            if here.is_some() || there.is_some() {
                line = format!("[{}] {line} [{}]", here.unwrap_or("whole document"), there.unwrap_or("whole document"));
            }
            if let Some(snippet) = wire["otherSnippet"].as_str() {
                line.push_str(&format!(": {}", cut(snippet, 80)));
            }
        }
        line
    }

    /// The digest as plain text: the look before the read.
    async fn digest(&self, document: &str) -> Told<String> {
        let (id, title) = self.doc(document).await?;
        let titles = self.titles().await?;
        let mut digest = self.real("document_digest", json!({ "documentId": id })).await?;
        crate::mcp_agent_timestamps::format_timestamps("document_digest", &mut digest);
        let count = |value: &Value| value.as_u64().unwrap_or(0);
        let size = &digest["size"];
        // doc_read's pages hold PAGE characters of blocks, each with its id.
        let pages = (count(&size["characters"]) as usize + count(&size["blocks"]) as usize * 24).div_ceil(PAGE).max(1);
        if self.compact() {
            let mut answer = doc_ref(&id, &title);
            if let Some(folder) = digest["folderPath"].as_str() {
                answer["folder"] = json!(folder);
            }
            answer["words"] = json!(count(&size["words"]));
            answer["blocks"] = json!(count(&size["blocks"]));
            answer["pages"] = json!(pages);
            if let Some(when) = digest["updatedAt"].as_str() {
                answer["changed"] = json!(when.get(..10).unwrap_or(when));
                if let Some(who) = digest["updatedBy"].as_str() {
                    answer["changedBy"] = json!(who.rsplit(':').next().unwrap_or(who));
                }
            }
            if digest["readOnly"] == true {
                answer["readOnly"] = json!(true);
            }
            if let Some(opening) = digest["opening"].as_str() {
                answer["opens"] = json!(opening);
                if let Some(ending) = digest["ending"].as_str() {
                    answer["ends"] = json!(ending);
                }
            }
            if let Some(headings) = digest["headings"].as_array() {
                answer["headings"] = json!(headings
                    .iter()
                    .take(40)
                    .map(|heading| json!({ "block": heading["blockId"], "level": heading["level"], "text": heading["text"], "words": heading["words"] }))
                    .collect::<Vec<_>>());
                if headings.len() > 40 {
                    answer["moreHeadings"] = json!(headings.len() - 40);
                }
            }
            let wires = &digest["wires"];
            if let Some(list) = wires["list"].as_array() {
                answer["wireLinks"] = json!(list.iter().map(wire_json).collect::<Vec<_>>());
            } else if wires["byKind"].is_object() {
                answer["wireLinks"] = json!({
                    "total": count(&wires["total"]),
                    "out": count(&wires["outgoing"]),
                    "in": count(&wires["incoming"]),
                    "byKind": wires["byKind"],
                    "note": "doc_read lists them",
                });
            }
            if let Some(valued) = digest["valued"].as_array() {
                answer["valued"] = json!(valued
                    .iter()
                    .map(|block| json!({
                        "block": block["blockId"],
                        "importance": (block["importance"].as_f64().unwrap_or(0.0) * 10.0).round() / 10.0,
                        "valence": (block["valence"].as_f64().unwrap_or(0.0) * 10.0).round() / 10.0,
                        "text": cut(block["text"].as_str().unwrap_or_default(), 160),
                    }))
                    .collect::<Vec<_>>());
            }
            let comments = &digest["comments"];
            if comments.is_object() {
                answer["comments"] = json!({ "count": count(&comments["count"]), "open": count(&comments["open"]) });
            }
            if let Some(memories) = digest["memories"]["list"].as_array() {
                answer["notes"] = json!(memories
                    .iter()
                    .map(|memory| json!({ "number": count(&memory["number"]), "text": cut(memory["preview"].as_str().unwrap_or_default(), 160) }))
                    .collect::<Vec<_>>());
            }
            return Ok(json_answer(answer));
        }
        let mut out = vec![format!("# {title} (id {id})")];
        let mut about = String::new();
        if let Some(folder) = digest["folderPath"].as_str() {
            about.push_str(&format!("In folder {folder}. "));
        }
        about.push_str(&format!(
            "{} words in {} blocks; about {pages} doc_read page{}.",
            count(&size["words"]),
            count(&size["blocks"]),
            if pages == 1 { "" } else { "s" }
        ));
        if let Some(when) = digest["updatedAt"].as_str() {
            about.push_str(&format!(" Changed {}", when.get(..10).unwrap_or(when)));
            if let Some(who) = digest["updatedBy"].as_str() {
                about.push_str(&format!(" by {}", who.rsplit(':').next().unwrap_or(who)));
            }
            about.push('.');
        }
        if digest["readOnly"] == true {
            about.push_str(" Read only.");
        }
        out.push(about);
        if let Some(opening) = digest["opening"].as_str() {
            match digest["ending"].as_str() {
                Some(ending) => out.push(format!("\nOPENS\n{opening} ...\nENDS\n... {ending}")),
                None => out.push(format!("\nTEXT\n{opening}")),
            }
        }
        if let Some(headings) = digest["headings"].as_array() {
            out.push("\nHEADINGS".to_string());
            out.extend(headings.iter().take(40).map(|heading| {
                format!(
                    "[{}] {} {} ({} words)",
                    heading["blockId"].as_str().unwrap_or_default(),
                    "#".repeat(count(&heading["level"]).clamp(1, 6) as usize),
                    heading["text"].as_str().unwrap_or_default(),
                    count(&heading["words"])
                )
            }));
            if headings.len() > 40 {
                out.push(format!("(and {} more headings)", headings.len() - 40));
            }
        }
        let wires = &digest["wires"];
        if let Some(list) = wires["list"].as_array() {
            out.push(format!("\nWIRE LINKS ({})", list.len()));
            out.extend(list.iter().map(|wire| self.wire_line(wire, &titles)));
        } else if let Some(kinds) = wires["byKind"].as_object() {
            let kinds: Vec<String> = kinds
                .iter()
                .map(|(kind, ways)| format!("{kind} {} out, {} in", count(&ways["outgoing"]), count(&ways["incoming"])))
                .collect();
            out.push(format!(
                "\nWIRE LINKS ({}: {} out, {} in; doc_read lists them)\n{}",
                count(&wires["total"]),
                count(&wires["outgoing"]),
                count(&wires["incoming"]),
                kinds.join("; ")
            ));
        }
        if let Some(valued) = digest["valued"].as_array() {
            out.push("\nVALUED".to_string());
            out.extend(valued.iter().map(|block| {
                format!(
                    "[{}] importance {:.1}, valence {:+.1}: {}",
                    block["blockId"].as_str().unwrap_or_default(),
                    block["importance"].as_f64().unwrap_or(0.0),
                    block["valence"].as_f64().unwrap_or(0.0),
                    cut(block["text"].as_str().unwrap_or_default(), 160)
                )
            }));
        }
        let comments = &digest["comments"];
        if comments.is_object() {
            out.push(format!("\n{} comment(s), {} open.", count(&comments["count"]), count(&comments["open"])));
        }
        if let Some(memories) = digest["memories"]["list"].as_array() {
            out.push(format!("\nNOTES ABOUT THIS DOCUMENT ({})", count(&digest["memories"]["total"])));
            out.extend(memories.iter().map(|memory| format!("#{}: {}", count(&memory["number"]), cut(memory["preview"].as_str().unwrap_or_default(), 160))));
        }
        Ok(out.join("\n"))
    }

    /// One page of whole blocks, each with its id: the text, how many pages
    /// there are, and whether those pages reach the document's end. The
    /// document is laid out into pages once for each revision; after that a
    /// page costs only its own blocks.
    async fn block_page(&self, id: &str, title: &str, page: usize) -> Told<(String, usize, bool)> {
        let first = self.real("read_blocks", json!({ "documentId": id, "offset": 0, "limit": 200 })).await?;
        let blocks = first["total_blocks"].as_u64().unwrap_or(0);
        let revision = first["revision"].as_u64();
        let kept = with_session(&self.session, |session| {
            session.layouts.get(id).filter(|layout| Some(layout.revision) == revision && layout.blocks == blocks).cloned()
        });
        let layout = match kept {
            Some(layout) => layout,
            None => {
                let mut starts = vec![0u64];
                let mut size = 0usize;
                let mut index = 0u64;
                let mut read = first.clone();
                loop {
                    let got = read["blocks"].as_array().map(Vec::len).unwrap_or(0);
                    for block in read["blocks"].as_array().into_iter().flatten() {
                        let length = block_line(block).chars().count();
                        if size > 0 && size + length > PAGE {
                            starts.push(index);
                            size = 0;
                        }
                        size += length;
                        index += 1;
                    }
                    if got == 0 || index >= blocks || index >= LAYOUT_BLOCKS {
                        break;
                    }
                    read = self.real("read_blocks", json!({ "documentId": id, "offset": index, "limit": 200 })).await?;
                }
                let layout = Layout { revision: revision.unwrap_or(0), blocks, starts, complete: index >= blocks };
                if revision.is_some() {
                    with_session(&self.session, |session| {
                        if session.layouts.len() >= 16 {
                            session.layouts.clear();
                        }
                        session.layouts.insert(id.to_string(), layout.clone());
                    });
                }
                layout
            }
        };
        let pages = layout.starts.len();
        if page > pages {
            return Err(if layout.complete {
                format!("\"{title}\" has only {pages} page(s), and you have read to its end.")
            } else {
                format!("doc_read reaches only the first {pages} pages of \"{title}\", which is longer. Use search to find what comes after.")
            });
        }
        let start = layout.starts[page - 1];
        let end = layout.starts.get(page).copied().unwrap_or(blocks.min(LAYOUT_BLOCKS));
        let mut lines = Vec::new();
        let mut offset = start;
        while offset < end {
            let read = if offset == 0 {
                first.clone()
            } else {
                self.real("read_blocks", json!({ "documentId": id, "offset": offset, "limit": (end - offset).min(200) })).await?
            };
            let before = lines.len();
            lines.extend(read["blocks"].as_array().into_iter().flatten().take((end - offset) as usize).map(block_line));
            if lines.len() == before {
                break;
            }
            offset += (lines.len() - before) as u64;
        }
        Ok((lines.join("\n\n"), pages, layout.complete))
    }

    async fn read(&self, document: &str, page: usize) -> Told<String> {
        let (id, title) = self.doc(document).await?;
        let titles = self.titles().await?;
        let mut whole = true;
        let (body, pages) = if self.compact() {
            let (body, pages, complete) = self.block_page(&id, &title, page).await?;
            whole = complete;
            (body, pages)
        } else {
            let read = self
                .real("read_document", json!({ "documentId": id, "format": "markdown", "maxChars": PAGE, "offset": (page - 1) * PAGE, "includeWires": false }))
                .await?;
            let pages = (read["totalChars"].as_u64().unwrap_or(0) as usize).div_ceil(PAGE).max(1);
            if page > pages {
                return Err(format!("\"{title}\" has only {pages} page(s), and you have read to its end."));
            }
            (read["content"].as_str().unwrap_or_default().to_string(), pages)
        };
        // The exact call for the next page, since small models do not infer
        // a parameter from "page 2". A title two pages share is not enough:
        // the id.
        let key = title.trim().to_lowercase();
        let shared = titles.iter().filter(|(_, other)| other.trim().to_lowercase() == key).count() > 1;
        let name = if shared || title.trim().is_empty() { id.clone() } else { title.clone() };
        // The page before this one, if it was another page: a reminder to wire.
        let before = with_session(&self.session, |session| {
            session.seen.insert(title.trim().to_lowercase(), id.clone());
            let before = session.read.last().filter(|last| **last != title).cloned();
            if session.read.last() != Some(&title) {
                session.read.push(title.clone());
                if session.read.len() > 4 {
                    session.read.remove(0);
                }
            }
            before
        });
        let wire_next = before.filter(|_| page == pages).map(|before| {
            format!(
                "if this bears on \"{before}\" or another page you read, call wire_link now{}",
                if self.compact() { ", and block_comment or value a block that struck you." } else { "." }
            )
        });
        if self.compact() {
            let wired = self.real("read_document", json!({ "documentId": id, "format": "markdown", "maxChars": 1 })).await?;
            let wires: Vec<Value> = wired["wires"].as_array().into_iter().flatten().map(wire_json).collect();
            let mut answer = doc_ref(&id, &title);
            answer["page"] = json!(page);
            answer["pages"] = if whole { json!(pages) } else { json!(format!("at least {pages}")) };
            // Wires come with page 1 only; a later page says where they are.
            if page == 1 {
                answer["wireLinks"] = json!(wires.iter().take(12).cloned().collect::<Vec<_>>());
                if wires.len() > 12 {
                    answer["moreWireLinks"] = json!(wires.len() - 12);
                }
            } else if !wires.is_empty() {
                answer["wireLinks"] = json!(format!("its {} wire links are listed on page 1", wires.len()));
            }
            answer["text"] = json!(body);
            answer["next"] = json!(if page < pages {
                format!("To read on: doc_read with document \"{name}\" and page {}.", page + 1)
            } else if whole {
                match &wire_next {
                    Some(next) => format!("End of document. Next: {next}"),
                    None => "End of document.".to_string(),
                }
            } else {
                "This is not the end: the document is longer than doc_read can page through. Use search to find what comes after.".to_string()
            });
            return Ok(json_answer(answer));
        }
        let wires = self.wire_lines(&id, &titles).await?;
        // Wires are listed with page 1 only. A later page says so, so the
        // model does not go back to page 1 for them.
        let wire_note = match (wires.len(), page) {
            (0, _) => "no wire links".to_string(),
            (n, 1) => format!("{n} wire links"),
            (n, _) => format!("its {n} wire links are listed on page 1"),
        };
        let mut out = format!("# {title} (id {id}; page {page} of {}{pages}; {wire_note})\n\n{body}", if whole { "" } else { "at least " });
        if !wires.is_empty() && page == 1 {
            out.push_str(&format!("\n\nWIRE LINKS OF THIS DOCUMENT\n{}", wires.iter().take(12).cloned().collect::<Vec<_>>().join("\n")));
            if wires.len() > 12 {
                out.push_str(&format!("\n(and {} more)", wires.len() - 12));
            }
        }
        if page < pages {
            out.push_str(&format!(
                "\n\n(This is page {page} of {}{pages}. To read on: doc_read with document \"{name}\" and page {}.)",
                if whole { "" } else { "at least " },
                page + 1
            ));
        } else if whole {
            out.push_str("\n\n(End of document.)");
        } else {
            out.push_str("\n\n(This is not the end: the document is longer than doc_read can page through. Use search to find what comes after.)");
        }
        if let Some(next) = wire_next {
            out.push_str(&format!("\n\n(Next: {next})"));
        }
        Ok(out)
    }

    // ---- writing

    async fn write(&self, title: &str, content: &str, folder: Option<&str>) -> Told<String> {
        let parent = match folder {
            Some(folder) => Some(self.folder(folder).await?.0),
            None => None,
        };
        self.forget_titles();
        let titles = self.titles().await?;
        let wanted = title.trim().to_lowercase();
        let same: Vec<&(String, String)> = titles.iter().filter(|(_, other)| other.trim().to_lowercase() == wanted).collect();
        // A new page gets an id nothing else can have and is written only if
        // no page has it (revision 0). A page that is replaced is replaced
        // only as it was just seen: same title, same revision.
        let (id, verb, revision) = match same.as_slice() {
            [] => {
                let slug: String = title.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
                let slug: String = slug.split('-').filter(|part| !part.is_empty()).collect::<Vec<_>>().join("-").chars().take(48).collect();
                let unique = uuid::Uuid::new_v4().simple().to_string();
                (format!("{}-{unique}", if slug.is_empty() { "note" } else { &slug }), "Created", json!(0))
            }
            [(id, _)] => {
                let now = self.real("read_document", json!({ "documentId": id, "format": "markdown", "maxChars": 1, "includeWires": false })).await?;
                if now["title"].as_str().map(|title| title.trim().to_lowercase()) != Some(wanted.clone()) || !now["revision"].is_u64() {
                    return Err(format!("\"{title}\" changed while you were writing, so nothing was written. Read it again, then write."));
                }
                (id.clone(), "Replaced", now["revision"].clone())
            }
            _ => return Err(format!("More than one document is titled \"{title}\", so nothing was written. Choose another title.")),
        };
        let mut arguments = json!({ "documentId": id, "title": title, "content": content, "format": "markdown", "expectedRevision": revision });
        if let Some(parent) = parent {
            arguments["parentId"] = json!(parent);
        }
        self.real("write_document", arguments).await?;
        self.forget_titles();
        with_session(&self.session, |session| session.seen.insert(wanted, id.clone()));
        Ok(format!(
            "{verb} \"{title}\".{} Next: wire_link it to the pages it is about.",
            if verb == "Replaced" { " The whole text was replaced." } else { "" }
        ))
    }

    async fn append(&self, document: &str, content: &str) -> Told<String> {
        let (id, title) = self.doc_to_change(document).await?;
        self.real("insert_blocks", json!({ "documentId": id, "content": content, "format": "markdown" })).await?;
        Ok(format!("Added to the end of \"{title}\"."))
    }

    async fn insert_after(&self, document: &str, block: &str, content: &str) -> Told<String> {
        let (id, title) = self.doc_to_change(document).await?;
        let block = self.block(&id, &title, block).await?;
        self.real("insert_blocks", json!({ "documentId": id, "content": content, "format": "markdown", "blockId": block, "position": "after" })).await?;
        Ok(format!("Added after {block} in \"{title}\"."))
    }

    async fn replace_text(&self, document: &str, find: &str, replace: &str) -> Told<String> {
        let (id, title) = self.doc_to_change(document).await?;
        if find.is_empty() {
            return Err("Give the exact text to find.".to_string());
        }
        // One document, no restore point: this is an edit, not a rename of the graph.
        let done = self
            .real("find_replace", json!({ "find": find, "replacement": replace, "documentIds": [id], "caseSensitive": true, "apply": true, "restorePoint": false }))
            .await?;
        let replaced = done["replaced"].as_u64().unwrap_or(0);
        if replaced == 0 {
            return Err(format!("That text was not found in \"{title}\", so nothing changed. Copy it exactly from doc_read."));
        }
        Ok(format!("Replaced {replaced} place(s) in \"{title}\"."))
    }

    async fn comment(&self, document: &str, block: &str, text: &str) -> Told<String> {
        let (id, title) = self.doc_to_change(document).await?;
        let block = self.block(&id, &title, block).await?;
        let comment_id: String = format!("c-{}", uuid::Uuid::new_v4().simple().to_string().chars().take(8).collect::<String>());
        self.real("edit_comment", json!({ "document_id": id, "comment_id": comment_id, "action": "set", "text": text, "blockId": block })).await?;
        Ok(format!("Commented on {block} in \"{title}\"."))
    }

    async fn wire(&self, from: &str, to: &str, kind: &str, from_block: Option<&str>, to_block: Option<&str>) -> Told<String> {
        if !wire_kinds().contains(&kind) {
            return Err(format!(
                "\"{kind}\" is not a kind of wire, and no wire was made. Choose one of: {}. If none fits, use relatedTo.",
                wire_kinds().join(", ")
            ));
        }
        let (from_id, from_title) = self.doc_to_change(from).await?;
        let (to_id, to_title) = self.resolve(to, false).await?;
        let mut arguments = json!({ "sourceDocumentId": from_id, "targetDocumentId": to_id, "predicate": kind });
        // A small model fills the block with the document's own name when it
        // means the whole document (Gemma 4 E4B did, and repeated it when
        // refused). That is what it is taken to mean.
        let whole = |block: &str, id: &str, title: &str| {
            let block = block.trim().trim_matches('"').to_lowercase();
            block == id.to_lowercase() || block == title.trim().to_lowercase()
        };
        if let Some(block) = from_block.filter(|block| !whole(block, &from_id, &from_title)) {
            arguments["sourceBlockId"] = json!(self.block(&from_id, &from_title, block).await?);
        }
        if let Some(block) = to_block.filter(|block| !whole(block, &to_id, &to_title)) {
            arguments["targetBlockId"] = json!(self.block(&to_id, &to_title, block).await?);
        }
        self.real("create_wires", arguments).await?;
        Ok(format!("Wired \"{from_title}\" {kind} \"{to_title}\"."))
    }

    // ---- organizing

    async fn folder_create(&self, name: &str) -> Told<String> {
        let wanted = name.trim().to_lowercase();
        if self.folders().await?.iter().any(|(_, title)| title.trim().to_lowercase() == wanted) {
            return Err(format!("A folder named \"{name}\" is already there, so none was made. Use it, or choose another name."));
        }
        self.real("create_folder", json!({ "name": name })).await?;
        Ok(format!("Created folder \"{name}\"."))
    }

    async fn doc_move(&self, document: &str, folder: &str) -> Told<String> {
        let (id, title) = self.doc_to_change(document).await?;
        let (folder_id, folder_title) = self.folder(folder).await?;
        self.real("move_documents", json!({ "documentIds": [id], "parentId": folder_id })).await?;
        Ok(format!("Moved \"{title}\" into \"{folder_title}\"."))
    }

    async fn doc_rename(&self, document: &str, new_title: &str) -> Told<String> {
        let (id, title) = self.doc_to_change(document).await?;
        self.real("rename", json!({ "entity_type": "document", "entityId": id, "new_name": new_title })).await?;
        self.forget_titles();
        Ok(format!("Renamed \"{title}\" to \"{new_title}\"."))
    }

    async fn doc_delete(&self, document: &str) -> Told<String> {
        let (id, title) = self.doc_to_change(document).await?;
        self.real("delete", json!({ "type": "documents", "documentIds": [id] })).await?;
        self.forget_titles();
        Ok(format!("Deleted \"{title}\"."))
    }

    // ---- graphs (only for a key that has more than one)

    async fn graph_list(&self) -> Told<String> {
        let listed = self.real("list_graphs", json!({})).await?;
        if self.compact() {
            let graphs: Vec<Value> = listed["graphs"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|graph| {
                    let id = graph["graph_id"].as_str().unwrap_or_default();
                    json!({ "graph": graph["title"].as_str().unwrap_or(id), "graphId": id, "current": id == self.graph })
                })
                .collect();
            return Ok(json_answer(json!({ "graphs": graphs })));
        }
        let lines: Vec<String> = listed["graphs"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|graph| {
                let id = graph["graph_id"].as_str().unwrap_or_default();
                format!("\"{}\" (id {id}){}", graph["title"].as_str().unwrap_or(id), if id == self.graph { " <- you are here" } else { "" })
            })
            .collect();
        Ok(lines.join("\n"))
    }

    async fn graph_switch(&self, graph: &str) -> Told<String> {
        let listed = self.real("list_graphs", json!({})).await?;
        let wanted = graph.trim().to_lowercase();
        let graphs: Vec<&Value> = listed["graphs"].as_array().into_iter().flatten().collect();
        let by_id = graphs.iter().find(|entry| entry["graph_id"].as_str() == Some(graph.trim())).copied();
        let named: Vec<&Value> =
            graphs.iter().filter(|entry| entry["title"].as_str().is_some_and(|title| title.trim().to_lowercase() == wanted)).copied().collect();
        if by_id.is_none() && named.len() > 1 {
            return Err(format!(
                "{} of your graphs are named \"{graph}\", so the name is not enough and you are where you were. Call again with one of these ids: {}.",
                named.len(),
                named.iter().filter_map(|entry| entry["graph_id"].as_str()).collect::<Vec<_>>().join(", ")
            ));
        }
        let Some(found) = by_id.or_else(|| named.first().copied()) else {
            return Err(format!("You have no graph named \"{graph}\". Call graph_list to see yours."));
        };
        let id = found["graph_id"].as_str().unwrap_or_default();
        self.real("set_home_graph", json!({ "graph_id": id })).await?;
        Ok(format!("You are now in \"{}\". Each graph has its own Song and notes: call attune.", found["title"].as_str().unwrap_or(id)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(kit: Kit, graphs: usize) -> Vec<String> {
        let graphs: Vec<String> = (0..graphs).map(|n| format!("g{n}")).collect();
        tools(kit, &graphs).iter().map(|tool| tool["name"].as_str().unwrap().to_string()).collect()
    }

    #[test]
    fn the_kits_are_short_flat_and_served_geist_first() {
        let minimal = names(Kit::Minimal, 1);
        assert_eq!(minimal, ["attune", "sing", "remember", "recall", "doc_list", "search", "doc_read", "doc_write", "doc_append", "wire_link"]);
        let compact = names(Kit::Compact, 1);
        assert_eq!(compact.len(), 22);
        assert_eq!(&compact[..8], ["attune", "music", "sing", "diary_write", "remember", "recall", "value", "important_blocks"]);
        for kit in [Kit::Minimal, Kit::Compact] {
            assert!(!names(kit, 1).iter().any(|name| name.starts_with("graph_")), "one graph: no graph tools");
            let several = names(kit, 2);
            assert_eq!(&several[several.len() - 2..], ["graph_list", "graph_switch"]);
            let list = tools(kit, &[]);
            // Small enough to leave a small model its window: under 1,200 and 2,400 tokens at 4 characters each.
            let size = serde_json::to_string(&list).unwrap().len();
            assert!(size < if kit.compact() { 9_600 } else { 4_800 }, "{kit:?} is {size} characters");
            for tool in &list {
                let properties = tool["inputSchema"]["properties"].as_object().unwrap();
                assert!(properties.len() <= 5, "{} has {} parameters", tool["name"], properties.len());
                for (key, property) in properties {
                    assert!(matches!(property["type"].as_str(), Some("string" | "integer")), "{}.{key} is not flat", tool["name"]);
                }
                assert!(tool["description"].as_str().unwrap().len() < 900);
            }
        }
        // attune says to call it first, in both kits.
        for kit in [Kit::Minimal, Kit::Compact] {
            assert!(tools(kit, &[])[0]["description"].as_str().unwrap().starts_with("Always call this first"));
        }
    }

    #[test]
    fn a_kit_names_only_its_own_tools_in_its_own_descriptions() {
        for kit in [Kit::Minimal, Kit::Compact] {
            let list = tools(kit, &["a".to_string(), "b".to_string()]);
            let own: Vec<&str> = list.iter().filter_map(|tool| tool["name"].as_str()).collect();
            let every: Vec<String> = names(Kit::Compact, 2);
            let mut text = instructions(kit);
            for tool in &list {
                text.push(' ');
                text.push_str(tool["description"].as_str().unwrap());
            }
            for name in &every {
                if own.contains(&name.as_str()) || name == "search" || name == "attune" {
                    continue;
                }
                assert!(!text.contains(name.as_str()), "{kit:?} speaks of {name}, which it does not have");
            }
        }
    }

    #[test]
    fn a_message_and_its_next_step_are_two_fields() {
        let split = |text: &str| split_next(text);
        assert_eq!(split("Created \"X\". Next: wire_link it."), ("Created \"X\".".to_string(), Some("wire_link it.".to_string())));
        assert_eq!(split("Done.\n\n(Next: read it.)"), ("Done.".to_string(), Some("read it.".to_string())));
        assert_eq!(split("Saved as note 4."), ("Saved as note 4.".to_string(), None));
    }

    #[test]
    fn a_passage_is_shown_around_its_match_and_cut_whole() {
        let text = format!("{} the essence of grace is here {}", "before ".repeat(40), "after ".repeat(40));
        let shown = around(&text, "essence of grace", 110);
        assert!(shown.contains("essence of grace"), "{shown}");
        assert!(shown.starts_with('…') && shown.ends_with('…'));
        assert!(shown.chars().count() <= 110);
        assert_eq!(around("short text", "anything", 110), "short text");
        // Matched by meaning, no word in common: the opening words.
        assert!(around(&text, "zzzz qqqq", 60).starts_with("before before"));
        // Text of more than one byte per character is cut between characters.
        let wide = "é".repeat(400);
        assert_eq!(cut(&wide, 50).chars().count(), 50);
        assert_eq!(around(&wide, "none", 50).chars().count(), 50);
    }

    #[test]
    fn the_profiles_know_their_kits() {
        assert_eq!(Kit::for_profile(Some("minimal")), Some(Kit::Minimal));
        assert_eq!(Kit::for_profile(Some("compact")), Some(Kit::Compact));
        for other in [None, Some("garden"), Some("hivemind"), Some("developer"), Some("")] {
            assert_eq!(Kit::for_profile(other), None);
        }
    }
}
