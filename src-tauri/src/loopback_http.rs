use crate::{
    app_error::{AppError, AppErrorKind, AppResult},
    loopback_client_token_service::resolve_loopback_client_token_authorization,
    loopback_state::LoopbackState,
    runtime_config::LOOPBACK_BIND_HOST,
};
use axum::{
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use serde::Serialize;

pub(crate) fn bearer_token(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
}

pub(crate) fn origin_ok(headers: &HeaderMap) -> bool {
    let Some(origin) = headers
        .get(header::ORIGIN)
        .and_then(|value| value.to_str().ok())
    else {
        return true;
    };
    origin == "null"
        || origin == format!("http://{LOOPBACK_BIND_HOST}")
        || origin.starts_with(&format!("http://{LOOPBACK_BIND_HOST}:"))
        || origin == "http://localhost"
        || origin.starts_with("http://localhost:")
        || origin == "tauri://localhost"
        || origin == "http://tauri.localhost"
}

#[derive(Debug, Clone)]
pub(crate) struct AuthorizedLoopbackToken {
    pub(crate) scopes: Vec<String>,
    pub(crate) label: Option<String>,
    pub(crate) grant_profile_id: Option<String>,
    pub(crate) token_id: Option<String>,
    pub(crate) home_graph_id: Option<String>,
    /// The graphs a limited key may work in; empty for the owner and for
    /// every key with no limit. See `key_graph_limit`.
    pub(crate) graph_ids: Vec<String>,
}

fn loopback_token_authorization(
    headers: &HeaderMap,
    state: &LoopbackState,
) -> Result<AuthorizedLoopbackToken, Response> {
    if !origin_ok(headers) {
        return Err(loopback_error(StatusCode::FORBIDDEN, "invalid origin"));
    }
    let Some(token) = bearer_token(headers) else {
        return Err(loopback_error(
            StatusCode::UNAUTHORIZED,
            "missing bearer token",
        ));
    };
    if token == state.token {
        return Ok(AuthorizedLoopbackToken {
            scopes: state
                .manifest
                .token_scopes
                .iter()
                .map(|scope| (*scope).to_string())
                .collect(),
            label: None,
            grant_profile_id: None,
            token_id: None,
            home_graph_id: None,
            graph_ids: Vec::new(),
        });
    }
    match resolve_loopback_client_token_authorization(&state.app, token) {
        Ok(Some(auth)) => Ok(AuthorizedLoopbackToken {
            scopes: auth.scopes,
            label: Some(auth.label),
            grant_profile_id: auth.grant_profile_id,
            token_id: Some(auth.token_id),
            home_graph_id: auth.home_graph_id,
            graph_ids: auth.graph_ids,
        }),
        Ok(None) => Err(loopback_error(
            StatusCode::UNAUTHORIZED,
            "missing or invalid bearer token",
        )),
        Err(error) => Err(loopback_error(StatusCode::INTERNAL_SERVER_ERROR, &error)),
    }
}

pub(crate) fn require_loopback_scope(
    headers: &HeaderMap,
    state: &LoopbackState,
    required_scope: &str,
) -> Result<(), Response> {
    require_loopback_scopes(headers, state, &[required_scope])
}

pub(crate) fn require_loopback_memory_read_for_document(
    headers: &HeaderMap,
    state: &LoopbackState,
    graph_id: &str,
    document_id: &str,
) -> Result<(), Response> {
    let Ok(graph_dir) = crate::paths::existing_graph_dir(&state.app, graph_id) else {
        return Ok(());
    };
    let queue_id = match crate::geist_memory_queue::queue_document_id(&graph_dir) {
        Ok(id) => id,
        Err(error) => return Err(loopback_error(StatusCode::INTERNAL_SERVER_ERROR, &error)),
    };
    if queue_id == document_id {
        require_loopback_scope(headers, state, "memory.read")?;
    }
    Ok(())
}

/// Owner-only routes mint and revoke connector credentials. A scoped connector
/// must never administer other connectors, even if an operator accidentally
/// grants it one of the ordinary loopback management scopes.
pub(crate) fn require_loopback_owner(
    headers: &HeaderMap,
    state: &LoopbackState,
) -> Result<(), Response> {
    if !origin_ok(headers) {
        return Err(loopback_error(StatusCode::FORBIDDEN, "invalid origin"));
    }
    if owner_bearer_token_presented(headers, &state.token) {
        return Ok(());
    }
    Err(loopback_error(
        StatusCode::UNAUTHORIZED,
        "owner bearer token required",
    ))
}

fn owner_bearer_token_presented(headers: &HeaderMap, owner_token: &str) -> bool {
    bearer_token(headers) == Some(owner_token)
}

/// True iff `headers` present the cell's own single per-run master
/// credential (`state.token`) — via either the ordinary
/// `Authorization: Bearer <token>` header, OR the
/// `Sec-WebSocket-Protocol: bearer.<token>` subprotocol used on WebSocket
/// upgrades (mirrors `loopback_hocuspocus_routes::authorize_ws`: a
/// gateway/ALB in front of this cell can strip ordinary headers on the
/// upgrade request, so browser-origin WS traffic authenticates via the
/// subprotocol instead — any identity trust gate keyed only on the
/// `Authorization` header silently never fires for WS).
///
/// Deliberately narrower than "any token `loopback_token_scopes` resolves":
/// a *scoped* client token (`loopback_client_tokens` — a different,
/// independently-issued, more widely distributable credential meant for
/// other local integrations) does NOT satisfy this check, even though it is
/// a perfectly valid loopback credential for its own scopes. This
/// function exists specifically so `loopback_capture_identity`'s trust gate
/// can require the cell's own single gateway-held secret before trusting a
/// forwarded Observatory identity — a scoped-token holder must never be
/// able to assert someone else's identity in testimony.
///
/// Also avoids `loopback_token_scopes`'s per-request `Vec<String>` scope
/// clone: this only needs a token-equality answer, never the scope list.
pub(crate) fn loopback_master_token_presented(headers: &HeaderMap, state: &LoopbackState) -> bool {
    if bearer_token(headers) == Some(state.token.as_str()) {
        return true;
    }
    let Some(protocols) = headers
        .get("sec-websocket-protocol")
        .and_then(|value| value.to_str().ok())
    else {
        return false;
    };
    protocols
        .split(',')
        .map(str::trim)
        .filter_map(|entry| entry.strip_prefix("bearer."))
        .any(|token| token == state.token)
}

pub(crate) fn authorized_loopback_scopes(
    headers: &HeaderMap,
    state: &LoopbackState,
    required_scopes: &[&str],
) -> Result<Vec<String>, Response> {
    Ok(authorized_loopback_token(headers, state, required_scopes)?.scopes)
}

pub(crate) fn authorized_loopback_token(
    headers: &HeaderMap,
    state: &LoopbackState,
    required_scopes: &[&str],
) -> Result<AuthorizedLoopbackToken, Response> {
    let authorization = loopback_token_authorization(headers, state)?;
    // A key limited to some graphs reaches them through its MCP tools only:
    // no REST route is checked against its graphs, so none is open to it.
    if required_scopes.is_empty() && !authorization.graph_ids.is_empty()
        || required_scopes
            .iter()
            .any(|scope| crate::key_graph_limit::rest_scope_refused(&authorization.graph_ids, scope))
    {
        return Err(loopback_error(
            StatusCode::FORBIDDEN,
            crate::key_graph_limit::REST_REFUSAL,
        ));
    }
    if let Some(scope) = required_scopes
        .iter()
        .find(|scope| profile_rest_scope_refused(authorization.grant_profile_id.as_deref(), scope))
    {
        return Err(loopback_error(
            StatusCode::FORBIDDEN,
            &format!("this credential writes only through its MCP tools; REST scope {scope} refused"),
        ));
    }
    if let Some(required_scope) = missing_required_scope(&authorization.scopes, required_scopes) {
        return Err(loopback_error(
            StatusCode::FORBIDDEN,
            &format!("loopback token missing required scope {required_scope}"),
        ));
    }
    Ok(authorization)
}

pub(crate) fn require_loopback_scopes(
    headers: &HeaderMap,
    state: &LoopbackState,
    required_scopes: &[&str],
) -> Result<(), Response> {
    authorized_loopback_scopes(headers, state, required_scopes).map(|_| ())
}

pub(crate) fn loopback_token_has_scope(
    headers: &HeaderMap,
    state: &LoopbackState,
    required_scope: &str,
) -> Result<bool, Response> {
    let authorization = loopback_token_authorization(headers, state)?;
    if crate::key_graph_limit::rest_scope_refused(&authorization.graph_ids, required_scope) {
        return Ok(false);
    }
    if profile_rest_scope_refused(authorization.grant_profile_id.as_deref(), required_scope) {
        return Ok(false);
    }
    Ok(token_scope_ok(&authorization.scopes, required_scope))
}

/// Mu's and garden's grants are their MCP tool lists; their scopes exist to
/// let those tools run. Over REST such a credential may only read (and reach
/// the MCP entry), so no write scope can reach a document, the memory queue
/// or the CRDT ingress except through a tool. The MCP dispatcher checks tool
/// scopes on the token directly, not here. (Garden added 2026-10-30.)
pub(crate) fn profile_rest_scope_refused(grant_profile_id: Option<&str>, scope: &str) -> bool {
    matches!(
        grant_profile_id,
        Some(crate::loopback_token_grants::MU_PROFILE_ID)
            | Some(crate::loopback_token_grants::GARDEN_PROFILE_ID)
            | Some(crate::loopback_token_grants::MINIMAL_PROFILE_ID)
            | Some(crate::loopback_token_grants::COMPACT_PROFILE_ID)
    ) && !(scope.ends_with(".read")
        || matches!(scope, "mcp.tools.call" | "rdf.query" | "rdf.dump"))
}

#[cfg(test)]
mod profile_rest_tests {
    use super::profile_rest_scope_refused;

    #[test]
    fn mu_and_garden_credentials_read_over_rest_and_write_only_through_mcp() {
        for profile in ["mu", "garden"] {
            for scope in ["documents.read", "memory.read", "mcp.tools.read", "mcp.tools.call", "rdf.query"] {
                assert!(!profile_rest_scope_refused(Some(profile), scope), "{profile} {scope}");
            }
            for scope in ["documents.write.crdt", "memory.write", "wires.write", "salience.write", "rdf.update", "imports.web.write"] {
                assert!(profile_rest_scope_refused(Some(profile), scope), "{profile} {scope}");
            }
        }
        assert!(!profile_rest_scope_refused(Some("hivemind"), "documents.write.crdt"));
        assert!(!profile_rest_scope_refused(Some("developer"), "rdf.update"));
        assert!(!profile_rest_scope_refused(None, "memory.write"));
    }
}

fn token_scope_ok(token_scopes: &[String], required_scope: &str) -> bool {
    token_scopes
        .iter()
        .any(|candidate| candidate == required_scope)
}

fn missing_required_scope<'a>(
    token_scopes: &[String],
    required_scopes: &'a [&'a str],
) -> Option<&'a str> {
    required_scopes
        .iter()
        .copied()
        .find(|required_scope| !token_scope_ok(token_scopes, required_scope))
}

#[cfg(test)]
mod owner_tests {
    use super::*;

    #[test]
    fn only_the_exact_owner_bearer_satisfies_owner_auth() {
        let mut owner = HeaderMap::new();
        owner.insert(header::AUTHORIZATION, "Bearer owner-token".parse().unwrap());
        let mut connector = HeaderMap::new();
        connector.insert(
            header::AUTHORIZATION,
            "Bearer sophia-lb-connector".parse().unwrap(),
        );

        assert!(owner_bearer_token_presented(&owner, "owner-token"));
        assert!(!owner_bearer_token_presented(&connector, "owner-token"));
        assert!(!owner_bearer_token_presented(
            &HeaderMap::new(),
            "owner-token"
        ));
    }

    #[test]
    fn owner_auth_origin_policy_rejects_remote_web_origins() {
        let mut headers = HeaderMap::new();
        headers.insert(header::ORIGIN, "https://attacker.example".parse().unwrap());

        assert!(!origin_ok(&headers));
    }
}

/// The REST error body, with an optional machine-readable taxonomy code
/// (`app_error_codes`). `code` is absent, never null, when unclassified — so
/// `'code' in body` is a sound support probe on the client.
pub(crate) fn loopback_error_coded(
    status: StatusCode,
    message: &str,
    code: Option<&'static str>,
) -> Response {
    let mut body = serde_json::json!({ "ok": false, "error": message });
    if let Some(code) = code {
        body["code"] = serde_json::Value::String(code.to_string());
    }
    (status, Json(body)).into_response()
}

pub(crate) fn loopback_error(status: StatusCode, message: &str) -> Response {
    loopback_error_coded(status, message, None)
}

pub(crate) fn loopback_result<T: Serialize>(result: Result<T, String>) -> Response {
    match result {
        Ok(value) => Json(value).into_response(),
        Err(error) if error.contains("not found") => loopback_error(StatusCode::NOT_FOUND, &error),
        Err(error) => loopback_error(StatusCode::BAD_REQUEST, &error),
    }
}

pub(crate) fn loopback_app_result<T: Serialize>(result: AppResult<T>) -> Response {
    match result {
        Ok(value) => Json(value).into_response(),
        Err(error) => loopback_app_error(error),
    }
}

pub(crate) fn loopback_app_error(error: AppError) -> Response {
    loopback_error_coded(
        app_error_status(error.kind()),
        error.message_ref(),
        error.code(),
    )
}

fn app_error_status(kind: AppErrorKind) -> StatusCode {
    match kind {
        AppErrorKind::Validation => StatusCode::BAD_REQUEST,
        AppErrorKind::NotFound => StatusCode::NOT_FOUND,
        AppErrorKind::Conflict => StatusCode::CONFLICT,
        AppErrorKind::Capacity => StatusCode::SERVICE_UNAVAILABLE,
        AppErrorKind::Deadline => StatusCode::GATEWAY_TIMEOUT,
        AppErrorKind::Storage
        | AppErrorKind::Database
        | AppErrorKind::Serialization
        | AppErrorKind::Rdf
        | AppErrorKind::Internal => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

pub(crate) fn loopback_original_file_error(error: &str) -> Response {
    if error.contains("not found")
        || error.contains("manifest.json")
        || error.contains("No such file")
    {
        loopback_error(StatusCode::NOT_FOUND, error)
    } else {
        loopback_error(StatusCode::BAD_REQUEST, error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origin_ok_allows_loopback_and_rejects_remote_origins() {
        let mut headers = HeaderMap::new();
        headers.insert(header::ORIGIN, "http://127.0.0.1:1234".parse().unwrap());
        assert!(origin_ok(&headers));

        headers.insert(header::ORIGIN, "https://example.com".parse().unwrap());
        assert!(!origin_ok(&headers));
    }

    #[test]
    fn admission_failures_have_distinct_retry_semantics() {
        assert_eq!(
            app_error_status(AppErrorKind::Capacity),
            StatusCode::SERVICE_UNAVAILABLE
        );
        assert_eq!(
            app_error_status(AppErrorKind::Deadline),
            StatusCode::GATEWAY_TIMEOUT
        );
    }

    #[test]
    fn token_scope_ok_requires_exact_scope_match() {
        let scopes = vec!["documents.read".to_string(), "rdf.query".to_string()];

        assert!(token_scope_ok(&scopes, "rdf.query"));
        assert!(!token_scope_ok(&scopes, "rdf"));
        assert!(!token_scope_ok(&scopes, "rdf.update"));
    }

    #[test]
    fn missing_required_scope_reports_first_missing_scope() {
        let token_scopes = vec!["documents.read".to_string(), "rdf.query".to_string()];

        assert_eq!(
            missing_required_scope(&token_scopes, &["documents.read", "rdf.update"]),
            Some("rdf.update")
        );
        assert_eq!(
            missing_required_scope(&token_scopes, &["documents.read", "rdf.query"]),
            None
        );
        assert_eq!(missing_required_scope(&token_scopes, &[]), None);
    }

    #[test]
    fn loopback_app_result_maps_typed_error_statuses() {
        let not_found =
            loopback_app_result::<serde_json::Value>(Err(AppError::not_found("missing")));
        assert_eq!(not_found.status(), StatusCode::NOT_FOUND);

        let conflict = loopback_app_result::<serde_json::Value>(Err(AppError::conflict("exists")));
        assert_eq!(conflict.status(), StatusCode::CONFLICT);

        let storage =
            loopback_app_result::<serde_json::Value>(Err(AppError::storage("disk failed")));
        assert_eq!(storage.status(), StatusCode::INTERNAL_SERVER_ERROR);
    }

    #[tokio::test]
    async fn loopback_app_error_carries_the_taxonomy_code() {
        let coded = loopback_app_error(
            AppError::conflict("stale graph incarnation for g: expected a, actual b")
                .with_code(crate::app_error_codes::STALE_GRAPH_INCARNATION),
        );
        assert_eq!(coded.status(), StatusCode::CONFLICT);
        let body = axum::body::to_bytes(coded.into_body(), usize::MAX)
            .await
            .unwrap();
        let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(value["ok"], false);
        assert_eq!(value["code"], "stale_graph_incarnation");

        let uncoded = loopback_app_error(AppError::conflict("plain conflict, no taxonomy"));
        let body = axum::body::to_bytes(uncoded.into_body(), usize::MAX)
            .await
            .unwrap();
        let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert!(
            value.get("code").is_none(),
            "an unclassified error carries no `code` key at all — absent, never null"
        );
    }
}
