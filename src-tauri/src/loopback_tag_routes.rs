//! The tag index's reads over loopback (tag rework): one tag page's blocks,
//! and Home's open todos. See tag_index_service.rs.

use crate::{
    loopback_http::{loopback_result, require_loopback_scope},
    loopback_state::LoopbackState,
};
use axum::{
    extract::{Path as AxumPath, Query, State},
    http::HeaderMap,
    response::Response,
    routing::get,
    Router,
};
use serde::Deserialize;
use std::sync::Arc;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct TagReadQuery {
    #[serde(default)]
    offset: usize,
    #[serde(default)]
    limit: Option<usize>,
    /// The person's local day, YYYY-MM-DD; gardend's own when absent.
    #[serde(default)]
    today: Option<String>,
}

pub(super) fn loopback_tag_router() -> Router<Arc<LoopbackState>> {
    Router::new()
        .route("/tags/{graph_id}/todos", get(loopback_open_todos))
        .route("/tags/{graph_id}/pages/{tag_id}/blocks", get(loopback_tag_page_blocks))
}

pub(super) async fn loopback_open_todos(
    State(state): State<Arc<LoopbackState>>,
    headers: HeaderMap,
    AxumPath(graph_id): AxumPath<String>,
    Query(query): Query<TagReadQuery>,
) -> Response {
    if let Err(response) = require_loopback_scope(&headers, &state, "documents.read") {
        return response;
    }
    let app = state.app.clone();
    let result = crate::search_executor::run(move || {
        crate::tag_index_service::open_todos(&app, &graph_id, query.limit, query.today.as_deref())
    })
    .await;
    loopback_result(result)
}

pub(super) async fn loopback_tag_page_blocks(
    State(state): State<Arc<LoopbackState>>,
    headers: HeaderMap,
    AxumPath((graph_id, tag_id)): AxumPath<(String, String)>,
    Query(query): Query<TagReadQuery>,
) -> Response {
    if let Err(response) = require_loopback_scope(&headers, &state, "documents.read") {
        return response;
    }
    if let Err(error) = crate::ids::validate_local_id(&tag_id, "tag_id") {
        return loopback_result::<serde_json::Value>(Err(error));
    }
    let app = state.app.clone();
    let result = crate::search_executor::run(move || {
        crate::tag_index_service::tag_page_blocks(
            &app,
            &graph_id,
            &tag_id,
            query.offset,
            query.limit,
            query.today.as_deref(),
        )
    })
    .await;
    loopback_result(result)
}
