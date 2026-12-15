//! The compact and minimal kits through the real routes, with real stored
//! keys (`mcp_kits`). A child of the offline integration tests: it borrows
//! their isolated profile, state and request helpers.
use super::*;

const SECOND: &str = "kit-second-graph";

async fn kit_app(profile: &IsolatedProfile) -> (Arc<LoopbackState>, Router) {
    let state = test_state(profile);
    create_graph_service(
        &state.app,
        CreateGraphInput { graph_id: Some(SECOND.into()), title: "The second graph".into(), description: None, operation_id: None },
    )
    .unwrap();
    let app = crate::loopback_mcp_routes::loopback_mcp_router()
        .merge(crate::loopback_owner_routes::loopback_owner_router())
        .layer(middleware::from_fn_with_state(state.clone(), crate::loopback_actor_middleware::loopback_actor_middleware))
        .with_state(state.clone());
    call(&app, OWNER_TOKEN, "create_folder", json!({"graphId": GRAPH, "name": "essays", "folderId": "f-essays"})).await;
    for (id, title, text) in [
        ("grace", "ON GRACE", "Grace is not earned.\n\nIt arrives the way weather arrives, and the gardener only tends the ground it falls on."),
        ("habit", "HABIT", "A habit is a path worn by walking.\n\nWhat we repeat becomes the ground under what we choose."),
        ("begin-a", "THE BEGINNING", "The first of two pages with one title."),
        ("begin-b", "THE BEGINNING", "The second of two pages with one title."),
    ] {
        call(&app, OWNER_TOKEN, "write_document", json!({"graphId": GRAPH, "documentId": id, "title": title, "content": text, "format": "markdown", "parentId": "f-essays"})).await;
    }
    call(&app, OWNER_TOKEN, "write_document", json!({"graphId": SECOND, "documentId": "elsewhere", "title": "ELSEWHERE", "content": "A page of the second graph."})).await;
    (state, app)
}

async fn kit_key(app: &Router, profile: &str, graphs: Value) -> String {
    let (status, issued) = http(app, Method::POST, "/owner/connectors", OWNER_TOKEN, json!({"label": format!("kit-{profile}"), "grantProfileId": profile, "graphIds": graphs})).await;
    assert_eq!(status, StatusCode::OK, "{issued}");
    issued["token"].as_str().unwrap().to_string()
}

/// One kit tool call: the text, and whether it was a refusal.
async fn kit(app: &Router, token: &str, name: &str, arguments: Value) -> Result<String, String> {
    let response = rpc(app, token, "tools/call", json!({"name": name, "arguments": arguments})).await;
    assert!(response.get("error").is_none(), "a kit answers with a result, never a protocol error: {name} {response}");
    let result = &response["result"];
    assert!(result.get("structuredContent").is_none(), "a kit answers in text only: {name}");
    let text = result["content"][0]["text"].as_str().unwrap_or_default().to_string();
    if result["isError"] == true {
        // A compact refusal is {"error": ...}; its words are the same as minimal's.
        return Err(match serde_json::from_str::<Value>(&text) {
            Ok(Value::Object(object)) => object.get("error").and_then(Value::as_str).unwrap_or(&text).to_string(),
            _ => text,
        });
    }
    Ok(text)
}

/// One compact kit call that succeeds: its JSON answer.
async fn kj(app: &Router, token: &str, name: &str, arguments: Value) -> Value {
    let text = kit(app, token, name, arguments).await.unwrap_or_else(|error| panic!("{name} refused: {error}"));
    serde_json::from_str(&text).unwrap_or_else(|_| panic!("a compact answer is JSON: {name}: {text}"))
}

/// The block ids of a compact doc_read answer.
fn json_block_ids(read: &Value) -> Vec<String> {
    block_ids(read["text"].as_str().unwrap_or_default())
}

fn block_ids(text: &str) -> Vec<String> {
    text.lines().filter_map(|line| line.strip_prefix('[')).filter_map(|rest| rest.split_once(']')).map(|(id, _)| id.to_string()).filter(|id| id.starts_with("block-")).collect()
}

#[tokio::test]
async fn the_compact_kit_reads_writes_wires_comments_and_keeps_its_geist() {
    let _serial = crate::tauri_runtime::profile_env_serial().lock().unwrap_or_else(|p| p.into_inner());
    let profile = IsolatedProfile::new();
    let (_state, app) = kit_app(&profile).await;
    let key = kit_key(&app, "compact", json!([GRAPH])).await;

    // What it is shown: its kit, 22 tools, in the kit's own words.
    let listed = rpc(&app, &key, "tools/list", json!({})).await;
    let names: Vec<&str> = listed["result"]["tools"].as_array().unwrap().iter().filter_map(|tool| tool["name"].as_str()).collect();
    assert_eq!(names.len(), 22, "{names:?}");
    assert_eq!(names[0], "attune");
    assert!(!names.contains(&"read_document") && !names.contains(&"graph_list"));
    let welcome = rpc(&app, &key, "initialize", json!({})).await;
    assert!(welcome["result"]["instructions"].as_str().unwrap().contains("call attune"));
    // The full tools behind the kit are not its tools.
    let direct = kit(&app, &key, "read_document", json!({"documentId": "grace"})).await.unwrap_err();
    assert!(direct.starts_with("There is no tool named read_document. The tools are: attune,"), "{direct}");

    // Compact answers in JSON: named fields, one object (2026-12-10).
    let attuned = kj(&app, &key, "attune", json!({})).await;
    assert_eq!(attuned["graph"]["documents"], 4, "{attuned}");
    assert_eq!(attuned["graph"]["folders"], 1, "{attuned}");
    assert!(attuned["song"]["verses"].is_array() && attuned["valued"]["passages"].is_array(), "{attuned}");
    assert!(attuned["next"].as_str().unwrap().ends_with("to follow an idea."), "{attuned}");

    // Browsing: every document with its title and id.
    let folders = kj(&app, &key, "doc_list", json!({})).await;
    assert_eq!(folders["folders"][0], json!({"folder": "essays", "documents": 4}), "{folders}");
    let listed = kj(&app, &key, "doc_list", json!({"folder": "essays"})).await;
    assert_eq!(listed["in"], "essays", "{listed}");
    let documents = listed["documents"].as_array().unwrap();
    assert!(documents.contains(&json!({"document": "ON GRACE", "documentId": "grace"})), "{listed}");
    assert!(documents.contains(&json!({"document": "THE BEGINNING", "documentId": "begin-b"})), "{listed}");

    // Reading, by title in any case, with block ids, pages and an end mark.
    let grace = kj(&app, &key, "doc_read", json!({"document": "on grace"})).await;
    assert_eq!((grace["document"].as_str(), grace["documentId"].as_str(), grace["page"].as_u64(), grace["pages"].as_u64()), (Some("ON GRACE"), Some("grace"), Some(1), Some(1)), "{grace}");
    assert_eq!(grace["wireLinks"], json!([]), "{grace}");
    assert_eq!(grace["next"], "End of document.", "{grace}");
    let grace_blocks = json_block_ids(&grace);
    assert_eq!(grace_blocks.len(), 2, "{grace}");
    let habit = kj(&app, &key, "doc_read", json!({"document": "HABIT"})).await;
    assert!(habit["next"].as_str().unwrap().starts_with("End of document. Next: if this bears on \"ON GRACE\" or another page you read, call wire_link now, and block_comment or value"), "{habit}");
    let habit_blocks = json_block_ids(&habit);
    assert!(kit(&app, &key, "doc_read", json!({"document": "HABIT", "page": 2})).await.unwrap_err().contains("only 1 page(s)"));

    // A title two pages share: refused with the ids until one was shown, then it means that one.
    let (_, fresh) = (0, kit_key(&app, "compact", json!([GRAPH])).await);
    let shared = kit(&app, &fresh, "doc_read", json!({"document": "THE BEGINNING"})).await.unwrap_err();
    assert!(shared.contains("2 documents are titled") && shared.contains("begin-a") && shared.contains("begin-b"), "{shared}");
    assert!(kj(&app, &fresh, "doc_read", json!({"document": "begin-b"})).await["text"].as_str().unwrap().contains("second of two"));
    assert!(kj(&app, &fresh, "doc_read", json!({"document": "THE BEGINNING"})).await["text"].as_str().unwrap().contains("second of two"), "the page last shown is the one meant");
    let near = kit(&app, &key, "doc_read", json!({"document": "GRACE"})).await.unwrap_err();
    assert_eq!(near, "No document is named exactly \"GRACE\". The closest are: \"ON GRACE\".");

    // Search: titles and passages in one answer, and it says when it searched by words only.
    let found = kj(&app, &key, "search", json!({"query": "gardener tends"})).await;
    let passage = &found["passages"][0];
    assert_eq!((passage["document"].as_str(), passage["documentId"].as_str()), (Some("ON GRACE"), Some("grace")), "{found}");
    assert!(passage["block"].as_str().unwrap().starts_with("block-") && passage["text"].as_str().unwrap().contains("gardener"), "{found}");
    assert!(found["next"].as_str().unwrap().starts_with("To read one: doc_read with its document title"), "{found}");
    assert!(kit(&app, &key, "search", json!({"q": "x"})).await.unwrap_err().starts_with("search was not run (missing: query; not a parameter: q)"));

    // Writing: a new page, more at its end, a few words changed.
    // A message answer: what was done, and the step after it.
    let wrote = kj(&app, &key, "doc_write", json!({"title": "Reading notes", "content": "# First\n\nGrace and habit are one road.", "folder": "essays"})).await;
    assert_eq!(wrote, json!({"ok": true, "message": "Created \"Reading notes\".", "next": "wire_link it to the pages it is about."}));
    assert_eq!(kj(&app, &key, "doc_append", json!({"document": "Reading notes", "content": "A second thought."})).await, json!({"ok": true, "message": "Added to the end of \"Reading notes\"."}));
    assert_eq!(kj(&app, &key, "doc_replace_text", json!({"document": "Reading notes", "find": "one road", "replace": "two names for one road"})).await["message"], "Replaced 1 place(s) in \"Reading notes\".");
    assert!(kit(&app, &key, "doc_replace_text", json!({"document": "Reading notes", "find": "not in it", "replace": "x"})).await.unwrap_err().contains("was not found"));
    let notes = kj(&app, &key, "doc_read", json!({"document": "Reading notes"})).await["text"].as_str().unwrap().to_string();
    assert!(notes.contains("two names for one road") && notes.contains("A second thought."), "{notes}");
    let again = kj(&app, &key, "doc_write", json!({"title": "reading NOTES", "content": "Replaced whole."})).await["message"].as_str().unwrap().to_string();
    assert!(again.starts_with("Replaced \"reading NOTES\".") && again.ends_with("The whole text was replaced."), "{again}");
    assert!(kit(&app, &key, "doc_write", json!({"title": "THE BEGINNING", "content": "x"})).await.unwrap_err().contains("nothing was written"));

    // Wiring: whole documents, then two blocks; an unknown kind and an unknown block are refused in plain words.
    assert_eq!(kj(&app, &key, "wire_link", json!({"from_document": "ON GRACE", "to_document": "HABIT", "kind": "intensifiesWith"})).await["message"], "Wired \"ON GRACE\" intensifiesWith \"HABIT\".");
    kit(&app, &key, "wire_link", json!({"from_document": "HABIT", "to_document": "ON GRACE", "kind": "grounds", "from_block": habit_blocks[1], "to_block": grace_blocks[1]})).await.unwrap();
    let kind = kit(&app, &key, "wire_link", json!({"from_document": "HABIT", "to_document": "ON GRACE", "kind": "explains"})).await.unwrap_err();
    assert!(kind.starts_with("\"explains\" is not a kind of wire, and no wire was made. Choose one of: grounds,") && kind.ends_with("If none fits, use relatedTo."), "{kind}");
    let short = habit_blocks[0].trim_start_matches("block-");
    assert!(kit(&app, &key, "wire_link", json!({"from_document": "HABIT", "to_document": "ON GRACE", "kind": "supports", "from_block": short})).await.is_ok(), "a missing prefix is forgiven when the block is there");
    // The document's own title or id in a block field means the whole document.
    assert!(kit(&app, &key, "wire_link", json!({"from_document": "HABIT", "to_document": "ON GRACE", "kind": "qualifies", "from_block": "HABIT", "to_block": "grace"})).await.is_ok());
    let missing = kit(&app, &key, "wire_link", json!({"from_document": "HABIT", "to_document": "ON GRACE", "kind": "supports", "from_block": "block-00000000"})).await.unwrap_err();
    assert!(missing.starts_with("\"HABIT\" has no block block-00000000."), "{missing}");
    let wired = kj(&app, &key, "doc_read", json!({"document": "ON GRACE"})).await;
    let links = wired["wireLinks"].as_array().unwrap();
    assert_eq!(links.len(), 4, "{wired}");
    assert!(links.iter().any(|link| link["direction"] == "out" && link["kind"] == "intensifiesWith" && link["other"] == "HABIT" && link["otherId"] == "habit"), "{wired}");
    let wires = call(&app, OWNER_TOKEN, "get_wires", json!({"graphId": GRAPH, "documentId": "grace"})).await;
    assert_eq!(wires["count"], 4, "the wires are real wires: {wires}");

    // Comment, value, notes, Song, Diary.
    let message = |answer: Value| answer["message"].as_str().unwrap_or_default().to_string();
    assert!(message(kj(&app, &key, "block_comment", json!({"document": "ON GRACE", "block": grace_blocks[0], "text": "Is weather the right word?"})).await).starts_with("Commented on block-"));
    assert!(message(kj(&app, &key, "value", json!({"document": "ON GRACE", "block": grace_blocks[1], "importance": 4, "valence": 2})).await).starts_with("Valued block-"));
    let valued = kj(&app, &key, "important_blocks", json!({})).await;
    assert!(valued["passages"].as_array().unwrap().iter().any(|passage| passage["document"] == "ON GRACE" && passage["block"] == grace_blocks[1].as_str()), "{valued}");
    // A limit: 5 unless asked, at most 15, and 0 is refused.
    assert!(message(kj(&app, &key, "value", json!({"document": "ON GRACE", "block": grace_blocks[0], "importance": 3})).await).starts_with("Valued block-"));
    let count = |answer: Value| answer["passages"].as_array().map(Vec::len).unwrap_or(0);
    assert_eq!(count(kj(&app, &key, "important_blocks", json!({})).await), 5, "the fixture values more than 5 blocks");
    assert!(count(kj(&app, &key, "important_blocks", json!({"limit": 15})).await) > 5);
    assert_eq!(count(kj(&app, &key, "important_blocks", json!({"limit": 1})).await), 1);
    let capped = kj(&app, &key, "important_blocks", json!({"limit": 99})).await;
    assert_eq!(capped["note"], "The most it lists at once is 15.", "{capped}");
    assert!(kit(&app, &key, "important_blocks", json!({"limit": 0})).await.unwrap_err().starts_with("important_blocks was not run (limit 0"));
    assert!(message(kj(&app, &key, "remember", json!({"text": "Read grace and habit; wire the reading notes next."})).await).starts_with("Saved as note "));
    let recalled = kj(&app, &key, "recall", json!({})).await;
    assert!(recalled["notes"].as_array().unwrap().iter().any(|note| note["text"].as_str().unwrap().contains("wire the reading notes next") && note["number"].is_u64()), "{recalled}");

    // How many notes recall shows: the profile's default (compact 6, minimal 4).
    for n in 0..8 {
        call(&app, OWNER_TOKEN, "remember", json!({"graphId": GRAPH, "content": format!("counted note {n}")})).await;
    }
    let shown = |text: &str| text.lines().filter(|line| line.contains("counted note")).count();
    let compact_notes = kj(&app, &key, "recall", json!({})).await;
    assert_eq!(compact_notes["notes"].as_array().unwrap().iter().filter(|note| note["text"].as_str().unwrap().contains("counted note")).count(), 6);
    let small = kit_key(&app, "minimal", json!([GRAPH])).await;
    assert_eq!(shown(&kit(&app, &small, "recall", json!({})).await.unwrap()), 4);

    // The digest: the look before the read, in plain text.
    call(&app, OWNER_TOKEN, "remember", json!({"graphId": GRAPH, "content": "Grace and weather belong together.", "anchors": [{"documentId": "grace"}]})).await;
    let digest = kj(&app, &key, "doc_digest", json!({"document": "on grace"})).await;
    assert_eq!((digest["document"].as_str(), digest["documentId"].as_str(), digest["folder"].as_str()), (Some("ON GRACE"), Some("grace"), Some("essays")), "{digest}");
    assert_eq!((digest["words"].as_u64(), digest["blocks"].as_u64(), digest["pages"].as_u64()), (Some(20), Some(2), Some(1)), "{digest}");
    assert!(digest["opens"].as_str().unwrap().starts_with("Grace is not earned.\nIt arrives the way weather arrives") && digest.get("ends").is_none(), "a short page comes whole: {digest}");
    assert_eq!(digest["wireLinks"]["total"], 5, "five wires come as counts: {digest}");
    assert_eq!(digest["wireLinks"]["byKind"]["intensifiesWith"]["outgoing"], 1, "{digest}");
    assert_eq!(digest["wireLinks"]["byKind"]["recalls"]["incoming"], 1, "{digest}");
    assert_eq!(digest["valued"][0]["block"], grace_blocks[1].as_str(), "{digest}");
    assert!(digest["valued"][0]["text"].as_str().unwrap().starts_with("It arrives"), "{digest}");
    let changed = digest["changed"].as_str().unwrap();
    assert!(changed.len() == 10 && changed.as_bytes()[4] == b'-' && digest["changedBy"] == "kit-compact", "a date, not a stored number: {digest}");
    assert_eq!(digest["comments"], json!({"count": 1, "open": 1}), "{digest}");
    assert_eq!(digest["notes"].as_array().map(Vec::len), Some(1), "{digest}");

    // The full tool: each field once; the storage details only for the owner
    // and developer keys; memories on unless the key may not recall.
    let full = call(&app, OWNER_TOKEN, "document_digest", json!({"graphId": GRAPH, "documentId": "grace"})).await;
    assert_eq!(full["documentId"], "grace");
    assert_eq!(full["size"]["blocks"], 2);
    assert_eq!(full["wires"]["total"], 5);
    assert_eq!(full["comments"], json!({"count": 1, "open": 1}));
    assert_eq!(full["memories"]["total"], 1);
    assert!(full["developer"]["rdfSubject"].is_string(), "{full}");
    for gone in ["metadata", "wire_summary", "valuation_summary", "freshness"] {
        assert!(full.get(gone).is_none(), "{gone}: {full}");
    }
    let none_wanted = call(&app, OWNER_TOKEN, "document_digest", json!({"graphId": GRAPH, "documentId": "grace", "includeMemories": false})).await;
    assert!(none_wanted.get("memories").is_none());
    let mut for_agent = full.clone();
    crate::mcp_agent_timestamps::format_timestamps("document_digest", &mut for_agent);
    assert_eq!(for_agent["memories"]["list"][0]["createdAt"].as_str().map(|at| at.contains('T')), Some(true), "a date for an agent: {for_agent}");

    // Valued is the person's rating with the agents': a block only she rated
    // is shown, and one she let go shows importance 0 (an agent's valence
    // still stands, as in get_important_blocks).
    let rate = |document: &str, block: &str, importance: i64| {
        let request = serde_json::from_value(json!({"documentId": document, "blockId": block, "importance": importance})).unwrap();
        crate::salience_route_service::set_local_user_valuation(_state.app.clone(), GRAPH, request).unwrap();
    };
    rate("habit", &habit_blocks[0], 5);
    let habit = call(&app, OWNER_TOKEN, "document_digest", json!({"graphId": GRAPH, "documentId": "habit"})).await;
    assert_eq!(habit["valued"][0]["blockId"], habit_blocks[0].as_str(), "{habit}");
    assert!(habit["valued"][0]["text"].as_str().unwrap().starts_with("A habit is a path"));
    rate("grace", &grace_blocks[1], 0);
    let let_go = call(&app, OWNER_TOKEN, "document_digest", json!({"graphId": GRAPH, "documentId": "grace"})).await;
    assert_eq!(let_go["valued"][0]["blockId"], grace_blocks[1].as_str(), "{let_go}");
    assert_eq!(let_go["valued"][0]["importance"], 0.0, "{let_go}");
    assert!(let_go["valued"][0]["valence"].as_f64().unwrap() > 0.0, "{let_go}");

    // An ordinary key: no storage details, and an explicit null is the default, not a way past the scopes.
    let ordinary = kit_key(&app, "hivemind", json!([GRAPH])).await;
    let seen = rpc(&app, &ordinary, "tools/call", json!({"name": "document_digest", "arguments": {"graphId": GRAPH, "documentId": "grace"}})).await;
    let seen = &seen["result"]["structuredContent"];
    assert_eq!(seen["documentId"], "grace", "{seen}");
    assert!(seen.get("developer").is_none(), "{seen}");
    let mut reading: Vec<&str> = Vec::new();
    for tool in ["document_digest", "get_workspace"] {
        for scope in crate::loopback_scopes::mcp_tool_scopes(tool) {
            if !reading.contains(&scope) && !crate::loopback_scopes::mcp_tool_scopes("recall").contains(&scope) {
                reading.push(scope);
            }
        }
    }
    let (no_memory, _) = kit_key_with(&app, "compact", json!({"scopes": reading})).await.unwrap();
    let response = rpc(&app, &no_memory, "tools/list", json!({})).await;
    assert!(response["result"]["tools"].as_array().unwrap().iter().any(|tool| tool["name"] == "doc_digest"), "{response}");
    let plain = kj(&app, &no_memory, "doc_digest", json!({"document": "on grace"})).await;
    assert!(plain["document"] == "ON GRACE" && plain.get("notes").is_none(), "given without memories, not refused: {plain}");
    // The same key through the full tool, with includeMemories null: the default for this key, which is none.
    let mut reading_full = reading.clone();
    reading_full.extend(["mcp.tools.read", "mcp.tools.call"]);
    let (status, issued) = http(&app, Method::POST, "/owner/connectors", OWNER_TOKEN, json!({"label": "reader", "scopes": reading_full, "graphIds": [GRAPH]})).await;
    assert_eq!(status, StatusCode::OK, "{issued}");
    assert!(!issued["connector"]["scopes"].as_array().unwrap().iter().any(|scope| scope == "memory.read"), "{issued}");
    let blind = issued["token"].as_str().unwrap().to_string();
    let refused = rpc(&app, &blind, "tools/call", json!({"name": "document_digest", "arguments": {"graphId": GRAPH, "documentId": "grace", "includeMemories": true}})).await;
    assert!(refused["error"]["message"].as_str().unwrap_or_default().contains("memory.read"), "true is refused to this key: {refused}");
    let nulled = rpc(&app, &blind, "tools/call", json!({"name": "document_digest", "arguments": {"graphId": GRAPH, "documentId": "grace", "includeMemories": null}})).await;
    assert!(nulled.get("error").is_none(), "{nulled}");
    let nulled = &nulled["result"]["structuredContent"];
    assert_eq!(nulled["documentId"], "grace", "{nulled}");
    assert!(nulled.get("memories").is_none(), "null does not open the memories: {nulled}");
    assert_eq!(kj(&app, &key, "recall", json!({"query": "zebra"})).await, json!({"notes": [], "message": "No note holds \"zebra\"."}));
    let verse = "The ground was there before the rain.\nI learned its name by walking.";
    assert_eq!(kj(&app, &key, "sing", json!({"verse": verse})).await["message"], "Sung: 2 lines in 1 stanza(s).");
    assert!(kit(&app, &key, "sing", json!({"verse": verse})).await.unwrap_err().contains("already the newest verse"));
    assert!(kj(&app, &key, "music", json!({})).await["verses"][0].as_str().unwrap().contains("I learned its name by walking."));
    assert_eq!(kj(&app, &key, "diary_write", json!({"entry": "I read two pages and wired them. Next: the beginning."})).await["message"], "Diary entry written.");
    assert!(kit(&app, &key, "diary_write", json!({"entry": "One. Two. Three. Four. Five."})).await.unwrap_err().starts_with("An entry is at most four sentences"));
    let attuned = kj(&app, &key, "attune", json!({})).await;
    assert!(attuned["diary"]["entries"][0]["text"].as_str().unwrap().ends_with("Next: the beginning."), "{attuned}");
    assert!(attuned["notes"]["entries"].as_array().is_some_and(|notes| !notes.is_empty()) && attuned["valued"]["passages"].as_array().is_some_and(|valued| !valued.is_empty()), "{attuned}");

    // Organizing.
    let said = |answer: Value| answer["message"].as_str().unwrap_or_default().to_string();
    assert_eq!(said(kj(&app, &key, "folder_create", json!({"name": "mine"})).await), "Created folder \"mine\".");
    assert_eq!(said(kj(&app, &key, "doc_move", json!({"document": "reading NOTES", "folder": "mine"})).await), "Moved \"reading NOTES\" into \"mine\".");
    assert_eq!(said(kj(&app, &key, "doc_rename", json!({"document": "reading NOTES", "new_title": "Notes on grace"})).await), "Renamed \"reading NOTES\" to \"Notes on grace\".");
    assert_eq!(said(kj(&app, &key, "doc_delete", json!({"document": "Notes on grace"})).await), "Deleted \"Notes on grace\".");
    assert!(kit(&app, &key, "doc_read", json!({"document": "Notes on grace"})).await.is_err());
    assert!(kit(&app, &key, "doc_move", json!({"document": "HABIT", "folder": "nowhere"})).await.unwrap_err().contains("The folders are: "));
}

/// The owner's view of a page's text, to prove a refused call changed nothing.
async fn text_of(app: &Router, id: &str) -> String {
    call(app, OWNER_TOKEN, "read_document", json!({"graphId": GRAPH, "documentId": id, "format": "markdown"})).await["content"].as_str().unwrap_or_default().to_string()
}

#[tokio::test]
async fn a_kit_changes_nothing_on_a_wrong_value_or_an_unclear_name() {
    let _serial = crate::tauri_runtime::profile_env_serial().lock().unwrap_or_else(|p| p.into_inner());
    let profile = IsolatedProfile::new();
    let (_state, app) = kit_app(&profile).await;
    let key = kit_key(&app, "compact", json!([GRAPH])).await;

    // A value of the wrong kind is refused by name. It is never read as empty text.
    let habit = text_of(&app, "habit").await;
    for wrong in [json!(5), json!(true), json!(["x"]), json!({"text": "x"})] {
        let refused = kit(&app, &key, "doc_replace_text", json!({"document": "HABIT", "find": "habit", "replace": wrong})).await.unwrap_err();
        assert_eq!(refused, "doc_replace_text was not run (replace must be text in quotes). Nothing changed.", "{wrong}");
        let refused = kit(&app, &key, "doc_write", json!({"title": "HABIT", "content": wrong})).await.unwrap_err();
        assert!(refused.contains("content must be text in quotes"), "{refused}");
        assert!(kit(&app, &key, "doc_write", json!({"title": "A new page", "content": wrong})).await.is_err());
        assert!(kit(&app, &key, "doc_append", json!({"document": "HABIT", "content": wrong})).await.is_err());
        assert!(kit(&app, &key, "doc_delete", json!({"document": wrong})).await.is_err());
    }
    assert_eq!(text_of(&app, "habit").await, habit, "nothing of HABIT changed");
    assert!(kit(&app, &key, "doc_read", json!({"document": "A new page"})).await.is_err(), "and no page was made");
    assert!(kit(&app, &key, "doc_read", json!({"document": "HABIT", "page": "x"})).await.unwrap_err().contains("page must be a whole number"));
    assert!(kit(&app, &key, "doc_read", json!({"document": "HABIT", "page": "1"})).await.is_ok(), "digits in text are a number");
    for page in [json!(0), json!(-3), json!(9_000_000_000_000_000_000u64), json!(1e300), json!(i64::MAX)] {
        let refused = kit(&app, &key, "doc_read", json!({"document": "HABIT", "page": page})).await.unwrap_err();
        assert!(refused.starts_with("doc_read was not run (page"), "{page}: {refused}");
    }
    assert!(kit(&app, &key, "value", json!({"document": "HABIT", "block": "block-1", "importance": "high"})).await.unwrap_err().contains("importance must be a whole number"));

    // Being listed is not being chosen: a title two pages share stays unclear after a list or a search.
    kit(&app, &key, "doc_list", json!({"folder": "essays"})).await.unwrap();
    kit(&app, &key, "search", json!({"query": "the beginning"})).await.unwrap();
    assert!(kit(&app, &key, "doc_read", json!({"document": "THE BEGINNING"})).await.unwrap_err().contains("2 documents are titled"));
    // After one was read, a read by title means that one, and a change by title is still refused.
    kit(&app, &key, "doc_read", json!({"document": "begin-b"})).await.unwrap();
    assert!(kj(&app, &key, "doc_read", json!({"document": "THE BEGINNING"})).await["text"].as_str().unwrap().contains("second of two"));
    let (first, second) = (text_of(&app, "begin-a").await, text_of(&app, "begin-b").await);
    for (tool, arguments) in [
        ("doc_delete", json!({"document": "THE BEGINNING"})),
        ("doc_append", json!({"document": "THE BEGINNING", "content": "More."})),
        ("doc_replace_text", json!({"document": "THE BEGINNING", "find": "pages", "replace": "leaves"})),
        ("doc_rename", json!({"document": "THE BEGINNING", "new_title": "THE END"})),
        ("doc_move", json!({"document": "THE BEGINNING", "folder": "essays"})),
        // A wire, a comment and a value are lasting judgments: the same rule, at either end of a wire.
        ("wire_link", json!({"from_document": "THE BEGINNING", "to_document": "HABIT", "kind": "supports"})),
        ("wire_link", json!({"from_document": "HABIT", "to_document": "THE BEGINNING", "kind": "supports"})),
        ("block_comment", json!({"document": "THE BEGINNING", "block": "block-1", "text": "Which one?"})),
        ("value", json!({"document": "THE BEGINNING", "block": "block-1", "importance": 3})),
    ] {
        let refused = kit(&app, &key, tool, arguments).await.unwrap_err();
        assert!(refused.contains("the title is not enough and nothing changed") && refused.contains("begin-a, begin-b"), "{tool}: {refused}");
    }
    assert_eq!((text_of(&app, "begin-a").await, text_of(&app, "begin-b").await), (first, second));
    for id in ["begin-a", "begin-b"] {
        assert_eq!(call(&app, OWNER_TOKEN, "get_wires", json!({"graphId": GRAPH, "documentId": id})).await["count"], 0, "no wire was made to {id}");
    }
    assert_eq!(kj(&app, &key, "wire_link", json!({"from_document": "begin-b", "to_document": "HABIT", "kind": "supports"})).await["message"], "Wired \"THE BEGINNING\" supports \"HABIT\".");
    assert_eq!(kj(&app, &key, "doc_delete", json!({"document": "begin-a"})).await["message"], "Deleted \"THE BEGINNING\".");
    assert!(text_of(&app, "begin-b").await.contains("second of two"), "the other page is still there");

    // A change by title sees a page another writer made a moment ago.
    kit(&app, &key, "doc_list", json!({})).await.unwrap();
    call(&app, OWNER_TOKEN, "write_document", json!({"graphId": GRAPH, "documentId": "habit-2", "title": "HABIT", "content": "Another page with the same title."})).await;
    let refused = kit(&app, &key, "doc_delete", json!({"document": "HABIT"})).await.unwrap_err();
    assert!(refused.contains("2 documents are titled \"HABIT\"") && refused.contains("habit-2") && refused.contains("nothing changed"), "{refused}");
    assert!(text_of(&app, "habit").await.contains("path worn by walking"));
    assert!(kit(&app, &key, "doc_write", json!({"title": "HABIT", "content": "x"})).await.unwrap_err().contains("nothing was written"));

    // A new page gets a whole random id, and is never written over a page that is there.
    kit(&app, &key, "doc_write", json!({"title": "Notes", "content": "One."})).await.unwrap();
    let notes = kj(&app, &key, "doc_read", json!({"document": "Notes"})).await;
    let id = notes["documentId"].as_str().unwrap().to_string();
    let suffix = id.strip_prefix("notes-").unwrap();
    assert!(suffix.len() == 32 && suffix.chars().all(|c| c.is_ascii_hexdigit()), "{id}");

    // Two folders with one name: the name is not enough, and a third is not made.
    call(&app, OWNER_TOKEN, "create_folder", json!({"graphId": GRAPH, "name": "essays", "folderId": "f-essays-2"})).await;
    let refused = kit(&app, &key, "doc_move", json!({"document": "Notes", "folder": "essays"})).await.unwrap_err();
    assert!(refused.contains("2 folders are named \"essays\"") && refused.contains("f-essays, f-essays-2") || refused.contains("f-essays-2, f-essays"), "{refused}");
    assert!(kit(&app, &key, "doc_write", json!({"title": "Stray", "content": "x", "folder": "essays"})).await.is_err());
    assert!(kit(&app, &key, "folder_create", json!({"name": "Essays"})).await.unwrap_err().contains("is already there"));
    assert_eq!(kj(&app, &key, "doc_move", json!({"document": "Notes", "folder": "f-essays-2"})).await["message"], "Moved \"Notes\" into \"essays\".");
}

#[tokio::test]
async fn a_long_page_is_read_in_pages_of_whole_blocks_and_ends_once() {
    let _serial = crate::tauri_runtime::profile_env_serial().lock().unwrap_or_else(|p| p.into_inner());
    let profile = IsolatedProfile::new();
    let (_state, app) = kit_app(&profile).await;
    let key = kit_key(&app, "compact", json!([GRAPH])).await;
    let long: String = (0..70).map(|n| format!("Paragraph {n}. {}", "The path is worn by walking. ".repeat(10))).collect::<Vec<_>>().join("\n\n");
    call(&app, OWNER_TOKEN, "write_document", json!({"graphId": GRAPH, "documentId": "long", "title": "LONG", "content": long, "format": "markdown"})).await;

    let first = kj(&app, &key, "doc_read", json!({"document": "LONG"})).await;
    let pages = first["pages"].as_u64().unwrap() as usize;
    assert!(pages >= 3, "{pages}");
    assert_eq!(first["next"], "To read on: doc_read with document \"LONG\" and page 2.", "{first}");
    let mut ids = json_block_ids(&first);
    for page in 2..=pages {
        let read = kj(&app, &key, "doc_read", json!({"document": "LONG", "page": page})).await;
        assert_eq!((read["page"].as_u64(), read["pages"].as_u64()), (Some(page as u64), Some(pages as u64)), "{read}");
        assert_eq!(read["next"] == "End of document.", page == pages, "only the last page says it is the end");
        assert_eq!(read["next"].as_str().unwrap().ends_with(&format!("and page {}.", page + 1)), page < pages, "every page but the last names the next call");
        assert!(read.to_string().chars().count() < 8000, "a page stays a page");
        ids.extend(json_block_ids(&read));
    }
    assert_eq!(ids.len(), 70, "every block is on one page");
    assert_eq!(ids.iter().collect::<std::collections::HashSet<_>>().len(), 70, "and on one page only");
    assert!(kit(&app, &key, "doc_read", json!({"document": "LONG", "page": pages + 1})).await.unwrap_err().contains(&format!("only {pages} page(s)")));

    // The pages are laid out again when the page has changed.
    kit(&app, &key, "doc_append", json!({"document": "LONG", "content": "The very last paragraph."})).await.unwrap();
    let last = kj(&app, &key, "doc_read", json!({"document": "LONG", "page": pages})).await;
    assert!(last["text"].as_str().unwrap().contains("The very last paragraph.") && last["next"] == "End of document.", "{last}");
}

#[tokio::test]
async fn the_minimal_kit_is_ten_tools_with_no_block_ids() {
    let _serial = crate::tauri_runtime::profile_env_serial().lock().unwrap_or_else(|p| p.into_inner());
    let profile = IsolatedProfile::new();
    let (_state, app) = kit_app(&profile).await;
    let key = kit_key(&app, "minimal", json!([GRAPH])).await;
    let listed = rpc(&app, &key, "tools/list", json!({})).await;
    let names: Vec<&str> = listed["result"]["tools"].as_array().unwrap().iter().filter_map(|tool| tool["name"].as_str()).collect();
    assert_eq!(names, ["attune", "sing", "remember", "recall", "doc_list", "search", "doc_read", "doc_write", "doc_append", "wire_link"]);

    let attuned = kit(&app, &key, "attune", json!({})).await.unwrap();
    assert!(attuned.contains("WHAT IS HERE (folders)\nessays") && !attuned.contains("YOUR DIARY") && !attuned.contains("VALUE MOST"), "{attuned}");
    let grace = kit(&app, &key, "doc_read", json!({"document": "ON GRACE"})).await.unwrap();
    assert!(grace.starts_with("# ON GRACE (id grace; page 1 of 1; no wire links)") && !grace.contains("[block-"), "{grace}");
    let habit = kit(&app, &key, "doc_read", json!({"document": "HABIT"})).await.unwrap();
    assert!(habit.ends_with("(Next: if this bears on \"ON GRACE\" or another page you read, call wire_link now.)"), "{habit}");
    let found = kit(&app, &key, "search", json!({"query": "path worn by walking"})).await.unwrap();
    assert!(found.contains("\"HABIT\": ") && !found.contains("[block-"), "{found}");
    assert_eq!(kit(&app, &key, "wire_link", json!({"from_document": "HABIT", "to_document": "ON GRACE", "kind": "enables"})).await.unwrap(), "Wired \"HABIT\" enables \"ON GRACE\".");
    assert!(kit(&app, &key, "wire_link", json!({"from_document": "HABIT", "to_document": "ON GRACE", "kind": "enables", "from_block": "block-1"})).await.unwrap_err().contains("not a parameter: from_block"));
    let read = kit(&app, &key, "doc_read", json!({"document": "ON GRACE"})).await.unwrap();
    assert!(read.contains("WIRE LINKS OF THIS DOCUMENT\n\"HABIT\" enables this"), "{read}");
    // What compact has and minimal does not is not there, and is said plainly.
    for absent in ["block_comment", "diary_write", "doc_delete", "music", "create_wires", "delete"] {
        assert!(kit(&app, &key, absent, json!({})).await.unwrap_err().starts_with(&format!("There is no tool named {absent}.")), "{absent}");
    }
    assert!(kit(&app, &key, "doc_write", json!({"title": "A note", "content": "By the minimal kit."})).await.is_ok());
    assert!(kit(&app, &key, "sing", json!({"verse": "Ten tools, and one of them a song."})).await.is_ok());
    // The names the Geist tools had for two days are still answered.
    assert!(kit(&app, &key, "memory_remember", json!({"text": "Under the old name."})).await.unwrap().starts_with("Saved as note "));
    assert!(kit(&app, &key, "memory_recall", json!({})).await.unwrap().contains("Under the old name."));
}

#[tokio::test]
async fn a_kit_key_stays_in_its_graphs_and_switches_only_between_them() {
    let _serial = crate::tauri_runtime::profile_env_serial().lock().unwrap_or_else(|p| p.into_inner());
    let profile = IsolatedProfile::new();
    let (state, app) = kit_app(&profile).await;
    create_graph_service(&state.app, CreateGraphInput { graph_id: Some("kit-third".into()), title: "A third graph".into(), description: None, operation_id: None }).unwrap();

    // One graph: no graph tools, and nothing of the other graphs is reachable or named.
    let one = kit_key(&app, "compact", json!([GRAPH])).await;
    assert!(kit(&app, &one, "graph_list", json!({})).await.unwrap_err().starts_with("There is no tool named graph_list."));
    assert!(kit(&app, &one, "doc_read", json!({"document": "ELSEWHERE"})).await.is_err());
    assert!(kit(&app, &one, "doc_read", json!({"document": "elsewhere"})).await.is_err());
    let everything = [kit(&app, &one, "attune", json!({})).await.unwrap(), kit(&app, &one, "doc_list", json!({})).await.unwrap(), kit(&app, &one, "search", json!({"query": "second graph page"})).await.unwrap()].join("\n");
    assert!(!everything.contains("ELSEWHERE") && !everything.contains(SECOND) && !everything.contains("kit-third"), "{everything}");

    // Two graphs: listed, switched by title, each with its own pages; the third is not there.
    let two = kit_key(&app, "minimal", json!([GRAPH, SECOND])).await;
    let listed = rpc(&app, &two, "tools/list", json!({})).await;
    let names: Vec<&str> = listed["result"]["tools"].as_array().unwrap().iter().filter_map(|tool| tool["name"].as_str()).collect();
    assert_eq!(names.len(), 12);
    let graphs = kit(&app, &two, "graph_list", json!({})).await.unwrap();
    assert!(graphs.contains("<- you are here") && graphs.contains("\"The second graph\"") && !graphs.contains("third"), "{graphs}");
    assert!(kit(&app, &two, "doc_read", json!({"document": "ELSEWHERE"})).await.is_err(), "not in the first graph");
    assert_eq!(kit(&app, &two, "graph_switch", json!({"graph": "the second graph"})).await.unwrap(), "You are now in \"The second graph\". Each graph has its own Song and notes: call attune.");
    assert!(kit(&app, &two, "doc_read", json!({"document": "ELSEWHERE"})).await.unwrap().contains("A page of the second graph."));
    assert!(kit(&app, &two, "doc_read", json!({"document": "ON GRACE"})).await.is_err(), "the first graph's page is not in the second");
    assert!(kit(&app, &two, "graph_switch", json!({"graph": "kit-third"})).await.unwrap_err().starts_with("You have no graph named \"kit-third\"."));
    assert!(kit(&app, &two, "graph_switch", json!({"graph": "A third graph"})).await.is_err());

    // A kit key is made with its graphs; without one it would have nowhere to write.
    for profile in ["compact", "minimal"] {
        for graphs in [json!([]), Value::Null] {
            let (status, refused) = http(&app, Method::POST, "/owner/connectors", OWNER_TOKEN, json!({"label": "no graph", "grantProfileId": profile, "graphIds": graphs})).await;
            assert_ne!(status, StatusCode::OK, "{profile} with {graphs}: {refused}");
            assert!(refused.to_string().contains("pick at least one graph"), "{refused}");
        }
    }

    // Over REST a kit key reaches only its MCP tools.
    let mut headers = axum::http::HeaderMap::new();
    headers.insert(header::AUTHORIZATION, format!("Bearer {one}").parse().unwrap());
    assert!(crate::loopback_http::authorized_loopback_token(&headers, &state, &["documents.read"]).is_err());
    assert!(crate::loopback_http::authorized_loopback_token(&headers, &state, &["mcp.tools.call"]).is_ok());
}

/// The parameter gate (`mcp_parameter_gate`) through the real route, with real keys.
#[tokio::test]
async fn a_parameter_for_developer_keys_is_refused_to_an_ordinary_key_by_name() {
    let _serial = crate::tauri_runtime::profile_env_serial().lock().unwrap_or_else(|p| p.into_inner());
    let profile = IsolatedProfile::new();
    let (_state, app) = kit_app(&profile).await;
    let ordinary = kit_key(&app, "hivemind", json!([])).await;
    let developer = kit_key(&app, "developer", json!([])).await;
    let write = |key: String, id: &'static str, agent: Value| {
        let app = app.clone();
        async move {
            rpc(&app, &key, "tools/call", json!({"name": "write_document", "arguments": {"graphId": GRAPH, "documentId": id, "title": id, "content": "A page.", "agent": agent}})).await
        }
    };

    // Signing as someone else: refused, named, and nothing written.
    let refused = write(ordinary.clone(), "signed-1", json!("beta")).await;
    let message = refused["error"]["message"].as_str().unwrap_or_default().to_string();
    assert!(message.starts_with("doc_write was not run: agent is for developer keys") && message.ends_with("Nothing was changed."), "{refused}");
    let missing = rpc(&app, OWNER_TOKEN, "tools/call", json!({"name": "read_document", "arguments": {"graphId": GRAPH, "documentId": "signed-1"}})).await;
    assert!(missing.get("error").is_some(), "nothing was written: {missing}");

    // Its own name is no request at all.
    let own = message.split("This key writes as ").nth(1).and_then(|rest| rest.split(';').next()).expect("the refusal names the key's own name").to_string();
    let signed = write(ordinary.clone(), "signed-2", json!(own.clone())).await;
    assert!(signed.get("error").is_none(), "{signed}");

    // A developer key may, and the page records both the name and the key it came through.
    let through = write(developer.clone(), "signed-3", json!("beta")).await;
    assert!(through.get("error").is_none(), "{through}");
    let page = call(&app, OWNER_TOKEN, "read_document", json!({"graphId": GRAPH, "documentId": "signed-3", "format": "markdown"})).await;
    assert_eq!(page["chronicle"]["createdBy"]["name"], "beta", "{page}");
    assert!(page["chronicle"]["createdBy"]["via"].as_str().is_some_and(|via| !via.is_empty()), "the key is kept as via: {page}");

    // The other gated parameters, and the list each key is shown.
    let soft = rpc(&app, &ordinary, "tools/call", json!({"name": "delete", "arguments": {"type": "documents", "graphId": GRAPH, "documentId": "signed-2", "hard": false}})).await;
    assert!(soft["error"]["message"].as_str().unwrap_or_default().contains("hard is for developer keys"), "{soft}");
    assert!(call(&app, OWNER_TOKEN, "read_document", json!({"graphId": GRAPH, "documentId": "signed-2"})).await["title"].is_string(), "the page is still there");
    for (key, shows_agent) in [(&ordinary, false), (&developer, true)] {
        let listed = rpc(&app, key, "tools/list", json!({})).await;
        let tools = listed["result"]["tools"].as_array().unwrap();
        let write_document = tools.iter().find(|tool| tool["name"] == "doc_write").unwrap();
        assert_eq!(write_document["inputSchema"]["properties"].get("agent").is_some(), shows_agent);
        assert!(write_document["inputSchema"]["properties"].get("force").is_none());
        assert_eq!(tools.iter().any(|tool| tool["name"] == "list_wire_predicates"), shows_agent, "the kinds tool is a developer tool now");
    }
    // A call that still sends `force` works as it did.
    let forced = rpc(&app, &ordinary, "tools/call", json!({"name": "write_document", "arguments": {"graphId": GRAPH, "documentId": "signed-2", "content": "Again.", "expectedRevision": 99, "force": true}})).await;
    assert!(forced.get("error").is_none(), "{forced}");
}

/// A kit key made at a level, or with custom scopes: its token and its summary.
async fn kit_key_with(app: &Router, profile: &str, extra: Value) -> Result<(String, Value), String> {
    let mut body = json!({"label": format!("kit-{profile}"), "grantProfileId": profile, "graphIds": [GRAPH]});
    for (key, value) in extra.as_object().unwrap() {
        body[key] = value.clone();
    }
    let (status, issued) = http(app, Method::POST, "/owner/connectors", OWNER_TOKEN, body).await;
    if status != StatusCode::OK {
        return Err(issued.to_string());
    }
    Ok((issued["token"].as_str().unwrap().to_string(), issued["connector"].clone()))
}

async fn kit_names(app: &Router, key: &str) -> Vec<String> {
    let listed = rpc(app, key, "tools/list", json!({})).await;
    listed["result"]["tools"].as_array().unwrap().iter().filter_map(|tool| tool["name"].as_str().map(str::to_string)).collect()
}

/// Access levels on kit keys (`loopback_token_grants::KIT_ACCESS_LEVELS`), through the real routes.
#[tokio::test]
async fn a_kit_key_is_shown_and_may_use_only_what_its_level_allows() {
    let _serial = crate::tauri_runtime::profile_env_serial().lock().unwrap_or_else(|p| p.into_inner());
    let profile = IsolatedProfile::new();
    let (_state, app) = kit_app(&profile).await;

    // Read only: the reading tools, no writing and no memory tools, and instructions that say so.
    let (read, summary) = kit_key_with(&app, "compact", json!({"kitAccess": "read"})).await.unwrap();
    assert_eq!(summary["kitAccess"], "read", "{summary}");
    assert_eq!(kit_names(&app, &read).await, ["attune", "music", "recall", "important_blocks", "doc_list", "search", "doc_digest", "doc_read"]);
    let welcome = rpc(&app, &read, "initialize", json!({})).await["result"]["instructions"].as_str().unwrap().to_string();
    assert!(welcome.contains("This key is read only") && welcome.ends_with("The graph belongs to the person."), "{welcome}");
    for absent in ["wire_link", "sing a verse", "doc_append", "doc_write", "diary_write", "-> remember", "delete"] {
        assert!(!welcome.contains(absent), "a read-only key is not told of {absent}: {welcome}");
    }
    assert!(kj(&app, &read, "attune", json!({})).await["graph"]["documents"].is_u64());
    assert!(kit(&app, &read, "doc_read", json!({"document": "HABIT"})).await.unwrap().contains("path worn by walking"));
    let habit = text_of(&app, "habit").await;
    for (tool, arguments) in [
        ("doc_write", json!({"title": "HABIT", "content": "Gone."})),
        ("doc_append", json!({"document": "HABIT", "content": "More."})),
        ("wire_link", json!({"from_document": "HABIT", "to_document": "ON GRACE", "kind": "supports"})),
        ("remember", json!({"text": "A note."})),
        ("sing", json!({"verse": "A verse."})),
        ("doc_delete", json!({"document": "HABIT"})),
    ] {
        let refused = kit(&app, &read, tool, arguments).await.unwrap_err();
        assert!(refused.starts_with(&format!("{tool} was not run: this key is read only. Nothing changed. Its tools are: attune,")), "{refused}");
    }
    assert_eq!(text_of(&app, "habit").await, habit);
    assert_eq!(call(&app, OWNER_TOKEN, "get_wires", json!({"graphId": GRAPH, "documentId": "habit"})).await["count"], 0);
    assert_eq!(call(&app, OWNER_TOKEN, "recall", json!({"graphId": GRAPH})).await["count"], 0, "no note was saved");

    // Read and write: everything but deleting.
    let (write, summary) = kit_key_with(&app, "compact", json!({"kitAccess": "write"})).await.unwrap();
    assert_eq!(summary["kitAccess"], "write");
    let names = kit_names(&app, &write).await;
    assert_eq!(names.len(), 21, "{names:?}");
    assert!(names.contains(&"doc_write".to_string()) && names.contains(&"sing".to_string()) && !names.contains(&"doc_delete".to_string()));
    assert!(kit(&app, &write, "doc_append", json!({"document": "HABIT", "content": "A second thought."})).await.is_ok());
    let refused = kit(&app, &write, "doc_delete", json!({"document": "HABIT"})).await.unwrap_err();
    assert!(refused.starts_with("doc_delete was not run: this key is read and write, with no deleting. Nothing changed."), "{refused}");
    assert!(text_of(&app, "habit").await.contains("A second thought."), "the page is still there");
    let welcome = rpc(&app, &write, "initialize", json!({})).await["result"]["instructions"].as_str().unwrap().to_string();
    assert!(welcome.contains("wire_link") && !welcome.contains("ask before you delete"), "{welcome}");

    // No level asked: the kit's fullest, named.
    let (full, summary) = kit_key_with(&app, "compact", json!({})).await.unwrap();
    assert_eq!(summary["kitAccess"], "delete");
    assert_eq!(kit_names(&app, &full).await.len(), 22);
    let (small, summary) = kit_key_with(&app, "minimal", json!({})).await.unwrap();
    assert_eq!(summary["kitAccess"], "write");
    assert_eq!(kit_names(&app, &small).await.len(), 10);
    let (small_read, summary) = kit_key_with(&app, "minimal", json!({"kitAccess": "read"})).await.unwrap();
    assert_eq!(summary["kitAccess"], "read");
    assert_eq!(kit_names(&app, &small_read).await, ["attune", "recall", "doc_list", "search", "doc_read"]);

    // Custom: read only, plus memory. Its scopes come back as they were sent.
    let mut scopes = crate::loopback_token_grants::kit_access_scopes("compact", "read").unwrap();
    for tool in ["remember", "sing"] {
        for scope in crate::loopback_scopes::mcp_tool_scopes(tool) {
            if !scopes.iter().any(|held| held == scope) {
                scopes.push(scope.to_string());
            }
        }
    }
    let sent: Vec<String> = scopes.iter().filter(|scope| !scope.starts_with("mcp.tools.")).cloned().collect();
    let (custom, summary) = kit_key_with(&app, "compact", json!({"scopes": sent})).await.unwrap();
    assert_eq!(summary["kitAccess"], "custom", "{summary}");
    let mut came_back: Vec<String> = summary["kitScopes"].as_array().unwrap().iter().filter_map(|scope| scope.as_str().map(str::to_string)).collect();
    let mut expected = sent.clone();
    came_back.sort();
    expected.sort();
    assert_eq!(came_back, expected);
    let names = kit_names(&app, &custom).await;
    assert!(names.contains(&"remember".to_string()) && names.contains(&"sing".to_string()) && !names.contains(&"doc_write".to_string()), "{names:?}");
    assert!(kit(&app, &custom, "remember", json!({"text": "Kept by a read-only key with memory."})).await.is_ok());
    assert!(kit(&app, &custom, "doc_write", json!({"title": "X", "content": "x"})).await.unwrap_err().contains("this key is limited to the tools listed"));

    // What is refused when the key is made.
    let outside = kit_key_with(&app, "compact", json!({"scopes": ["documents.read", "graphs.delete"]})).await.unwrap_err();
    assert!(outside.contains("cannot hold the scope graphs.delete"), "{outside}");
    assert!(kit_key_with(&app, "minimal", json!({"kitAccess": "delete"})).await.unwrap_err().contains("choose one of read, write"));
    assert!(kit_key_with(&app, "compact", json!({"kitAccess": "admin"})).await.unwrap_err().contains("choose one of read, write, delete"));
    assert!(kit_key_with(&app, "compact", json!({"kitAccess": "read", "scopes": ["documents.read"]})).await.unwrap_err().contains("not both"));
    assert!(kit_key_with(&app, "hivemind", json!({"kitAccess": "read"})).await.unwrap_err().contains("kitAccess is for a compact or minimal key"));

    // The level is kept when the key is reissued, and is in the key list. A key that is not a kit key has none.
    let token_id = kit_key_with(&app, "compact", json!({"kitAccess": "read"})).await.unwrap().1["tokenId"].as_str().unwrap().to_string();
    let (status, reissued) = http(&app, Method::POST, &format!("/owner/connectors/{token_id}/reissue"), OWNER_TOKEN, json!({})).await;
    assert_eq!(status, StatusCode::OK, "{reissued}");
    assert_eq!(reissued["connector"]["kitAccess"], "read");
    assert_eq!(kit_names(&app, reissued["token"].as_str().unwrap()).await.len(), 8);
    let (_, ordinary) = kit_key_with(&app, "hivemind", json!({})).await.unwrap();
    assert!(ordinary.get("kitAccess").is_none() && ordinary.get("kitScopes").is_none(), "{ordinary}");
}

/// What the review of the access levels asked to be shown working, not only refused.
#[tokio::test]
async fn each_level_can_do_what_it_is_shown_and_a_custom_key_is_told_the_truth() {
    let _serial = crate::tauri_runtime::profile_env_serial().lock().unwrap_or_else(|p| p.into_inner());
    let profile = IsolatedProfile::new();
    let (_state, app) = kit_app(&profile).await;

    // Read and write: every writing tool it is shown works.
    let (write, _) = kit_key_with(&app, "compact", json!({"kitAccess": "write"})).await.unwrap();
    let habit = kj(&app, &write, "doc_read", json!({"document": "HABIT"})).await;
    let block = json_block_ids(&habit)[1].clone();
    for (tool, arguments) in [
        ("wire_link", json!({"from_document": "HABIT", "to_document": "ON GRACE", "kind": "supports"})),
        ("block_comment", json!({"document": "HABIT", "block": block, "text": "Worn by whom?"})),
        ("value", json!({"document": "HABIT", "block": block, "importance": 3})),
        ("doc_replace_text", json!({"document": "HABIT", "find": "worn by walking", "replace": "worn by returning"})),
        ("folder_create", json!({"name": "kept"})),
        ("doc_move", json!({"document": "HABIT", "folder": "kept"})),
        ("doc_rename", json!({"document": "HABIT", "new_title": "HABITS"})),
        ("doc_write", json!({"title": "A new page", "content": "Written at the write level."})),
        ("sing", json!({"verse": "A key that may write\nmay also sing."})),
        ("diary_write", json!({"entry": "I wrote at the write level."})),
        ("remember", json!({"text": "The write level works."})),
    ] {
        let done = kit(&app, &write, tool, arguments).await;
        assert!(done.is_ok(), "{tool}: {done:?}");
    }
    assert!(text_of(&app, "habit").await.contains("worn by returning"));

    // The fullest compact key deletes a page; the fullest minimal key writes one.
    let (full, _) = kit_key_with(&app, "compact", json!({})).await.unwrap();
    assert_eq!(kj(&app, &full, "doc_delete", json!({"document": "A new page"})).await["message"], "Deleted \"A new page\".");
    let (small, _) = kit_key_with(&app, "minimal", json!({})).await.unwrap();
    assert!(kit(&app, &small, "doc_write", json!({"title": "By the smallest", "content": "x"})).await.is_ok());

    // A read-only key with two graphs may move between them, and changes nothing in either.
    let (status, issued) = http(&app, Method::POST, "/owner/connectors", OWNER_TOKEN, json!({"label": "two", "grantProfileId": "compact", "graphIds": [GRAPH, SECOND], "kitAccess": "read"})).await;
    assert_eq!(status, StatusCode::OK, "{issued}");
    let two = issued["token"].as_str().unwrap().to_string();
    let names = kit_names(&app, &two).await;
    assert!(names.contains(&"graph_list".to_string()) && names.contains(&"graph_switch".to_string()), "{names:?}");
    assert!(kit(&app, &two, "graph_switch", json!({"graph": "the second graph"})).await.is_ok());
    assert!(kit(&app, &two, "doc_read", json!({"document": "ELSEWHERE"})).await.unwrap().contains("A page of the second graph."));
    assert!(kit(&app, &two, "doc_append", json!({"document": "ELSEWHERE", "content": "x"})).await.unwrap_err().contains("this key is read only"));
    let song = call(&app, OWNER_TOKEN, "music", json!({"graphId": SECOND})).await.to_string();
    assert!(!song.contains("may also sing"), "the second graph's Song is untouched");

    // Custom keys are shown only tools that work, and are told what they are.
    let scope_of = |tools: &[&str]| -> Vec<String> {
        let mut scopes: Vec<String> = Vec::new();
        for tool in tools {
            let needed = if *tool == "move_documents" { vec!["workspace.write.crdt"] } else { crate::loopback_scopes::mcp_tool_scopes(tool) };
            for scope in needed {
                if !scopes.iter().any(|held| held == scope) {
                    scopes.push(scope.to_string());
                }
            }
        }
        scopes
    };
    // Renaming and moving, with reading: it is not called read only.
    let (mover, summary) = kit_key_with(&app, "compact", json!({"scopes": scope_of(&["get_workspace", "rename", "move_documents"])})).await.unwrap();
    assert_eq!(summary["kitAccess"], "custom");
    let names = kit_names(&app, &mover).await;
    assert_eq!(names, ["doc_list", "doc_digest", "doc_read", "folder_create", "doc_move", "doc_rename"], "{names:?}");
    let welcome = rpc(&app, &mover, "initialize", json!({})).await["result"]["instructions"].as_str().unwrap().to_string();
    assert!(!welcome.contains("read only") && !welcome.contains("attune") && !welcome.contains("search"), "{welcome}");
    assert!(kit(&app, &mover, "doc_rename", json!({"document": "ON GRACE", "new_title": "GRACE"})).await.is_ok());
    assert!(kit(&app, &mover, "doc_read", json!({"document": "GRACE"})).await.unwrap().contains("Grace is not earned."));
    assert!(kit(&app, &mover, "search", json!({"query": "grace"})).await.unwrap_err().contains("this key is limited to the tools listed"));
    // Writing scopes without reading: doc_write would have to look the page up and sing would have to
    // read the Song first, so neither is shown. Saving a note and a Diary entry need no reading, and work.
    let (blind, _) = kit_key_with(&app, "compact", json!({"scopes": scope_of(&["write_document", "sing"])})).await.unwrap();
    assert_eq!(kit_names(&app, &blind).await, ["diary_write", "remember"]);
    assert!(kit(&app, &blind, "remember", json!({"text": "Saved without reading."})).await.is_ok());
    assert!(kit(&app, &blind, "sing", json!({"verse": "x"})).await.unwrap_err().contains("this key is limited to the tools listed"));
    // The two deleting scopes alone do not show doc_delete, which needs to find the page.
    let (deleter, _) = kit_key_with(&app, "compact", json!({"scopes": ["documents.delete.crdt", "workspace.delete.crdt"]})).await.unwrap();
    assert!(!kit_names(&app, &deleter).await.contains(&"doc_delete".to_string()));
    // Capitals and stray spaces: the scope is taken as written or refused by name.
    assert!(kit_key_with(&app, "compact", json!({"scopes": ["Documents.Read"]})).await.unwrap_err().contains("cannot hold the scope Documents.Read"));
    let (_, spaced) = kit_key_with(&app, "compact", json!({"scopes": [" documents.read ", "documents.read"]})).await.unwrap();
    assert_eq!(spaced["kitScopes"], json!(["documents.read"]));
}
