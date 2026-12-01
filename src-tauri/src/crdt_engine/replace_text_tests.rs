//! `block.replaceText` through the real CRDT engine: every match of a
//! document replaced in one revision, matches that cross formatting, the
//! chosen-matches guard, and regular-expression groups.

use crate::{
    app_runtime::AppHandle,
    crdt_queue::{enqueue_crdt_operation, EnqueueCrdtOperationInput},
    document_types::DocumentRecord,
    graph_service::{create_graph_service, CreateGraphInput},
};
use serde_json::{json, Value};
use std::{panic::UnwindSafe, path::PathBuf};
use uuid::Uuid;

fn with_profile(prefix: &str, test: impl FnOnce() + UnwindSafe) {
    let _serial = crate::tauri_runtime::profile_env_serial()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let profile: PathBuf = std::env::temp_dir().join(format!("{prefix}-{}", Uuid::new_v4()));
    std::env::set_var("GARDEN_PROFILE_DIR", &profile);
    let result = std::panic::catch_unwind(test);
    std::env::remove_var("GARDEN_PROFILE_DIR");
    let _ = std::fs::remove_dir_all(&profile);
    if let Err(payload) = result {
        std::panic::resume_unwind(payload);
    }
}

fn run(app: &AppHandle, kind: &str, document_id: &str, payload: Value) -> Result<Value, String> {
    crate::app_runtime::async_runtime::block_on(enqueue_crdt_operation(
        app.clone(),
        EnqueueCrdtOperationInput {
            kind: kind.to_string(),
            graph_id: "g".to_string(),
            document_id: Some(document_id.to_string()),
            payload,
        },
    ))
}

fn seed(app: &AppHandle, document_id: &str, markdown: &str) {
    if crate::graph_paths::existing_graph_dir(app, "g").is_err() {
        create_graph_service(
            app,
            CreateGraphInput {
                graph_id: Some("g".to_string()),
                title: "Replace".to_string(),
                description: None,
                operation_id: None,
            },
        )
        .expect("create graph");
    }
    run(
        app,
        "document.write",
        document_id,
        json!({ "documentId": document_id, "content": markdown, "format": "markdown", "title": "Notes" }),
    )
    .expect("write document");
}

fn record(app: &AppHandle, document_id: &str) -> DocumentRecord {
    let graph_dir = crate::graph_paths::existing_graph_dir(app, "g").expect("graph dir");
    crate::document_record_store::read_graph_documents_cold(&graph_dir)
        .expect("read records")
        .into_iter()
        .find(|record| record.document_id == document_id)
        .expect("document record")
}

fn block_texts(app: &AppHandle, document_id: &str) -> Vec<String> {
    record(app, document_id)
        .blocks
        .iter()
        .map(|block| block.content.clone())
        .collect()
}

const NOTES: &str = "# Engagement on web01\n\nThe host **web**01 answers. Ask *web01* again, then WEB01.\n\n- web01 is listed\n- web02 is not\n\n```\nssh root@web01\n```\n\n| host | role |\n| --- | --- |\n| web01 | front |\n";

#[test]
fn every_match_in_a_document_is_replaced_in_one_revision() {
    with_profile("garden-replace-all", || {
        let app = crate::tauri_runtime::build_mock_app_for_tests(true);
        seed(&app, "doc", NOTES);
        let before = record(&app, "doc").revision;

        let result = run(
            &app,
            "block.replaceText",
            "doc",
            json!({ "documentId": "doc", "find": "web01", "replacement": "db7" }),
        )
        .expect("replace");
        let after = record(&app, "doc");
        let texts = block_texts(&app, "doc").join("\n");
        assert_eq!(after.revision, before + 1, "one revision for the whole replace");
        assert!(!texts.to_lowercase().contains("web01"), "left behind: {texts}");
        assert!(texts.contains("web02"), "another host was touched: {texts}");
        // Heading, three in the paragraph (one crossing bold, one italic, one
        // upper case), list item, code block, table cell.
        assert_eq!(result["replaced"], json!(7), "{result}");
        assert!(texts.contains("ssh root@db7"), "{texts}");
    });
}

#[test]
fn a_match_that_crosses_bold_keeps_the_formatting_of_its_first_character() {
    with_profile("garden-replace-bold", || {
        let app = crate::tauri_runtime::build_mock_app_for_tests(true);
        seed(&app, "doc", "The host **web**01 answers.\n");
        run(
            &app,
            "block.replaceText",
            "doc",
            json!({ "documentId": "doc", "find": "web01", "replacement": "db7", "caseSensitive": true }),
        )
        .expect("replace");
        let xml = record(&app, "doc").tiptap_xml;
        assert!(xml.contains("<bold>db7</bold>"), "{xml}");
        assert_eq!(block_texts(&app, "doc"), vec!["The host db7 answers."]);
    });
}

#[test]
fn only_the_chosen_matches_are_replaced_and_a_stale_choice_changes_nothing() {
    with_profile("garden-replace-chosen", || {
        let app = crate::tauri_runtime::build_mock_app_for_tests(true);
        seed(&app, "doc", "alice met alice\n\nalice left\n");
        let blocks = record(&app, "doc").blocks;
        let (first, second) = (blocks[0].id.clone(), blocks[1].id.clone());

        // The second "alice" of the first block, and the one in the second.
        run(
            &app,
            "block.replaceText",
            "doc",
            json!({
                "documentId": "doc", "find": "alice", "replacement": "[name]",
                "matches": [
                    { "blockId": first, "offset": 10, "text": "alice" },
                    { "blockId": second, "offset": 0, "text": "alice" },
                ],
            }),
        )
        .expect("replace chosen");
        assert_eq!(block_texts(&app, "doc"), vec!["alice met [name]", "[name] left"]);

        // The same choice again no longer matches the document.
        let revision = record(&app, "doc").revision;
        let stale = run(
            &app,
            "block.replaceText",
            "doc",
            json!({
                "documentId": "doc", "find": "alice", "replacement": "[name]",
                "matches": [
                    { "blockId": first, "offset": 0, "text": "alice" },
                    { "blockId": first, "offset": 10, "text": "alice" },
                ],
            }),
        )
        .expect_err("stale choice refused");
        assert!(stale.contains("nothing was changed"), "{stale}");
        assert_eq!(block_texts(&app, "doc"), vec!["alice met [name]", "[name] left"]);
        assert_eq!(record(&app, "doc").revision, revision);
    });
}

#[test]
fn a_regular_expression_replacement_uses_its_groups_and_a_revision_guard_holds() {
    with_profile("garden-replace-regex", || {
        let app = crate::tauri_runtime::build_mock_app_for_tests(true);
        seed(&app, "doc", "from 10.0.0.7 to 10.0.0.9\n");
        let revision = record(&app, "doc").revision;

        let stale = run(
            &app,
            "block.replaceText",
            "doc",
            json!({
                "documentId": "doc", "find": r"(\d+\.\d+)\.\d+\.\d+", "regex": true,
                "replacement": "$1.x.x", "expectedRevision": revision + 5,
            }),
        )
        .expect_err("wrong revision refused");
        assert!(stale.contains("revision conflict"), "{stale}");

        run(
            &app,
            "block.replaceText",
            "doc",
            json!({
                "documentId": "doc", "find": r"(\d+\.\d+)\.\d+\.\d+", "regex": true,
                "replacement": "$1.x.x", "expectedRevision": revision,
            }),
        )
        .expect("replace");
        assert_eq!(block_texts(&app, "doc"), vec!["from 10.0.x.x to 10.0.x.x"]);

        let none = run(
            &app,
            "block.replaceText",
            "doc",
            json!({ "documentId": "doc", "find": "absent", "replacement": "x" }),
        )
        .expect_err("no match is an error");
        assert!(none.contains("holds no match"), "{none}");
    });
}
