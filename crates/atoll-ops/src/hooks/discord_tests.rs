//! Discord notifications through the shared webhook delivery, against a
//! local fake Discord endpoint. Nothing here contacts Discord.

use std::{
    net::Ipv4Addr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU32, Ordering},
    },
};

use atoll_moderation::cases::{self, Filing, Reporter};
use atoll_store::{Storage, Store, WriteTx};
use atoll_types::{AccountId, CaseId, NetworkId, TokenId, players::PlayerRef};
use axum::{
    Router,
    body::Bytes,
    http::{HeaderMap, StatusCode},
    routing::post,
};
use serde_json::{Value, json};
use tokio::net::TcpListener;

use super::*;
use crate::{
    AuditEvent, AuditSink, Authority, Call, Context, Mode, Plan, Principal, PrincipalKind,
    Registry, WriteServices, audit::AuditRow,
};

struct Audit;

/// Everything the audit sink received, serialized, across this file's tests.
static AUDITED: Mutex<String> = Mutex::new(String::new());

impl AuditSink for Audit {
    fn record(&self, _: &mut WriteTx, event: &AuditEvent<'_>) -> Result<(), ApiError> {
        let row = serde_json::to_string(event).unwrap();
        AUDITED.lock().unwrap().push_str(&row);
        Ok(())
    }

    fn access(&self, _: &mut WriteTx, row: AuditRow) -> Result<(), ApiError> {
        let row = serde_json::to_string(&row).unwrap();
        AUDITED.lock().unwrap().push_str(&row);
        Ok(())
    }
}

struct Staff;

impl Authority for Staff {
    fn check(&self, _: &Principal, _: &str, _: Option<&WriteTx>) -> Result<(), ApiError> {
        Ok(())
    }
}

/// Answers like Discord: 429 for the first `limited` requests, then 204.
#[derive(Default)]
struct FakeDiscord {
    bodies: Mutex<Vec<(HeaderMap, Value)>>,
    limited: AtomicU32,
}

async fn fake_discord(limited: u32) -> (Arc<FakeDiscord>, String) {
    let fake = Arc::new(FakeDiscord::default());
    fake.limited.store(limited, Ordering::SeqCst);
    let sink = fake.clone();
    let app = Router::new().route(
        "/api/webhooks/1/synthetic",
        post(move |headers: HeaderMap, body: Bytes| async move {
            let value: Value = serde_json::from_slice(&body).unwrap();
            sink.bodies.lock().unwrap().push((headers, value));
            if sink.limited.load(Ordering::SeqCst) > 0 {
                sink.limited.fetch_sub(1, Ordering::SeqCst);
                (StatusCode::TOO_MANY_REQUESTS, "You are being rate limited.")
            } else {
                (StatusCode::NO_CONTENT, "")
            }
        }),
    );
    let socket = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let url = format!(
        "http://{}/api/webhooks/1/synthetic",
        socket.local_addr().unwrap()
    );
    tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
    (fake, url)
}

fn context(store: &Store, network: NetworkId) -> Context {
    let mut principal = Principal::new(
        AccountId::generate().to_string(),
        ["webhooks.manage", "webhooks.read", "webhooks.private"],
    )
    .authenticated(PrincipalKind::Staff, TokenId::generate(), Staff);
    principal.scope = format!("network:{network}");
    Context::new(principal).with_service(WriteServices::new(store.clone(), Audit))
}

async fn apply(registry: &Registry, ctx: &Context, op: &str, input: Value) -> Value {
    let mut call = Call {
        mode: Mode::Plan,
        input,
        plan_id: None,
    };
    let raw = registry
        .dispatch(&ctx.fresh(), op, call.clone())
        .await
        .unwrap();
    assert!(
        !raw.to_string().contains("/api/webhooks/1/synthetic"),
        "a secret URL entered a plan: {raw}"
    );
    let plan: Plan = serde_json::from_value(raw).unwrap();
    call.mode = Mode::Apply;
    call.plan_id = Some(plan.plan_id);
    registry.dispatch(&ctx.fresh(), op, call).await.unwrap()
}

async fn history(registry: &Registry, ctx: &Context, id: &Value) -> Value {
    registry
        .dispatch(
            &ctx.fresh(),
            "webhook.history",
            Call {
                input: json!({ "id": id }),
                ..Call::default()
            },
        )
        .await
        .unwrap()
}

#[tokio::test]
async fn case_notification_reaches_discord_redacted_and_is_retried() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let network = NetworkId::generate();
    let ctx = context(&store, network);
    let registry = Registry::standard().unwrap();
    let (discord, url) = fake_discord(1).await;
    let created = apply(
        &registry,
        &ctx,
        "webhook.create",
        json!({
            "url": url, "description": "Moderation channel", "format": "discord",
            "studio_url": "https://studio.example.test/",
            "events": ["case.opened", "appeal.filed"], "environments": [],
            "allow_private": true, "development_http": true,
        }),
    )
    .await;
    let id = created["id"].clone();
    let view = registry
        .dispatch(
            &ctx.fresh(),
            "webhook.get",
            Call {
                input: json!({ "id": id }),
                ..Call::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(view["url"], "http://127.0.0.1/…");
    let stored = store.read(|tx| tx.scan(DESTINATIONS)).unwrap();
    let raw = serde_json::to_string(&stored[0].1.value).unwrap();
    assert!(!raw.contains("synthetic"), "the token is sealed at rest");
    let audited = AUDITED.lock().unwrap().clone();
    assert!(audited.contains("webhook.create"), "the create was audited");
    assert!(
        !audited.contains("synthetic"),
        "a secret URL entered the audit trail"
    );

    let reporter = PlayerRef::generate();
    let subject = PlayerRef::generate();
    let case = store
        .write(|tx| {
            Ok(cases::report(
                tx,
                network,
                Filing {
                    statement: CaseId::generate(),
                    reporter: Reporter::Player(reporter),
                    subject,
                    reason: "Steve_Builder (steve@example.com, 203.0.113.9) spams @everyone".into(),
                    evidence: vec![],
                    at: Timestamp::now(),
                },
            )?)
        })
        .unwrap();

    assert!(worker::ingest(&store).await.unwrap());
    let now = Timestamp::now();
    assert!(worker::deliver(&store, Arc::new(Audit), now).await.unwrap());
    let first = history(&registry, &ctx, &id).await;
    assert_eq!(first[0]["status"], "queued");
    assert_eq!(first[0]["attempts"][0]["status"], 429);
    let next: Timestamp = serde_json::from_value(first[0]["next_attempt_at"].clone()).unwrap();
    assert!(next > now, "retried with backoff");
    assert!(!worker::deliver(&store, Arc::new(Audit), now).await.unwrap());
    assert!(
        worker::deliver(&store, Arc::new(Audit), next)
            .await
            .unwrap()
    );
    let done = history(&registry, &ctx, &id).await;
    assert_eq!(done[0]["status"], "delivered");
    assert_eq!(done[0]["attempts"][1]["status"], 204);

    let bodies = discord.bodies.lock().unwrap();
    assert_eq!(bodies.len(), 2);
    assert_eq!(bodies[0].1, bodies[1].1, "the retry sends the same body");
    let (headers, body) = &bodies[1];
    assert!(headers.contains_key("x-atoll-signature"));
    assert_eq!(body["allowed_mentions"], json!({ "parse": [] }));
    let content = body["content"].as_str().unwrap();
    assert!(content.starts_with("**New moderation case**"), "{content}");
    assert!(content.contains("Priority normal"));
    let reference = cases::audit_reference(case.case_id);
    assert!(content.contains(&reference[..12]));
    assert!(content.contains(&format!(
        "https://studio.example.test/support?network={network}&case={}",
        case.case_id
    )));
    let raw = body.to_string();
    for private in [
        reporter.to_string(),
        subject.to_string(),
        "Steve_Builder".into(),
        "steve@".into(),
        "203.0.113.9".into(),
        "@everyone".into(),
    ] {
        assert!(!raw.contains(&private), "{private} leaked in {raw}");
    }
}

#[tokio::test]
async fn discord_studio_links_must_be_https_without_queries() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let ctx = context(&store, NetworkId::generate());
    let registry = Registry::standard().unwrap();
    for link in [
        "ftp://studio.example.test",
        "https://studio.example.test/?token=x",
    ] {
        let result = registry
            .dispatch(
                &ctx.fresh(),
                "webhook.create",
                Call {
                    mode: Mode::Plan,
                    input: json!({
                        "url": "https://discord.example.test/api/webhooks/1/x",
                        "description": "Moderation", "format": "discord", "studio_url": link,
                        "events": ["case.opened"],
                    }),
                    plan_id: None,
                },
            )
            .await;
        assert_eq!(
            result.err().map(|e| e.code),
            Some(ErrorCode::InvalidInput),
            "{link}"
        );
    }
}
