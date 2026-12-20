//! Studio shares the management origin. Snapshot files at startup so requests
//! never touch the filesystem and a running index always keeps its own assets.

use std::{fs, path::Path};

use atoll_api::Api;
use atoll_types::{ApiError, ErrorCode};
use axum::{
    Router,
    body::Bytes,
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::IntoResponse,
    routing::get,
};

#[path = "assets.rs"]
mod assets;

fn unavailable() -> ApiError {
    ApiError::new(
        ErrorCode::Unavailable,
        "Cannot load the Studio bundle. Run `cargo xtask studio` or check --studio-dir",
    )
}

fn bundle(dir: Option<&Path>) -> Result<Vec<(String, Bytes)>, ApiError> {
    #[cfg(feature = "embed-studio")]
    if dir.is_none() {
        const FILES: &[(&str, &[u8])] = include!(concat!(env!("OUT_DIR"), "/studio.rs"));
        return Ok(FILES
            .iter()
            .map(|&(name, data)| (name.to_owned(), Bytes::from_static(data)))
            .collect());
    }

    // Existing API-only deployments work without a Studio build. An explicitly
    // requested bundle must always exist.
    let default = Path::new("target/studio");
    if dir.is_none() && !default.try_exists().map_err(|_| unavailable())? {
        return Ok(Vec::new());
    }
    let dir = dir.unwrap_or(default);
    assets::names(dir)
        .map_err(|_| unavailable())?
        .into_iter()
        .map(|name| {
            let data = fs::read(dir.join(&name)).map_err(|_| unavailable())?;
            Ok((name, Bytes::from(data)))
        })
        .collect()
}

pub(super) fn router(api: Api, origin: String, dir: Option<&Path>) -> Result<Router, ApiError> {
    let mut router = api.with_origin(origin.clone()).router();
    // Some browsers require an explicit WebSocket origin in addition to 'self'.
    let websocket = origin.replacen("http", "ws", 1);
    let policy = HeaderValue::from_str(&format!(
        "default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self'; \
         img-src 'self'; font-src 'self'; connect-src 'self' {websocket}; \
         base-uri 'none'; form-action 'self'; frame-ancestors 'none'"
    ))
    .map_err(|_| unavailable())?;

    for (name, data) in bundle(dir)? {
        let mime = assets::content_type(&name).ok_or_else(unavailable)?;
        let cache = if name == "index.html" {
            "no-cache"
        } else {
            if !name.starts_with(&format!("studio-{}.", blake3::hash(&data))) {
                return Err(unavailable());
            }
            "public, max-age=31536000, immutable"
        };
        let mut headers = HeaderMap::new();
        headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
        headers.insert(header::CONTENT_SECURITY_POLICY, policy.clone());
        headers.insert(
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        );
        // Preserve the browser Origin on same-origin POSTs. A "no-referrer"
        // policy can serialize it as null, which the API correctly rejects.
        headers.insert(
            header::REFERRER_POLICY,
            HeaderValue::from_static("same-origin"),
        );
        headers.insert(
            "cross-origin-resource-policy",
            HeaderValue::from_static("same-origin"),
        );
        let origin = origin.clone();
        let asset = get(move |request: HeaderMap| {
            let mut origins = request.get_all(header::ORIGIN).iter();
            let denied =
                origins.next().is_some_and(|o| o != origin.as_str()) || origins.next().is_some();
            let body = (headers.clone(), data.clone());
            async move {
                if denied {
                    StatusCode::FORBIDDEN.into_response()
                } else {
                    body.into_response()
                }
            }
        });
        // Register only known Studio routes. The API keeps its protected
        // fallback, including errors under /v1 and its no-store policy.
        if name == "index.html" {
            for path in ["/", "/overview", "/operations", "/operations/{name}"] {
                router = router.route(path, asset.clone());
            }
        }
        router = router.route(&format!("/{name}"), asset);
    }
    Ok(router)
}
