//! The names agents see (Eschaton approved the list 2026-12-04, "I approve the
//! name list"; graph doc main-toolkit-rework-proposal-2026-12-03). The code
//! keeps its own names for the same tools (profiles, scopes, the registry,
//! the kits' adapters): the list shows the new name, and a call by either
//! name reaches the tool. A merge (block_read, job_read) is a rename of the
//! tool that grew to do the others' work, plus the others in MERGED: still
//! callable by their own names, no longer listed beside it. search is a new
//! tool, since its answer has a new shape; the two it replaced are in MERGED.
//!
//! The Geist tools keep their bare names (attune, music, sing, remember,
//! recall, value), and so do rename, delete and sparql_query.

/// (listed no longer, the tool that does its work now). block_read: design
/// note block-read-design-note-2026-12-04, Eschaton's word 2026-12-04.
/// search: design note search-merge-design-note-2026-12-04, her word the same
/// evening.
pub(crate) const MERGED: &[(&str, &str)] = &[
    ("get_block", "read_blocks"),
    ("query_blocks", "read_blocks"),
    ("search_documents", "search"),
    ("search_blocks", "search"),
    // job_read: design note job-read-design-note-2026-12-04.
    ("get_job_result", "get_job_status"),
    // revaluate with no changes reads the scoring (Eschaton, 2026-12-05).
    ("get_values", "revaluate"),
];

/// Whether a tool stays off a list that holds `names`: it was merged into a
/// tool the same list shows. A caller without the merged tool keeps it.
pub(crate) fn merged_away(internal: &str, names: &[&str]) -> bool {
    MERGED.iter().any(|(old, into)| *old == internal && names.contains(into))
}

/// (shown, internal)
pub(crate) const RENAMES: &[(&str, &str)] = &[
    ("block_read", "read_blocks"),
    ("job_read", "get_job_status"),
    ("important_blocks", "get_important_blocks"),
    ("diary_write", "diary"),
    ("diary_read", "read_diary"),
    ("user_location_read", "get_user_location"),
    ("doc_digest", "document_digest"),
    ("doc_list", "get_workspace"),
    ("doc_read", "read_document"),
    ("doc_history", "get_document_history"),
    ("doc_read_at", "read_document_at_snapshot"),
    ("doc_write", "write_document"),
    ("block_insert", "insert_blocks"),
    ("block_edit_text", "edit_block_text"),
    ("block_set_attributes", "update_blocks"),
    ("text_replace", "find_replace"),
    ("block_comment", "edit_comment"),
    ("wire_link", "create_wires"),
    ("wire_list", "get_wires"),
    ("wire_traverse", "traverse_wires"),
    ("folder_create", "create_folder"),
    ("doc_move", "move_documents"),
    ("folder_move", "move_folder"),
    ("file_read", "read_artifact"),
    ("file_reference", "reference_artifact"),
    ("file_upload", "upload_artifact"),
    ("file_ingest", "ingest_artifact"),
    ("graph_list", "list_graphs"),
    ("graph_switch", "set_home_graph"),
    ("graph_create", "create_graph"),
    ("graph_duplicate", "duplicate_graph"),
];

/// The name a tool is listed under.
pub(crate) fn shown(internal: &str) -> &str {
    RENAMES.iter().find(|(_, old)| *old == internal).map_or(internal, |(new, _)| new)
}

/// The tool a called name means: a shown name maps to the code's own; any
/// other name (an old one, or one never renamed) is itself.
pub(crate) fn internal(called: &str) -> &str {
    RENAMES.iter().find(|(new, _)| *new == called).map_or(called, |(_, old)| old)
}

/// A refusal's words with each tool written as it is listed. Only names
/// joined by an underscore are changed, as whole words: "diary" is also an
/// ordinary word, and a refusal saying "the diary belongs to an agent" means
/// the Diary, not the tool.
pub(crate) fn in_prose(text: &str) -> String {
    let is_word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while !rest.is_empty() {
        let start = rest.find(is_word).unwrap_or(rest.len());
        out.push_str(&rest[..start]);
        rest = &rest[start..];
        let end = rest.find(|c: char| !is_word(c)).unwrap_or(rest.len());
        let word = &rest[..end];
        out.push_str(if word.contains('_') { shown(word) } else { word });
        rest = &rest[end..];
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refusal_names_the_tools_as_listed() {
        assert_eq!(
            in_prose("folder not found: f. get_workspace lists the folders; create_folder makes one."),
            "folder not found: f. doc_list lists the folders; folder_create makes one."
        );
        assert_eq!(in_prose("find_replace: find is required"), "text_replace: find is required");
        assert_eq!(in_prose("the diary belongs to an agent credential"), "the diary belongs to an agent credential");
        assert_eq!(in_prose("my_read_document_x stays"), "my_read_document_x stays", "only whole names");
        assert_eq!(in_prose("é read_artifact { wire_id }"), "é file_read { wire_id }");
    }

    #[test]
    fn each_name_maps_both_ways_and_no_name_is_taken_twice() {
        for (new, old) in RENAMES {
            assert_eq!(shown(old), *new);
            assert_eq!(internal(new), *old);
            assert_eq!(internal(old), *old, "an old name still reaches its tool");
            assert!(crate::mcp_tool_registry::is_known_mcp_tool_name(old), "{old} is a tool");
            assert!(!crate::mcp_tool_registry::is_known_mcp_tool_name(new), "{new} is not already a tool's name");
        }
        let mut names: Vec<&str> = RENAMES.iter().flat_map(|(new, old)| [*new, *old]).collect();
        names.sort();
        let before = names.len();
        names.dedup();
        assert_eq!(names.len(), before);
        assert_eq!(shown("attune"), "attune");
        assert_eq!(internal("sparql_query"), "sparql_query");
    }
}
