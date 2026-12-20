//! Exercise the public router in memory, including request extraction and error mapping.

#![cfg(test)]

use atoll_api::router;
use atoll_ops::{Context, Principal, Registry, SystemInfoOutput};
use atoll_types::{ApiError, ErrorCode};
use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode, header::CONTENT_TYPE},
};
use serde_json::{Value, json};
use tower::ServiceExt;

const LIST: &str = "/v1/operations";
const INFO: &str = "/v1/operations/system.info";

async fn send(app: Router, request: Request<Body>, status: StatusCode) -> Value {
    let response = app.oneshot(request).await.unwrap();
    assert_eq!(response.status(), status);
    assert_eq!(response.headers()[CONTENT_TYPE], "application/json");
    let bytes = to_bytes(response.into_body(), 64 * 1024).await.unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

fn post(path: &str, body: &'static str) -> Request<Body> {
    Request::post(path)
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from(body))
        .unwrap()
}

#[tokio::test]
async fn discover_and_call_system_info() {
    let registry = Registry::standard().unwrap();
    let expected = json!(
        registry
            .descriptors(&Context::local().principal)
            .collect::<Vec<_>>()
    );
    let app = router(registry);
    let list = Request::get(LIST).body(Body::empty()).unwrap();
    let catalog = send(app.clone(), list, StatusCode::OK).await;
    assert_eq!(catalog, expected);
    assert_eq!(catalog[0]["name"], "system.info");

    let request = post(INFO, r#"{"input":{},"mode":"dry_run"}"#);
    let info: SystemInfoOutput =
        serde_json::from_value(send(app, request, StatusCode::OK).await).unwrap();
    assert_eq!(info.version, env!("CARGO_PKG_VERSION"));
    assert_eq!(info.operation_count, 1);
}

#[tokio::test]
async fn middleware_context_controls_discovery_and_dispatch() {
    let app = router(Registry::standard().unwrap());
    let restricted = || Context::new(Principal::new("limited", ["unrelated.read"]));
    let list = Request::get(LIST)
        .extension(restricted())
        .body(Body::empty())
        .unwrap();
    assert_eq!(send(app.clone(), list, StatusCode::OK).await, json!([]));

    let mut request = post(INFO, r#"{"input":{}}"#);
    let ctx = restricted();
    let id = ctx.request_id;
    request.extensions_mut().insert(ctx);
    let response = send(app, request, StatusCode::FORBIDDEN).await;
    let error = serde_json::from_value::<ApiError>(response).unwrap();
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(error.details["trace_id"], json!(id));
}

#[tokio::test]
async fn registry_and_extractor_errors_use_the_same_redacted_envelope() {
    let app = router(Registry::standard().unwrap());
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
        let response = send(app.clone(), request, status).await;
        assert!(!response.to_string().contains("private-marker"));
        let error = serde_json::from_value::<ApiError>(response).unwrap();
        assert_eq!(error.code, code);
        assert!(error.details["trace_id"].is_string());
    }
}
