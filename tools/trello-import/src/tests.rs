use super::{normalize, Error, MAX_BYTES};
use serde_json::{json, Value};

fn fixture() -> Value {
    json!({"id":"b","name":"Synthetic","lists":[
        {"id":"later","name":"Archive","closed":true,"pos":20},
        {"id":"first","name":"Inbox","pos":1}],
        "cards":[{"id":"z","name":"同","idList":"later","pos":2},
        {"id":"a","name":"同","idList":"later","closed":true,"pos":2,
        "shortLink":"abcd","due":"2030-01-01","dueComplete":true,
        "desc":"---\n[other](https://trello.com/c/zzzz) {!4}",
        "attachments":[{"id":"att","url":"file:///never-open"}],
        "labels":[{"id":"tag","name":"Blue"}]},
        {"id":"nopos","idList":"later","name":"Last"}],
        "checklists":[{"id":"k","idCard":"a","name":"Tasks","checkItems":[
        {"id":"2","name":"later","state":"incomplete","pos":2},
        {"id":"1","name":"earlier","state":"complete","pos":1}]}],
        "actions":[{"type":"moveCard","data":false},{"type":"commentCard","id":"msg",
        "date":"2030-01-01","memberCreator":{"fullName":"Example"},
        "data":{"card":{"id":"a"},"text":"quoted: \"yes\""}}]})
}

#[test]
fn reconciles_and_preserves() {
    let bytes = serde_json::to_vec(&fixture()).unwrap();
    let board = normalize(&bytes).unwrap();
    assert_eq!(board.original, bytes);
    assert_eq!(board.ignored_actions, 1);
    assert_eq!(board.lists[0].id, "first");
    assert!(board.lists[0].cards.is_empty());
    let list = &board.lists[1];
    assert!(list.closed);
    assert_eq!(
        list.cards.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(),
        ["a", "z", "nopos"]
    );
    let c = &list.cards[0];
    assert!(c.closed && !list.cards[1].closed);
    assert_eq!(c.name, "同");
    assert_eq!(c.due_complete, Some(true));
    assert_eq!(c.desc, "---\n[other](https://trello.com/c/zzzz) {!4}");
    assert_eq!(c.labels[0].name, "Blue");
    assert_eq!(c.attachments[0].url, "file:///never-open");
    assert_eq!(c.checklists[0].check_items[0].state, "complete");
    assert_eq!(
        c.comments[0].author.as_ref().unwrap().full_name.as_deref(),
        Some("Example")
    );
    assert_eq!(c.comments[0].date.as_deref(), Some("2030-01-01"));
    assert_eq!(c.comments[0].text, "quoted: \"yes\"");
}

#[test]
fn rejects_broken_identity() {
    for (path, value, error) in [
        ("/cards/0/id", "a", Error::DuplicateId),
        ("/lists/0/id", "", Error::EmptyId),
        ("/cards/0/idList", "elsewhere", Error::MissingParent),
        ("/checklists/0/idCard", "missing", Error::MissingParent),
    ] {
        let mut data = fixture();
        *data.pointer_mut(path).unwrap() = json!(value);
        assert_eq!(
            normalize(&serde_json::to_vec(&data).unwrap()).unwrap_err(),
            error
        );
    }
}

#[test]
fn enforces_envelope_before_parsing() {
    assert_eq!(
        normalize(&vec![0; MAX_BYTES + 1]).unwrap_err(),
        Error::TooLarge
    );
    for bad in [
        b"{".as_slice(),
        br#"{"name":"not a board","id":"b"}"#,
        b"[]",
        br#"["b","not an object",[],[]]"#,
    ] {
        assert_eq!(normalize(bad).unwrap_err(), Error::InvalidSchema);
    }
    assert!(normalize(br#"{"name":"Empty board","id":"b","cards":[],"lists":[]}"#).is_ok());
}

#[test]
fn folder_vault_fidelity() {
    let tmp = tempfile::tempdir().unwrap();
    let dest = tmp.path().join("vault");
    let mut data = fixture();
    data["name"] = json!("My Board 同");
    data["lists"][0]["name"] = json!("B/a:d");
    data["lists"][1]["name"] = json!("B/a:d");
    data["cards"][1]["name"] = json!("Quoted \"title\"\n---\ntags: inject");
    data["cards"][1]["desc"] = json!("**bold** [site](https://example.org/a?q=1) ![image](https://example.org/img) [[untrusted]] {!4}");
    let raw = serde_json::to_vec_pretty(&data).unwrap();
    super::vault::write_vault(raw.as_slice(), &dest).unwrap();
    assert_eq!(std::fs::read(dest.join("original.json")).unwrap(), raw);
    let board = dest.join("board-My Board 同");
    assert_eq!(std::fs::read_dir(board.join("B_a_d")).unwrap().count(), 0);
    let dir = board.join("B_a_d-archived");
    let note = std::fs::read_to_string(dir.join("00001-card.md")).unwrap();
    assert!(note.starts_with(&format!(
        "---\ntitle: {}\nimporter: ",
        data["cards"][1]["name"]
    )));
    for wanted in [
        "**bold** [site](<https://example.org/a?q=1>)",
        "Card ID: a",
        "Card archived: true",
        "List archived: true",
        "Due complete: true",
        "Label: Blue",
        "- [x] earlier\n- [ ] later",
        "Example | 2030-01-01",
        "quoted: \"yes\"",
        "URL omitted",
    ] {
        assert!(note.contains(wanted), "{wanted}");
    }
    for bad in ["![image]", "[[untrusted]]", "{!4}", "file:///never-open"] {
        assert!(!note.contains(bad));
    }
    let report: Value =
        serde_json::from_slice(&std::fs::read(dest.join("report.json")).unwrap()).unwrap();
    assert_eq!(report["cards"], 3);
    assert_eq!(report["lists"][1]["notes"][0]["card_id"], "a");
    assert!(dir.join("00002-card.md").is_file());
}

#[test]
fn failures_never_publish_or_clobber() {
    let tmp = tempfile::tempdir().unwrap();
    let dest = tmp.path().join("vault");
    let mut data = fixture();
    let raw = serde_json::to_vec(&data).unwrap();
    std::fs::create_dir(&dest).unwrap();
    assert!(super::vault::write_vault(raw.as_slice(), &dest).is_err());
    assert_eq!(std::fs::read_dir(&dest).unwrap().count(), 0);
    data["cards"][0]["id"] = json!("x".repeat(4097));
    let invalid = serde_json::to_vec(&data).unwrap();
    assert!(super::vault::write_vault(invalid.as_slice(), &tmp.path().join("bad")).is_err());
    assert_eq!(std::fs::read_dir(tmp.path()).unwrap().count(), 1);
}

#[test]
fn racing_publish_has_one_winner() {
    let tmp = tempfile::tempdir().unwrap();
    let dest = tmp.path().join("vault");
    let raw = serde_json::to_vec(&fixture()).unwrap();
    std::thread::scope(|s| {
        let run = || super::vault::write_vault(raw.as_slice(), &dest).is_ok();
        let other = s.spawn(run);
        assert_ne!(run(), other.join().unwrap());
    });
    assert_eq!(std::fs::read(dest.join("original.json")).unwrap(), raw);
    assert_eq!(std::fs::read_dir(tmp.path()).unwrap().count(), 1);
}

#[test]
fn status_is_first_and_separated_even_without_description() {
    for desc in ["Card prose", ""] {
        let input = serde_json::to_vec(&json!({"id":"b","name":"B","lists":[{"id":"l","name":"L"}],"cards":[{"id":"c","idList":"l","name":"C","desc":desc,"due":"tomorrow"}]})).unwrap();
        let temp = tempfile::tempdir().unwrap();
        let dest = temp.path().join("vault");
        crate::vault::write_vault(&input[..], &dest).unwrap();
        let card = std::fs::read_to_string(dest.join("board-B/L/00001-card.md")).unwrap();
        let body = card.split_once("\n---\n\n").unwrap().1;
        let (status, rest) = body.split_once("\n---\n\n").unwrap();
        assert!(status.starts_with("## Trello status\n"));
        assert!(status.contains("Due: tomorrow"));
        assert_eq!(rest.trim(), desc);
    }
}

#[test]
fn native_manifest_orders_paths_and_report_names_the_converter() {
    let tmp = tempfile::tempdir().unwrap();
    let dest = tmp.path().join("vault");
    let mut b = fixture();
    b["cards"][1]["desc"] = json!("Remember #source-tag");
    super::vault::write_vault(&serde_json::to_vec(&b).unwrap()[..], &dest).unwrap();
    let read = |file: &str| -> Value {
        serde_json::from_slice(&std::fs::read(dest.join(file)).unwrap()).unwrap()
    };
    let report = read("report.json");
    let provenance = &report["how_this_was_made"];
    assert_eq!(
        provenance["importer"],
        concat!("trello-import ", env!("CARGO_PKG_VERSION"))
    );
    assert!(provenance["reader"]
        .as_str()
        .unwrap()
        .starts_with("serde_json 1."));
    assert!(
        chrono::DateTime::parse_from_rfc3339(provenance["made_on_utc"].as_str().unwrap()).is_ok()
    );
    let manifest = read("graph.json");
    let paths = manifest["order"].as_array().unwrap();
    assert_eq!(paths.len(), 6); // board + two lists + three cards
    for path in paths {
        assert!(dest.join(path.as_str().unwrap()).exists());
    }
    let note = std::fs::read_to_string(dest.join(paths[3].as_str().unwrap())).unwrap();
    assert!(note.contains("Remember &#35;source-tag"));
    assert!(!note.contains("\ntags:"));
}

#[test]
fn orphan_and_incomplete_comments_do_not_block_cards() {
    let mut board = fixture();
    let actions = board["actions"].as_array_mut().unwrap();
    actions.push(
        json!({"type":"commentCard","id":"orphan","data":{"card":{"id":"gone"},"text":"old"}}),
    );
    actions.push(json!({"type":"commentCard","id":"bad","data":{}}));
    let raw = serde_json::to_vec(&board).unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let dest = tmp.path().join("out");
    super::vault::write_vault(raw.as_slice(), &dest).unwrap();
    let report: Value =
        serde_json::from_slice(&std::fs::read(dest.join("report.json")).unwrap()).unwrap();
    assert_eq!(report["cards"], 3);
    assert_eq!(report["orphan_comments"], 1);
    assert_eq!(report["malformed_comments"], 1);
    assert!(
        std::fs::read_to_string(dest.join("Trello import report.md"))
            .unwrap()
            .contains("Comments whose card is absent: 1")
    );
    assert_eq!(std::fs::read(dest.join("original.json")).unwrap(), raw);
}

#[test]
fn large_display_fields_and_many_edges_leave_the_card_readable() {
    let tmp = tempfile::tempdir().unwrap();
    let dest = tmp.path().join("out");
    let title = "界".repeat(2000);
    let mut cards = vec![json!({"id":"index","idList":"l","name":title,
        "desc":(0..100).map(|i| format!("https://trello.com/c/k{i}")).collect::<Vec<_>>().join(" ")})];
    for i in 0..100 {
        cards.push(json!({"id":format!("d{i}"),"shortLink":format!("k{i}"),"idList":"l","name":"n".repeat(1000)}));
    }
    let raw = serde_json::to_vec(
        &json!({"id":"b","name":"Board","lists":[{"id":"l","name":"List"}],"cards":cards}),
    )
    .unwrap();
    super::vault::write_vault(raw.as_slice(), &dest).unwrap();
    let report: Value =
        serde_json::from_slice(&std::fs::read(dest.join("report.json")).unwrap()).unwrap();
    assert_eq!(report["cards"], 101);
    assert_eq!(report["titles_shortened"], 101);
    let info = report["lists"][0]["notes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["card_id"] == "index")
        .unwrap();
    let note = std::fs::read_to_string(
        dest.join("board-Board/List")
            .join(info["file"].as_str().unwrap()),
    )
    .unwrap();
    let (header, body) = note.split_once("\n---\n\n").unwrap();
    assert!(body.contains(&title));
    assert!(header.len() < 65536);
    let kept = header.matches("  - predicate:").count();
    assert!(kept > 0 && kept < 100);
    assert_eq!(
        kept + report["wires_omitted"].as_u64().unwrap() as usize,
        100
    );
}

#[test]
fn long_title_line_endings_cannot_escape_literal_block() {
    use pulldown_cmark::{Event, Parser, Tag, TagEnd};
    let title = format!("{}\r#newtag\r## Not a heading\r\nlast", "a".repeat(600));
    let raw = serde_json::to_vec(&json!({"id":"b","name":"B","lists":[{"id":"l","name":"L"}],
        "cards":[{"id":"c","idList":"l","name":title}]}))
    .unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let dest = tmp.path().join("vault");
    super::vault::write_vault(&raw[..], &dest).unwrap();
    let card = std::fs::read_to_string(dest.join("board-B/L/00001-card.md")).unwrap();
    let body = card.split_once("\n---\n\n").unwrap().1;
    let mut inside = false;
    let mut literal = String::new();
    for event in Parser::new(body) {
        match event {
            Event::Start(Tag::CodeBlock(_)) => inside = true,
            Event::End(TagEnd::CodeBlock) => inside = false,
            Event::Text(t) if inside => literal.push_str(&t),
            _ => {}
        }
    }
    assert_eq!(
        literal.trim_end(),
        title.replace("\r\n", "\n").replace('\r', "\n")
    );
}
