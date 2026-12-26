//! Exercise the router in memory, including request extraction and error mapping.
#![cfg(test)]

use atoll_api::{Api, Limits};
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
    fixture_with(registry, Limits::default())
}

fn fixture_with(registry: Registry, limits: Limits) -> (tempfile::TempDir, Router, String) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let auth = Authenticator::new(store.clone());
    let password = OperationId::generate().to_string();
    auth.bootstrap("owner", "Owner", &password).unwrap();
    let session = auth.login("owner", &password, "test").unwrap();
    let app = Api::new(registry, store)
        .with_origin(SITE.into())
        .with_limits(limits)
        .router();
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

/// Follow discovery cursors and return each page with its serialized size.
async fn discovery_pages(app: &Router, session: &str) -> Vec<(usize, Vec<OperationDescriptor>)> {
    let mut path = LIST.to_owned();
    let mut pages = Vec::new();
    loop {
        let request = Request::get(path).body(Body::empty()).unwrap();
        let (bytes, _) = send_bytes(app.clone(), session, request, StatusCode::OK).await;
        let page: Page<OperationDescriptor> = serde_json::from_slice(&bytes).unwrap();
        pages.push((bytes.len(), page.items));
        let Some(cursor) = page.next_cursor else {
            break;
        };
        path = format!("{LIST}?cursor={}", cursor.as_str());
    }
    pages
}

async fn discover(app: &Router, session: &str) -> (Vec<OperationDescriptor>, Vec<usize>) {
    let mut items = Vec::new();
    let mut sizes = Vec::new();
    for (bytes, page) in discovery_pages(app, session).await {
        sizes.push(bytes);
        items.extend(page);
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
async fn pre_dispatch_refusals_are_correlated_once_without_wire_values() {
    use atoll_ops::audit::{AuditRow, Outcome};
    use atoll_store::{ReadTransaction, Storage, Table};

    const ROWS: Table<u64, AuditRow> = Table::new("auth.audit_rows", 1);
    const EXPORT: &str = "/v1/operations/audit.export";
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let auth = Authenticator::new(store.clone());
    let password = OperationId::generate().to_string();
    let owner = auth
        .bootstrap("owner", "Owner", &password)
        .unwrap()
        .to_string();
    let session = auth.login("owner", &password, "test").unwrap();
    let app = Api::new(atoll_auth::registry().unwrap(), store.clone())
        .with_origin(SITE.into())
        .with_mcp(([127, 0, 0, 1], 23806).into(), true)
        .unwrap()
        .router();
    let cookie = format!("atoll_session={}", session.token);
    let marker = OperationId::generate().to_string();
    let csrf = hex::encode(blake3::derive_key(
        "atoll session csrf v1",
        session.token.as_bytes(),
    ));
    let staff = || {
        Request::post(EXPORT)
            .header(COOKIE, &cookie)
            .header(ORIGIN, SITE)
    };
    for (request, status, operation, actor) in [
        (
            Request::post(EXPORT),
            StatusCode::UNAUTHORIZED,
            "audit.export",
            "anonymous",
        ),
        (
            Request::post(format!("/v1/operations/{marker}")),
            StatusCode::UNAUTHORIZED,
            "rest.authorize",
            "anonymous",
        ),
        (
            staff(),
            StatusCode::FORBIDDEN,
            "audit.export",
            owner.as_str(),
        ),
        (
            staff()
                .header("x-atoll-csrf", &csrf)
                .header("x-atoll-confirm-plan", &marker),
            StatusCode::FORBIDDEN,
            "audit.export",
            owner.as_str(),
        ),
        (
            Request::post("/v1/mcp").header(ORIGIN, format!("https://{marker}.invalid")),
            StatusCode::FORBIDDEN,
            "mcp.authorize",
            "anonymous",
        ),
        (
            Request::post("/v1/mcp")
                .header("x-atoll-scope", r#"{"namespace":"testing"}"#)
                .header("authorization", format!("Bearer {marker}")),
            StatusCode::UNAUTHORIZED,
            "auth.authenticate",
            "anonymous",
        ),
    ] {
        let response = app
            .clone()
            .oneshot(
                request
                    .header(CONTENT_TYPE, "application/json")
                    .body(Body::from("{}"))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), status, "{operation}");
        let trace: OperationId = response.headers()["x-trace-id"]
            .to_str()
            .unwrap()
            .parse()
            .unwrap();
        store
            .read(|tx| {
                let mut rows = vec![];
                tx.visit(ROWS, |_, row| {
                    if row.value.request_id == trace {
                        rows.push(row.value);
                    }
                    Ok(())
                })?;
                assert_eq!(rows.len(), 1, "{operation}");
                assert_eq!(rows[0].actor, actor);
                assert_eq!(rows[0].operation, operation);
                assert_eq!(rows[0].outcome, Outcome::Denied);
                assert!(rows[0].metadata.request.is_none());
                let text = serde_json::to_string(&rows).unwrap();
                for value in [&marker, &session.token, &csrf] {
                    assert!(!text.contains(value));
                }
                Ok(())
            })
            .unwrap();
    }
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

fn names(items: &[OperationDescriptor]) -> Vec<String> {
    items.iter().map(|op| op.name.to_string()).collect()
}

async fn unpaged(registry: Registry) -> Vec<String> {
    let limits = Limits {
        page_size: usize::MAX,
        page_bytes: usize::MAX,
        ..Limits::default()
    };
    let (_dir, app, cookie) = fixture_with(registry, limits);
    let pages = discovery_pages(&app, &cookie).await;
    assert_eq!(pages.len(), 1);
    names(&pages[0].1)
}

#[tokio::test]
async fn discovery_cuts_pages_by_bytes() {
    let all = unpaged(Registry::standard().unwrap()).await;
    let budget = 16 * 1024;
    let limits = Limits {
        page_bytes: budget,
        ..Limits::default()
    };
    let (_dir, app, cookie) = fixture_with(Registry::standard().unwrap(), limits);
    let pages = discovery_pages(&app, &cookie).await;
    assert!(pages.len() > 1, "expected a byte cut, got one page");
    for (index, (bytes, items)) in pages.iter().enumerate() {
        assert!(!items.is_empty(), "discovery page {} is empty", index + 1);
        assert!(
            *bytes <= budget || items.len() == 1,
            "discovery page {} used {bytes} bytes for {} items, budget is {budget} bytes",
            index + 1,
            items.len(),
        );
    }
    let paged: Vec<_> = pages.iter().flat_map(|(_, items)| names(items)).collect();
    assert_eq!(paged, all);
    // The same catalog splits the same way on every walk.
    let again = discovery_pages(&app, &cookie).await;
    let sizes = |pages: &[(usize, Vec<OperationDescriptor>)]| -> Vec<usize> {
        pages.iter().map(|(_, items)| items.len()).collect()
    };
    assert_eq!(sizes(&again), sizes(&pages));
}

#[tokio::test]
async fn an_oversized_descriptor_gets_a_page_of_its_own() {
    let all = unpaged(Registry::standard().unwrap()).await;
    let (_dir, app, cookie) = fixture(Registry::standard().unwrap());
    let (items, _) = discover(&app, &cookie).await;
    let size = |op: &OperationDescriptor| serde_json::to_vec(op).unwrap().len();
    let largest = items.iter().max_by_key(|op| size(op)).unwrap();
    let budget = size(largest) - 1;
    let limits = Limits {
        page_bytes: budget,
        ..Limits::default()
    };
    let (_dir, app, cookie) = fixture_with(Registry::standard().unwrap(), limits);
    let pages = discovery_pages(&app, &cookie).await;
    let (bytes, alone) = pages
        .iter()
        .find(|(_, page)| page.iter().any(|op| op.name == largest.name))
        .unwrap();
    assert_eq!(alone.len(), 1);
    assert!(*bytes > budget);
    for (bytes, page) in &pages {
        assert!(!page.is_empty());
        assert!(*bytes <= budget || page.len() == 1);
    }
    let paged: Vec<_> = pages.iter().flat_map(|(_, items)| names(items)).collect();
    assert_eq!(paged, all);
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
