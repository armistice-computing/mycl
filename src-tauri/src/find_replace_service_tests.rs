//! `find_replace` through the real handlers against a disposable graph: the
//! preview changes nothing and gives positions an apply accepts; scope by
//! folder reaches subfolders; titles are opt-in; an apply makes a restore
//! point, reports what it skipped and why.
use serde_json::{json, Value};

const GRAPH: &str = "find-replace";

fn with_graph(test: impl FnOnce(crate::app_runtime::AppHandle)) {
    let _serial = crate::tauri_runtime::profile_env_serial()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let previous = std::env::var_os("GARDEN_PROFILE_DIR");
    let profile = std::env::temp_dir().join(format!("garden-find-replace-{}", uuid::Uuid::new_v4()));
    std::env::set_var("GARDEN_PROFILE_DIR", &profile);
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let app = crate::tauri_runtime::build_mock_app_for_tests(true);
        crate::graph_service::create_graph_service(
            &app,
            crate::graph_service::CreateGraphInput {
                graph_id: Some(GRAPH.into()),
                title: "Find and replace specimen".into(),
                description: None,
                operation_id: None,
            },
        )
        .unwrap();
        test(app);
    }));
    match previous {
        Some(value) => std::env::set_var("GARDEN_PROFILE_DIR", value),
        None => std::env::remove_var("GARDEN_PROFILE_DIR"),
    }
    let _ = std::fs::remove_dir_all(&profile);
    if let Err(panic) = outcome {
        std::panic::resume_unwind(panic);
    }
}

async fn folder(app: &crate::app_runtime::AppHandle, id: &str, parent: Option<&str>) {
    let mut arguments = json!({ "graphId": GRAPH, "folderId": id, "name": id });
    if let Some(parent) = parent {
        arguments["parentId"] = json!(parent);
    }
    crate::mcp_workspace_crdt_service::mcp_local_create_folder(app.clone(), &arguments)
        .await
        .unwrap();
}

async fn document(app: &crate::app_runtime::AppHandle, id: &str, title: &str, parent: Option<&str>, markdown: &str) {
    let mut arguments = json!({
        "graphId": GRAPH, "documentId": id, "title": title, "content": markdown, "format": "markdown",
    });
    if let Some(parent) = parent {
        arguments["parentId"] = json!(parent);
    }
    crate::document_mutation_service::mcp_local_write_document(app.clone(), &arguments)
        .await
        .unwrap();
}

/// client/ holds one document, client/logs/ another; one more sits outside.
async fn seed(app: &crate::app_runtime::AppHandle) {
    folder(app, "client", None).await;
    folder(app, "logs", Some("client")).await;
    document(app, "plan", "Plan for web01", Some("client"), "Scan web01 first.\n\nThen web01 again, and Web01.\n").await;
    document(app, "log", "Log", Some("logs"), "```\nssh web01\n```\n").await;
    document(app, "other", "Other client", None, "web01 is also named here.\n").await;
    document(app, "quiet", "Quiet", None, "Nothing to see.\n").await;
}

async fn call(app: &crate::app_runtime::AppHandle, mut arguments: Value) -> Result<Value, String> {
    arguments["graphId"] = json!(GRAPH);
    super::find_replace_service::mcp_local_find_replace(app.clone(), &arguments).await
}

fn texts(app: &crate::app_runtime::AppHandle, document_id: &str) -> Vec<String> {
    let graph_dir = crate::graph_paths::existing_graph_dir(app, GRAPH).unwrap();
    crate::document_record_store::read_graph_documents_cold(&graph_dir)
        .unwrap()
        .into_iter()
        .find(|record| record.document_id == document_id)
        .unwrap()
        .blocks
        .iter()
        .map(|block| block.content.clone())
        .collect()
}

fn title(app: &crate::app_runtime::AppHandle, document_id: &str) -> String {
    let graph_dir = crate::graph_paths::existing_graph_dir(app, GRAPH).unwrap();
    crate::document_record_store::read_graph_documents_cold(&graph_dir)
        .unwrap()
        .into_iter()
        .find(|record| record.document_id == document_id)
        .unwrap()
        .title
}

fn ids(list: &Value) -> Vec<String> {
    let mut ids: Vec<String> = list
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|entry| entry["documentId"].as_str().map(str::to_string))
        .collect();
    ids.sort();
    ids
}

#[test]
fn a_preview_lists_every_match_and_changes_nothing() {
    with_graph(|app| {
        crate::app_runtime::async_runtime::block_on(async {
            seed(&app).await;
            let preview = call(&app, json!({ "find": "web01", "replacement": "db7" })).await.unwrap();
            assert_eq!(preview["applied"], false);
            assert_eq!(preview["totalMatches"], 5, "{preview}");
            assert_eq!(preview["documentsWithMatches"], 3);
            assert_eq!(preview["truncated"], false);
            assert_eq!(ids(&preview["documents"]), vec!["log", "other", "plan"]);
            assert!(preview.get("titles").is_none(), "titles are opt-in: {preview}");
            let plan = preview["documents"].as_array().unwrap().iter().find(|d| d["documentId"] == "plan").unwrap();
            assert_eq!(plan["matchCount"], 3);
            let first = &plan["blocks"][0]["matches"][0];
            assert_eq!(first["offset"], 5);
            assert_eq!(first["text"], "web01");
            assert_eq!(first["replacement"], "db7");
            assert_eq!(first["before"], "Scan ");
            // Nothing moved.
            assert_eq!(texts(&app, "plan"), vec!["Scan web01 first.", "Then web01 again, and Web01."]);

            let limited = call(&app, json!({ "find": "web01", "limit": 2 })).await.unwrap();
            assert_eq!(limited["totalMatches"], 5);
            assert_eq!(limited["listedMatches"], 2);
            assert_eq!(limited["truncated"], true);
        });
    });
}

#[test]
fn a_folder_scope_reaches_its_subfolders_and_nothing_outside() {
    with_graph(|app| {
        crate::app_runtime::async_runtime::block_on(async {
            seed(&app).await;
            let preview = call(&app, json!({ "find": "web01", "folderId": "client" })).await.unwrap();
            assert_eq!(ids(&preview["documents"]), vec!["log", "plan"]);
            let inner = call(&app, json!({ "find": "web01", "folderId": "logs" })).await.unwrap();
            assert_eq!(ids(&inner["documents"]), vec!["log"]);
            let missing = call(&app, json!({ "find": "web01", "folderId": "nowhere" })).await.unwrap_err();
            assert!(missing.contains("no folder"), "{missing}");

            let applied = call(&app, json!({
                "find": "web01", "replacement": "db7", "folderId": "client", "apply": true,
            }))
            .await
            .unwrap();
            assert_eq!(applied["replaced"], 4, "{applied}");
            assert_eq!(ids(&applied["changed"]), vec!["log", "plan"]);
            assert_eq!(texts(&app, "plan"), vec!["Scan db7 first.", "Then db7 again, and db7."]);
            assert_eq!(texts(&app, "log"), vec!["ssh db7"]);
            assert_eq!(texts(&app, "other"), vec!["web01 is also named here."], "outside the folder");
        });
    });
}

#[test]
fn an_apply_makes_a_restore_point_and_titles_change_only_when_asked() {
    with_graph(|app| {
        crate::app_runtime::async_runtime::block_on(async {
            seed(&app).await;
            let preview = call(&app, json!({ "find": "web01", "replacement": "db7", "includeTitles": true })).await.unwrap();
            assert_eq!(preview["titles"][0]["documentId"], "plan");
            assert_eq!(preview["titles"][0]["newTitle"], "Plan for db7");

            let without_titles = call(&app, json!({ "find": "web01", "replacement": "db7", "apply": true })).await.unwrap();
            assert_eq!(without_titles["replaced"], 5, "{without_titles}");
            assert!(without_titles["restorePoint"].is_object(), "{without_titles}");
            assert!(without_titles["note"].as_str().unwrap().contains("discards everything written"));
            assert_eq!(title(&app, "plan"), "Plan for web01");

            let with_titles = call(&app, json!({
                "find": "web01", "replacement": "db7", "includeTitles": true, "apply": true,
            }))
            .await
            .unwrap();
            assert_eq!(with_titles["replaced"], 0, "{with_titles}");
            assert_eq!(with_titles["renamed"][0]["to"], "Plan for db7");
            assert_eq!(title(&app, "plan"), "Plan for db7");
        });
    });
}

#[test]
fn a_choice_from_a_preview_is_honoured_and_a_stale_one_is_skipped_with_its_reason() {
    with_graph(|app| {
        crate::app_runtime::async_runtime::block_on(async {
            seed(&app).await;
            let preview = call(&app, json!({ "find": "web01", "replacement": "db7", "caseSensitive": true })).await.unwrap();
            let plan = preview["documents"].as_array().unwrap().iter().find(|d| d["documentId"] == "plan").unwrap().clone();
            let other = preview["documents"].as_array().unwrap().iter().find(|d| d["documentId"] == "other").unwrap().clone();

            // The document changes after the preview.
            document(&app, "other", "Other client", None, "web01 is named here, and web01 once more.\n").await;

            let applied = call(&app, json!({
                "find": "web01", "replacement": "db7", "caseSensitive": true, "apply": true,
                "documents": [{ "documentId": "other", "expectedRevision": other["revision"] }],
                "matches": [{
                    "documentId": "plan",
                    "blockId": plan["blocks"][1]["blockId"],
                    "offset": plan["blocks"][1]["matches"][0]["offset"],
                    "text": "web01",
                }],
            }))
            .await
            .unwrap();
            assert_eq!(ids(&applied["changed"]), vec!["plan"], "{applied}");
            assert_eq!(applied["replaced"], 1);
            assert_eq!(texts(&app, "plan"), vec!["Scan web01 first.", "Then db7 again, and Web01."]);
            assert_eq!(ids(&applied["skipped"]), vec!["other"]);
            assert!(applied["skipped"][0]["reason"].as_str().unwrap().contains("revision conflict"), "{applied}");
            assert_eq!(texts(&app, "other"), vec!["web01 is named here, and web01 once more."]);
            assert_eq!(texts(&app, "log"), vec!["ssh web01"], "not chosen, so not touched");
        });
    });
}

#[test]
fn what_is_not_built_is_refused_and_a_bad_request_says_why() {
    with_graph(|app| {
        crate::app_runtime::async_runtime::block_on(async {
            seed(&app).await;
            let named = call(&app, json!({ "find": "x", "extras": true })).await.unwrap();
            // Every Geist store is reached now: nothing is named as left out.
            assert!(named["geist"]["notReached"].to_string().contains("Dream Journal"), "{named}");
            assert_eq!(named["geist"]["diaryMatches"], 0, "{named}");
            assert_eq!(named["geist"]["songMatches"], 0, "{named}");
            assert!(call(&app, json!({ "find": "web01", "apply": true })).await.unwrap_err().contains("needs a replacement"));
            assert!(call(&app, json!({ "find": "(", "regex": true })).await.unwrap_err().contains("not valid"));
            assert!(call(&app, json!({})).await.unwrap_err().contains("find is required"));
            let regex = call(&app, json!({ "find": r"web(\d+)", "regex": true, "replacement": "db$1" })).await.unwrap();
            assert_eq!(regex["documents"][0]["blocks"][0]["matches"][0]["replacement"], "db01", "{regex}");
        });
    });
}

#[test]
fn an_empty_choice_changes_nothing_and_an_unknown_choice_is_reported() {
    with_graph(|app| {
        crate::app_runtime::async_runtime::block_on(async {
            seed(&app).await;
            for choice in [json!({ "matches": [] }), json!({ "documents": [] })] {
                let mut arguments = json!({ "find": "web01", "replacement": "db7", "apply": true });
                arguments.as_object_mut().unwrap().extend(choice.as_object().unwrap().clone());
                let applied = call(&app, arguments).await.unwrap();
                assert_eq!(applied["replaced"], 0, "{applied}");
                assert_eq!(applied["documentsChanged"], 0);
            }
            assert_eq!(texts(&app, "other"), vec!["web01 is also named here."]);
            let not_a_list = call(&app, json!({ "find": "web01", "replacement": "x", "apply": true, "matches": "all" })).await.unwrap_err();
            assert!(not_a_list.contains("must be a list"), "{not_a_list}");

            let applied = call(&app, json!({
                "find": "web01", "replacement": "db7", "apply": true, "includeTitles": true,
                "documents": ["quiet", "gone"],
                "matches": [{ "documentId": "plan", "blockId": "no-such-block", "offset": 0, "text": "web01" }],
            }))
            .await
            .unwrap();
            assert_eq!(applied["replaced"], 0, "{applied}");
            assert_eq!(ids(&applied["skipped"]), vec!["gone", "plan", "quiet"]);
            // The title of a document chosen only by a match is not renamed.
            assert_eq!(title(&app, "plan"), "Plan for web01");
            assert!(applied["renamed"].as_array().unwrap().is_empty(), "{applied}");
        });
    });
}

#[test]
fn the_restore_point_does_not_carry_the_searched_text_and_the_tool_needs_write_scopes() {
    with_graph(|app| {
        crate::app_runtime::async_runtime::block_on(async {
            seed(&app).await;
            let applied = call(&app, json!({ "find": "web01", "replacement": "[host]", "apply": true })).await.unwrap();
            let restore_point = applied["restorePoint"].to_string();
            assert!(!restore_point.to_lowercase().contains("web01"), "{restore_point}");
        });
    });
    let scopes = crate::loopback_scopes::mcp_tool_scopes("find_replace");
    assert!(scopes.contains(&"documents.write.crdt"), "{scopes:?}");
    assert!(scopes.contains(&"workspace.write.crdt"), "{scopes:?}");
}

#[test]
fn a_read_only_document_is_listed_and_never_edited() {
    with_graph(|app| {
        crate::app_runtime::async_runtime::block_on(async {
            seed(&app).await;
            crate::crdt_queue::enqueue_crdt_operation(
                app.clone(),
                crate::crdt_queue::EnqueueCrdtOperationInput {
                    kind: "workspace.updateDocument".to_string(),
                    graph_id: GRAPH.to_string(),
                    document_id: Some("other".to_string()),
                    payload: json!({ "documentId": "other", "readOnly": true }),
                },
            )
            .await
            .unwrap();

            let preview = call(&app, json!({ "find": "web01", "replacement": "db7" })).await.unwrap();
            let other = preview["documents"].as_array().unwrap().iter().find(|d| d["documentId"] == "other").unwrap();
            assert_eq!(other["readOnly"], true, "{preview}");

            let applied = call(&app, json!({ "find": "web01", "replacement": "db7", "apply": true })).await.unwrap();
            assert_eq!(ids(&applied["changed"]), vec!["log", "plan"], "{applied}");
            assert_eq!(ids(&applied["skipped"]), vec!["other"]);
            assert_eq!(applied["skipped"][0]["reason"], "read-only");
            assert_eq!(texts(&app, "other"), vec!["web01 is also named here."]);
        });
    });
}

#[test]
fn the_restore_point_can_be_turned_off_and_the_result_says_so() {
    with_graph(|app| {
        crate::app_runtime::async_runtime::block_on(async {
            seed(&app).await;
            let applied = call(&app, json!({
                "find": "web01", "replacement": "[host]", "apply": true, "restorePoint": false,
            }))
            .await
            .unwrap();
            assert_eq!(applied["replaced"], 5, "{applied}");
            assert!(applied["restorePoint"].is_null(), "{applied}");
            assert!(applied["note"].as_str().unwrap().starts_with("No restore point was made"), "{applied}");
            let listed = crate::time_travel_service::list_restore_points_response(&app, GRAPH, None, None).unwrap();
            assert!(!listed.to_string().contains("Before find and replace"), "{listed}");
        });
    });
}

/// The stored words of every wire in the graph, as one string.
fn stored_wire_previews(app: &crate::app_runtime::AppHandle) -> String {
    let graph_dir = crate::graph_paths::existing_graph_dir(app, GRAPH).unwrap();
    let workspace = crate::workspace_record_store::read_workspace_record(&graph_dir, GRAPH).unwrap();
    workspace.snapshot.as_ref().and_then(|snapshot| snapshot.get("wires")).map(|wires| wires.to_string()).unwrap_or_default()
}

async fn wire(app: &crate::app_runtime::AppHandle, id: &str, source: &str, source_block: Option<&str>, target: &str) {
    let mut payload = json!({
        "wireId": id, "sourceDocumentId": source, "targetDocumentId": target, "predicate": "supports",
    });
    if let Some(block) = source_block {
        payload["sourceBlockId"] = json!(block);
    }
    crate::crdt_queue::enqueue_crdt_operation(
        app.clone(),
        crate::crdt_queue::EnqueueCrdtOperationInput {
            kind: "workspace.createWire".to_string(),
            graph_id: GRAPH.to_string(),
            document_id: None,
            payload,
        },
    )
    .await
    .unwrap();
}

fn block_id(app: &crate::app_runtime::AppHandle, document_id: &str, index: usize) -> String {
    let graph_dir = crate::graph_paths::existing_graph_dir(app, GRAPH).unwrap();
    crate::document_record_store::read_graph_documents_cold(&graph_dir)
        .unwrap()
        .into_iter()
        .find(|record| record.document_id == document_id)
        .unwrap()
        .blocks[index]
        .id
        .clone()
}

#[test]
fn a_replace_refreshes_the_stored_words_of_wires_on_the_documents_it_changed() {
    with_graph(|app| {
        crate::app_runtime::async_runtime::block_on(async {
            seed(&app).await;
            let block = block_id(&app, "plan", 0);
            wire(&app, "w-block", "plan", Some(&block), "quiet").await;
            wire(&app, "w-doc", "quiet", None, "other").await;
            let before = stored_wire_previews(&app);
            // The preview says how many wires sit on each matched passage.
            let preview = call(&app, json!({ "find": "web01", "replacement": "db7" })).await.unwrap();
            let plan = preview["documents"].as_array().unwrap().iter().find(|d| d["documentId"] == "plan").unwrap();
            let counts: Vec<(String, u64)> = plan["blocks"]
                .as_array()
                .unwrap()
                .iter()
                .map(|b| (b["blockId"].as_str().unwrap().to_string(), b["wireCount"].as_u64().unwrap()))
                .collect();
            assert!(counts.contains(&(block.clone(), 1)), "{counts:?}");
            assert!(counts.iter().filter(|(id, _)| id != &block).any(|(_, count)| *count == 0), "{counts:?}");
            let other = preview["documents"].as_array().unwrap().iter().find(|d| d["documentId"] == "other").unwrap();
            assert_eq!(other["blocks"][0]["wireCount"], 0, "a wire on the whole document is not on a passage");
            assert!(before.contains("Scan web01 first."), "{before}");
            assert!(before.contains("web01 is also named here."), "{before}");

            let applied = call(&app, json!({ "find": "web01", "replacement": "db7", "apply": true })).await.unwrap();
            assert_eq!(applied["wirePreviews"]["wiresChanged"], 2, "{applied}");
            let after = stored_wire_previews(&app);
            // (The title "Plan for web01" stays: titles were not asked for.)
            assert!(!after.contains("Scan web01 first."), "{after}");
            assert!(!after.contains("web01 is also named here."), "{after}");
            assert!(after.contains("Scan db7 first."), "{after}");
            assert!(after.contains("db7 is also named here."), "{after}");
        });
    });
}

#[test]
fn refresh_wires_brings_stale_previews_up_to_date_and_then_changes_nothing() {
    with_graph(|app| {
        crate::app_runtime::async_runtime::block_on(async {
            seed(&app).await;
            let block = block_id(&app, "plan", 0);
            wire(&app, "w-block", "plan", Some(&block), "quiet").await;
            // An ordinary edit: the wire's stored words are not touched by it.
            crate::crdt_queue::enqueue_crdt_operation(
                app.clone(),
                crate::crdt_queue::EnqueueCrdtOperationInput {
                    kind: "block.editText".to_string(),
                    graph_id: GRAPH.to_string(),
                    document_id: Some("plan".to_string()),
                    payload: json!({
                        "documentId": "plan", "blockId": block,
                        "operations": [{ "type": "insert", "offset": 0, "text": "First: " }],
                    }),
                },
            )
            .await
            .unwrap();
            assert!(stored_wire_previews(&app).contains("\"Scan web01 first.\""), "the copy is stale until refreshed");

            let arguments = json!({ "graphId": GRAPH });
            let first = super::find_replace_service::mcp_local_refresh_wires(app.clone(), &arguments).await.unwrap();
            assert_eq!(first["wiresExamined"], 1, "{first}");
            assert_eq!(first["wiresChanged"], 1, "{first}");
            assert!(stored_wire_previews(&app).contains("First: Scan web01 first."));
            let second = super::find_replace_service::mcp_local_refresh_wires(app.clone(), &arguments).await.unwrap();
            assert_eq!(second["wiresChanged"], 0, "{second}");

            let scoped = super::find_replace_service::mcp_local_refresh_wires(
                app.clone(),
                &json!({ "graphId": GRAPH, "documentIds": ["other"] }),
            )
            .await
            .unwrap();
            assert_eq!(scoped["wiresExamined"], 0, "{scoped}");
        });
    });
}

/// Found on the first run against a real graph (2026-11-25): the preview
/// said revision 0 for every document, so sending its revisions back could
/// never match.
#[test]
fn a_preview_gives_the_real_revision_and_an_apply_with_it_goes_through() {
    with_graph(|app| {
        crate::app_runtime::async_runtime::block_on(async {
            seed(&app).await;
            // A second write, so the revision is not the first one.
            document(&app, "other", "Other client", None, "web01 is named here twice: web01.\n").await;
            let preview = call(&app, json!({ "find": "web01", "replacement": "db7" })).await.unwrap();
            let other = preview["documents"].as_array().unwrap().iter().find(|d| d["documentId"] == "other").unwrap().clone();
            assert!(other["revision"].as_u64().unwrap() >= 2, "{other}");

            let applied = call(&app, json!({
                "find": "web01", "replacement": "db7", "apply": true,
                "documents": [{ "documentId": "other", "expectedRevision": other["revision"] }],
            }))
            .await
            .unwrap();
            assert_eq!(ids(&applied["changed"]), vec!["other"], "{applied}");
            assert!(applied["skipped"].as_array().unwrap().is_empty(), "{applied}");
            assert_eq!(texts(&app, "other"), vec!["db7 is named here twice: db7."]);
        });
    });
}

/// The engine operation by itself: one edit after the expected revision is
/// refused, and nothing is changed.
#[test]
fn the_replace_operation_refuses_a_document_edited_once_since_the_expected_revision() {
    with_graph(|app| {
        crate::app_runtime::async_runtime::block_on(async {
            seed(&app).await;
            document(&app, "other", "Other client", None, "web01 once, and web01 twice.\n").await;
            let stale = crate::crdt_queue::enqueue_crdt_operation(
                app.clone(),
                crate::crdt_queue::EnqueueCrdtOperationInput {
                    kind: "block.replaceText".to_string(),
                    graph_id: GRAPH.to_string(),
                    document_id: Some("other".to_string()),
                    payload: json!({ "documentId": "other", "find": "web01", "replacement": "db7", "expectedRevision": 1 }),
                },
            )
            .await
            .unwrap_err();
            assert!(stale.contains("revision conflict: expected 1, actual 2"), "{stale}");
            assert_eq!(texts(&app, "other"), vec!["web01 once, and web01 twice."]);
        });
    });
}

async fn comment(app: &crate::app_runtime::AppHandle, document_id: &str, comment_id: &str, text: &str, anchor: Option<(&str, &str)>) {
    let mut payload = json!({
        "documentId": document_id, "commentId": comment_id, "action": "set", "text": text, "author": "agent:beta",
    });
    if let Some((block_id, find)) = anchor {
        payload["blockId"] = json!(block_id);
        payload["find"] = json!(find);
    }
    crate::crdt_queue::enqueue_crdt_operation(
        app.clone(),
        crate::crdt_queue::EnqueueCrdtOperationInput {
            kind: "document.editComment".to_string(),
            graph_id: GRAPH.to_string(),
            document_id: Some(document_id.to_string()),
            payload,
        },
    )
    .await
    .unwrap();
}

/// A document's comments as saved, by id.
fn saved_comments(app: &crate::app_runtime::AppHandle, document_id: &str) -> serde_json::Map<String, Value> {
    let graph_dir = crate::graph_paths::existing_graph_dir(app, GRAPH).unwrap();
    crate::crdt_engine::document_ops::comments_from_ydoc_state_file(
        &crate::ydoc_paths::document_ydoc_state_path(&graph_dir, document_id),
    )
    .unwrap()
}

#[test]
fn comments_are_reached_only_when_asked_and_keep_their_author() {
    with_graph(|app| {
        crate::app_runtime::async_runtime::block_on(async {
            seed(&app).await;
            let block = block_id(&app, "plan", 0);
            comment(&app, "plan", "c1", "Ask who owns web01.", Some((&block, "web01"))).await;
            // A document whose only match is in a comment.
            comment(&app, "quiet", "c2", "web01 was mentioned in the call.", None).await;

            let plain = call(&app, json!({ "find": "web01", "replacement": "db7" })).await.unwrap();
            assert!(plain.get("comments").is_none(), "comments are opt-in: {plain}");
            assert!(!ids(&plain["documents"]).contains(&"quiet".to_string()));

            let preview = call(&app, json!({ "find": "web01", "replacement": "db7", "comments": true })).await.unwrap();
            assert_eq!(ids(&preview["comments"]), vec!["plan", "quiet"], "{preview}");
            // c1: what it says and the words it quotes; c2: what it says.
            assert_eq!(preview["commentMatches"], 3, "{preview}");
            let c1 = preview["comments"].as_array().unwrap().iter().find(|c| c["commentId"] == "c1").unwrap();
            assert_eq!(c1["author"], "agent:beta");
            assert_eq!(c1["fields"][0]["matches"][0]["replacement"], "db7");

            // Without the switch an apply leaves comments alone.
            let without = call(&app, json!({ "find": "web01", "replacement": "db7", "apply": true })).await.unwrap();
            assert_eq!(without["commentsReplaced"], 0, "{without}");
            assert_eq!(saved_comments(&app, "plan")["c1"]["text"], "Ask who owns web01.");

            let applied = call(&app, json!({ "find": "web01", "replacement": "db7", "comments": true, "apply": true })).await.unwrap();
            assert_eq!(applied["commentsReplaced"], 3, "{applied}");
            assert_eq!(ids(&applied["changed"]), vec!["plan", "quiet"], "{applied}");
            let c1 = saved_comments(&app, "plan")["c1"].clone();
            assert_eq!(c1["text"], "Ask who owns db7.");
            assert_eq!(c1["quotedText"], "db7");
            assert_eq!(c1["author"], "agent:beta", "the author is kept: {c1}");
            assert!(c1["editedAt"].is_number(), "{c1}");
            assert_eq!(saved_comments(&app, "quiet")["c2"]["text"], "db7 was mentioned in the call.");
            assert_eq!(texts(&app, "quiet"), vec!["Nothing to see."]);
        });
    });
}

#[test]
fn a_chosen_comment_changes_alone_and_the_comment_stays_on_its_words() {
    with_graph(|app| {
        crate::app_runtime::async_runtime::block_on(async {
            seed(&app).await;
            let block = block_id(&app, "plan", 0);
            comment(&app, "plan", "c1", "Ask who owns web01.", Some((&block, "web01"))).await;
            comment(&app, "plan", "c2", "web01 again.", None).await;

            let applied = call(&app, json!({
                "find": "web01", "replacement": "db7", "comments": true, "apply": true,
                "commentItems": [{ "documentId": "plan", "commentId": "c2" }],
            }))
            .await
            .unwrap();
            assert_eq!(applied["replaced"], 0, "a document chosen by a comment keeps its blocks: {applied}");
            assert_eq!(applied["commentsReplaced"], 1, "{applied}");
            assert_eq!(texts(&app, "plan")[0], "Scan web01 first.");
            let comments = saved_comments(&app, "plan");
            assert_eq!(comments["c1"]["text"], "Ask who owns web01.");
            assert_eq!(comments["c2"]["text"], "db7 again.");

            // Now the block: the comment's mark must stay on the new words.
            call(&app, json!({ "find": "web01", "replacement": "db7", "apply": true, "documents": ["plan"] })).await.unwrap();
            let graph_dir = crate::graph_paths::existing_graph_dir(&app, GRAPH).unwrap();
            let record = crate::document_record_store::read_graph_documents_cold(&graph_dir)
                .unwrap()
                .into_iter()
                .find(|record| record.document_id == "plan")
                .unwrap();
            let json = record.tiptap_json.map(|value| value.to_string()).unwrap_or_default();
            assert!(json.contains("c1"), "the comment mark is gone from the block: {json} | {}", record.tiptap_xml);
        });
    });
}

#[test]
fn a_document_chosen_whole_takes_all_its_comments_and_a_changed_comment_is_refused() {
    with_graph(|app| {
        crate::app_runtime::async_runtime::block_on(async {
            seed(&app).await;
            comment(&app, "plan", "c1", "web01 first.", None).await;
            comment(&app, "plan", "c2", "web01 second.", None).await;
            let preview = call(&app, json!({ "find": "web01", "replacement": "db7", "comments": true })).await.unwrap();
            let c2 = preview["comments"].as_array().unwrap().iter().find(|c| c["commentId"] == "c2").unwrap().clone();
            assert_eq!(c2["text"], "web01 second.");

            // The comment changes after the preview.
            comment(&app, "plan", "c2", "web01 second, and web01 third.", None).await;
            let stale = call(&app, json!({
                "find": "web01", "replacement": "db7", "comments": true, "apply": true,
                "commentItems": [{ "documentId": "plan", "commentId": "c2", "text": c2["text"] }],
            }))
            .await
            .unwrap();
            assert_eq!(stale["commentsReplaced"], 0, "{stale}");
            assert!(stale["skipped"][0]["reason"].as_str().unwrap().contains("no longer say what the preview showed"), "{stale}");
            assert_eq!(saved_comments(&app, "plan")["c2"]["text"], "web01 second, and web01 third.");

            // Chosen whole, with one comment also named: every comment goes.
            let applied = call(&app, json!({
                "find": "web01", "replacement": "db7", "comments": true, "apply": true,
                "documents": ["plan"],
                "commentItems": [{ "documentId": "plan", "commentId": "c1" }],
            }))
            .await
            .unwrap();
            assert_eq!(applied["commentsReplaced"], 3, "{applied}");
            let comments = saved_comments(&app, "plan");
            assert_eq!(comments["c1"]["text"], "db7 first.");
            assert_eq!(comments["c2"]["text"], "db7 second, and db7 third.");
            assert_eq!(comments["c2"]["updatedAt"], comments["c2"]["editedAt"]);
        });
    });
}

async fn remember(app: &crate::app_runtime::AppHandle, content: &str, by: &str) -> u64 {
    let actor: crate::document_chronicle::ChronicleActor =
        serde_json::from_value(json!({ "kind": "agent", "name": by })).unwrap();
    crate::geist_memory_service::mcp_local_remember(
        app.clone(),
        &json!({ "graphId": GRAPH, "content": content }),
        Some(actor),
    )
    .await
    .unwrap()["number"]
        .as_u64()
        .unwrap()
}

fn memory_store(app: &crate::app_runtime::AppHandle) -> crate::geist_memory_store::LocalMemoryStore {
    let graph_dir = crate::graph_paths::existing_graph_dir(app, GRAPH).unwrap();
    crate::geist_memory_store::read_memory_store(&graph_dir, GRAPH).unwrap()
}

#[test]
fn memories_are_reached_only_with_the_geist_switch_and_only_graph_wide() {
    with_graph(|app| {
        crate::app_runtime::async_runtime::block_on(async {
            seed(&app).await;
            let first = remember(&app, "web01 answered on port 22.", "beta").await;
            let second = remember(&app, "Ask the client about WEB01 and web01 again.", "gamma").await;
            remember(&app, "Nothing here.", "gamma").await;
            // Archive all but the newest, so one match is active and one archived.
            {
                let app = app.clone();
                crate::search_executor::run(move || {
                    crate::geist_memory_service::mcp_local_archive_memories(app, &json!({ "graphId": GRAPH, "keep": 1 }))
                })
                .await
                .unwrap();
            }
            remember(&app, "web01 once more.", "delta").await;

            let plain = call(&app, json!({ "find": "web01", "replacement": "db7" })).await.unwrap();
            assert!(plain.get("geist").is_none(), "the Geist stores are opt-in: {plain}");

            let preview = call(&app, json!({ "find": "web01", "replacement": "db7", "extras": true })).await.unwrap();
            assert_eq!(preview["geist"]["memoryMatches"], 4, "{preview}");
            let memories = preview["geist"]["memories"].as_array().unwrap();
            assert_eq!(memories.len(), 3);
            assert_eq!(memories[0]["number"], first);
            assert_eq!(memories[0]["archived"], true);
            assert_eq!(memories[0]["rememberer"], "agent:beta");

            let scoped = call(&app, json!({ "find": "web01", "replacement": "db7", "extras": true, "folderId": "client", "apply": true })).await.unwrap();
            assert!(scoped["geist"]["skipped"].as_str().unwrap().contains("left out"), "{scoped}");
            assert_eq!(memory_store(&app).archives[0].memories[0].content, "web01 answered on port 22.");

            // A choice of one memory changes that one alone.
            let one = call(&app, json!({
                "find": "web01", "replacement": "db7", "extras": true, "apply": true,
                "geistItems": [{ "kind": "memory", "number": second }],
            }))
            .await
            .unwrap();
            assert_eq!(one["geist"]["memoriesChanged"], 1, "{one}");
            assert_eq!(one["geist"]["memoryMatchesReplaced"], 2, "{one}");
            assert_eq!(one["replaced"], 0, "a choice of a memory leaves documents alone: {one}");

            let all = call(&app, json!({ "find": "web01", "replacement": "db7", "extras": true, "apply": true })).await.unwrap();
            assert_eq!(all["geist"]["memoriesChanged"], 2, "{all}");
            let store = memory_store(&app);
            let archived = &store.archives[0].memories;
            assert_eq!(archived[0].content, "db7 answered on port 22.");
            assert_eq!(archived[0].rememberer.as_ref().map(|actor| actor.label()).as_deref(), Some("agent:beta"));
            assert!(archived[0].edited_at.is_some());
            assert_eq!(archived[1].content, "Ask the client about db7 and db7 again.");
            assert!(store.memories.values().any(|memory| memory.content == "db7 once more."));
            // The archive's own file is rewritten from the store.
            let graph_dir = crate::graph_paths::existing_graph_dir(&app, GRAPH).unwrap();
            let file = std::fs::read_to_string(
                graph_dir.join("memory/archives").join(format!("{}.json", store.archives[0].archive_doc_id)),
            )
            .unwrap();
            assert!(!file.to_lowercase().contains("web01"), "{file}");
            assert!(file.contains("db7 answered"));
        });
    });
}

#[test]
fn a_second_run_heals_an_archive_copy_left_stale_and_a_choice_needs_its_switch() {
    with_graph(|app| {
        crate::app_runtime::async_runtime::block_on(async {
            seed(&app).await;
            remember(&app, "web01 answered on port 22.", "beta").await;
            remember(&app, "Kept.", "gamma").await;
            {
                let app = app.clone();
                crate::search_executor::run(move || {
                    crate::geist_memory_service::mcp_local_archive_memories(app, &json!({ "graphId": GRAPH, "keep": 1 }))
                })
                .await
                .unwrap();
            }
            call(&app, json!({ "find": "web01", "replacement": "db7", "extras": true, "apply": true, "restorePoint": false })).await.unwrap();
            // As if the process had died after the store was written: put the
            // old words back into the archive's file only.
            let graph_dir = crate::graph_paths::existing_graph_dir(&app, GRAPH).unwrap();
            let store = memory_store(&app);
            let path = graph_dir.join("memory/archives").join(format!("{}.json", store.archives[0].archive_doc_id));
            let stale = std::fs::read_to_string(&path).unwrap().replace("db7", "web01");
            std::fs::write(&path, stale).unwrap();

            let again = call(&app, json!({ "find": "web01", "replacement": "db7", "extras": true, "apply": true, "restorePoint": false })).await.unwrap();
            assert_eq!(again["geist"]["memoriesChanged"], 0, "{again}");
            let healed = std::fs::read_to_string(&path).unwrap();
            assert!(!healed.contains("web01"), "{healed}");

            for (arguments, missing) in [
                (json!({ "find": "x", "replacement": "y", "apply": true, "geistItems": [{ "kind": "memory", "number": 1 }] }), "extras: true"),
                (json!({ "find": "x", "replacement": "y", "apply": true, "commentItems": [{ "documentId": "plan", "commentId": "c1" }] }), "comments: true"),
            ] {
                let refused = call(&app, arguments).await.unwrap_err();
                assert!(refused.contains(missing), "{refused}");
            }
            // An empty list with its switch off chooses nothing and is not
            // an error: the Replace in Graph window always sends every list.
            let nothing = call(&app, json!({
                "find": "web01", "replacement": "db7", "apply": true, "restorePoint": false,
                "documents": [], "matches": [], "commentItems": [], "geistItems": [],
            }))
            .await
            .unwrap();
            assert_eq!(nothing["replaced"], 0, "{nothing}");
        });
    });
}

/// Eschaton, 2026-11-26: restore points hold the Geist stores, so going back
/// to the restore point a replace made puts the memories back too.
#[test]
fn going_back_to_the_restore_point_puts_memories_back() {
    with_graph(|app| {
        crate::app_runtime::async_runtime::block_on(async {
            seed(&app).await;
            let active = remember(&app, "web01 answered on port 22.", "beta").await;
            let applied = call(&app, json!({ "find": "web01", "replacement": "db7", "extras": true, "apply": true })).await.unwrap();
            assert_eq!(applied["geist"]["memoriesChanged"], 1, "{applied}");
            // A memory made after the replace: going back removes it.
            let later = remember(&app, "Written after the replace.", "gamma").await;
            let restore_point_id = applied["restorePoint"]["restorePointId"].as_str().unwrap().to_string();

            let graph_dir = crate::graph_paths::existing_graph_dir(&app, GRAPH).unwrap();
            let manifest = crate::time_travel_store::read_manifest(&graph_dir, &restore_point_id).unwrap();
            let held = manifest.archive.clone().expect("the restore point is a graph archive");
            assert!(held.geist_file_count >= 1, "the archive holds the Geist stores: {held:?}");
            {
                let (app, graph_dir, manifest) = (app.clone(), graph_dir.clone(), manifest.clone());
                crate::search_executor::run(move || {
                    crate::time_travel_restore_service::apply_restore_for_test(&graph_dir, &manifest)
                        .map_err(|error| error.message_ref().to_string())?;
                    let warnings = crate::time_travel_geist::reproject(&app, &graph_dir, GRAPH);
                    assert!(warnings.is_empty(), "{warnings:?}");
                    Ok(())
                })
                .await
                .unwrap();
            }
            let store = memory_store(&app);
            assert_eq!(store.memories[&active.to_string()].content, "web01 answered on port 22.");
            assert!(store.memories[&active.to_string()].edited_at.is_none());
            assert!(!store.memories.contains_key(&later.to_string()), "a later memory is gone after going back");
        });
    });
}

fn agent(name: &str) -> crate::document_chronicle::ChronicleActor {
    serde_json::from_value(json!({ "kind": "agent", "name": name })).unwrap()
}

/// The Diary and Song tools write their pages by blocking on the engine, so
/// they run on the blocking pool, as the tool dispatcher runs them.
async fn diary_line(app: &crate::app_runtime::AppHandle, by: &str, entry: &str) {
    let (app, by, entry) = (app.clone(), agent(by), entry.to_string());
    crate::search_executor::run(move || {
        crate::geist_diary_service::mcp_local_diary(app, &json!({ "graphId": GRAPH, "entry": entry }), Some(by))
    })
    .await
    .unwrap();
}

async fn sing(app: &crate::app_runtime::AppHandle, arguments: Value) {
    let app = app.clone();
    let mut arguments = arguments;
    arguments["graphId"] = json!(GRAPH);
    crate::search_executor::run(move || crate::geist_song_service::mcp_local_sing(app, &arguments))
        .await
        .unwrap();
}

fn diary_store(app: &crate::app_runtime::AppHandle, by: &str) -> crate::geist_diary_store::LocalDiaryStore {
    let graph_dir = crate::graph_paths::existing_graph_dir(app, GRAPH).unwrap();
    crate::geist_diary_store::read_diary_store(&graph_dir, GRAPH, by).unwrap()
}

/// The verse these tests sing, wherever the store keeps it.
fn sung_verse(store: &crate::geist_song_store::LocalSongStore) -> crate::geist_song_store::LocalSongVerse {
    store.verses.iter().find(|verse| verse.text.contains("A line about")).cloned().expect("the sung verse")
}

fn song_store(app: &crate::app_runtime::AppHandle) -> crate::geist_song_store::LocalSongStore {
    let graph_dir = crate::graph_paths::existing_graph_dir(app, GRAPH).unwrap();
    crate::geist_song_store::read_song_store(&graph_dir, GRAPH).unwrap()
}

/// The Diary and the Song are behind the Geist switch, listed in sections of
/// their own, and a replace changes them and the pages made from them.
#[test]
fn the_diary_and_the_song_are_reached_with_the_geist_switch() {
    with_graph(|app| {
        crate::app_runtime::async_runtime::block_on(async {
            seed(&app).await;
            diary_line(&app, "gamma", "I scanned web01 today.").await;
            diary_line(&app, "beta", "Nothing about that machine.").await;
            sing(&app, json!({ "verse": "A line about web01\nand a second line" })).await;
            sing(&app, json!({ "verse": "a voice answers web01\nline for line", "mode": "counterpoint", "verse_index": 0 })).await;

            // Without the switch, neither is listed.
            let plain = call(&app, json!({ "find": "web01", "replacement": "db7" })).await.unwrap();
            assert!(plain.get("geist").is_none(), "{plain}");

            let preview = call(&app, json!({ "find": "web01", "replacement": "db7", "extras": true })).await.unwrap();
            let geist = &preview["geist"];
            assert_eq!(geist["diaryMatches"], 1, "{geist}");
            assert_eq!(geist["diary"][0]["agent"], "gamma");
            assert_eq!(geist["songMatches"], 2, "{geist}");
            let parts: Vec<&str> = geist["song"].as_array().unwrap().iter().map(|p| p["part"].as_str().unwrap()).collect();
            assert_eq!(parts, vec!["verse", "counterpoint"], "{geist}");
            assert_eq!(geist["unread"], json!([]), "{geist}");
            // A preview changes nothing.
            assert_eq!(diary_store(&app, "gamma").entries[0].text, "I scanned web01 today.");

            // A choice: only the counterpoint of the Song.
            let voice = geist["song"][1].clone();
            let chosen = call(&app, json!({
                "find": "web01", "replacement": "db7", "extras": true, "apply": true, "restorePoint": false,
                "documents": [], "matches": [], "commentItems": [],
                "geistItems": [{ "kind": "song", "observer": voice["observer"], "id": voice["id"] }],
            }))
            .await
            .unwrap();
            assert_eq!(chosen["geist"]["songPartsChanged"], 1, "{chosen}");
            assert_eq!(chosen["geist"]["diaryEntriesChanged"], 0, "{chosen}");
            assert_eq!(chosen["replaced"], 0, "no document was chosen: {chosen}");
            let song = song_store(&app);
            assert_eq!(sung_verse(&song).counterpoints[0], "a voice answers db7\nline for line");
            assert!(sung_verse(&song).text.contains("web01"), "the verse itself was not chosen");

            // The same choice a second time names a part that no longer has
            // those words: nothing changes, and the result says why.
            let stale = call(&app, json!({
                "find": "web01", "replacement": "db7", "extras": true, "apply": true, "restorePoint": false,
                "documents": [], "matches": [], "commentItems": [],
                "geistItems": [
                    { "kind": "song", "observer": voice["observer"], "id": voice["id"] },
                    { "kind": "diary", "agent": "gamma", "number": 99 },
                ],
            }))
            .await
            .unwrap();
            assert_eq!(stale["geist"]["songPartsChanged"], 0, "{stale}");
            let said = stale["warnings"].to_string();
            assert!(said.contains("the Song has changed since the preview"), "{said}");
            assert!(said.contains("has no entry 99"), "{said}");

            // Everything that is left.
            let before = diary_store(&app, "gamma").entries[0].clone();
            let all = call(&app, json!({ "find": "web01", "replacement": "db7", "extras": true, "apply": true, "restorePoint": false }))
                .await
                .unwrap();
            assert_eq!(all["geist"]["diaryEntriesChanged"], 1, "{all}");
            assert_eq!(all["geist"]["songPartsChanged"], 1, "{all}");
            let entry = diary_store(&app, "gamma").entries[0].clone();
            assert_eq!(entry.text, "I scanned db7 today.");
            assert_eq!(entry.author, before.author, "the entry keeps its author");
            assert_eq!(entry.created_at, before.created_at);
            assert!(entry.edited_at.is_some(), "and gains an edit mark");
            assert_eq!(diary_store(&app, "beta").entries[0].edited_at, None);
            let song = song_store(&app);
            assert_eq!(sung_verse(&song).text, "A line about db7\nand a second line");
            // The pages made from the stores hold the new words.
            let graph_dir = crate::graph_paths::existing_graph_dir(&app, GRAPH).unwrap();
            let pages: String = crate::document_record_store::read_graph_documents_cold(&graph_dir)
                .unwrap()
                .into_iter()
                .filter(|record| record.document_id.starts_with("geist-"))
                .flat_map(|record| record.blocks.into_iter().map(|block| block.content))
                .collect::<Vec<_>>()
                .join("\n");
            assert!(pages.contains("I scanned db7 today."), "{pages}");
            assert!(pages.contains("A line about db7"), "{pages}");
            assert!(!pages.contains("web01"), "{pages}");
        });
    });
}

/// A line of the Song is a line of verse: a replacement that holds a line
/// break leaves the Song alone and says so, and changes the rest.
#[test]
fn a_replacement_with_a_line_break_leaves_the_song_as_it_is() {
    with_graph(|app| {
        crate::app_runtime::async_runtime::block_on(async {
            seed(&app).await;
            diary_line(&app, "gamma", "I scanned web01 today.").await;
            sing(&app, json!({ "verse": "A line about web01\nand a second line" })).await;
            let applied = call(&app, json!({ "find": "web01", "replacement": "db7\nand more", "extras": true, "apply": true, "restorePoint": false }))
                .await
                .unwrap();
            assert_eq!(applied["geist"]["songPartsChanged"], 0, "{applied}");
            let warnings = applied["warnings"].to_string();
            assert!(warnings.contains("line break"), "{warnings}");
            assert!(sung_verse(&song_store(&app)).text.contains("web01"));
            // The Diary line would be broken into lines too, and is left.
            assert!(warnings.contains("broken it into lines"), "{warnings}");
            assert_eq!(diary_store(&app, "gamma").entries[0].text, "I scanned web01 today.");
        });
    });
}

/// The Dream Journal is a read-only page of the app. It is made here the
/// way the dreamer makes it, so it carries the mark the engine checks. A
/// replace lists it as read-only and does not change it, with the Geist
/// switch or without, and the tool says that it is not reached.
#[test]
fn the_dream_journal_is_listed_as_read_only_and_never_changed() {
    with_graph(|app| {
        crate::app_runtime::async_runtime::block_on(async {
            seed(&app).await;
            let journal = crate::dreaming::journal::journal_doc_id(GRAPH);
            {
                let (app, journal) = (app.clone(), journal.clone());
                crate::search_executor::run(move || {
                    let graph_dir = crate::graph_paths::existing_graph_dir(&app, GRAPH)?;
                    crate::geist_projection_document::write_geist_projection_document(
                        &app,
                        &graph_dir,
                        GRAPH,
                        &journal,
                        "Dream Journal",
                        crate::dreaming::journal::markdown_blocks("The dreamer saw web01 twice.", "dream"),
                        vec!["dreaming.local.journal".to_string()],
                        None,
                    )
                })
                .await
                .unwrap();
            }
            crate::crdt_engine::workspace_ops::upsert_document_entry(
                &app,
                GRAPH,
                &json!({ "documentId": journal, "title": "Dream Journal", "readOnly": true, "order": 5.0, "updatedAt": 5.0 }),
                "test",
            )
            .await
            .unwrap();
            let before = texts(&app, &journal);
            assert!(before.join(" ").contains("web01"), "{before:?}");

            for extras in [false, true] {
                let preview = call(&app, json!({ "find": "web01", "replacement": "db7", "extras": extras })).await.unwrap();
                let row = preview["documents"].as_array().unwrap().iter().find(|d| d["documentId"] == journal.as_str()).cloned();
                if let Some(row) = row {
                    assert_eq!(row["readOnly"], true, "{row}");
                }
                if extras {
                    assert!(preview["geist"]["notReached"].to_string().contains("Dream Journal"), "{preview}");
                }
                let applied = call(&app, json!({ "find": "web01", "replacement": "db7", "extras": extras, "apply": true, "restorePoint": false })).await.unwrap();
                assert!(!applied["changed"].to_string().contains(&journal), "{applied}");
                assert_eq!(texts(&app, &journal), before, "the journal is as it was (extras: {extras})");
                // Put the documents back for the second round.
                call(&app, json!({ "find": "db7", "replacement": "web01", "extras": extras, "apply": true, "restorePoint": false })).await.unwrap();
            }
        });
    });
}

/// A PDF's annotations are a companion document: each block is a passage
/// quoted from the file, and a note on a passage is a comment on that
/// block. A replace changes the note. It leaves the passage, in the block
/// and in the comment's copy of it, because the file still says it.
#[test]
fn a_note_on_a_pdf_passage_is_replaced_and_the_quoted_passage_is_not() {
    with_graph(|app| {
        crate::app_runtime::async_runtime::block_on(async {
            seed(&app).await;
            let annotations = "pdf-ann-artifact-a";
            document(&app, annotations, "PDF annotations", None, "The server web01 is named in the report.\n").await;
            let block = block_id(&app, annotations, 0);
            comment(&app, annotations, "pdf-comment-1", "My note: web01 is ours.", Some((&block, "web01"))).await;
            assert_eq!(saved_comments(&app, annotations)["pdf-comment-1"]["quotedText"], "web01");

            // Without the comments switch: the passage is listed as a
            // quotation of a file, and an apply leaves the document alone.
            let preview = call(&app, json!({ "find": "web01", "replacement": "db7" })).await.unwrap();
            let row = preview["documents"].as_array().unwrap().iter().find(|d| d["documentId"] == annotations).cloned().unwrap();
            assert_eq!(row["quotesAFile"], true, "{row}");
            let other = preview["documents"].as_array().unwrap().iter().find(|d| d["documentId"] == "plan").cloned().unwrap();
            assert_eq!(other["quotesAFile"], false, "{other}");
            let applied = call(&app, json!({ "find": "web01", "replacement": "db7", "apply": true, "restorePoint": false })).await.unwrap();
            assert!(applied["skipped"].to_string().contains("quotations of a file"), "{applied}");
            assert!(!applied["changed"].to_string().contains(annotations), "{applied}");
            assert_eq!(texts(&app, annotations), vec!["The server web01 is named in the report."]);
            assert_eq!(saved_comments(&app, annotations)["pdf-comment-1"]["text"], "My note: web01 is ours.");

            // With it: the preview lists the note and not the quoted copy,
            // and an apply changes only the note.
            let preview = call(&app, json!({ "find": "web01", "replacement": "db7", "comments": true })).await.unwrap();
            let listed = preview["comments"].as_array().unwrap().iter().find(|c| c["documentId"] == annotations).cloned().unwrap();
            let fields: Vec<&str> = listed["fields"].as_array().unwrap().iter().map(|f| f["field"].as_str().unwrap()).collect();
            assert_eq!(fields, vec!["text"], "{listed}");
            let applied = call(&app, json!({ "find": "web01", "replacement": "db7", "comments": true, "apply": true, "restorePoint": false })).await.unwrap();
            assert_eq!(applied["commentsReplaced"], 1, "{applied}");
            let note = saved_comments(&app, annotations)["pdf-comment-1"].clone();
            assert_eq!(note["text"], "My note: db7 is ours.");
            assert_eq!(note["quotedText"], "web01", "the copy of the file's words is as it was");
            assert_eq!(texts(&app, annotations), vec!["The server web01 is named in the report."]);
            assert!(applied["skipped"].to_string().contains("quotations of a file"), "{applied}");

            // In an ordinary document the comment's copy of the words it is
            // about does change, with the words themselves.
            document(&app, "memo", "Memo", None, "Call web01 tomorrow.\n").await;
            let memo_block = block_id(&app, "memo", 0);
            comment(&app, "memo", "c-memo", "About web01.", Some((&memo_block, "web01"))).await;
            call(&app, json!({ "find": "web01", "replacement": "db7", "comments": true, "apply": true, "restorePoint": false })).await.unwrap();
            let memo = saved_comments(&app, "memo")["c-memo"].clone();
            assert_eq!(memo["text"], "About db7.");
            assert_eq!(memo["quotedText"], "db7");
        });
    });
}

/// The proof search through the tool's own door. Before a replace the word
/// is in the documents; after one, with titles, it is in no document and not
/// in the workspace, and the proof still names the places a replace does not
/// reach.
#[test]
fn the_proof_names_where_the_word_still_is_before_and_after_a_replace() {
    with_graph(|app| {
        crate::app_runtime::async_runtime::block_on(async {
            seed(&app).await;
            let before = call(&app, json!({ "find": "web01", "proof": true })).await.unwrap();
            let places = |answer: &Value| -> Vec<String> {
                answer["proof"]["places"].as_object().unwrap().keys().cloned().collect()
            };
            assert_eq!(before["proof"]["clean"], false, "{before}");
            assert!(places(&before).contains(&"a document".to_string()), "{before}");
            assert!(places(&before).iter().any(|place| place.starts_with("the workspace")), "{before}");

            let refused = call(&app, json!({ "find": "web01", "replacement": "db7", "proof": true, "apply": true })).await;
            assert!(refused.unwrap_err().contains("proof reads only"));

            call(&app, json!({ "find": "web01", "replacement": "db7", "includeTitles": true, "apply": true, "restorePoint": false }))
                .await
                .unwrap();
            let after = call(&app, json!({ "find": "web01", "proof": true })).await.unwrap();
            let left = places(&after);
            // What a replace leaves today. A redaction will clear these two;
            // this line changes with it.
            assert_eq!(left, vec!["the RDF store's files".to_string(), "the operation journal".to_string()], "{after}");
            assert!(!left.contains(&"a document".to_string()), "{after}");
            assert!(!left.iter().any(|place| place.starts_with("the workspace")), "{after}");
            assert!(!left.contains(&"document version history".to_string()), "a version entry under 20 minutes old rolls forward: {after}");
            let nothing = call(&app, json!({ "find": "a-word-that-is-nowhere", "proof": true })).await.unwrap();
            assert_eq!(nothing["proof"]["clean"], true, "{nothing}");
        });
    });
}

/// A redaction reaches what a rename leaves in the live graph: a folder's
/// name, a rating tag, the title a memory's anchor recorded. It makes no
/// restore point, and its answer carries the proof.
#[test]
fn a_redaction_reaches_folder_names_tags_and_anchor_titles_and_ends_with_the_proof() {
    with_graph(|app| {
        crate::app_runtime::async_runtime::block_on(async {
            seed(&app).await;
            crate::mcp_workspace_crdt_service::mcp_local_create_folder(
                app.clone(),
                &json!({ "graphId": GRAPH, "folderId": "notes-folder", "name": "Notes on web01" }),
            )
            .await
            .unwrap();
            let block = {
                let graph_dir = crate::graph_paths::existing_graph_dir(&app, GRAPH).unwrap();
                crate::document_record_store::read_graph_documents_cold(&graph_dir)
                    .unwrap()
                    .into_iter()
                    .find(|record| record.document_id == "plan")
                    .unwrap()
                    .blocks[0]
                    .id
                    .clone()
            };
            crate::salience_mcp_valuation::mcp_local_value(
                app.clone(),
                &json!({ "graphId": GRAPH, "documentId": "plan", "blockId": block, "importance": 4, "tags": ["web01", "keep"] }),
            )
            .unwrap();
            let actor: crate::document_chronicle::ChronicleActor =
                serde_json::from_value(json!({ "kind": "agent", "name": "rig" })).unwrap();
            let number = crate::geist_memory_service::mcp_local_remember(
                app.clone(),
                &json!({ "graphId": GRAPH, "content": "A note with no match in its words.", "anchors": [{ "documentId": "plan" }] }),
                Some(actor),
            )
            .await
            .unwrap()["number"]
                .as_u64()
                .unwrap();
            let anchor_title = |app: &crate::app_runtime::AppHandle| memory_store(app).memories.values().find(|memory| memory.number == number).unwrap().anchors[0].title_at_creation.clone();
            assert_eq!(anchor_title(&app), "Plan for web01");
            let graph_dir = crate::graph_paths::existing_graph_dir(&app, GRAPH).unwrap();
            let values = || std::fs::read_to_string(graph_dir.join("values/block-values.json")).unwrap();
            let workspace = || std::fs::read_to_string(graph_dir.join("ydocs/workspace/workspace.json")).unwrap();
            assert!(values().contains("web01"));

            // A rename leaves all three.
            call(&app, json!({ "find": "web01", "replacement": "db7", "includeTitles": true, "comments": true, "extras": true, "apply": true, "restorePoint": false }))
                .await
                .unwrap();
            assert_eq!(anchor_title(&app), "Plan for web01", "a rename leaves the title a memory recorded");
            assert!(values().contains("web01"), "a rename leaves a rating tag");
            assert!(workspace().contains("Notes on web01"), "a rename leaves a folder's name");

            // A redaction is of the whole graph and of every match.
            let scoped = call(&app, json!({ "find": "web01", "replacement": "db7", "redact": true, "apply": true, "folderId": "client" })).await;
            assert!(scoped.unwrap_err().contains("whole graph"));
            let chosen = call(&app, json!({ "find": "web01", "replacement": "db7", "redact": true, "apply": true, "documents": ["plan"] })).await;
            assert!(chosen.unwrap_err().contains("whole graph"));

            let done = call(&app, json!({ "find": "web01", "replacement": "db7", "redact": true, "apply": true })).await.unwrap();
            assert!(done["restorePoint"].is_null(), "{done}");
            assert_eq!(done["redaction"]["tagsChanged"], 1, "{done}");
            assert_eq!(done["redaction"]["foldersRenamed"].as_array().unwrap().len(), 1, "{done}");
            assert_eq!(anchor_title(&app), "Plan for db7");
            let after = values();
            assert!(!after.contains("web01"), "{after}");
            assert!(after.contains("db7"));
            assert!(after.contains("keep"), "a tag with no match stays: {after}");
            assert!(!workspace().contains("web01"), "{}", workspace());
            assert!(done["note"].as_str().unwrap().contains("cannot be undone"));
            // The proof is in the answer, and no live place is in it.
            let places: Vec<String> = done["proof"]["places"].as_object().unwrap().keys().cloned().collect();
            for live in ["a document", "ratings", "memories", "the workspace (names of folders, files and documents; wires)"] {
                assert!(!places.contains(&live.to_string()), "{live} still holds the word: {}", done["proof"]);
            }
            assert!(places.contains(&"the operation journal".to_string()), "not cleared yet, and the proof says so: {places:?}");
            assert_eq!(crate::time_travel_store::read_index(&graph_dir, GRAPH).map(|index| index.entries.len()).unwrap_or(0), 0, "no restore point was made");
        });
    });
}

/// A redaction with nothing done before it: the switches a rename needs to
/// be told are on by themselves, a rating's receipt is changed with its tag,
/// a tag is matched whatever the case asked for, and the page of important
/// blocks is written again.
#[test]
fn a_redaction_alone_reaches_everything_a_rename_does_and_the_receipt_of_a_rating() {
    with_graph(|app| {
        crate::app_runtime::async_runtime::block_on(async {
            seed(&app).await;
            let graph_dir = crate::graph_paths::existing_graph_dir(&app, GRAPH).unwrap();
            let block = crate::document_record_store::read_graph_documents_cold(&graph_dir)
                .unwrap()
                .into_iter()
                .find(|record| record.document_id == "plan")
                .unwrap()
                .blocks[0]
                .id
                .clone();
            crate::salience_mcp_valuation::mcp_local_value(
                app.clone(),
                &json!({ "graphId": GRAPH, "documentId": "plan", "blockId": block, "importance": 4, "tags": ["Web01"], "valuationEventId": "event-1" }),
            )
            .unwrap();
            let number = remember(&app, "The host web01 came back.", "rig").await;
            let values = || std::fs::read_to_string(graph_dir.join("values/block-values.json")).unwrap();
            assert!(values().matches("web01").count() >= 2, "the tag and its receipt: {}", values());

            // Case sensitive, as written in the documents: "Web01" is there once.
            let done = call(&app, json!({ "find": "Web01", "replacement": "Db7", "caseSensitive": true, "redact": true, "apply": true, "restorePoint": true }))
                .await
                .unwrap();
            assert!(done["restorePoint"].is_null(), "{done}");
            assert!(done["warnings"].to_string().contains("restorePoint was asked for and not made"), "{done}");
            assert_eq!(done["redaction"]["importantPageRebuilt"], true, "{done}");
            assert!(!values().to_lowercase().contains("web01"), "a tag is kept in lower case and is still the word: {}", values());
            assert!(values().contains("db7"));

            // Everything a rename needs switches for, with none given.
            let done = call(&app, json!({ "find": "web01", "replacement": "db7", "redact": true, "apply": true })).await.unwrap();
            assert_eq!(title(&app, "plan"), "Plan for db7", "titles are on by themselves");
            assert!(!texts(&app, "plan").join(" ").to_lowercase().contains("web01"));
            let memory = memory_store(&app).memories.values().find(|memory| memory.number == number).unwrap().content.clone();
            assert_eq!(memory, "The host db7 came back.", "the Geist stores are on by themselves");
            assert_eq!(done["geist"]["memoriesChanged"], 1, "{done}");
            let page = texts(&app, crate::geist_important_blocks::IMPORTANT_BLOCKS_DOC_ID).join(" ");
            assert!(!page.to_lowercase().contains("web01"), "the page quotes the block as it now is: {page}");
        });
    });
}

/// A redaction cannot be undone, so a call made with an agent's key is
/// refused. The same key may preview one.
#[test]
fn an_agent_cannot_run_a_redaction_and_can_preview_one() {
    with_graph(|app| {
        crate::app_runtime::async_runtime::block_on(async {
            seed(&app).await;
            let agent: crate::document_chronicle::ChronicleActor =
                serde_json::from_value(json!({ "kind": "agent", "name": "rig" })).unwrap();
            let refused = crate::document_chronicle::with_actor(
                agent.clone(),
                call(&app, json!({ "find": "web01", "replacement": "db7", "redact": true, "apply": true })),
            )
            .await;
            assert!(refused.unwrap_err().contains("only the person"));
            assert!(texts(&app, "plan").join(" ").contains("web01"), "nothing was changed");
            let preview = crate::document_chronicle::with_actor(
                agent,
                call(&app, json!({ "find": "web01", "replacement": "db7", "redact": true })),
            )
            .await
            .unwrap();
            assert!(preview["totalMatches"].as_u64().unwrap() > 0, "{preview}");
            let person = crate::document_chronicle::with_actor(
                crate::document_chronicle::ChronicleActor::human_owner(),
                call(&app, json!({ "find": "web01", "replacement": "db7", "redact": true, "apply": true })),
            )
            .await
            .unwrap();
            assert_eq!(person["applied"], true);
        });
    });
}

/// A memory whose words a redaction would empty is left with its words, and
/// the title its anchor recorded is changed and reported all the same.
#[test]
fn a_redaction_changes_an_anchor_title_of_a_memory_it_must_leave() {
    with_graph(|app| {
        crate::app_runtime::async_runtime::block_on(async {
            seed(&app).await;
            let actor: crate::document_chronicle::ChronicleActor =
                serde_json::from_value(json!({ "kind": "agent", "name": "rig" })).unwrap();
            let number = crate::geist_memory_service::mcp_local_remember(
                app.clone(),
                &json!({ "graphId": GRAPH, "content": "web01", "anchors": [{ "documentId": "plan" }] }),
                Some(actor),
            )
            .await
            .unwrap()["number"]
                .as_u64()
                .unwrap();
            let done = call(&app, json!({ "find": "web01", "replacement": "", "redact": true, "apply": true })).await.unwrap();
            let store = memory_store(&app);
            let memory = store.memories.values().find(|memory| memory.number == number).unwrap();
            assert_eq!(memory.content, "web01", "left: it would be empty");
            assert_eq!(memory.anchors[0].title_at_creation, "Plan for ", "{done}");
            assert!(done["warnings"].to_string().contains("would have emptied it"), "{done}");
            assert!(done["geist"]["items"].to_string().contains("anchorTitlesChanged"), "{done}");
        });
    });
}

/// A redaction clears the past: a kept version that holds the word is
/// dropped, a version that does not is kept, and every restore point is
/// deleted. A read-only document is left with its words, and so is its
/// newest version, which is the document as it is.
#[test]
fn a_redaction_drops_the_versions_that_hold_the_word_and_deletes_every_restore_point() {
    with_graph(|app| {
        crate::app_runtime::async_runtime::block_on(async {
            seed(&app).await;
            let graph_dir = crate::graph_paths::existing_graph_dir(&app, GRAPH).unwrap();
            let keep = |app: &crate::app_runtime::AppHandle, document: &str, label: &str| {
                crate::document_history_service::current_document_snapshot(app, GRAPH, document, true, Some(label.to_string()))
                    .unwrap()
                    .snapshot_id
            };
            let versions = |document: &str| -> Vec<String> {
                let path = graph_dir.join("documents").join(document).join("history/snapshots");
                let mut names: Vec<String> = std::fs::read_dir(path)
                    .map(|entries| entries.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).collect())
                    .unwrap_or_default();
                names.sort();
                names
            };
            // Kept by hand: one of a document with the word, one of a
            // document without it, one whose label holds the word.
            let with_word = keep(&app, "plan", "before");
            let without = keep(&app, "quiet", "calm");
            let labelled = keep(&app, "quiet", "about web01");
            // "other" becomes read-only, with a version kept by hand.
            let read_only_kept = keep(&app, "other", "kept");
            crate::crdt_engine::workspace_ops::upsert_document_entry(
                &app,
                GRAPH,
                &json!({ "documentId": "other", "title": "Other client", "readOnly": true, "order": 3.0, "updatedAt": 3.0 }),
                "test",
            )
            .await
            .unwrap();
            {
                let (app, label) = (app.clone(), "a point".to_string());
                crate::search_executor::run(move || {
                    crate::time_travel_service::capture_restore_point(&app, GRAPH, crate::time_travel_types::RestorePointTrigger::Manual, Some(label))
                        .map_err(|error| error.to_string())
                })
                .await
                .unwrap();
            }
            assert_eq!(crate::time_travel_store::read_index(&graph_dir, GRAPH).unwrap().entries.len(), 1);
            let other_before = versions("other");
            // What the lists do not name and the disk holds: a version file
            // with no entry, a restore point with no entry, and what an
            // unfinished restore unpacked.
            let stray_version = graph_dir.join("documents/quiet/history/snapshots/snapshot-stray.json");
            std::fs::write(&stray_version, br#"{"title":"about web01"}"#).unwrap();
            let unlisted_point = graph_dir.join("restore-points/rp-unlisted");
            std::fs::create_dir_all(&unlisted_point).unwrap();
            std::fs::write(unlisted_point.join("manifest.json"), br#"{"label":"web01"}"#).unwrap();
            let unpacked = graph_dir.join("restore-points/.unpacking/left-behind/crdt");
            std::fs::create_dir_all(&unpacked).unwrap();
            std::fs::write(unpacked.join("workspace.yjs"), b"web01").unwrap();
            let other_before = versions("other");

            // A rename keeps all of it.
            call(&app, json!({ "find": "nothing-here", "replacement": "x", "apply": true, "restorePoint": false })).await.unwrap();
            assert!(versions("plan").iter().any(|name| name.contains(&with_word)));

            let done = call(&app, json!({ "find": "web01", "replacement": "db7", "redact": true, "apply": true })).await.unwrap();
            let past = &done["redaction"]["past"];
            assert_eq!(past["restorePointsDeleted"], 2, "the listed point and the unlisted one: {done}");
            assert!(!stray_version.exists(), "a version file with no entry is removed");
            assert!(!unlisted_point.exists(), "a restore point the list does not name is removed");
            assert!(!graph_dir.join("restore-points/.unpacking").exists(), "what an unfinished restore unpacked is removed");
            assert!(crate::time_travel_paths::restore_point_index_path(&graph_dir).is_file(), "the list itself stays");
            assert_eq!(past["versions"]["strayVersionFilesRemoved"], 1, "{done}");
            assert!(crate::time_travel_store::read_index(&graph_dir, GRAPH).unwrap().entries.is_empty());
            assert!(!versions("plan").iter().any(|name| name.contains(&with_word)), "the version with the word is gone: {:?}", versions("plan"));
            assert!(!versions("plan").is_empty(), "the document as it now is has its version");
            assert!(versions("quiet").iter().any(|name| name.contains(&without)), "a version without the word is kept");
            assert!(!versions("quiet").iter().any(|name| name.contains(&labelled)), "a version whose label holds the word is gone");
            // The read-only document: its words are left, its newest
            // automatic version is left, its version kept by hand is gone.
            assert!(texts(&app, "other").join(" ").contains("web01"));
            assert!(!versions("other").iter().any(|name| name.contains(&read_only_kept)), "{:?}", versions("other"));
            assert_eq!(versions("other").len(), other_before.len() - 1, "{:?} then {:?}", other_before, versions("other"));
            assert!(past["versions"]["leftBecauseTheDocumentStillHoldsTheWord"].to_string().contains("other"), "{done}");
            // Four: the three kept by hand that hold the word (in the text
            // of "plan" and "other", in a label on "quiet"), and the
            // automatic version of "plan" from before its hand-kept one. A
            // version kept by hand closes the automatic one before it, so
            // that one no longer rolls forward with the document.
            assert_eq!(past["versions"]["versionsDropped"], 4, "{done}");
            // The history of a document still opens.
            let history = crate::document_history_service::current_document_snapshot(&app, GRAPH, "plan", true, Some("after".into()));
            assert!(history.is_ok(), "{history:?}");
            // The proof: no restore point, and version history only for the
            // read-only document.
            let places = done["proof"]["places"].as_object().unwrap();
            assert!(!places.contains_key("a restore point"), "{}", done["proof"]);
            let in_history: Vec<String> = done["proof"]["findings"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|finding| finding["place"] == "document version history")
                .map(|finding| finding["path"].as_str().unwrap().to_string())
                .collect();
            assert!(in_history.iter().all(|path| path.contains("/documents/other/")), "{in_history:?}");
        });
    });
}

/// A version holds the word only in an attribute of its XML (a link's
/// address). It is dropped. And a version of a document this redaction
/// changed is never "left because the document still holds the word".
#[test]
fn a_redaction_drops_a_version_that_holds_the_word_only_in_an_attribute() {
    with_graph(|app| {
        crate::app_runtime::async_runtime::block_on(async {
            seed(&app).await;
            let graph_dir = crate::graph_paths::existing_graph_dir(&app, GRAPH).unwrap();
            let kept = crate::document_history_service::current_document_snapshot(&app, GRAPH, "quiet", true, Some("with a link".into()))
                .unwrap()
                .snapshot_id;
            // The version as the app wrote it, with a link added to its XML
            // only: the blocks do not hold the word.
            let path = graph_dir.join("documents/quiet/history/snapshots").join(format!("{kept}.json"));
            let mut payload: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            let xml = payload["tiptapXml"].as_str().unwrap().to_string();
            assert!(xml.contains("<paragraph"), "{xml}");
            payload["tiptapXml"] = json!(xml.replacen("<paragraph", "<paragraph data-href=\"https://web01.example/\"", 1));
            std::fs::write(&path, serde_json::to_vec(&payload).unwrap()).unwrap();

            let done = call(&app, json!({ "find": "web01", "replacement": "db7", "redact": true, "apply": true })).await.unwrap();
            assert!(!path.exists(), "{done}");
            assert_eq!(done["redaction"]["past"]["versions"]["leftBecauseTheDocumentStillHoldsTheWord"], json!([]), "{done}");
        });
    });
}

/// A redaction reaches tag names (tag rework; Eschaton's ruling, 12/07): the
/// word is replaced inside each name and the result made a valid tag again.
/// The tag page keeps its id (so chips still point to it) and takes the new
/// name; the name map and every chip follow; a new name that collides with a
/// live tag stays a separate page, and the name keeps naming the older one.
#[test]
fn a_redaction_reaches_tag_pages_chip_names_and_tag_attributes() {
    with_graph(|app| {
        crate::app_runtime::async_runtime::block_on(async {
            use crate::crdt_queue::{enqueue_crdt_operation, EnqueueCrdtOperationInput};
            let op = |kind: &str, document_id: Option<&str>, payload: Value| {
                enqueue_crdt_operation(
                    app.clone(),
                    EnqueueCrdtOperationInput {
                        kind: kind.into(),
                        graph_id: GRAPH.into(),
                        document_id: document_id.map(str::to_string),
                        payload,
                    },
                )
            };
            let acme = op("workspace.ensureTagPage", None, json!({ "name": "acme-gig" })).await.unwrap();
            let acme_id = acme["tagId"].as_str().unwrap().to_string();
            let older = op("workspace.ensureTagPage", None, json!({ "name": "client-gig" })).await.unwrap();
            let older_id = older["tagId"].as_str().unwrap().to_string();
            let xml = format!(
                "{}{}{}",
                format!(r#"<paragraph data-block-id="p1">Load in <tagChip name="acme-gig" tagId="{acme_id}"/> <tagChip name="todo" tagId="tag-todo"/></paragraph>"#),
                r#"<paragraph data-block-id="p2">Call them <tagChip name="acme"/></paragraph>"#,
                r#"<paragraph data-block-id="p3" data-tags="[&quot;acme-legacy&quot;]" data-tag-expirations="{&quot;acme-legacy&quot;:&quot;2026-12-31&quot;}">An old tag</paragraph>"#,
            );
            crate::document_mutation_service::mcp_local_write_document(
                app.clone(),
                &json!({ "graphId": GRAPH, "documentId": "gigs", "title": "Gigs", "content": xml, "format": "xml" }),
            )
            .await
            .unwrap();

            let done = crate::document_chronicle::with_actor(
                crate::document_chronicle::ChronicleActor::human_owner(),
                call(&app, json!({ "find": "ACME", "replacement": "client", "redact": true, "apply": true })),
            )
            .await
            .unwrap();
            let pages = &done["redaction"]["tagPages"];
            assert_eq!(pages["pagesRenamed"][0]["documentId"], acme_id.as_str(), "{done}");
            assert_eq!(pages["pagesRenamed"][0]["to"], "client-gig", "{done}");
            let skipped = done["skipped"].as_array().cloned().unwrap_or_default();
            assert!(skipped.iter().all(|s| !s.to_string().contains("can't be renamed")), "no lock noise: {done}");

            let graph_dir = crate::graph_paths::existing_graph_dir(&app, GRAPH).unwrap();
            let workspace = std::fs::read_to_string(graph_dir.join("ydocs/workspace/workspace.json")).unwrap();
            assert!(!workspace.contains("acme"), "{workspace}");
            // The renamed page keeps its id and kind. The two stay separate,
            // and the name names the older page: the one created first.
            let again = op("workspace.ensureTagPage", None, json!({ "name": "client-gig" })).await.unwrap();
            assert_eq!(again["tagId"], acme_id.as_str(), "acme-gig was made before client-gig");
            assert_ne!(older_id, acme_id);
            assert_eq!(again["created"], false);
            let record = |id: &str| -> Value {
                crate::storage::read_json(&graph_dir.join("documents").join(id).join("document.json")).unwrap()
            };
            assert_eq!(record(&acme_id)["title"], "client-gig", "the page's own record follows");
            // Its title is still locked against ordinary renames.
            let locked = op("workspace.updateDocument", Some(&acme_id), json!({ "documentId": acme_id, "title": "x" })).await;
            assert!(locked.unwrap_err().contains("can't be renamed"));

            let xml = record("gigs")["tiptapXml"].as_str().unwrap().to_string();
            assert!(!xml.to_lowercase().contains("acme"), "{xml}");
            assert!(xml.contains(&format!(r#"name="client-gig" tagId="{acme_id}""#)) || xml.contains(r#"name="client-gig""#), "{xml}");
            assert!(xml.contains(r#"name="client""#), "an unresolved chip by name: {xml}");
            assert!(xml.contains("client-legacy"), "a legacy data-tags name: {xml}");
            assert!(xml.contains(r#"name="todo""#), "an unmatched chip stays: {xml}");

            let places: Vec<String> = done["proof"]["places"].as_object().unwrap().keys().cloned().collect();
            for live in ["a document", "the workspace (names of folders, files and documents; wires)"] {
                assert!(!places.contains(&live.to_string()), "{live} still holds the word: {}", done["proof"]);
            }
            // An empty tag page's saved state is read, not "unread".
            let unread = done["proof"]["unread"].to_string();
            assert!(!unread.contains("/tag-"), "{unread}");
        });
    });
}

/// Review 3: a multi-word find reaches the joined tag name, a quote's inner
/// paragraph is reached, the hashed map is gone (no trace of the word in the
/// workspace), and a replacement that holds the find is applied once.
#[test]
fn a_redaction_reaches_joined_names_quotes_and_applies_once() {
    with_graph(|app| {
        crate::app_runtime::async_runtime::block_on(async {
            use crate::crdt_queue::{enqueue_crdt_operation, EnqueueCrdtOperationInput};
            let op = |kind: &str, payload: Value| {
                enqueue_crdt_operation(
                    app.clone(),
                    EnqueueCrdtOperationInput { kind: kind.into(), graph_id: GRAPH.into(), document_id: None, payload },
                )
            };
            let page = op("workspace.ensureTagPage", json!({ "name": "john-smith" })).await.unwrap();
            let page_id = page["tagId"].as_str().unwrap().to_string();
            let xml = format!(
                "{}{}",
                format!(r#"<paragraph data-block-id="p1">Met <tagChip name="john-smith" tagId="{page_id}"/></paragraph>"#),
                r#"<blockquote data-block-id="q1"><paragraph data-tags="[&quot;john_smith&quot;]">Said so <tagChip name="john_smith"/></paragraph></blockquote>"#,
            );
            crate::document_mutation_service::mcp_local_write_document(
                app.clone(),
                &json!({ "graphId": GRAPH, "documentId": "people", "title": "People", "content": xml, "format": "xml" }),
            )
            .await
            .unwrap();

            let done = crate::document_chronicle::with_actor(
                crate::document_chronicle::ChronicleActor::human_owner(),
                call(&app, json!({ "find": "John Smith", "replacement": "the contact", "redact": true, "apply": true })),
            )
            .await
            .unwrap();
            let graph_dir = crate::graph_paths::existing_graph_dir(&app, GRAPH).unwrap();
            let record: Value = crate::storage::read_json(&graph_dir.join("documents/people/document.json")).unwrap();
            let xml = record["tiptapXml"].as_str().unwrap().to_string();
            assert!(xml.contains(r#"name="the-contact""#), "{xml}");
            assert!(!xml.contains("john_smith"), "the quote's paragraph is reached: {xml}");
            let page: Value = crate::storage::read_json(&graph_dir.join("documents").join(&page_id).join("document.json")).unwrap();
            assert_eq!(page["title"], "the-contact");
            // The name now names the renamed page.
            let again = op("workspace.ensureTagPage", json!({ "name": "the-contact" })).await.unwrap();
            assert_eq!(again["tagId"], page_id.as_str());
            // The workspace's saved state holds no form of the name, plain or hashed.
            use sha2::Digest;
            let hashed = format!("{:x}", sha2::Sha256::digest(b"john-smith"));
            let state = std::fs::read(graph_dir.join("ydocs/workspace/update-v1.bin")).unwrap();
            let state = String::from_utf8_lossy(&state);
            assert!(!state.contains(&hashed), "no hashed key");
            let form_places: Vec<String> = done["proof"]["tagNameForms"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .iter()
                .flat_map(|form| form["places"].as_object().map(|p| p.keys().cloned().collect::<Vec<_>>()).unwrap_or_default())
                .collect();
            for place in &form_places {
                assert!(
                    place == "the RDF store's files" || place == "the operation journal",
                    "{place} holds a joined form: {}",
                    done["proof"]
                );
            }

            // A replacement that holds the find is applied once.
            crate::document_chronicle::with_actor(
                crate::document_chronicle::ChronicleActor::human_owner(),
                call(&app, json!({ "find": "contact", "replacement": "contact-kept", "redact": true, "apply": true })),
            )
            .await
            .unwrap();
            let record: Value = crate::storage::read_json(&graph_dir.join("documents/people/document.json")).unwrap();
            let xml = record["tiptapXml"].as_str().unwrap().to_string();
            assert!(xml.contains(r#"name="the-contact-kept""#), "{xml}");
            assert!(!xml.contains("kept-kept"), "{xml}");
        });
    });
}
