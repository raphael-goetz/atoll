//! Studio shares the management origin. Snapshot files at startup so requests
//! never touch the filesystem and a running index always keeps its own assets.

use std::{fs, path::Path};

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

// Only the index varies by preference. Precompute the explicit choices so
// the browser can paint the right canvas before fetching the WASM. Missing,
// unknown and ambiguous cookies all use the default dark palette.
#[derive(Clone)]
struct ThemedIndex {
    light: Bytes,
    dark: Bytes,
    system: Bytes,
}

impl ThemedIndex {
    fn new(index: &[u8]) -> Result<Self, ApiError> {
        let html = std::str::from_utf8(index).map_err(|_| unavailable())?;
        Ok(Self {
            system: html
                .replacen("<html", "<html data-theme=\"system\"", 1)
                .into(),
            light: html
                .replacen("<html", "<html data-theme=\"light\"", 1)
                .into(),
            dark: html
                .replacen("<html", "<html data-theme=\"dark\"", 1)
                .into(),
        })
    }

    fn select(&self, headers: &HeaderMap) -> Option<&Bytes> {
        let mut choices = headers
            .get_all(header::COOKIE)
            .iter()
            .filter_map(|line| line.to_str().ok())
            .flat_map(|line| line.split(';'))
            .filter_map(|pair| pair.trim().strip_prefix("atoll_theme="));
        match (choices.next(), choices.next()) {
            (Some("light"), None) => Some(&self.light),
            (Some("dark"), None) => Some(&self.dark),
            (Some("system"), None) => Some(&self.system),
            _ => None,
        }
    }
}

pub(super) fn router(
    mut router: Router,
    origin: String,
    dir: Option<&Path>,
) -> Result<Router, ApiError> {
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
        let mut headers = HeaderMap::new();
        let mut themes = None;
        let cache = if name == "index.html" {
            headers.insert(header::VARY, HeaderValue::from_static("Cookie"));
            themes = Some(ThemedIndex::new(&data)?);
            "no-cache"
        } else {
            if !name.starts_with(&format!("studio-{}.", blake3::hash(&data))) {
                return Err(unavailable());
            }
            "public, max-age=31536000, immutable"
        };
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
            let selected = themes
                .as_ref()
                .and_then(|index| index.select(&request))
                .unwrap_or(&data);
            let body = (headers.clone(), selected.clone());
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
            for path in [
                "/",
                "/overview",
                "/insights",
                "/queues",
                "/machines",
                "/games",
                "/games/{key}",
                "/chat",
                "/players/live",
                "/players",
                "/support",
                "/reports",
                "/settings",
                "/settings/appearance",
                "/settings/team",
                "/settings/networks",
                "/settings/tern",
                "/settings/integrations",
                "/settings/retention",
                "/groups",
                "/groups/{group}",
                "/groups/{group}/instances/{instance}",
                "/operations",
                "/operations/{name}",
                "/maps",
                "/maps/{map}/{branch}/{revision}",
            ] {
                router = router.route(path, asset.clone());
            }
        }
        router = router.route(&format!("/{name}"), asset);
    }
    Ok(router)
}
