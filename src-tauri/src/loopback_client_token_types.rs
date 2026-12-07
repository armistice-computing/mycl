use serde::{Deserialize, Serialize};

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CreateLoopbackClientTokenInput {
    pub(crate) label: Option<String>,
    #[serde(alias = "grant_profile_id")]
    pub(crate) grant_profile_id: Option<String>,
    pub(crate) scopes: Option<Vec<String>>,
    #[serde(alias = "expires_in_days")]
    pub(crate) expires_in_days: Option<u32>,
    /// The graphs this key may work in. Absent or empty: no limit. See
    /// `key_graph_limit`.
    #[serde(default, alias = "graph_ids")]
    pub(crate) graph_ids: Option<Vec<String>>,
    /// For a compact or minimal key: "read", "write" or "delete". Absent:
    /// the kit's fullest. See `loopback_token_grants::KIT_ACCESS_LEVELS`.
    #[serde(default, alias = "kit_access")]
    pub(crate) kit_access: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RevokeLoopbackClientTokenInput {
    #[serde(alias = "token_id")]
    pub(crate) token_id: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CreateLoopbackClientTokenResponse {
    pub(crate) token: String,
    pub(crate) record: LoopbackClientTokenSummary,
}

#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ReissueLoopbackClientTokenInput {
    #[serde(default, alias = "expires_in_days")]
    pub(crate) expires_in_days: Option<u32>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ReissueLoopbackClientTokenResponse {
    pub(crate) token: String,
    pub(crate) record: LoopbackClientTokenSummary,
    pub(crate) previous_token_id: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LoopbackClientTokenSummary {
    pub(crate) token_id: String,
    pub(crate) label: String,
    pub(crate) grant_profile_id: Option<String>,
    pub(crate) scopes: Vec<String>,
    /// The graphs this key may work in; empty when it is not limited.
    pub(crate) graph_ids: Vec<String>,
    /// A kit key's level: "read", "write", "delete" or "custom". Absent for a
    /// key that is not a kit key.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) kit_access: Option<String>,
    /// A kit key's scopes without the two every key needs to reach the MCP
    /// endpoint: the ones that decide its tools. Absent for other keys.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) kit_scopes: Option<Vec<String>>,
    pub(crate) created_at: String,
    pub(crate) expires_at: String,
    pub(crate) revoked_at: Option<String>,
    pub(crate) active: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LoopbackClientTokenRecord {
    pub(crate) token_id: String,
    pub(crate) label: String,
    #[serde(default)]
    pub(crate) token_hash: String,
    pub(crate) grant_profile_id: Option<String>,
    pub(crate) scopes: Vec<String>,
    /// The graphs this key may work in. Empty (every key made before
    /// 2026-12) is no limit. See `key_graph_limit`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) graph_ids: Vec<String>,
    /// The incarnation each of `graph_ids` had when the key was made, in the
    /// same order. The grant is for that graph, not for whatever later takes
    /// its id (`key_graph_limit::live_graph_ids`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) graph_incarnations: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) home_graph_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) home_graph_set_at: Option<String>,
    pub(crate) created_at: String,
    #[serde(default)]
    pub(crate) expires_at: String,
    #[serde(default)]
    pub(crate) revoked_at: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct ResolvedLoopbackClientToken {
    pub(crate) token_id: String,
    pub(crate) label: String,
    pub(crate) grant_profile_id: Option<String>,
    pub(crate) scopes: Vec<String>,
    pub(crate) home_graph_id: Option<String>,
    pub(crate) graph_ids: Vec<String>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LoopbackClientTokenStore {
    #[serde(default)]
    pub(crate) tokens: Vec<LoopbackClientTokenRecord>,
}
