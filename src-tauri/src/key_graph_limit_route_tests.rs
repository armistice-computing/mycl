//! A key limited to some graphs, driven through the real routes with a real
//! stored key (`key_graph_limit`). A child of the offline integration tests:
//! it borrows their isolated profile, state and request helpers.
//!
//! Each case here was first run against the code before the limit existed and
//! seen to fail: the limited key read, wrote and wired in the other graph.
use super::*;

const OTHER: &str = "limit-other-graph";

/// The graphs, a document in each, and the full router.
async fn two_graphs(profile: &IsolatedProfile) -> (Arc<LoopbackState>, Router) {
    let state = test_state(profile);
    create_graph_service(
        &state.app,
        CreateGraphInput { graph_id: Some(OTHER.into()), title: "The other graph".into(), description: None, operation_id: None },
    )
    .unwrap();
    let app = crate::loopback_mcp_routes::loopback_mcp_router()
        .merge(crate::loopback_owner_routes::loopback_owner_router())
        .merge(crate::loopback_core_routes::loopback_core_router())
        .layer(middleware::from_fn_with_state(
            state.clone(),
            crate::loopback_actor_middleware::loopback_actor_middleware,
        ))
        .with_state(state.clone());
    for (graph, document, text) in [(GRAPH, "mine", "A page of my own graph."), (OTHER, "secret", "A page the key must never read.")] {
        call(&app, OWNER_TOKEN, "write_document", json!({"graphId": graph, "documentId": document, "title": document, "content": text})).await;
    }
    (state, app)
}

async fn key(app: &Router, profile: &str, graphs: Value) -> (String, Value) {
    let (status, issued) = http(
        app,
        Method::POST,
        "/owner/connectors",
        OWNER_TOKEN,
        json!({"label": format!("limited-{profile}"), "grantProfileId": profile, "graphIds": graphs}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{issued}");
    (issued["token"].as_str().unwrap().to_string(), issued["connector"].clone())
}

/// A tool call that may be refused: the error message, or the result.
async fn attempt(app: &Router, token: &str, name: &str, arguments: Value) -> Result<Value, String> {
    let response = rpc(app, token, "tools/call", json!({"name": name, "arguments": arguments})).await;
    if let Some(error) = response.get("error") {
        return Err(error["message"].as_str().unwrap_or_default().to_string());
    }
    if response["result"]["isError"] == true {
        return Err(response["result"].to_string());
    }
    Ok(response["result"]["structuredContent"].clone())
}

#[tokio::test]
async fn a_key_limited_to_one_graph_cannot_read_write_or_wire_in_another() {
    let _serial = crate::tauri_runtime::profile_env_serial().lock().unwrap_or_else(|p| p.into_inner());
    let profile = IsolatedProfile::new();
    let (state, app) = two_graphs(&profile).await;
    let (token, record) = key(&app, "hivemind", json!([GRAPH])).await;
    assert_eq!(record["graphIds"], json!([GRAPH]), "the owner sees the key's graphs");

    // In its own graph the key works, with the graph named or left out.
    let read = attempt(&app, &token, "read_document", json!({"graphId": GRAPH, "documentId": "mine", "format": "markdown"})).await.unwrap();
    assert!(read["content"].as_str().unwrap().contains("my own graph"));
    let homed = attempt(&app, &token, "read_document", json!({"documentId": "mine", "format": "markdown"})).await.unwrap();
    assert!(homed["content"].as_str().unwrap().contains("my own graph"), "with no graph named, the call is in the key's home graph");
    attempt(&app, &token, "write_document", json!({"documentId": "by-the-key", "title": "By the key", "content": "Written with no graph named."})).await.unwrap();
    assert!(crate::document_service::read_document_cold(state.app.clone(), GRAPH.into(), "by-the-key".into()).is_ok());

    // In the other graph: every class of call is refused, and reads as a graph that is not there.
    let missing = attempt(&app, &token, "read_document", json!({"graphId": "no-such-graph", "documentId": "x"})).await.unwrap_err();
    for (tool, arguments) in [
        ("read_document", json!({"graphId": OTHER, "documentId": "secret", "format": "markdown"})),
        ("read_blocks", json!({"graph_id": OTHER, "document_id": "secret"})),
        ("search_blocks", json!({"graphId": OTHER, "query": "never"})),
        ("search_documents", json!({"graphId": OTHER, "query": "secret"})),
        ("get_workspace", json!({"graphId": OTHER})),
        ("sparql_query", json!({"graphId": OTHER, "query": "SELECT * WHERE { ?s ?p ?o } LIMIT 1"})),
        ("recall", json!({"graphId": OTHER})),
        ("music", json!({"graphId": OTHER})),
        ("write_document", json!({"graphId": OTHER, "documentId": "planted", "content": "must not land"})),
        ("insert_blocks", json!({"graphId": OTHER, "documentId": "secret", "content": "must not land"})),
        ("remember", json!({"graphId": OTHER, "content": "must not land"})),
        ("delete", json!({"graphId": OTHER, "type": "documents", "documentIds": ["secret"]})),
        ("set_home_graph", json!({"graph_id": OTHER})),
    ] {
        let refused = attempt(&app, &token, tool, arguments).await.expect_err(tool);
        assert_eq!(refused, format!("graph not found: {OTHER}"), "{tool}");
        assert_eq!(refused.replace(OTHER, "no-such-graph"), missing, "{tool}: an off-list graph must read as a missing one");
    }
    assert!(crate::document_service::read_document_cold(state.app.clone(), OTHER.into(), "planted".into()).is_err());
    assert!(crate::document_service::read_document_cold(state.app.clone(), OTHER.into(), "secret".into()).is_ok());

    // The calls that name a second graph.
    for (tool, arguments) in [
        ("create_wires", json!({"graphId": GRAPH, "sourceDocumentId": "mine", "targetGraphId": OTHER, "targetDocumentId": "secret", "predicate": "supports"})),
        ("create_wires", json!({"graphId": GRAPH, "sourceDocumentId": "mine", "wires": [{"targetGraphId": OTHER, "targetDocumentId": "secret"}]})),
        ("move_documents", json!({"graphId": GRAPH, "documentIds": ["mine"], "targetGraphId": OTHER})),
    ] {
        assert_eq!(attempt(&app, &token, tool, arguments).await.expect_err(tool), format!("graph not found: {OTHER}"), "{tool}");
    }
    assert!(crate::document_service::read_document_cold(state.app.clone(), GRAPH.into(), "mine".into()).is_ok(), "nothing moved");

    // Profile-wide acts.
    for (tool, arguments) in [
        ("create_graph", json!({"graph_id": "made-by-the-key", "title": "No"})),
        ("duplicate_graph", json!({"source_graph_id": GRAPH, "new_graph_id": "copy-by-the-key"})),
        ("delete", json!({"graphId": GRAPH, "type": "graph"})),
    ] {
        assert!(attempt(&app, &token, tool, arguments).await.is_err(), "{tool}");
    }
    for graph in ["made-by-the-key", "copy-by-the-key"] {
        assert!(read_graph_record(&state.app, graph).is_err(), "{graph} must not exist");
    }
    assert!(read_graph_record(&state.app, GRAPH).is_ok());

    // What it is told.
    let listed = attempt(&app, &token, "list_graphs", json!({})).await.unwrap();
    assert_eq!(listed["count"], 1);
    assert!(!listed.to_string().contains(OTHER), "{listed}");
    let place = attempt(&app, &token, "get_user_location", json!({})).await.unwrap();
    assert_eq!(place["graph_id"], GRAPH);
    let tools = rpc(&app, &token, "tools/list", json!({})).await;
    let names: Vec<&str> = tools["result"]["tools"].as_array().unwrap().iter().filter_map(|tool| tool["name"].as_str()).collect();
    for hidden in ["graph_create", "graph_duplicate", "graph_list", "graph_switch"] {
        assert!(!names.contains(&hidden), "{hidden} is listed to a one-graph key");
    }
    assert!(names.contains(&"doc_read") && names.contains(&"doc_write"));

    // The same key without a limit reaches the other graph: the refusals above are the limit's.
    let (free, record) = key(&app, "hivemind", json!([])).await;
    assert!(record.get("graphIds").is_none_or(|graphs| graphs == &json!([])));
    let open = attempt(&app, &free, "read_document", json!({"graphId": OTHER, "documentId": "secret", "format": "markdown"})).await.unwrap();
    assert!(open["content"].as_str().unwrap().contains("never read"));
}

#[tokio::test]
async fn a_key_limited_to_two_graphs_moves_between_them_and_no_further() {
    let _serial = crate::tauri_runtime::profile_env_serial().lock().unwrap_or_else(|p| p.into_inner());
    let profile = IsolatedProfile::new();
    let (state, app) = two_graphs(&profile).await;
    create_graph_service(&state.app, CreateGraphInput { graph_id: Some("limit-third".into()), title: "Third".into(), description: None, operation_id: None }).unwrap();
    let (token, _) = key(&app, "hivemind", json!([OTHER, GRAPH])).await;

    // The first graph picked is the first home graph, and it does not need setting.
    let place = attempt(&app, &token, "get_user_location", json!({})).await.unwrap();
    assert_eq!(place["graph_id"], OTHER);
    // "secret" is a page of the other graph only: reading it with no graph named shows where home is.
    let read = attempt(&app, &token, "read_document", json!({"documentId": "secret", "format": "markdown"})).await.unwrap();
    assert!(read["content"].as_str().unwrap().contains("never read"));
    assert!(attempt(&app, &token, "read_document", json!({"documentId": "mine", "format": "markdown"})).await.is_err());
    attempt(&app, &token, "set_home_graph", json!({"graph_id": GRAPH})).await.unwrap();
    let read = attempt(&app, &token, "read_document", json!({"documentId": "mine", "format": "markdown"})).await.unwrap();
    assert!(read["content"].as_str().unwrap().contains("my own graph"));
    assert!(attempt(&app, &token, "set_home_graph", json!({"graph_id": "limit-third"})).await.is_err());
    assert!(attempt(&app, &token, "read_document", json!({"graphId": "limit-third", "documentId": "x"})).await.is_err());

    let listed = attempt(&app, &token, "list_graphs", json!({})).await.unwrap();
    assert_eq!(listed["count"], 2, "{listed}");
    assert!(!listed.to_string().contains("limit-third"));
    let tools = rpc(&app, &token, "tools/list", json!({})).await;
    let names: Vec<&str> = tools["result"]["tools"].as_array().unwrap().iter().filter_map(|tool| tool["name"].as_str()).collect();
    assert!(names.contains(&"graph_list") && names.contains(&"graph_switch"));
    assert!(!names.contains(&"graph_create"));

    // A key cannot be made for a graph that does not exist.
    let (status, _) = http(&app, Method::POST, "/owner/connectors", OWNER_TOKEN, json!({"label": "bad", "grantProfileId": "hivemind", "graphIds": ["no-such-graph"]})).await;
    assert_ne!(status, StatusCode::OK);
}

#[tokio::test]
async fn a_limited_key_reaches_nothing_over_rest_and_keeps_its_graphs_when_reissued() {
    let _serial = crate::tauri_runtime::profile_env_serial().lock().unwrap_or_else(|p| p.into_inner());
    let profile = IsolatedProfile::new();
    let (state, app) = two_graphs(&profile).await;
    let (token, record) = key(&app, "developer", json!([GRAPH])).await;
    let (free, _) = key(&app, "developer", json!([])).await;
    let headers = |token: &str| {
        let mut headers = axum::http::HeaderMap::new();
        headers.insert(header::AUTHORIZATION, format!("Bearer {token}").parse().unwrap());
        headers
    };

    // Every scope the app knows, not a sample: only the two MCP entry scopes are open.
    let grant = session_all_token_grant();
    assert!(grant.scopes.len() > 20, "the scope table is the whole table");
    for scope in &grant.scopes {
        let limited = crate::loopback_http::authorized_loopback_token(&headers(&token), &state, &[*scope]);
        let open = matches!(*scope, "mcp.tools.read" | "mcp.tools.call");
        assert_eq!(limited.is_ok(), open, "{scope}");
        assert_eq!(crate::loopback_http::loopback_token_has_scope(&headers(&token), &state, scope).unwrap(), open, "{scope}");
    }
    assert!(crate::loopback_http::authorized_loopback_token(&headers(&token), &state, &[]).is_err(), "a route that asks for no scope is still not open");
    // The unlimited developer key is the control: the same checks pass for the scopes it holds.
    assert!(crate::loopback_http::authorized_loopback_token(&headers(&free), &state, &["documents.read"]).is_ok());

    // A re-issued key is the same key with a new secret.
    let token_id = record["tokenId"].as_str().unwrap();
    let (status, reissued) = http(&app, Method::POST, &format!("/owner/connectors/{token_id}/reissue"), OWNER_TOKEN, json!({})).await;
    assert_eq!(status, StatusCode::OK, "{reissued}");
    assert_eq!(reissued["connector"]["graphIds"], json!([GRAPH]));
    let renewed = reissued["token"].as_str().unwrap();
    assert!(attempt(&app, renewed, "read_document", json!({"graphId": OTHER, "documentId": "secret"})).await.is_err());
    assert!(attempt(&app, renewed, "read_document", json!({"documentId": "mine", "format": "markdown"})).await.is_ok());
}

/// Epsilon's review, first finding: `graphId: null` passed the home-graph
/// injection (the key is present) and the check (null was skipped), and the
/// handler then chose the profile's default graph. The key here is limited to
/// the graph that is NOT the profile's first, so a fallback would show.
#[tokio::test]
async fn a_null_graph_selector_cannot_carry_a_limited_key_to_the_default_graph() {
    let _serial = crate::tauri_runtime::profile_env_serial().lock().unwrap_or_else(|p| p.into_inner());
    let profile = IsolatedProfile::new();
    let (_state, app) = two_graphs(&profile).await;
    call(&app, OWNER_TOKEN, "remember", json!({"graphId": GRAPH, "content": "a note that lives only in the first graph"})).await;
    let (token, _) = key(&app, "hivemind", json!([OTHER])).await;
    for selector in [json!({"graphId": null}), json!({"graph_id": null}), json!({"graphId": ""}), json!({})] {
        let with = |extra: Value| {
            let mut arguments = selector.clone();
            for (key, value) in extra.as_object().unwrap() {
                arguments[key] = value.clone();
            }
            arguments
        };
        let read = attempt(&app, &token, "read_document", with(json!({"documentId": "secret", "format": "markdown"}))).await.expect("its own graph");
        assert!(read["content"].as_str().unwrap().contains("never read"), "{selector}");
        assert!(attempt(&app, &token, "read_document", with(json!({"documentId": "mine", "format": "markdown"}))).await.is_err(), "{selector}: read a page of the first graph");
        for tool in ["attune", "recall", "get_workspace", "music"] {
            let answer = attempt(&app, &token, tool, selector.clone()).await.unwrap_or_else(|error| panic!("{tool} {selector}: {error}"));
            let answer = answer.to_string();
            assert!(!answer.contains("only in the first graph"), "{tool} {selector} answered from the first graph");
            assert!(!answer.contains(GRAPH), "{tool} {selector} named the first graph: {answer}");
        }
    }
    // Only the call's own graph argument is filled in. A second selector that names
    // nothing is refused, and nothing is written; one that names another graph is refused.
    let second = attempt(&app, &token, "create_wires", json!({"sourceDocumentId": "secret", "targetDocumentId": "secret", "targetGraphId": null, "predicate": "relatedTo"})).await.unwrap_err();
    assert!(second.contains("must name a graph by its id, or be left out"), "{second}");
    assert!(attempt(&app, &token, "create_wires", json!({"sourceDocumentId": "secret", "targetDocumentId": "secret", "predicate": "relatedTo"})).await.is_ok());
    assert!(attempt(&app, &token, "create_wires", json!({"graphId": null, "sourceDocumentId": "secret", "targetGraphId": GRAPH, "targetDocumentId": "mine"})).await.is_err());
}

/// Epsilon's review, second finding: a grant named a graph id, so a key
/// outlived its graph and worked in whatever later took the id.
#[tokio::test]
async fn a_key_does_not_outlive_its_graph_into_another_with_the_same_id() {
    let _serial = crate::tauri_runtime::profile_env_serial().lock().unwrap_or_else(|p| p.into_inner());
    let profile = IsolatedProfile::new();
    let (state, app) = two_graphs(&profile).await;
    let (one, _) = key(&app, "hivemind", json!([OTHER])).await;
    let (both, record) = key(&app, "hivemind", json!([GRAPH, OTHER])).await;
    assert!(attempt(&app, &one, "read_document", json!({"documentId": "secret"})).await.is_ok());

    call(&app, OWNER_TOKEN, "delete", json!({"type": "graph", "graphId": OTHER})).await;
    create_graph_service(&state.app, CreateGraphInput { graph_id: Some(OTHER.into()), title: "Another graph, same id".into(), description: None, operation_id: None }).unwrap();
    call(&app, OWNER_TOKEN, "write_document", json!({"graphId": OTHER, "documentId": "new-secret", "title": "new", "content": "Written after the key was made."})).await;

    // The key for that graph alone holds nothing now: it is refused as no key at all.
    let (status, _) = http(&app, Method::POST, "/mcp", &one, json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"})).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    // The key for both keeps the graph that is still the same graph, and only that one.
    assert!(attempt(&app, &both, "read_document", json!({"graphId": GRAPH, "documentId": "mine"})).await.is_ok());
    assert_eq!(attempt(&app, &both, "read_document", json!({"graphId": OTHER, "documentId": "new-secret"})).await.unwrap_err(), format!("graph not found: {OTHER}"));
    let place = attempt(&app, &both, "get_user_location", json!({})).await.unwrap();
    assert_eq!(place["graph_id"], GRAPH);
    // Re-issuing does not renew the grant for the new graph.
    let token_id = record["tokenId"].as_str().unwrap();
    let (_, reissued) = http(&app, Method::POST, &format!("/owner/connectors/{token_id}/reissue"), OWNER_TOKEN, json!({})).await;
    let renewed = reissued["token"].as_str().unwrap();
    assert!(attempt(&app, renewed, "read_document", json!({"graphId": OTHER, "documentId": "new-secret"})).await.is_err());
}

/// Epsilon's reviews, the REST finding. The first test went through scopes
/// and the helper; the second through the published routes, but let pass the
/// ones that refused the request itself before any handler. Now there is one
/// gate in the router, in front of every route and every body extractor, and
/// this test asks it everything: every published route, the routes the
/// published table is known to miss, and paths where no route is at all.
#[tokio::test]
async fn the_router_refuses_a_limited_key_everywhere_but_its_mcp_entry() {
    let _serial = crate::tauri_runtime::profile_env_serial().lock().unwrap_or_else(|p| p.into_inner());
    let profile = IsolatedProfile::new();
    let (state, mcp_app) = two_graphs(&profile).await;
    let (token, _) = key(&mcp_app, "developer", json!([GRAPH])).await;
    let (free, _) = key(&mcp_app, "developer", json!([])).await;
    let app = crate::loopback_router::loopback_router(state.clone());
    let (status, openapi) = http(&app, Method::GET, "/openapi.json", OWNER_TOKEN, json!({})).await;
    assert_eq!(status, StatusCode::OK);
    let paths = openapi["paths"].as_object().expect("published paths");
    assert!(paths.len() > 80, "the route table is the whole table, not a sample ({})", paths.len());
    let mut requests: Vec<(Method, String)> = Vec::new();
    for (path, methods) in paths {
        for method in methods.as_object().unwrap().keys() {
            let Ok(method) = method.to_uppercase().parse::<Method>() else { continue };
            let mut concrete = String::new();
            for part in path.split('/') {
                if !part.is_empty() {
                    concrete.push('/');
                    concrete.push_str(if part == "{graph_id}" { GRAPH } else if part.starts_with('{') { "x" } else { part });
                }
            }
            requests.push((method, concrete));
        }
    }
    // Routes the published table is known to miss, and places where no route is.
    for (method, path) in [
        (Method::POST, "/owner/connectors/x/reissue".to_string()),
        (Method::GET, format!("/wires/{GRAPH}/artifact/x")),
        (Method::GET, format!("/wires/{GRAPH}/by-path")),
        (Method::GET, "/emporium/vocabs".to_string()),
        (Method::GET, "/no/such/route".to_string()),
        (Method::DELETE, "/mcp".to_string()),
        (Method::POST, "/mcp/".to_string()),
        (Method::POST, "/mcp/extra".to_string()),
        (Method::POST, "/health".to_string()),
    ] {
        requests.push((method, path));
    }
    assert!(requests.len() > 150, "{} requests", requests.len());
    let send = |method: Method, path: String, token: Option<String>| {
        let app = app.clone();
        async move {
            let mut request = Request::builder().method(method).uri(&path).header(header::CONTENT_TYPE, "application/json");
            if let Some(token) = token {
                request = request.header(header::AUTHORIZATION, format!("Bearer {token}"));
            }
            // An empty object: most routes cannot even parse it. The gate must answer first.
            app.oneshot(request.body(Body::from("{}")).unwrap()).await.expect("route response").status()
        }
    };
    let mut open = Vec::new();
    for (method, path) in &requests {
        let allowed = matches!((method.as_str(), path.as_str()), ("POST", "/mcp") | ("GET", "/mcp") | ("GET", "/health") | ("HEAD", "/health"));
        let status = send(method.clone(), path.clone(), Some(token.clone())).await;
        if allowed {
            assert_ne!(status, StatusCode::FORBIDDEN, "{method} {path} is the key's own entry");
            open.push(format!("{method} {path}"));
        } else {
            assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path} answered a limited key with {status}");
        }
    }
    open.sort();
    assert_eq!(open, ["GET /health", "GET /mcp", "POST /mcp"], "what a limited key reaches over HTTP");

    // The gate is for limited keys only. A key with no limit, the owner, and
    // a request with no key are answered by the routes as they always were.
    let unlimited = send(Method::GET, format!("/graphs/{GRAPH}"), Some(free.clone())).await;
    assert_ne!(unlimited, StatusCode::FORBIDDEN, "an unlimited key must not meet the gate");
    assert_eq!(send(Method::GET, "/emporium/vocabs".to_string(), None).await, StatusCode::OK);
    assert_eq!(send(Method::GET, "/no/such/route".to_string(), Some(free)).await, StatusCode::NOT_FOUND);
    assert_eq!(send(Method::GET, "/openapi.json".to_string(), Some(OWNER_TOKEN.to_string())).await, StatusCode::OK);
    assert_eq!(send(Method::GET, format!("/graphs/{GRAPH}"), Some("sophia-lb-not-a-key".to_string())).await, StatusCode::UNAUTHORIZED);
}

/// The limit leans on the cell boundary's classification. Every tool in the
/// catalog must have a class, and a graph-scoped tool must take its graph as
/// an argument: one that read "the default graph" by itself would step
/// outside the key's graphs with nothing to check.
#[test]
fn every_tool_has_a_class_and_every_graph_scoped_tool_names_its_graph() {
    use crate::key_graph_limit::KeyToolClass;
    let boundary = CellGraphBoundary::for_test(None);
    let catalog: Value = serde_json::from_str(include_str!("mcp_tool_catalog.json")).unwrap();
    let mut unclassified = Vec::new();
    let mut graphless = Vec::new();
    for tool in catalog["tools"].as_array().unwrap() {
        let name = tool["name"].as_str().unwrap();
        match boundary.key_tool_class(name) {
            None => unclassified.push(name),
            Some(KeyToolClass::GraphScoped | KeyToolClass::OperationGuarded) => {
                let properties = &tool["inputSchema"]["properties"];
                if properties.get("graphId").is_none() && properties.get("graph_id").is_none() {
                    graphless.push(name);
                }
            }
            Some(_) => {}
        }
    }
    assert!(unclassified.is_empty(), "no class in cell_graph_boundary_policy.json: {unclassified:?}");
    assert!(graphless.is_empty(), "graph-scoped with no graph argument: {graphless:?}");
}
