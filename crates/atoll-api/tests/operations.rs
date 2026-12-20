//! Exercise the router in memory, including request extraction and error mapping.
#![cfg(test)]

use atoll_api::Api;
use atoll_auth::Authenticator;
use atoll_ops::{Registry, SystemInfoOutput};
use atoll_store::Store;
use atoll_types::{ApiError, ErrorCode, OperationDescriptor, OperationId, Page};
use axum::{
    Router,
    body::{Body, Bytes, to_bytes},
    http::{
        Request, StatusCode,
        header::{CONTENT_TYPE, COOKIE, ORIGIN},
    },
};
use serde_json::{Value, json};
use tower::ServiceExt;

const LIST: &str = "/v1/operations";
const INFO: &str = "/v1/operations/system.info";
const SITE: &str = "https://studio.invalid";
const MAX_TEST_RESPONSE_BYTES: usize = 2 * 1024 * 1024;
const DISCOVERY_PAGE_BUDGET: usize = 512 * 1024;

fn fixture(registry: Registry) -> (tempfile::TempDir, Router, String) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let auth = Authenticator::new(store.clone());
    let password = OperationId::generate().to_string();
    auth.bootstrap("owner", "Owner", &password).unwrap();
    let session = auth.login("owner", &password, "test").unwrap();
    let app = Api::new(registry, store).with_origin(SITE.into()).router();
    (dir, app, session.token)
}

async fn send_bytes(
    app: Router,
    session: &str,
    mut request: Request<Body>,
    status: StatusCode,
) -> (Bytes, OperationId) {
    let headers = request.headers_mut();
    headers.insert(COOKIE, format!("atoll_session={session}").parse().unwrap());
    headers.insert(ORIGIN, SITE.parse().unwrap());
    let csrf = hex::encode(blake3::derive_key(
        "atoll session csrf v1",
        session.as_bytes(),
    ));
    headers.insert("x-atoll-csrf", csrf.parse().unwrap());
    let response = app.oneshot(request).await.unwrap();
    assert_eq!(response.status(), status);
    assert_eq!(response.headers()[CONTENT_TYPE], "application/json");
    let trace: OperationId = response.headers()["x-trace-id"]
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    let bytes = to_bytes(response.into_body(), MAX_TEST_RESPONSE_BYTES)
        .await
        .unwrap();
    (bytes, trace)
}

async fn send(app: Router, session: &str, request: Request<Body>, status: StatusCode) -> Value {
    let (bytes, trace) = send_bytes(app, session, request, status).await;
    let value: Value = serde_json::from_slice(&bytes).unwrap();
    if !status.is_success() {
        assert_eq!(value["details"]["trace_id"], json!(trace));
        assert!(value["details"]["guidance"].is_string());
    }
    value
}

async fn discover(app: &Router, session: &str) -> (Vec<OperationDescriptor>, Vec<usize>) {
    let mut path = LIST.to_owned();
    let mut items = Vec::new();
    let mut sizes = Vec::new();
    loop {
        let request = Request::get(path).body(Body::empty()).unwrap();
        let (bytes, _) = send_bytes(app.clone(), session, request, StatusCode::OK).await;
        let page: Page<OperationDescriptor> = serde_json::from_slice(&bytes).unwrap();
        sizes.push(bytes.len());
        items.extend(page.items);
        let Some(cursor) = page.next_cursor else {
            break;
        };
        path = format!("{LIST}?cursor={}", cursor.as_str());
    }
    let schema_bytes = |schema: fn(&OperationDescriptor) -> &Value| {
        items
            .iter()
            .map(|op| serde_json::to_vec(schema(op)).unwrap().len())
            .sum::<usize>()
    };
    eprintln!(
        "{} operations, page bytes {sizes:?}, input schemas {} bytes, output schemas {} bytes",
        items.len(),
        schema_bytes(|op| &op.input_schema),
        schema_bytes(|op| &op.output_schema),
    );
    (items, sizes)
}

fn post(path: &str, body: &'static str) -> Request<Body> {
    Request::post(path)
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from(body))
        .unwrap()
}

#[tokio::test]
async fn octopus_scan_does_not_refresh_credentials_or_persist_bad_input() {
    let (dir, app, session) = fixture(atoll_auth::registry().unwrap());
    let database = dir.path().join("atoll.redb");
    let snapshot = || blake3::hash(&std::fs::read(&database).unwrap());
    let before = snapshot();
    let csrf = Request::get("/v1/session/csrf")
        .body(Body::empty())
        .unwrap();
    send(app.clone(), &session, csrf, StatusCode::OK).await;
    let mut request = post(
        "/v1/operations/kraken.import.octopus.plan",
        r#"{"input":{}}"#,
    );
    request.headers_mut().insert(
        "x-atoll-scope",
        json!({"network":atoll_types::NetworkId::generate()})
            .to_string()
            .parse()
            .unwrap(),
    );
    send(app.clone(), &session, request, StatusCode::BAD_REQUEST).await;
    assert_eq!(snapshot(), before);
}

#[tokio::test]
async fn discovery_pages_stay_under_budget() {
    // Include control and identity operations, as on a running installation.
    let (_dir, app, cookie) = fixture(atoll_auth::registry().unwrap());
    let (items, sizes) = discover(&app, &cookie).await;
    assert!(!items.is_empty());
    for (index, bytes) in sizes.into_iter().enumerate() {
        assert!(
            bytes < DISCOVERY_PAGE_BUDGET,
            "discovery page {} used {bytes} bytes, budget is {DISCOVERY_PAGE_BUDGET} bytes",
            index + 1
        );
    }
}

#[tokio::test]
async fn discover_and_call_system_info() {
    let (_dir, app, cookie) = fixture(Registry::standard().unwrap());
    let (items, _) = discover(&app, &cookie).await;
    for name in [
        "system.info",
        "job.get",
        "job.list",
        "job.cancel",
        "map.list",
        "map.import",
    ] {
        assert!(items.iter().any(|entry| entry.name == name));
    }
    let request = post(INFO, r#"{"input":{},"mode":"dry_run"}"#);
    let response = send(app, &cookie, request, StatusCode::OK).await;
    let info: SystemInfoOutput = serde_json::from_value(response["output"].clone()).unwrap();
    assert_eq!(info.version, env!("CARGO_PKG_VERSION"));
    assert_eq!(info.operation_count, items.len());
}

#[tokio::test]
async fn registry_and_extractor_errors_use_the_same_redacted_envelope() {
    let (_dir, app, cookie) = fixture(Registry::standard().unwrap());
    for (request, status, code) in [
        (
            Request::get(INFO).body(Body::empty()).unwrap(),
            StatusCode::METHOD_NOT_ALLOWED,
            ErrorCode::InvalidInput,
        ),
        (
            post("/v1/operations/", "{}"),
            StatusCode::NOT_FOUND,
            ErrorCode::NotFound,
        ),
        (
            post("/v1/operations/%FF", "{}"),
            StatusCode::BAD_REQUEST,
            ErrorCode::InvalidInput,
        ),
        (
            post("/v1/operations/missing.operation", "{}"),
            StatusCode::NOT_FOUND,
            ErrorCode::NotFound,
        ),
        (
            post(INFO, r#"{"input":{"unknown":"private-marker"}}"#),
            StatusCode::BAD_REQUEST,
            ErrorCode::InvalidInput,
        ),
        (
            post(INFO, "{"),
            StatusCode::BAD_REQUEST,
            ErrorCode::InvalidInput,
        ),
        (
            post(INFO, "[]"),
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::InvalidInput,
        ),
        (
            post(INFO, r#"{"unused":0}"#),
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::InvalidInput,
        ),
        (
            post(INFO, r#"{"mode":"plan","mode":"dry_run"}"#),
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::InvalidInput,
        ),
        (
            post(INFO, r#"{"mode":"private-marker"}"#),
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::InvalidInput,
        ),
        (
            Request::post(INFO).body(Body::from("{}")).unwrap(),
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            ErrorCode::InvalidInput,
        ),
    ] {
        let response = send(app.clone(), &cookie, request, status).await;
        assert!(!response.to_string().contains("private-marker"));
        let error = serde_json::from_value::<ApiError>(response).unwrap();
        assert_eq!(error.code, code);
        assert!(error.details["trace_id"].is_string());
    }
}
