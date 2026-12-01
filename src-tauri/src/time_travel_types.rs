use serde::{Deserialize, Serialize};

/// v1 = workspace bundle + per-doc snapshot ID refs only (read-only — cannot be restored)
/// v2 = adds per-doc Y.Doc state bytes inside the bundle, enabling deterministic restore
/// v3 = the restore point is one graph archive (`archive`); made since 2026-11-27.
///      v2 points stay restorable by the older code for one release.
pub(crate) const RESTORE_POINT_MANIFEST_SCHEMA_VERSION: u32 = 3;
pub(crate) const RESTORE_POINT_MIN_RESTORABLE_SCHEMA_VERSION: u32 = 2;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct RestorePointManifest {
    pub schema_version: u32,
    pub restore_point_id: String,
    pub graph_id: String,
    pub created_at: i64,
    pub trigger: RestorePointTrigger,
    pub label: Option<String>,
    pub content_hash_sha256: String,
    pub workspace: WorkspaceSnapshotRef,
    pub documents: Vec<DocumentSnapshotRef>,
    pub metadata: RestorePointMetadata,
    /// The Geist stores as they were (memories, the Song, the Diary). Absent
    /// on a restore point made before 2026-11-26; restoring such a point
    /// leaves those stores alone. Not part of `content_hash_sha256`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub geist: Option<GeistSnapshotRef>,
    /// Present on a v3 restore point: the graph archive that is the restore
    /// point. `documents` then lists the workspace's documents at that time
    /// (id, title, size of saved state) and names no history snapshot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archive: Option<ArchiveRef>,
}

/// The archive file of a v3 restore point, beside its manifest.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct ArchiveRef {
    pub file: String,
    pub size_bytes: u64,
    /// Hash of the archive file, checked before a restore reads it.
    pub sha256: String,
    #[serde(default)]
    pub chronicle_count: u64,
    #[serde(default)]
    pub artifact_file_count: u64,
    #[serde(default)]
    pub geist_file_count: u64,
    /// The Geist folders this archive was made to hold. A restore puts back
    /// and clears only these: a folder that joined the list after this point
    /// was made is left as it is, not emptied. Absent on the first archive
    /// points, which held the four folders of 2026-11-27.
    #[serde(default = "first_archive_geist_roots")]
    pub geist_roots: Vec<String>,
}

fn first_archive_geist_roots() -> Vec<String> {
    ["memory", "narrative", "values", "diary"].iter().map(|root| root.to_string()).collect()
}

/// The Geist store files a restore point holds, as paths relative to the
/// graph folder. The copies sit under `geist/` in the restore point.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct GeistSnapshotRef {
    pub files: Vec<String>,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum RestorePointTrigger {
    Manual,
    Interval,
    Checkpoint,
}

impl RestorePointTrigger {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            RestorePointTrigger::Manual => "manual",
            RestorePointTrigger::Interval => "interval",
            RestorePointTrigger::Checkpoint => "checkpoint",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct WorkspaceSnapshotRef {
    pub bytes_path: String,
    pub snapshot_path: String,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct DocumentSnapshotRef {
    pub document_id: String,
    pub title: String,
    pub snapshot_id: String,
    pub size_bytes: u64,
    pub block_count: u64,
    pub char_count: u64,
    /// Path (relative to the restore-point dir) to the document's Y.Doc state
    /// bytes captured at restore-point creation time. Required for v2+
    /// manifests; absent on legacy v1 manifests (which cannot be restored).
    #[serde(default)]
    pub ydoc_bytes_path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub(crate) struct RestorePointMetadata {
    pub folder_count: u64,
    pub document_count: u64,
    pub artifact_count: u64,
    pub wire_count: u64,
    pub workspace_size_bytes: u64,
    pub total_document_size_bytes: u64,
}

/// Compact entry persisted in the per-graph index for fast list pagination.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct RestorePointIndexEntry {
    pub restore_point_id: String,
    pub created_at: i64,
    pub trigger: RestorePointTrigger,
    pub label: Option<String>,
    pub content_hash_sha256: String,
    pub size_bytes: u64,
    pub document_count: u64,
    pub folder_count: u64,
    pub artifact_count: u64,
    /// True for a point that is a graph archive. An entry written before
    /// archives existed has no such field and reads as false: the older
    /// shape, restorable for one release.
    #[serde(default)]
    pub archive: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub(crate) struct RestorePointIndex {
    pub schema_version: u32,
    pub graph_id: String,
    pub entries: Vec<RestorePointIndexEntry>,
}
