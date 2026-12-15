//! Tag pages (tag rework, "Tag rework — gardend plan (2026-12-07)"): the
//! workspace.ensureTagPage op and the title lock.
#![cfg(all(test, feature = "headless"))]

use crate::{
    app_runtime::{async_runtime::block_on, AppHandle},
    crdt_queue::{enqueue_crdt_operation, EnqueueCrdtOperationInput},
};
use serde_json::{json, Value};
use std::{
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
};

const GRAPH: &str = "tag-pages-tests";

struct Profile {
    path: PathBuf,
    previous: Option<OsString>,
}

impl Drop for Profile {
    fn drop(&mut self) {
        if std::thread::panicking() {
            return;
        }
        match &self.previous {
            Some(value) => std::env::set_var("GARDEN_PROFILE_DIR", value),
            None => std::env::remove_var("GARDEN_PROFILE_DIR"),
        }
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn isolated(test: impl FnOnce(&AppHandle, &Path)) {
    let _serial = crate::tauri_runtime::profile_env_serial()
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let profile = Profile {
        path: std::env::temp_dir().join(format!("garden-tag-pages-{}", uuid::Uuid::new_v4())),
        previous: std::env::var_os("GARDEN_PROFILE_DIR"),
    };
    fs::create_dir(&profile.path).unwrap();
    std::env::set_var("GARDEN_PROFILE_DIR", &profile.path);
    let app = crate::tauri_runtime::build_mock_app_for_tests(true);
    crate::graph_service::create_graph_service(
        &app,
        crate::graph_service::CreateGraphInput {
            graph_id: Some(GRAPH.into()),
            title: "Tag page tests".into(),
            description: None,
            operation_id: None,
        },
    )
    .unwrap();
    let (dir, _) = crate::graph_service::read_graph_record(&app, GRAPH).unwrap();
    test(&app, &dir);
}

fn queue(app: &AppHandle, kind: &str, document_id: Option<&str>, payload: Value) -> Result<Value, String> {
    block_on(async {
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            enqueue_crdt_operation(
                app.clone(),
                EnqueueCrdtOperationInput {
                    kind: kind.into(),
                    graph_id: GRAPH.into(),
                    document_id: document_id.map(str::to_owned),
                    payload,
                },
            ),
        )
        .await
        .expect("a refusal must be terminal, not retried")
    })
}

fn ensure(app: &AppHandle, name: &str) -> Value {
    queue(app, "workspace.ensureTagPage", None, json!({ "name": name })).unwrap()
}

fn workspace_entry(dir: &Path, id: &str) -> Value {
    let snapshot: Value =
        crate::storage::read_json(&crate::paths::workspace_snapshot_path(dir)).unwrap();
    crate::workspace_entity_projection::workspace_document_entity(Some(&snapshot), id).unwrap()
}

fn title_of(dir: &Path, id: &str) -> String {
    workspace_entry(dir, id)["title"].as_str().unwrap_or_default().to_string()
}

fn refused(result: Result<Value, String>) {
    let error = result.expect_err("a tag page's title must not change");
    assert!(error.contains("tags can't be renamed"), "unexpected error: {error}");
}

#[test]
fn ensure_tag_page_is_idempotent_and_todo_has_its_fixed_id() {
    isolated(|app, dir| {
        let todo = ensure(app, "#Todo");
        assert_eq!(todo["tagId"], "tag-todo");
        assert_eq!(todo["name"], "todo");
        assert_eq!(todo["created"], true);
        assert_eq!(ensure(app, "todo")["created"], false);

        let first = ensure(app, "555");
        let id = first["tagId"].as_str().unwrap().to_string();
        assert!(id.starts_with("tag-") && id != "tag-todo", "{id}");
        assert_eq!(first["created"], true);
        let again = ensure(app, " #555 ");
        assert_eq!(again["tagId"], id.as_str());
        assert_eq!(again["created"], false);

        let entry = workspace_entry(dir, &id);
        assert_eq!(entry["title"], "555");
        assert_eq!(entry["parentId"], Value::Null, "new tag pages go to the root");
        // The row's kind reaches the snapshot.
        let kind = entry.get("kind").or_else(|| entry.pointer("/extra/kind"));
        assert_eq!(kind, Some(&json!("tag")), "{entry}");
        // The body was provisioned.
        assert!(dir.join("documents").join(&id).join("document.json").is_file());

        // The person's own #done is an ordinary tag, never the done-todo page.
        let done = ensure(app, "done");
        assert_ne!(done["tagId"], "tag-todo-done");

        for bad in ["", "#", "two words"] {
            assert!(queue(app, "workspace.ensureTagPage", None, json!({ "name": bad })).is_err(), "{bad:?}");
        }
    });
}

fn document_xml(dir: &Path, id: &str) -> String {
    let record: Value =
        crate::storage::read_json(&dir.join("documents").join(id).join("document.json")).unwrap();
    record["tiptapXml"].as_str().unwrap_or_default().to_string()
}

/// The XML of one top-level block, by its id.
fn block_xml(xml: &str, block_id: &str) -> String {
    let marker = format!(r#"data-block-id="{block_id}""#);
    let at = xml.find(&marker).unwrap_or_else(|| panic!("{block_id} missing in {xml}"));
    let start = xml[..at].rfind('<').unwrap();
    let tag: String = xml[start + 1..].chars().take_while(|c| c.is_alphanumeric()).collect();
    let close = format!("</{tag}>");
    let end = xml[start..].find(&close).map(|i| start + i + close.len()).unwrap();
    xml[start..end].to_string()
}

fn set_checked(app: &AppHandle, block_id: &str, checked: bool) {
    queue(
        app,
        "block.update",
        Some("chores"),
        json!({ "blockId": block_id, "attrs": { "checked": checked } }),
    )
    .unwrap();
}

#[test]
fn checking_a_todo_moves_its_chip_to_done_and_back() {
    isolated(|app, dir| {
        let xml = concat!(
            r#"<paragraph data-block-id="p1">Buy milk <tagChip name="todo" tagId="tag-todo" date="2099-12-20"/> <tagChip name="555" tagId="tag-ab12"/></paragraph>"#,
            r#"<listItem data-block-id="t1" listType="task" indent="0" checked="false"><paragraph>Call mom <tagChip name="todo"/></paragraph></listItem>"#,
            r#"<paragraph data-block-id="p2">Just words</paragraph>"#,
        );
        queue(app, "document.write", Some("chores"), json!({ "documentId": "chores", "title": "Chores", "content": xml, "format": "xml" })).unwrap();
        let today = crate::crdt_engine::tag_chips::local_today();

        // A paragraph with a todo chip: the chip is its checkbox.
        set_checked(app, "p1", true);
        let p1 = block_xml(&document_xml(dir, "chores"), "p1");
        assert!(p1.contains(r#"tagId="tag-todo-done""#), "{p1}");
        assert!(p1.contains(&format!(r#"doneAt="{today}""#)), "{p1}");
        assert!(p1.contains(r#"date="2099-12-20""#), "the chip keeps its date: {p1}");
        assert!(p1.contains(r#"data-tags="[&quot;tag-todo-done&quot;,&quot;tag-ab12&quot;]""#), "{p1}");
        assert!(p1.contains(&format!(r#"data-todo-done="{today}""#)), "{p1}");
        assert!(!p1.contains("data-todo-due"), "{p1}");
        let p1_open_tag = &p1[..p1.find('>').unwrap()];
        assert!(!p1_open_tag.contains("checked"), "no stray checked on a paragraph: {p1}");
        // The done page was made, titled Done, and is a tag page.
        assert_eq!(title_of(dir, "tag-todo-done"), "Done");
        assert!(dir.join("documents/tag-todo-done/document.json").is_file());

        set_checked(app, "p1", false);
        let p1 = block_xml(&document_xml(dir, "chores"), "p1");
        assert!(p1.contains(r#"tagId="tag-todo""#) && !p1.contains("tag-todo-done"), "{p1}");
        assert!(!p1.contains("doneAt"), "{p1}");
        assert!(p1.contains(r#"data-todo-due="2099-12-20""#), "the due date returns: {p1}");

        // Reopened after its due day: back undated, a fresh open todo
        // (Eschaton, 12/07).
        queue(app, "block.insert", Some("chores"), json!({ "content": r#"<paragraph data-block-id="p9">Late <tagChip name="todo" tagId="tag-todo-done" date="2000-01-01" doneAt="2000-01-02"/></paragraph>"#, "format": "xml" })).unwrap();
        set_checked(app, "p9", false);
        let p9 = block_xml(&document_xml(dir, "chores"), "p9");
        assert!(p9.contains(r#"tagId="tag-todo""#) && !p9.contains("date="), "{p9}");
        assert!(!p9.contains("data-todo-due"), "{p9}");

        // A task item that holds a todo chip: both its box and the chip.
        set_checked(app, "t1", true);
        let t1 = block_xml(&document_xml(dir, "chores"), "t1");
        assert!(t1.contains(r#"checked="true""#), "{t1}");
        assert!(t1.contains(r#"tagId="tag-todo-done""#), "a chip with no id yet is a todo by name: {t1}");

        // A block with no todo chip is untouched by the chip logic.
        set_checked(app, "p2", true);
        let p2 = block_xml(&document_xml(dir, "chores"), "p2");
        assert!(!p2.contains("data-tags"), "{p2}");

        // The done page's title is locked too.
        refused(queue(app, "workspace.updateDocument", Some("tag-todo-done"), json!({ "documentId": "tag-todo-done", "title": "Finished" })));
        // And the editor can ask for it by name.
        let done = ensure_done(app);
        assert_eq!(done["tagId"], "tag-todo-done");
        assert_eq!(done["created"], false);
    });
}

/// Review 1 of the branch: a deleted fixed-id page must never wedge the queue,
/// the chips beat a caller's data-tags, and lowercase attr names parse.
#[test]
fn deleted_tag_pages_and_caller_attrs_do_not_wedge_or_override() {
    isolated(|app, dir| {
        let xml = concat!(
            r#"<paragraph data-block-id="p1">One <tagChip name="todo" tagId="tag-todo"/></paragraph>"#,
            r#"<paragraph data-block-id="p2">Two <tagchip name="todo" tagid="tag-todo-done" doneat="2026-12-01"/></paragraph>"#,
        );
        queue(app, "document.write", Some("chores"), json!({ "documentId": "chores", "title": "Chores", "content": xml, "format": "xml" })).unwrap();
        let p2 = block_xml(&document_xml(dir, "chores"), "p2");
        assert!(p2.contains(r#"tagId="tag-todo-done""#) && p2.contains(r#"doneAt="2026-12-01""#), "{p2}");

        // The todo and Done pages can't be deleted (Eschaton, 12/07).
        assert_eq!(ensure_done(app)["created"], true);
        ensure(app, "todo");
        for fixed in ["tag-todo", "tag-todo-done"] {
            let error = queue(app, "workspace.deleteDocument", Some(fixed), json!({ "documentId": fixed })).unwrap_err();
            assert!(error.contains("can't be deleted"), "{error}");
        }
        // A folder delete leaves them, moved to the root.
        queue(app, "workspace.createFolder", None, json!({ "folderId": "box", "name": "Box" })).unwrap();
        queue(app, "workspace.updateDocument", Some("tag-todo"), json!({ "documentId": "tag-todo", "parentId": "box" })).unwrap();
        queue(app, "workspace.deleteFolder", Some("box"), json!({ "folderId": "box", "cascade": true })).unwrap();
        assert_eq!(title_of(dir, "tag-todo"), "todo");
        assert_eq!(workspace_entry(dir, "tag-todo")["parentId"], Value::Null);
        assert!(dir.join("documents/tag-todo/document.json").is_file());

        // Checking a todo completes, and the Done page is there.
        set_checked(app, "p1", true);
        let p1 = block_xml(&document_xml(dir, "chores"), "p1");
        assert!(p1.contains(r#"tagId="tag-todo-done""#), "{p1}");

        // A random-id tag whose page was deleted gets a new page.
        let first = ensure(app, "gig")["tagId"].as_str().unwrap().to_string();
        queue(app, "workspace.deleteDocument", Some(&first), json!({ "documentId": first })).unwrap();
        let second = ensure(app, "gig");
        assert_eq!(second["created"], true);
        assert_ne!(second["tagId"], first.as_str());

        // A caller's data-tags in the same edit does not beat the chips.
        queue(
            app,
            "block.update",
            Some("chores"),
            json!({ "blockId": "p1", "attrs": { "checked": false, "data-tags": "[\"forged\"]" } }),
        )
        .unwrap();
        let p1 = block_xml(&document_xml(dir, "chores"), "p1");
        assert!(p1.contains(r#"data-tags="[&quot;tag-todo&quot;]""#), "{p1}");
    });
}

fn tag_index_revision(app: &AppHandle) -> f64 {
    use yrs::{Map, ReadTxn, Transact};
    let room = block_on(
        app.state::<crate::crdt_engine::rooms::RoomRegistry>()
            .peek(&format!("workspace:{GRAPH}")),
    )
    .unwrap();
    block_on(room.with_doc(|doc| {
        let txn = doc.transact();
        txn.get_map("tagIndex")
            .and_then(|index| index.get(&txn, "revision"))
            .and_then(|value| match value {
                yrs::Out::Any(yrs::Any::Number(n)) => Some(n),
                _ => None,
            })
            .unwrap_or(0.0)
    }))
}

fn wait_for_revision_above(app: &AppHandle, floor: f64) -> f64 {
    for _ in 0..50 {
        let revision = tag_index_revision(app);
        if revision > floor {
            return revision;
        }
        std::thread::sleep(std::time::Duration::from_millis(40));
    }
    panic!("tagIndex.revision did not rise above {floor}");
}

fn flush(app: &AppHandle, id: &str) {
    block_on(crate::crdt_projection_flush::flush_document_projection(app.clone(), GRAPH, id)).unwrap();
}

#[test]
fn the_tag_index_reads_todos_and_tag_pages_and_bumps_its_revision() {
    isolated(|app, _dir| {
        let gig = ensure(app, "gig")["tagId"].as_str().unwrap().to_string();
        let xml = format!(
            "{}{}{}{}{}",
            r#"<paragraph data-block-id="a">Later <tagChip name="todo" tagId="tag-todo"/></paragraph>"#,
            r#"<paragraph data-block-id="b">Soon <tagChip name="todo" tagId="tag-todo" date="2099-01-02"/></paragraph>"#,
            r#"<paragraph data-block-id="c">Sooner <tagChip name="todo" tagId="tag-todo" date="2099-01-01"/></paragraph>"#,
            r#"<paragraph data-block-id="d">Missed <tagChip name="todo" tagId="tag-todo" date="2000-01-01"/></paragraph>"#,
            format!(r#"<paragraph data-block-id="e">Bring cables <tagChip name="gig" tagId="{gig}"/> <tagChip name="todo"/></paragraph>"#),
        );
        let before = tag_index_revision(app);
        queue(app, "document.write", Some("plans"), json!({ "documentId": "plans", "title": "Plans", "content": xml, "format": "xml" })).unwrap();
        // No seeding: an agent's write derives data-tags from its chips.
        flush(app, "plans");
        let revision = wait_for_revision_above(app, before);

        let home = crate::tag_index_service::open_todos(app, GRAPH, Some(5), Some("2026-12-07")).unwrap();
        let ids: Vec<&str> = home["blocks"].as_array().unwrap().iter().map(|b| b["blockId"].as_str().unwrap()).collect();
        assert_eq!(home["total"], 4, "{home}");
        assert_eq!(&ids[..2], &["c", "b"], "dated soonest first: {home}");
        assert!(ids[2..].contains(&"a") && ids[2..].contains(&"e"), "{home}");
        assert!(!ids.contains(&"d"), "a past-due todo drops off Home: {home}");
        assert_eq!(home["blocks"][0]["documentTitle"], "Plans");
        assert!(home["blocks"][0]["text"].as_str().unwrap().starts_with("Sooner"), "{home}");

        let page = crate::tag_index_service::tag_page_blocks(app, GRAPH, "tag-todo", 0, None, Some("2026-12-07")).unwrap();
        assert_eq!(page["openCount"], 4, "{page}");
        assert_eq!(page["expiredCount"], 1, "{page}");
        assert_eq!(page["blocks"][4]["blockId"], "d");
        assert_eq!(page["blocks"][4]["state"], "expired");

        let gig_page = crate::tag_index_service::tag_page_blocks(app, GRAPH, &gig, 0, None, None).unwrap();
        let gig_ids: Vec<&str> = gig_page["blocks"].as_array().unwrap().iter().map(|b| b["blockId"].as_str().unwrap()).collect();
        assert_eq!(gig_ids, vec!["e"], "{gig_page}");

        // Checking one moves it to the done page and bumps the revision.
        queue(app, "block.update", Some("plans"), json!({ "blockId": "c", "attrs": { "checked": true } })).unwrap();
        flush(app, "plans");
        wait_for_revision_above(app, revision);
        let done = crate::tag_index_service::tag_page_blocks(app, GRAPH, "tag-todo-done", 0, None, None).unwrap();
        assert_eq!(done["total"], 1, "{done}");
        assert_eq!(done["blocks"][0]["blockId"], "c");
        let home = crate::tag_index_service::open_todos(app, GRAPH, Some(5), Some("2026-12-07")).unwrap();
        assert_eq!(home["total"], 3, "{home}");

        // block.insert derives too, and a chip date that is not a day is no date.
        let revision = tag_index_revision(app);
        queue(
            app,
            "block.insert",
            Some("plans"),
            json!({ "content": r#"<paragraph data-block-id="f">Someday <tagChip name="todo" tagId="tag-todo" date="tomorrow"/></paragraph>"#, "format": "xml" }),
        )
        .unwrap();
        flush(app, "plans");
        let revision = wait_for_revision_above(app, revision);
        let home = crate::tag_index_service::open_todos(app, GRAPH, Some(10), Some("2026-12-07")).unwrap();
        let f = home["blocks"].as_array().unwrap().iter().find(|b| b["blockId"] == "f").expect("f is open");
        assert_eq!(f["due"], Value::Null, "{home}");
        // A bad `today` falls back to the local day instead of expiring everything.
        let odd = crate::tag_index_service::open_todos(app, GRAPH, Some(10), Some("abcd-ef-ghi")).unwrap();
        assert_eq!(odd["total"], home["total"]);

        // An ordinary document is not a tag page.
        let error = crate::tag_index_service::tag_page_blocks(app, GRAPH, "plans", 0, None, None).unwrap_err();
        assert!(error.contains("not found"), "{error}");

        // Deleting the document takes its todos off Home.
        queue(app, "workspace.deleteDocument", Some("plans"), json!({ "documentId": "plans" })).unwrap();
        wait_for_revision_above(app, revision);
        let home = crate::tag_index_service::open_todos(app, GRAPH, Some(5), Some("2026-12-07")).unwrap();
        assert_eq!(home["total"], 0, "{home}");

        // Every delete door keeps the fixed pages, the direct one included.
        ensure(app, "todo");
        let error = crate::document_delete_service::delete_document_for_operation(
            app.clone(), GRAPH.into(), "Tag-Todo".into(), None,
        )
        .unwrap_err();
        assert!(error.contains("can't be deleted"), "{error}");
        assert!(_dir.join("documents/tag-todo/document.json").is_file());
    });
}

fn ensure_done(app: &AppHandle) -> Value {
    queue(app, "workspace.ensureTagPage", None, json!({ "todoDone": true })).unwrap()
}

#[test]
fn a_tag_page_title_is_locked_on_every_path() {
    isolated(|app, dir| {
        let id = ensure(app, "setlist")["tagId"].as_str().unwrap().to_string();

        refused(queue(app, "workspace.updateDocument", Some(&id), json!({ "documentId": id, "title": "Set list" })));
        refused(queue(app, "workspace.createDocument", None, json!({ "documentId": id, "title": "Set list" })));
        refused(queue(
            app,
            "document.write",
            Some(&id),
            json!({ "documentId": id, "title": "Set list", "content": "Songs" }),
        ));
        assert_eq!(title_of(dir, &id), "setlist");

        // Echoes pass: moving it, writing its body with no title or the same one.
        queue(app, "workspace.updateDocument", Some(&id), json!({ "documentId": id, "title": "setlist" })).unwrap();
        queue(app, "document.write", Some(&id), json!({ "documentId": id, "content": "# Our songs\n\nIn order." })).unwrap();
        assert_eq!(title_of(dir, &id), "setlist", "a heading must not retitle a tag page");
        queue(
            app,
            "document.write",
            Some(&id),
            json!({ "documentId": id, "title": "setlist", "content": "Still in order." }),
        )
        .unwrap();
        assert_eq!(title_of(dir, &id), "setlist");

        // An ordinary document still renames.
        queue(app, "workspace.createDocument", None, json!({ "documentId": "plain", "title": "Plain" })).unwrap();
        queue(app, "workspace.updateDocument", Some("plain"), json!({ "documentId": "plain", "title": "Renamed" })).unwrap();
        assert_eq!(title_of(dir, "plain"), "Renamed");
    });
}
