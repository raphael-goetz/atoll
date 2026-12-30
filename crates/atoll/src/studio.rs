//! Studio shares the management origin. Snapshot files at startup so requests
//! never touch the filesystem and a running index always keeps its own assets.

use std::{collections::BTreeMap, fs, io::Read, path::Path};

use atoll_types::{ApiError, ErrorCode};
use axum::{
    Router,
    body::Bytes,
    extract::{MatchedPath, Request},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    middleware::{Next, from_fn},
    response::IntoResponse,
    routing::get,
};

#[path = "assets.rs"]
mod assets;
#[path = "studio_gzip.rs"]
mod gzip;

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

#[derive(Clone)]
struct Asset {
    plain: Bytes,
    gzip: Option<Bytes>,
}

impl Asset {
    fn checked(plain: Bytes, gzip: Option<Bytes>) -> Result<Self, ApiError> {
        // Validate the exact same bytes as the immutable URL, including
        // the gzip trailer, without allocating a second copy of the WASM.
        if let Some(encoded) = &gzip {
            let mut reader = flate2::bufread::GzDecoder::new(encoded.as_ref());
            let mut buffer = [0; 8192];
            for chunk in plain.chunks(buffer.len()) {
                let part = &mut buffer[..chunk.len()];
                reader.read_exact(part).map_err(|_| unavailable())?;
                if part != chunk {
                    return Err(unavailable());
                }
            }
            if reader.read(&mut buffer).map_err(|_| unavailable())? != 0
                || !reader.into_inner().is_empty()
            {
                return Err(unavailable());
            }
        }
        Ok(Self { plain, gzip })
    }
}

// An explicit gzip preference takes precedence over a wildcard, including
// when they arrive on separate header lines.
fn accepts_gzip(headers: &HeaderMap) -> bool {
    let mut wildcard = None;
    let mut gzip = None;
    for token in headers
        .get_all(header::ACCEPT_ENCODING)
        .iter()
        .filter_map(|line| line.to_str().ok())
        .flat_map(|line| line.split(','))
    {
        let mut fields = token.split(';').map(str::trim);
        let encoding = fields.next().unwrap_or_default();
        let entry = if encoding.eq_ignore_ascii_case("gzip") {
            &mut gzip
        } else if encoding == "*" {
            &mut wildcard
        } else {
            continue;
        };
        let allowed = fields.next().is_none_or(|parameter| {
            let Some((key, value)) = parameter.split_once('=') else {
                return false;
            };
            if !key.trim().eq_ignore_ascii_case("q") {
                return false;
            }
            let value = value.trim();
            let (whole, digits) = value.split_once('.').unwrap_or((value, ""));
            digits.len() <= 3
                && digits.bytes().all(|d| d.is_ascii_digit())
                && match whole {
                    "1" => digits.bytes().all(|d| d == b'0'),
                    "0" => digits.bytes().any(|d| d != b'0'),
                    _ => false,
                }
        }) && fields.next().is_none();
        *entry = Some(entry.unwrap_or(true) && allowed);
    }
    gzip.or(wildcard).unwrap_or(false)
}

// Only the index varies by preference. Precompute the explicit choices so
// the browser can paint the right canvas before fetching the WASM. Missing,
// unknown and ambiguous cookies all use the default dark palette.
#[derive(Clone)]
struct ThemedIndex {
    light: Asset,
    dark: Asset,
    system: Asset,
}

impl ThemedIndex {
    fn new(index: &Asset, files: &BTreeMap<String, Bytes>) -> Result<Self, ApiError> {
        let html = std::str::from_utf8(&index.plain).map_err(|_| unavailable())?;
        // xtask emits root-relative, double-quoted URLs for the entry
        // module, stylesheet, WASM and module preloads.
        for field in html.split('"') {
            if let Some(name) = field.strip_prefix('/')
                && name.starts_with("studio-")
                && !files.contains_key(name)
            {
                return Err(unavailable());
            }
        }
        let themed = |theme: &str| -> Result<Asset, ApiError> {
            let plain = html.replacen("<html", &format!("<html data-theme=\"{theme}\""), 1);
            let gzip = if index.gzip.is_some() {
                gzip::smaller(plain.as_bytes())
                    .map_err(|_| unavailable())?
                    .map(Bytes::from)
            } else {
                None
            };
            Ok(Asset {
                plain: plain.into(),
                gzip,
            })
        };
        Ok(Self {
            system: themed("system")?,
            light: themed("light")?,
            dark: themed("dark")?,
        })
    }

    fn select(&self, headers: &HeaderMap) -> Option<&Asset> {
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

/// A person who typed an address or followed a link. Programs and everything
/// under /v1 get the errors of the API.
fn unknown_page(request: &Request) -> bool {
    let path = request.uri().path();
    request.method() == Method::GET
        && request.extensions().get::<MatchedPath>().is_none()
        && path != "/v1"
        && !path.starts_with("/v1/")
        && request
            .headers()
            .get_all(header::ACCEPT)
            .iter()
            .filter_map(|line| line.to_str().ok())
            .flat_map(|line| line.split([',', ';']))
            .any(|kind| kind.trim().eq_ignore_ascii_case("text/html"))
}

/// Load Studio for one origin. The result adds its pages and files to the API.
pub(super) fn load(
    origin: String,
    dir: Option<&Path>,
) -> Result<impl FnOnce(Router) -> Router, ApiError> {
    let mut router = Router::new();
    let mut index = None;
    // Some browsers require an explicit WebSocket origin in addition to 'self'.
    let websocket = origin.replacen("http", "ws", 1);
    let policy = HeaderValue::from_str(&format!(
        "default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self'; \
         img-src 'self'; font-src 'self'; connect-src 'self' {websocket}; \
         base-uri 'none'; form-action 'self'; frame-ancestors 'none'"
    ))
    .map_err(|_| unavailable())?;

    let files: BTreeMap<_, _> = bundle(dir)?.into_iter().collect();
    for (name, plain) in files.iter().filter(|(name, _)| !name.ends_with(".gz")) {
        let mime = assets::content_type(name).ok_or_else(unavailable)?;
        let data = Asset::checked(plain.clone(), files.get(&format!("{name}.gz")).cloned())?;
        let mut headers = HeaderMap::new();
        let mut themes = None;
        let cache = if name == "index.html" {
            headers.insert(
                header::VARY,
                HeaderValue::from_static("Cookie, Accept-Encoding"),
            );
            themes = Some(ThemedIndex::new(&data, &files)?);
            "no-cache"
        } else {
            headers.insert(header::VARY, HeaderValue::from_static("Accept-Encoding"));
            if !name.starts_with(&format!("studio-{}.", blake3::hash(plain))) {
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
        let answer = move |request: HeaderMap| {
            let mut origins = request.get_all(header::ORIGIN).iter();
            let denied =
                origins.next().is_some_and(|o| o != origin.as_str()) || origins.next().is_some();
            let selected = themes
                .as_ref()
                .and_then(|index| index.select(&request))
                .unwrap_or(&data);
            let mut response_headers = headers.clone();
            let bytes = if let Some(encoded) = &selected.gzip
                && accepts_gzip(&request)
            {
                response_headers.insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
                encoded
            } else {
                &selected.plain
            };
            let body = (response_headers, bytes.clone());
            async move {
                if denied {
                    StatusCode::FORBIDDEN.into_response()
                } else {
                    body.into_response()
                }
            }
        };
        let asset = get(answer.clone());
        // Register only known Studio routes. The API keeps its protected
        // fallback for programs, with its no-store policy.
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
                "/settings/joining",
                "/settings/team",
                "/settings/parts",
                "/parts/{address}",
                "/recipes/{recipe}",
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
            index = Some(answer);
        }
        router = router.route(&format!("/{name}"), asset);
    }
    Ok(move |api: Router| {
        let router = api.merge(router);
        let Some(index) = index else {
            return router;
        };
        // Studio itself says that the page doesn't exist.
        router.layer(from_fn(move |request: Request, next: Next| {
            let index = index.clone();
            async move {
                if !unknown_page(&request) {
                    return next.run(request).await;
                }
                let mut page = index(request.headers().clone()).await;
                if page.status().is_success() {
                    *page.status_mut() = StatusCode::NOT_FOUND;
                }
                page
            }
        }))
    })
}
