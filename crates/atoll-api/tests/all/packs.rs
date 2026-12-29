//! Exercise public downloads across the publication boundary and body lifetime.
#![cfg(test)]

use std::{
    net::{Ipv4Addr, Ipv6Addr, SocketAddr},
    time::Duration,
};

use atoll_api::{
    Api,
    packs::{self, PackLimits, PublicLimits},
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
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    time::{sleep, timeout},
};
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

const WAIT: Duration = Duration::from_secs(20);

/// The listener for other computers, with the budgets of one test.
async fn open(host: PackHost, limits: PublicLimits) -> SocketAddr {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(packs::serve_public(listener, host, limits));
    address
}

/// Everything the listener answers to these bytes until it closes. Closing on
/// a client that still sends can also reset the connection.
async fn exchange(address: SocketAddr, request: &[u8]) -> Vec<u8> {
    let mut stream = TcpStream::connect(address).await.unwrap();
    let _ = stream.write_all(request).await;
    drain(&mut stream).await
}

async fn drain(stream: &mut TcpStream) -> Vec<u8> {
    let mut answer = Vec::new();
    let _ = timeout(WAIT, stream.read_to_end(&mut answer))
        .await
        .expect("the listener keeps the connection open");
    answer
}

#[tokio::test]
async fn the_public_listener_serves_published_packs_and_nothing_else() {
    let fixture = Fixture::stage(true);
    let host = PackHost::new(fixture.store.clone());
    let address = open(host, PublicLimits::default()).await;
    let ask = async |method: &str, path: &str| {
        let request = format!("{method} {path} HTTP/1.1\r\nHost: play.example.org\r\n\r\n");
        let answer = exchange(address, request.as_bytes()).await;
        let end = answer.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        let head = String::from_utf8(answer[..end].to_vec()).unwrap();
        assert!(head.to_lowercase().contains("connection: close"), "{head}");
        (head, answer[end + 4..].to_vec())
    };
    let (head, body) = ask("GET", &fixture.path).await;
    assert!(head.starts_with("HTTP/1.1 404"), "not published: {head}");
    assert!(body.is_empty());

    fixture.publish();
    let (head, body) = ask("GET", &fixture.path).await;
    assert!(head.starts_with("HTTP/1.1 200"), "{head}");
    assert_eq!(body, fixture.pack.zip);
    let (head, body) = ask("HEAD", &fixture.path).await;
    assert!(head.starts_with("HTTP/1.1 200"), "{head}");
    assert!(head.contains(&format!("content-length: {}", fixture.pack.zip.len())));
    assert!(body.is_empty());

    let unknown = format!("/packs/{}.zip", BlobId::digest(b"absent"));
    let registry = format!("/packs/{}.zip", fixture.pack.manifest.registry.blake3);
    let inside = format!("/packs/../..{}", fixture.path);
    for path in [
        "/",
        "/packs",
        "/packs/",
        "/index.html",
        "/v1/operations",
        "/v1/openapi.json",
        "/v1/mcp",
        "/v1/events",
        "/health",
        "/metrics",
        "/packs/../v1/operations",
        "/packs/%2e%2e/v1/operations",
        &unknown,
        &registry,
        &inside,
    ] {
        let (head, body) = ask("GET", path).await;
        assert!(head.starts_with("HTTP/1.1 404"), "{path}: {head}");
        assert!(body.is_empty(), "{path}");
    }
    for method in ["POST", "PUT", "DELETE", "PATCH", "OPTIONS", "TRACE", "BREW"] {
        for path in [fixture.path.as_str(), "/v1/operations"] {
            let (head, body) = ask(method, path).await;
            assert!(head.starts_with("HTTP/1.1 405"), "{method} {path}: {head}");
            assert!(body.is_empty());
        }
    }
}

/// HTTP/2 puts many requests into one connection, and its client decides when
/// each answer may flow. The limits would count all of that as one.
#[tokio::test]
async fn one_connection_cannot_hold_several_downloads() {
    let fixture = Fixture::stage(true);
    let limits = PublicLimits {
        connections: 2,
        ..PublicLimits::default()
    };
    let address = open(fixture.publish(), limits).await;
    let mut many = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n".to_vec();
    // SETTINGS: no byte of a body until the client asks for it.
    many.extend([0, 0, 6, 4, 0, 0, 0, 0, 0, 0, 4, 0, 0, 0, 0]);
    let length = u8::try_from(fixture.path.len()).unwrap();
    for stream in [1u32, 3] {
        // HEADERS: GET, http and the path, with the end of headers and stream.
        many.extend([0, 0, length + 4, 1, 5]);
        many.extend(stream.to_be_bytes());
        many.extend([0x82, 0x86, 0x04, length]);
        many.extend(fixture.path.as_bytes());
    }
    let mut greedy = TcpStream::connect(address).await.unwrap();
    greedy.write_all(&many).await.unwrap();
    assert!(drain(&mut greedy).await.is_empty(), "it speaks HTTP/2");
    // In pieces it is the same beginning, or a request that HTTP/1 refuses.
    let mut patient = TcpStream::connect(address).await.unwrap();
    for part in [&many[..3], &many[3..20], &many[20..]] {
        let _ = patient.write_all(part).await;
        sleep(Duration::from_millis(20)).await;
    }
    let request = format!("GET {} HTTP/1.1\r\nHost: a\r\n\r\n", fixture.path);
    let answer = exchange(address, request.as_bytes()).await;
    assert!(answer.starts_with(b"HTTP/1.1 200"));
    let answer = drain(&mut patient).await;
    let refused = answer.is_empty() || answer.starts_with(b"HTTP/1.1 400");
    assert!(refused, "{:?}", String::from_utf8_lossy(&answer));
}

#[tokio::test]
async fn slow_and_talkative_clients_lose_their_connection() {
    let fixture = Fixture::stage(true);
    let limits = PublicLimits {
        request_time: Duration::from_millis(400),
        ..PublicLimits::default()
    };
    let address = open(fixture.publish(), limits).await;
    // One byte at a time is still one request, with one deadline.
    let mut drip = TcpStream::connect(address).await.unwrap();
    let (mut read, mut write) = drip.split();
    let sending = async {
        for byte in b"GET / HTTP/1.1\r\nX: "
            .iter()
            .chain(std::iter::repeat(&b'a'))
        {
            if write.write_all(&[*byte]).await.is_err() {
                break;
            }
            sleep(Duration::from_millis(50)).await;
        }
    };
    let closed = async {
        let mut answer = Vec::new();
        let _ = read.read_to_end(&mut answer).await;
        answer
    };
    let answer = timeout(WAIT, async {
        tokio::select! {
            () = sending => Vec::new(),
            answer = closed => answer,
        }
    })
    .await
    .expect("a slow request holds its connection");
    assert!(!answer.starts_with(b"HTTP/1.1 200"));

    // A long header ends the connection without an answer from a pack.
    let mut long = format!("GET {} HTTP/1.1\r\nX: ", fixture.path).into_bytes();
    long.resize(64 * 1024, b'a');
    long.extend(b"\r\n\r\n");
    let answer = exchange(address, &long).await;
    assert!(!answer.starts_with(b"HTTP/1.1 200"));
}

#[tokio::test]
async fn an_unread_transfer_gives_its_slot_back() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    // More than the socket buffers of both sides hold.
    let mut payload = vec![0; 12 << 20];
    blake3::Hasher::new().finalize_xof().fill(&mut payload);
    let mut overlay = Overlay::default();
    overlay.files.insert("assets/demo/data.bin".into(), payload);
    let overlays = [overlay];
    let options = CompileOptions {
        overlays: &overlays,
        ..CompileOptions::new(TARGET)
    };
    let pack = compile(&ContentSet::default(), store.blobs(), options).unwrap();
    let host = PackHost::new(store);
    let release = ReleaseId::generate();
    host.stage("local", release, &pack).unwrap();
    host.publish("local", release, TARGET).unwrap();
    let limits = PublicLimits {
        connections: 1,
        stall: Duration::from_millis(500),
        ..PublicLimits::default()
    };
    let address = open(host.clone(), limits).await;
    let request = format!(
        "GET /packs/{}.zip HTTP/1.1\r\nHost: a\r\n\r\n",
        pack.manifest.pack.blake3
    );
    let mut idle = TcpStream::connect(address).await.unwrap();
    idle.write_all(request.as_bytes()).await.unwrap();
    let mut first = [0; 12];
    idle.read_exact(&mut first).await.unwrap();
    assert_eq!(&first, b"HTTP/1.1 200");
    // It reads no further. The next client gets the only slot nevertheless.
    let answer = exchange(address, b"GET / HTTP/1.1\r\nHost: a\r\n\r\n").await;
    assert!(answer.starts_with(b"HTTP/1.1 404"));
    let rest = drain(&mut idle).await;
    assert!(rest.len() < pack.zip.len());

    // Neither does one that takes a little all the time.
    let limits = PublicLimits {
        connections: 1,
        stall: Duration::from_millis(500),
        piece: 1 << 20,
        ..PublicLimits::default()
    };
    let address = open(host.clone(), limits).await;
    let mut slow = TcpStream::connect(address).await.unwrap();
    slow.write_all(request.as_bytes()).await.unwrap();
    let taking = async {
        let mut piece = vec![0; 64 * 1024];
        let mut taken = 0;
        while let Ok(count @ 1..) = slow.read(&mut piece).await {
            taken += count;
            sleep(Duration::from_millis(100)).await;
        }
        taken
    };
    let next = exchange(address, b"GET / HTTP/1.1\r\nHost: a\r\n\r\n");
    let (taken, answer) = tokio::join!(taking, next);
    assert!(taken < pack.zip.len());
    assert!(answer.starts_with(b"HTTP/1.1 404"));

    // Every connection has a last moment, whatever its client does.
    let limits = PublicLimits {
        lifetime: Duration::from_millis(500),
        ..PublicLimits::default()
    };
    let store = Store::open(tempfile::tempdir().unwrap().path()).unwrap();
    let address = open(PackHost::new(store), limits).await;
    let mut silent = TcpStream::connect(address).await.unwrap();
    assert!(drain(&mut silent).await.is_empty());
}

#[tokio::test]
async fn one_address_cannot_take_every_connection() {
    let fixture = Fixture::stage(false);
    let limits = PublicLimits {
        per_address: 2,
        ..PublicLimits::default()
    };
    let address = open(fixture.publish(), limits).await;
    let mut held = Vec::new();
    for _ in 0..2 {
        held.push(TcpStream::connect(address).await.unwrap());
    }
    let request = format!("HEAD {} HTTP/1.1\r\nHost: a\r\n\r\n", fixture.path);
    // The two waiting connections came first, so this one is closed.
    assert!(exchange(address, request.as_bytes()).await.is_empty());
    // One that ends makes room for the next.
    drop(held.pop());
    timeout(WAIT, async {
        while !exchange(address, request.as_bytes())
            .await
            .starts_with(b"HTTP/1.1 200")
        {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("a closed connection keeps its place");
}
