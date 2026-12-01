# Trello board JSON to Mycl (local pilot)

Export one board from Trello as JSON. From this directory:

```sh
cargo run --locked -- "/path/to/board.json" "/path/to/new-vault"
```

Use a new folder name under an existing directory. In Mycl's Settings, use
the whole-vault import, choose that folder, review the preview, and confirm
creation of a **new graph**. No Trello login or API token is needed. This
CLI needs a Rust toolchain; it is not yet a packaged menu entry.

Each card becomes a titled document. The optional order list in graph.json records Trello positions for the sidebar's manual sort. Mycl builds without ordered-import support ignore that list. Folder names preserve ordinary source names; filesystem-unsafe names are sanitized and collisions receive a suffix. The report maps these back to the original names. Empty lists remain folders. Exported comments are dated
text, not native comments. Attachments are references, not downloaded files.
The output contains the unredacted original JSON and a mapping report; treat
the folder and resulting graph as private. Each note records its converter version; report.json also records the JSON reader version, build-time Mycl version, and UTC conversion time (not the version or time of graph publication). The converter never modifies the
input or replaces an existing destination. Re-running creates a separate
vault, not a sync or update to an existing graph.

This version accepts individual board JSON only, not Premium workspace ZIP,
CSV or a personal account export. The source may lack older comments. Some
markup is escaped, and only explicit links to uniquely identified cards on the imported board become relatedTo wires. Labels are text, not native tags.

Long display titles are shortened to the app's 512-character limit; the note
retains the full title. If all resolved card links do not fit a note's wire
header, the bounded prefix is kept, and both the note mapping and import
report count the omissions. Code spans and fenced/indented blocks in a
description or comment are literal. An unfinished fence cannot absorb the
generated sections after it. If a fragment cannot be safely reconstructed,
its Markdown source is displayed as literal code.
