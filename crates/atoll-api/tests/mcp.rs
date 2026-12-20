//! Exercise Streamable HTTP over a real loopback socket. Every request carries
//! its own credential, even after a successful MCP initialization.
#![cfg(test)]

use std::{
    net::{Ipv4Addr, SocketAddr},
    sync::Arc,
    time::Duration,
};

use atoll_api::Api;
use atoll_auth::Authenticator;
use atoll_ops::{Call, Context, Mode, Plan, PrincipalKind, Registry};
use atoll_store::Store;
use atoll_types::{OperationId, Scope, Timestamp};
use axum::{body::Body, extract::ConnectInfo, http::Request};
use reqwest::{Client, RequestBuilder, StatusCode};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tower::ServiceExt;

const PATH: &str = "/v1/mcp";
const VERSION: &str = "2025-11-25";

async fn approved(registry: &Registry, staff: &Context, name: &str, input: Value) -> Value {
    let mut call = Call {
        input,
        mode: Mode::Plan,
        plan_id: None,
    };
    let plan: Plan = serde_json::from_value(
        registry
            .dispatch(&staff.fresh(), name, call.clone())
            .await
            .unwrap(),
    )
    .unwrap();
    call.mode = Mode::Apply;
    call.plan_id = Some(plan.plan_id);
    registry
        .dispatch(
            &staff.fresh().with_approval(&plan, &staff.principal),
            name,
            call,
        )
        .await
        .unwrap()
}

async fn check(request: RequestBuilder, status: StatusCode, secret: &str) -> Value {
    let response = request.send().await.unwrap();
    assert_eq!(response.status(), status);
    assert_eq!(response.headers()["cache-control"], "no-store");
    assert!(response.headers().contains_key("x-trace-id"));
    assert!(!response.headers().contains_key("mcp-session-id"));
    let text = response.text().await.unwrap();
    assert!(!text.contains(secret));
    if text.is_empty() {
        assert_eq!(status, StatusCode::ACCEPTED);
        return Value::Null;
    }
    let body: Value = serde_json::from_str(&text).unwrap();
    if !status.is_success() {
        assert!(body.get("result").is_none());
    }
    body
}

#[tokio::test]
async fn remote_mcp_rechecks_audience_origin_scope_and_revocation_on_each_request() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let registry = Arc::new(atoll_auth::registry().unwrap());
    let auth = Authenticator::new(store.clone());
    let password = OperationId::generate().to_string();
    auth.bootstrap("owner", "Owner", &password).unwrap();
    let session = auth.login("owner", &password, "fixture").unwrap();
    let staff = auth.context(
        auth.authenticate(&session.token, PrincipalKind::Staff, None)
            .unwrap(),
    );
    let scope = Scope::Namespace("build".into());
    let issue = |kind: &str| {
        approved(
            &registry,
            &staff,
            "token.create",
            json!({
                "kind":kind, "label":"test", "scope":scope, "capabilities":["system.read"],
                "expires_at":Timestamp::now().checked_add(Duration::from_secs(300)).unwrap()
            }),
        )
    };
    let issued = issue("agent").await;
    let agent = issued["token"].as_str().unwrap();
    let wrong = issue("api").await;
    let api = wrong["token"].as_str().unwrap();
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let address = listener.local_addr().unwrap();
    let origin = format!("http://{address}");
    let service = || Api::new(registry.clone(), store.clone()).with_origin(origin.clone());

    // A valid REST bearer reaches the ordinary route fallback by default.
    let disabled = Request::post(PATH)
        .header("authorization", format!("Bearer {api}"))
        .header("x-atoll-scope", json!(scope).to_string())
        .body(Body::empty())
        .unwrap();
    let response = service().router().oneshot(disabled).await.unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);

    let router = service().with_mcp(address, false).unwrap().router();
    let task = tokio::spawn(async move {
        axum::serve(
            listener,
            router.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });
    let http = Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();
    let post = |secret: &str| {
        http.post(format!("{origin}{PATH}"))
            .header("accept", "application/json, text/event-stream")
            .bearer_auth(secret)
    };
    let scoped = |secret: &str| post(secret).header("x-atoll-scope", json!(scope).to_string());
    let init = json!({
        "jsonrpc":"2.0", "id":1, "method":"initialize", "params":{
            "protocolVersion":VERSION, "capabilities":{}, "clientInfo":{"name":"fixture","version":"1"}
        }
    });
    check(
        scoped(agent)
            .header("origin", "https://other.invalid")
            .json(&init),
        StatusCode::FORBIDDEN,
        agent,
    )
    .await;
    check(scoped(api).json(&init), StatusCode::UNAUTHORIZED, api).await;
    check(post(agent).json(&init), StatusCode::FORBIDDEN, agent).await;
    check(
        post(agent)
            .header("x-atoll-scope", r#"{"namespace":"other"}"#)
            .json(&init),
        StatusCode::FORBIDDEN,
        agent,
    )
    .await;
    check(
        scoped(agent)
            .header("x-atoll-confirm-plan", "untrusted")
            .json(&init),
        StatusCode::FORBIDDEN,
        agent,
    )
    .await;
    let initialized = check(
        scoped(agent).header("origin", &origin).json(&init),
        StatusCode::OK,
        agent,
    )
    .await;
    assert_eq!(initialized["result"]["serverInfo"]["name"], "atoll");
    assert_eq!(initialized["result"]["protocolVersion"], VERSION);
    assert!(initialized["result"]["capabilities"]["tools"].is_object());
    let rpc = |message: Value| {
        scoped(agent)
            .header("mcp-protocol-version", VERSION)
            .json(&message)
    };
    check(
        rpc(json!({"jsonrpc":"2.0","method":"notifications/initialized"})),
        StatusCode::ACCEPTED,
        agent,
    )
    .await;
    let list = || rpc(json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}));
    let result = check(list(), StatusCode::OK, agent).await;
    let tools = result["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0]["name"], "system_info");

    let network = Scope::Network(atoll_types::NetworkId::generate());
    let importer = approved(
        &registry,
        &staff,
        "token.create",
        json!({
            "kind":"agent","label":"import","scope":network,
            "capabilities":["content.read","content.import"],
            "expires_at":Timestamp::now().checked_add(Duration::from_secs(300)).unwrap()
        }),
    )
    .await;
    let credential = importer["token"].as_str().unwrap();
    let request = |message: Value| {
        post(credential)
            .header("x-atoll-scope", json!(network).to_string())
            .header("mcp-protocol-version", VERSION)
            .json(&message)
    };
    let snapshot = || blake3::hash(&std::fs::read(dir.path().join("atoll.redb")).unwrap());
    let before = snapshot();
    let scan = request(json!({
        "jsonrpc":"2.0","id":3,"method":"tools/call",
        "params":{"name":"kraken_import_octopus_plan","arguments":{}}
    }));
    let result = check(scan, StatusCode::OK, credential).await;
    assert_eq!(result["result"]["isError"], true);
    assert_eq!(before, snapshot());
    let mut imports = Vec::new();
    let mut params = json!({});
    loop {
        let catalog =
            request(json!({"jsonrpc":"2.0","id":4,"method":"tools/list","params":params}));
        let tools = check(catalog, StatusCode::OK, credential).await;
        for tool in tools["result"]["tools"].as_array().unwrap() {
            let name = tool["name"].as_str().unwrap();
            if name.starts_with("kraken_import_octopus_") {
                imports.push(name.to_owned());
            }
        }
        let Some(cursor) = tools["result"]["nextCursor"].as_str() else {
            break;
        };
        params = json!({"cursor":cursor});
    }
    assert_eq!(
        imports,
        [
            "kraken_import_octopus_apply",
            "kraken_import_octopus_plan",
            "kraken_import_octopus_report",
        ]
    );
    assert_ne!(before, snapshot());

    approved(
        &registry,
        &staff,
        "token.revoke",
        json!({"token_id":issued["id"]}),
    )
    .await;
    check(list(), StatusCode::UNAUTHORIZED, agent).await;
    task.abort();
}

#[tokio::test]
async fn remote_mcp_requires_tls_or_verified_loopback_at_both_ends() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let api = || Api::new(Registry::standard().unwrap(), store.clone());
    let public = SocketAddr::from((Ipv4Addr::UNSPECIFIED, 443));
    let local = SocketAddr::from((Ipv4Addr::LOCALHOST, 8080));
    let plain = || api().with_origin("http://localhost:8080".into());
    assert!(api().with_mcp(local, false).is_err());
    assert!(plain().with_mcp(public, false).is_err());
    assert!(plain().with_mcp(public, true).is_err());
    assert!(
        api()
            .with_origin("https://mcp.invalid".into())
            .with_mcp(public, true)
            .is_ok()
    );
    // Forwarding headers cannot replace a trusted peer address.
    let app = plain().with_mcp(local, false).unwrap().router();
    for (peer, status) in [
        (None, StatusCode::FORBIDDEN),
        (Some(public), StatusCode::FORBIDDEN),
        (Some(local), StatusCode::UNAUTHORIZED),
    ] {
        let mut request = Request::post(PATH)
            .header("forwarded", "for=localhost")
            .header("x-atoll-scope", r#"{"namespace":"build"}"#)
            .body(Body::empty())
            .unwrap();
        if let Some(peer) = peer {
            request.extensions_mut().insert(ConnectInfo(peer));
        }
        let response = app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), status);
    }
}
