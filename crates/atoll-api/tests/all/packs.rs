//! Exercise public downloads across the publication boundary and body lifetime.
#![cfg(test)]

use std::{
    net::{Ipv4Addr, Ipv6Addr, SocketAddr},
    time::Duration,
};

use atoll_api::{
    Api,
    packs::{self, PackLimits},
};
use atoll_auth::Authenticator;
use atoll_content::ContentSet;
use atoll_ops::Registry;
use atoll_pack::{
    compiler::{
        CompileOptions, CompiledPack, LayerAssets, OptionalLayer, Overlay, Target, compile,
    },
    host::{CHUNK_SIZE, Delivery, PackHost},
};
use atoll_store::{BlobId, Storage, Store};
use atoll_types::{CallResponse, OperationId, ReleaseId};
use axum::{
    Router,
    body::{Body, to_bytes},
    extract::ConnectInfo,
    http::{Request, StatusCode, header, request::Builder},
    response::Response,
};
use futures_util::StreamExt;
use sha1::{Digest, Sha1};
use tokio::net::TcpListener;
use tower::ServiceExt;

const TARGET: Target = Target::Java26_4_1;

struct Fixture {
    store: Store,
    pack: CompiledPack,
    release: ReleaseId,
    path: String,
    _dir: tempfile::TempDir,
}

impl Fixture {
    fn stage(large: bool) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let mut overlay = Overlay::default();
        overlay.files.insert(
            "assets/demo/sounds.json".into(),
            br#"{"bell":{"sounds":[{"type":"event","name":"minecraft:block.bell.use"}]}}"#.to_vec(),
        );
        if large {
            // Incompressible bytes exercise the boundary between two blobs.
            let mut payload = vec![0; CHUNK_SIZE + 8192];
            blake3::Hasher::new().finalize_xof().fill(&mut payload);
            overlay.files.insert("assets/demo/data.bin".into(), payload);
        }
        let options = CompileOptions {
            overlays: &[overlay],
            layers: &[OptionalLayer {
                name: "audio".into(),
                dependencies: vec!["base".into()],
                assets: LayerAssets::Audio,
            }],
            ..CompileOptions::new(TARGET)
        };
        let pack = compile(&ContentSet::default(), store.blobs(), options).unwrap();
        let path = format!("/packs/{}.zip", pack.manifest.pack.blake3);
        let release = ReleaseId::generate();
        PackHost::new(store.clone())
            .stage("local", release, &pack)
            .unwrap();
        Self {
            store,
            pack,
            release,
            path,
            _dir: dir,
        }
    }

    fn publish(&self) -> PackHost {
        let host = PackHost::new(self.store.clone());
        host.publish("local", self.release, TARGET).unwrap();
        host
    }
}

async fn send(app: &Router, request: Builder) -> Response {
    app.clone()
        .oneshot(request.body(Body::empty()).unwrap())
        .await
        .unwrap()
}

#[tokio::test]
async fn only_published_packs_are_public_and_immutable() {
    let fixture = Fixture::stage(false);
    let app = Api::new(Registry::new(), fixture.store.clone()).router();
    let get = || Request::get(&fixture.path);
    let pending = send(&app, get()).await;
    assert_eq!(pending.status(), StatusCode::NOT_FOUND);
    fixture.publish();
    let digest = fixture.pack.manifest.pack.blake3;
    let etag = format!("\"{digest}\"");
    let response = send(&app, get()).await;
    assert_eq!(response.status(), StatusCode::OK);
    let headers = response.headers();
    assert_eq!(headers[header::ETAG], etag);
    assert_eq!(headers[header::CONTENT_TYPE], "application/zip");
    assert_eq!(headers[header::ACCEPT_RANGES], "bytes");
    assert_eq!(
        headers[header::CACHE_CONTROL],
        "public, max-age=31536000, immutable"
    );
    let size = fixture.pack.zip.len();
    assert_eq!(headers[header::CONTENT_LENGTH], size.to_string());
    let bytes = to_bytes(response.into_body(), size).await.unwrap();
    assert_eq!(bytes, fixture.pack.zip);
    assert_eq!(
        hex::encode(Sha1::digest(&bytes)),
        fixture.pack.manifest.sha1
    );
    assert_eq!(BlobId::digest(&bytes), digest);

    for tag in [etag.clone(), format!("\"older\", W/{etag}"), "*".to_owned()] {
        let cached = send(
            &app,
            get()
                .header(header::IF_NONE_MATCH, tag)
                .header(header::RANGE, "bytes=0-1"),
        )
        .await;
        assert_eq!(cached.status(), StatusCode::NOT_MODIFIED);
        assert_eq!(cached.headers()[header::ETAG], etag);
        assert_eq!(cached.headers()[header::CONTENT_LENGTH], size.to_string());
        assert!(to_bytes(cached.into_body(), 0).await.unwrap().is_empty());
    }
    let head = send(&app, Request::head(&fixture.path)).await;
    assert_eq!(head.status(), StatusCode::OK);
    assert_eq!(head.headers()[header::CONTENT_LENGTH], size.to_string());
    assert_eq!(head.headers()[header::ETAG], etag);
    assert!(to_bytes(head.into_body(), 0).await.unwrap().is_empty());

    for name in [
        String::new(),
        format!("{}.zip", BlobId::digest(b"absent")),
        format!("{}.zip", fixture.pack.manifest.registry.blake3),
        format!("{}.zip", digest.to_string().to_uppercase()),
        format!("{digest}.json"),
        "%FF.zip".to_owned(),
        "../blobs/object".to_owned(),
    ] {
        let response = send(
            &app,
            Request::get(format!("/packs/{name}")).header(header::IF_NONE_MATCH, "*"),
        )
        .await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert!(!response.headers().contains_key(header::ETAG));
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        assert!(to_bytes(response.into_body(), 0).await.unwrap().is_empty());
    }
}

#[tokio::test]
async fn real_http_client_downloads_and_revalidates_without_management_credentials() {
    let fixture = Fixture::stage(true);
    fixture.publish();
    let auth = Authenticator::new(fixture.store.clone());
    let password = OperationId::generate().to_string();
    auth.bootstrap("owner", "Owner", &password).unwrap();
    let session = auth.login("owner", &password, "fixture").unwrap();
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let origin = "https://studio.invalid";
    let app = Api::new(Registry::standard().unwrap(), fixture.store.clone())
        .with_origin(origin.into())
        .with_pack_host(base.parse().unwrap(), PackLimits::default())
        .router();
    let task = tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });
    let http = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();
    // Staff resolve the release. The Java client only gets the resulting offers.
    let csrf = hex::encode(blake3::derive_key(
        "atoll session csrf v1",
        session.token.as_bytes(),
    ));
    let operation = http
        .post(format!("{base}/v1/operations/pack.delivery"))
        .header(header::ORIGIN, origin)
        .header(header::COOKIE, format!("atoll_session={}", session.token))
        .header("x-atoll-csrf", csrf)
        .json(&serde_json::json!({"input": {"release": fixture.release}}))
        .send()
        .await
        .unwrap();
    assert_eq!(operation.status(), StatusCode::OK);
    let delivery = operation
        .json::<CallResponse<Delivery>>()
        .await
        .unwrap()
        .output;
    assert_eq!(delivery.packs.len(), 2);
    for (pack, expected) in delivery.packs.iter().zip(fixture.pack.zips()) {
        assert_eq!(pack.url, format!("{base}/packs/{}.zip", pack.digest));
        let full = http.get(&pack.url).send().await.unwrap();
        assert_eq!(full.status(), StatusCode::OK);
        let tag = full.headers()[header::ETAG].clone();
        let bytes = full.bytes().await.unwrap();
        assert_eq!(bytes, expected);
        assert_eq!(hex::encode(Sha1::digest(&bytes)), pack.sha1);
        let cached = http
            .get(&pack.url)
            .header(header::IF_NONE_MATCH, tag)
            .send()
            .await
            .unwrap();
        assert_eq!(cached.status(), StatusCode::NOT_MODIFIED);
        assert!(cached.bytes().await.unwrap().is_empty());
    }
    task.abort();
}

#[tokio::test]
async fn ranges_seek_across_chunks_and_respect_strong_validators() {
    let fixture = Fixture::stage(true);
    let app = packs::router(fixture.publish(), PackLimits::default());
    let get = || Request::get(&fixture.path);
    let size = fixture.pack.zip.len();
    assert!(size > CHUNK_SIZE + 1);
    // The address of a physical chunk can never select a partial archive.
    let chunk = BlobId::digest(&fixture.pack.zip[..CHUNK_SIZE]);
    let private = send(&app, Request::get(format!("/packs/{chunk}.zip"))).await;
    assert_eq!(private.status(), StatusCode::NOT_FOUND);
    let etag = format!("\"{}\"", fixture.pack.manifest.pack.blake3);
    for (spec, span) in [
        ("0-0".into(), 0..1),
        (
            format!("{}-{CHUNK_SIZE}", CHUNK_SIZE - 1),
            CHUNK_SIZE - 1..CHUNK_SIZE + 1,
        ),
        ("13-".into(), 13..size),
        ("-16".into(), size - 16..size),
        ("42-99999999999999999999999".into(), 42..size),
    ] {
        let response = send(
            &app,
            get()
                .header(header::RANGE, format!("bytes={spec}"))
                .header(header::IF_RANGE, &etag),
        )
        .await;
        assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
        let headers = response.headers();
        assert_eq!(headers[header::ETAG], etag);
        assert_eq!(
            headers[header::CONTENT_RANGE],
            format!("bytes {}-{}/{size}", span.start, span.end - 1)
        );
        assert_eq!(headers[header::CONTENT_LENGTH], span.len().to_string());
        let bytes = to_bytes(response.into_body(), span.len()).await.unwrap();
        assert_eq!(bytes, &fixture.pack.zip[span]);
    }
    for spec in ["-0".into(), "8-7".into(), format!("{size}-"), "bad".into()] {
        let response = send(&app, get().header(header::RANGE, format!("bytes={spec}"))).await;
        assert_eq!(response.status(), StatusCode::RANGE_NOT_SATISFIABLE);
        assert_eq!(
            response.headers()[header::CONTENT_RANGE],
            format!("bytes */{size}")
        );
    }
    for tag in [format!("W/{etag}"), "\"old\"".to_owned()] {
        let response = send(
            &app,
            get()
                .header(header::IF_RANGE, tag)
                .header(header::RANGE, "bytes=0-1"),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            to_bytes(response.into_body(), size).await.unwrap(),
            fixture.pack.zip
        );
    }
}

#[tokio::test]
async fn stream_limit_lasts_through_partial_reads_and_is_released_on_drop() {
    let fixture = Fixture::stage(true);
    let app = packs::router(
        fixture.publish(),
        PackLimits {
            concurrent: 1,
            ..PackLimits::default()
        },
    );
    let get = || Request::get(&fixture.path);
    let mut stream = send(&app, get()).await.into_body().into_data_stream();
    let first = stream.next().await.unwrap().unwrap();
    assert_eq!(first, &fixture.pack.zip[..CHUNK_SIZE]);
    assert_eq!(
        send(&app, get()).await.status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    drop(stream);
    let response = send(&app, get()).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        to_bytes(response.into_body(), fixture.pack.zip.len())
            .await
            .unwrap(),
        fixture.pack.zip
    );
    assert_eq!(send(&app, get()).await.status(), StatusCode::OK);
}

#[tokio::test]
async fn rate_limit_uses_socket_peer_across_ports_and_ignores_forwarding_headers() {
    let fixture = Fixture::stage(false);
    let app = packs::router(
        fixture.publish(),
        PackLimits {
            requests_per_minute: 1,
            ..PackLimits::default()
        },
    );
    let get = |peer: SocketAddr| Request::get(&fixture.path).extension(ConnectInfo(peer));
    let first = SocketAddr::from((Ipv4Addr::LOCALHOST, 1));
    let same = SocketAddr::from((Ipv4Addr::LOCALHOST, 2));
    let other = SocketAddr::from((Ipv6Addr::LOCALHOST, 1));
    assert_eq!(send(&app, get(first)).await.status(), StatusCode::OK);
    let limited = send(&app, get(same).header("x-forwarded-for", "other")).await;
    assert_eq!(limited.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(send(&app, get(other)).await.status(), StatusCode::OK);
}
