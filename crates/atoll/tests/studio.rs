//! Exercise the same Studio + API router as the executable on a real listener.

#![cfg(test)]

#[path = "../src/studio.rs"]
mod studio;
mod support;

use std::{
    fs,
    io::{Read, Write},
    net::{Ipv4Addr, SocketAddr},
    path::Path,
    time::Duration,
};

use atoll_api::Api;
use atoll_auth::Authenticator;
use atoll_store::Store;
use atoll_types::{NetworkId, OperationId};
use reqwest::{Client, StatusCode};
use serde_json::{Value, json};
use tokio::net::TcpListener;

#[cfg(feature = "embed-studio")]
#[tokio::test]
async fn packaged_studio_and_api_share_a_listener() {
    // Requires the real release bundle produced by cargo xtask studio.
    check_host(None).await;
}

#[test]
fn studio_refuses_an_index_from_another_build() {
    let dir = tempfile::tempdir().unwrap();
    let js = support::studio_fixture(dir.path());
    let load = || studio::load("https://example.test".into(), Some(dir.path()));
    assert!(load().is_ok());
    fs::remove_file(dir.path().join(js)).unwrap();
    let other = b" ";
    let name = format!("studio-{}.js", blake3::hash(other));
    fs::write(dir.path().join(name), other).unwrap();
    assert!(load().is_err());
}

#[tokio::test]
async fn development_directory_and_api_share_a_listener() {
    // Keep the default native test gate independent of the WASM toolchain.
    let dir = tempfile::tempdir().unwrap();
    let js = support::studio_fixture(dir.path());
    fs::write(dir.path().join("other.js"), []).unwrap();
    for file in fs::read_dir(dir.path()).unwrap() {
        let path = file.unwrap().path();
        let source = fs::read(&path).unwrap();
        let mut writer = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        writer.write_all(&source).unwrap();
        let gzip = writer.finish().unwrap();
        if gzip.len() < source.len() {
            fs::write(path.with_added_extension("gz"), gzip).unwrap();
        }
    }
    check_host(Some(dir.path())).await;

    // An immutable URL cannot be used to serve different bytes.
    let invalid = || studio::load("https://example.test".into(), Some(dir.path())).is_err();
    let stale = dir.path().join(format!("{js}.gz"));
    fs::copy(dir.path().join("index.html.gz"), &stale).unwrap();
    assert!(invalid());
    fs::remove_file(stale).unwrap();
    fs::write(dir.path().join(js), b"changed").unwrap();
    assert!(invalid());
}

async fn check_host(dir: Option<&Path>) {
    let data = tempfile::tempdir().unwrap();
    let store = Store::open(data.path()).unwrap();
    let password = OperationId::generate().to_string();
    Authenticator::new(store.clone())
        .bootstrap("owner", "Owner", &password)
        .unwrap();
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let api = Api::new(atoll_auth::registry().unwrap(), store).with_origin(base.clone());
    let studio = studio::load(base.clone(), dir).unwrap();
    let router = studio(api.router());
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            router.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });
    let http = Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap();
    check_assets(&http, &base).await;

    let login = |body: Value| {
        http.post(format!("{base}/v1/operations/auth.login"))
            .header("origin", &base)
            .json(&body)
    };
    let input = json!({"handle":"owner","password":password});
    let plan = login(json!({"mode":"plan","input":input}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    let result = login(json!({"mode":"apply","input":input,"plan_id":plan["output"]["plan_id"]}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(result.headers()["cache-control"], "no-store");
    let cookie = result.headers()["set-cookie"].to_str().unwrap().to_owned();
    for attribute in ["Path=/v1", "HttpOnly", "SameSite=Strict"] {
        assert!(cookie.contains(attribute));
    }
    assert!(
        result.json::<Value>().await.unwrap()["output"]
            .get("token")
            .is_none()
    );
    let session = cookie
        .split(';')
        .next()
        .unwrap()
        .strip_prefix("atoll_session=")
        .unwrap();
    let client = atoll_client::Client::new(&base).unwrap().cookie(session);
    client
        .read::<Value>("system.info", &json!({}))
        .await
        .unwrap();
    let name = "role.create";
    let mut stream = client.events(name, 0).await.unwrap();
    let role = json!({"name":"studio-reader","capabilities":["system.read"]});
    client.dry_run(name, &role).await.unwrap();
    let plan = client.plan(name, &role).await.unwrap();
    client
        .clone()
        .confirm(&plan.digest)
        .apply::<Value>(name, &role, plan.plan_id, None)
        .await
        .unwrap();
    let event = tokio::time::timeout(Duration::from_secs(5), stream.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(event.operation, name);
    drop(stream);

    let plan = client.plan("auth.logout", &json!({})).await.unwrap();
    client
        .apply::<Value>("auth.logout", &json!({}), plan.plan_id, None)
        .await
        .unwrap();
    assert_eq!(
        client.discover().await.unwrap_err().code,
        atoll_types::ErrorCode::Unauthorized
    );
    server.abort();
}

/// One loadable address for every page the Studio router declares. A page the
/// host does not serve works from a link and fails on reload.
fn declared_pages() -> Vec<String> {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../atoll-studio/src/main.rs");
    let source = fs::read_to_string(source).unwrap();
    source
        .lines()
        .filter_map(|line| line.trim().strip_prefix("#[route(\""))
        // The page for every other address has none of its own.
        .filter(|line| !line.contains(":.."))
        .map(|line| {
            let path = line.split(['"', '?']).next().unwrap();
            let parts = path.split('/').map(|part| match part {
                // Operation names are the one parameter with a stricter form.
                ":name" => "system.info",
                part if part.starts_with(':') => "example",
                part => part,
            });
            parts.collect::<Vec<_>>().join("/")
        })
        .collect()
}

async fn check_assets(http: &Client, base: &str) {
    let response = http.get(base).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let headers = response.headers();
    assert_eq!(headers["content-type"], "text/html; charset=utf-8");
    assert_eq!(headers["cache-control"], "no-cache");
    assert_eq!(headers["vary"], "Cookie, Accept-Encoding");
    assert!(!headers.contains_key("content-encoding"));
    assert_eq!(headers["referrer-policy"], "same-origin");
    assert_eq!(headers["cross-origin-resource-policy"], "same-origin");
    let csp = headers["content-security-policy"].to_str().unwrap();
    assert!(csp.contains("script-src 'self' 'wasm-unsafe-eval'"));
    assert!(csp.contains("default-src 'none'") && csp.contains("frame-ancestors 'none'"));
    assert!(csp.contains(&base.replacen("http", "ws", 1)));
    assert!(!csp.contains("'unsafe-inline'") && !csp.contains("'unsafe-eval'"));
    let csp = csp.to_owned();
    let html = response.text().await.unwrap();
    assert!(html.contains("<html lang=\"en\">"));
    let scoped = format!("?network={}", NetworkId::generate());
    for route in [
        "/",
        "/index.html",
        "/overview",
        "/queues",
        "/insights",
        "/games",
        "/chat",
        "/players/live",
        "/players",
        "/support",
        "/settings/joining",
        "/settings/tern",
        "/settings/integrations",
        "/settings/retention",
        "/groups",
        "/groups/example",
        "/groups/example/instances/replica",
        "/maps",
        "/maps/example/main/revision",
        "/operations",
        "/operations/system.info",
        "/operations/player.lookup",
        "/operations/unknown.name",
    ] {
        for query in ["", scoped.as_str()] {
            let response = http
                .get(format!("{base}{route}{query}"))
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(response.headers()["cache-control"], "no-cache");
            assert_eq!(response.text().await.unwrap(), html);
        }
    }
    let pages = declared_pages();
    assert!(pages.len() > 10, "no routes found in the Studio source");
    let mut missing = Vec::new();
    for page in pages {
        let response = http.get(format!("{base}{page}")).send().await.unwrap();
        if response.status() != StatusCode::OK || response.text().await.unwrap() != html {
            missing.push(page);
        }
    }
    assert!(
        missing.is_empty(),
        "add these Studio pages to the host list in crates/atoll/src/studio.rs: {missing:?}"
    );
    for (cookies, choice) in [
        ("other=1; atoll_theme=light", Some("light")),
        ("atoll_theme=dark; other=1", Some("dark")),
        ("atoll_theme=system", Some("system")),
        ("atoll_theme=invalid", None),
        ("atoll_theme=dark; atoll_theme=light", None),
    ] {
        let response = http
            .get(format!("{base}/operations/player.lookup{scoped}"))
            .header("cookie", cookies)
            .send()
            .await
            .unwrap();
        assert_eq!(response.headers()["vary"], "Cookie, Accept-Encoding");
        assert_eq!(response.headers()["cache-control"], "no-cache");
        assert_eq!(response.headers()["content-security-policy"], csp);
        let expected = choice.map_or_else(
            || html.clone(),
            |theme| html.replacen("<html", &format!("<html data-theme=\"{theme}\""), 1),
        );
        assert_eq!(response.text().await.unwrap(), expected);
        let response = http
            .get(base)
            .header("cookie", cookies)
            .header("accept-encoding", "br, gzip")
            .send()
            .await
            .unwrap();
        assert_eq!(response.headers()["content-encoding"], "gzip");
        assert_eq!(response.headers()["vary"], "Cookie, Accept-Encoding");
        assert_eq!(response.headers()["cache-control"], "no-cache");
        assert_eq!(
            unpacked(&response.bytes().await.unwrap()),
            expected.as_bytes()
        );
    }
    let mut types = Vec::new();
    for path in html.split('"').filter(|s| s.starts_with("/studio-")) {
        let response = http
            .get(format!("{base}{path}"))
            .header("origin", base)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let extension = path.rsplit_once('.').unwrap().1;
        let mime = match extension {
            "css" => "text/css; charset=utf-8",
            "js" => "text/javascript; charset=utf-8",
            "wasm" => "application/wasm",
            other => panic!("unexpected asset type {other}"),
        };
        assert_eq!(response.headers()["content-type"], mime);
        assert_eq!(response.headers()["vary"], "Accept-Encoding");
        assert!(!response.headers().contains_key("content-encoding"));
        assert_eq!(response.headers()["x-content-type-options"], "nosniff");
        assert_eq!(
            response.headers()["cache-control"],
            "public, max-age=31536000, immutable"
        );
        let bytes = response.bytes().await.unwrap();
        assert_eq!(
            path,
            format!("/studio-{}.{extension}", blake3::hash(&bytes))
        );
        if extension == "wasm" {
            assert!(bytes.starts_with(b"\0asm"));
            check_encoding(http, &format!("{base}{path}"), &bytes).await;
        }
        types.push(extension);
    }
    for extension in ["js", "css", "wasm"] {
        assert!(types.contains(&extension));
    }
    for route in [
        "/other.js",
        "/index.html.gz",
        "/v1/operations",
        "/v1/unknown",
        "/v1/queues",
        "/queues/other",
        "/groups/example/other",
        "/groups/example/instances",
        "/groups/example/instances/replica/other",
    ] {
        let url = format!("{base}{route}");
        let response = http.get(&url).send().await.unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(response.headers()["cache-control"], "no-store");
        // Studio tells a person that the page doesn't exist.
        let browser = "text/html,application/xhtml+xml,*/*;q=0.8";
        let response = http.get(&url).header("accept", browser).send().await;
        let response = response.unwrap();
        if route.starts_with("/v1/") {
            assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
            assert_eq!(response.headers()["cache-control"], "no-store");
        } else {
            assert_eq!(response.status(), StatusCode::NOT_FOUND);
            assert_eq!(response.headers()["cache-control"], "no-cache");
            assert_eq!(response.headers()["content-security-policy"], csp);
            assert_eq!(response.text().await.unwrap(), html);
        }
        let response = http.post(&url).header("accept", browser).send().await;
        let error: Value = response.unwrap().json().await.unwrap();
        assert!(error["code"].is_string());
    }
    let denied = http
        .get(base)
        .header("origin", "https://other.test")
        .send()
        .await
        .unwrap();
    assert_eq!(denied.status(), StatusCode::FORBIDDEN);
}

fn unpacked(data: &[u8]) -> Vec<u8> {
    let mut plain = Vec::new();
    flate2::read::GzDecoder::new(data)
        .read_to_end(&mut plain)
        .unwrap();
    plain
}

async fn check_encoding(http: &Client, url: &str, plain: &[u8]) {
    for accept in ["gzip;q=0", "*;q=1, GZIP; q=0.000", "br"] {
        let response = http
            .get(url)
            .header("accept-encoding", accept)
            .send()
            .await
            .unwrap();
        assert!(!response.headers().contains_key("content-encoding"));
        assert_eq!(response.bytes().await.unwrap().as_ref(), plain);
    }
    let response = http
        .get(url)
        .header("accept-encoding", "br, gzip;q=0.8")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()["content-type"], "application/wasm");
    assert_eq!(response.headers()["content-encoding"], "gzip");
    assert_eq!(
        response.headers()["cache-control"],
        "public, max-age=31536000, immutable"
    );
    assert_eq!(response.headers()["vary"], "Accept-Encoding");
    let compressed = response.bytes().await.unwrap();
    assert!(compressed.len() < plain.len());
    assert_eq!(unpacked(&compressed), plain);
    let head = http
        .head(url)
        .header("accept-encoding", "gzip")
        .send()
        .await
        .unwrap();
    assert_eq!(head.status(), StatusCode::OK);
    assert_eq!(head.headers()["content-encoding"], "gzip");
    assert_eq!(
        head.headers()["content-length"],
        compressed.len().to_string()
    );
    assert!(head.bytes().await.unwrap().is_empty());
}
