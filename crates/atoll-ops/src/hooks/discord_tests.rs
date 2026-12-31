//! Discord notifications through the shared webhook delivery, against a
//! local fake Discord endpoint. Nothing here contacts Discord.

use std::{
    net::Ipv4Addr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU32, Ordering},
    },
};

use atoll_moderation::cases::{self, Filed, Filing, Reporter};
use atoll_store::{Event, EventStream, Storage, Store, WriteTransaction, WriteTx};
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
    /// `Retry-After` of the 429 answers.
    retry_after: Mutex<Option<&'static str>>,
}

async fn fake_discord(limited: u32) -> (Arc<FakeDiscord>, String) {
    let fake = Arc::new(FakeDiscord::default());
    fake.limited.store(limited, Ordering::SeqCst);
    let sink = fake.clone();
    let app = Router::new().route(
        "/api/webhooks/1/{token}",
        post(move |headers: HeaderMap, body: Bytes| async move {
            let value: Value = serde_json::from_slice(&body).unwrap();
            sink.bodies.lock().unwrap().push((headers, value));
            let mut answer = HeaderMap::new();
            if sink.limited.load(Ordering::SeqCst) > 0 {
                sink.limited.fetch_sub(1, Ordering::SeqCst);
                if let Some(delay) = *sink.retry_after.lock().unwrap() {
                    answer.insert("retry-after", delay.parse().unwrap());
                }
                (
                    StatusCode::TOO_MANY_REQUESTS,
                    answer,
                    "You are being rate limited.",
                )
            } else {
                (StatusCode::NO_CONTENT, answer, "")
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
    let grants = ["webhooks.manage", "webhooks.read", "webhooks.private"];
    staff(store, network, &grants)
}

fn staff(store: &Store, network: NetworkId, grants: &[&str]) -> Context {
    let mut principal = Principal::new(AccountId::generate().to_string(), grants.iter().copied())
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
    read(registry, ctx, "webhook.history", json!({ "id": id })).await
}

async fn read(registry: &Registry, ctx: &Context, op: &str, input: Value) -> Value {
    let call = Call {
        input,
        ..Call::default()
    };
    registry.dispatch(&ctx.fresh(), op, call).await.unwrap()
}

fn report(store: &Store, network: NetworkId, subject: PlayerRef, reason: &str) -> Filed {
    store
        .write(|tx| {
            Ok(cases::report(
                tx,
                network,
                Filing {
                    statement: CaseId::generate(),
                    reporter: Reporter::Player(PlayerRef::generate()),
                    subject,
                    reason: reason.into(),
                    evidence: vec![],
                    at: Timestamp::now(),
                },
            )?)
        })
        .unwrap()
}

/// Every outbox fact committed so far.
async fn facts(store: &Store) -> Vec<Event> {
    let tail = store.read(|tx| tx.outbox_tail()).unwrap();
    let mut stream = store.subscribe_from(0);
    let mut facts = Vec::new();
    for _ in 0..tail {
        facts.push(stream.recv().await.unwrap().unwrap());
    }
    facts
}

/// Audit rows of one operation on one destination.
fn audited(id: &Value, operation: &str) -> usize {
    let rows = AUDITED.lock().unwrap().clone();
    serde_json::Deserializer::from_str(&rows)
        .into_iter::<Value>()
        .map(Result::unwrap)
        .filter(|row| row["operation"] == operation && row["target"] == *id)
        .count()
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

#[tokio::test]
async fn exhausted_discord_delivery_alerts_and_leaves_the_case_untouched() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let network = NetworkId::generate();
    let ctx = context(&store, network);
    let moderator = staff(&store, network, &["moderation.read", "moderation.evidence"]);
    let registry = Registry::standard().unwrap();
    let (discord, url) = fake_discord(u32::MAX).await;
    let created = apply(
        &registry,
        &ctx,
        "webhook.create",
        json!({
            "url": url, "description": "Moderation channel", "format": "discord",
            "events": ["case.opened"], "allow_private": true, "development_http": true,
        }),
    )
    .await;
    let id = created["id"].clone();
    let case = report(&store, network, PlayerRef::generate(), "Spams the lobby").case_id;
    let lookup = json!({ "id": case });
    let before = read(&registry, &moderator, "moderation.case.get", lookup.clone()).await;
    assert_eq!(before["case"]["status"], "open");

    assert!(worker::ingest(&store).await.unwrap());
    let mut now = Timestamp::now();
    for attempt in 1..=8usize {
        assert_eq!(audited(&id, "webhook.delivery.failed"), 0);
        assert!(worker::deliver(&store, Arc::new(Audit), now).await.unwrap());
        let item = history(&registry, &ctx, &id).await[0].clone();
        assert_eq!(item["attempts"].as_array().unwrap().len(), attempt);
        assert_eq!(item["attempts"][attempt - 1]["status"], 429);
        if attempt < 8 {
            assert_eq!(item["status"], "queued");
            now = serde_json::from_value(item["next_attempt_at"].clone()).unwrap();
        } else {
            assert_eq!(item["status"], "failed");
            assert_eq!(item["failure"], "attempt_limit");
        }
    }

    // The failure is visible on the destination, in the audit and as a fact.
    assert_eq!(audited(&id, "webhook.delivery.failed"), 1);
    let alerts: Vec<_> = facts(&store)
        .await
        .into_iter()
        .filter(|fact| fact.topic == "webhook.delivery.failed")
        .collect();
    assert_eq!(alerts.len(), 1);
    assert_eq!(alerts[0].payload["destination"], id);
    let view = read(&registry, &ctx, "webhook.get", json!({ "id": id })).await;
    assert_eq!(view["failed"], 1);
    assert!(view["last_failure_at"].is_string());
    let bodies = discord.bodies.lock().unwrap().clone();
    assert_eq!(bodies.len(), 8);
    assert!(bodies.iter().all(|(_, body)| *body == bodies[0].1));

    // The case never depended on Discord: same content, still workable.
    let after = read(&registry, &moderator, "moderation.case.get", lookup).await;
    assert_eq!(after, before);
    let claimed = apply(
        &registry,
        &moderator,
        "moderation.case.claim",
        json!({
            "id": case, "expected_revision": after["case"]["revision"], "change": "claim",
        }),
    )
    .await;
    assert_eq!(claimed["case"]["status"], "claimed");
}

#[tokio::test]
async fn a_rate_limited_delivery_waits_as_long_as_discord_asks_up_to_the_cap() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let network = NetworkId::generate();
    let ctx = context(&store, network);
    let registry = Registry::standard().unwrap();
    let (discord, url) = fake_discord(u32::MAX).await;
    let input = json!({
        "url": url, "description": "Moderation channel", "format": "discord",
        "events": ["case.opened"], "allow_private": true, "development_http": true,
    });
    let id = apply(&registry, &ctx, "webhook.create", input).await["id"].clone();
    report(&store, network, PlayerRef::generate(), "Spams the lobby");
    assert!(worker::ingest(&store).await.unwrap());

    // Seconds Discord asks for, and the range the pause must fall into. The
    // backoff of these attempts is 5, 10, 20 and 40 s plus up to a quarter.
    let mut now = Timestamp::now();
    for (asked, least, most) in [
        ("120", 120, 121),
        ("90.5", 90, 92),
        ("86400", 300, 301),
        ("soon", 40, 51),
    ] {
        *discord.retry_after.lock().unwrap() = Some(asked);
        assert!(worker::deliver(&store, Arc::new(Audit), now).await.unwrap());
        let item = history(&registry, &ctx, &id).await[0].clone();
        assert_eq!(item["status"], "queued", "{asked}");
        let next: Timestamp = serde_json::from_value(item["next_attempt_at"].clone()).unwrap();
        let wait = next.into_jiff().as_second() - now.into_jiff().as_second();
        assert!((least..=most).contains(&wait), "{asked}: {wait} s");
        now = next;
    }
}

#[tokio::test]
async fn staff_notes_and_reasons_reach_no_outbox_fact_and_no_delivery() {
    const NOTE: &str = "note-marker-7f3a";
    const REASON: &str = "reason-marker-91bc";
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let network = NetworkId::generate();
    let ctx = context(&store, network);
    let moderator = staff(&store, network, &["moderation.read"]);
    let registry = Registry::standard().unwrap();
    let (receiver, url) = fake_discord(0).await;
    let mut destinations = Vec::new();
    for format in ["discord", "atoll"] {
        let input = json!({
            "url": url, "description": "Moderation", "format": format,
            "events": ["case.opened", "case.escalated", "appeal.filed", "appeal.decided"],
            "allow_private": true, "development_http": true,
        });
        let created = apply(&registry, &ctx, "webhook.create", input).await;
        destinations.push(created["id"].clone());
    }

    let subject = PlayerRef::generate();
    let case = report(&store, network, subject, REASON).case_id;
    let lookup = json!({ "id": case });
    let open = read(&registry, &moderator, "moderation.case.get", lookup.clone()).await;
    apply(
        &registry,
        &moderator,
        "moderation.case.comment",
        json!({
            "id": case, "expected_revision": open["case"]["revision"],
            "change": { "comment": NOTE },
        }),
    )
    .await;
    // Two more reporters escalate the case, so a notification about it is
    // also rendered after the note was added.
    for _ in 0..2 {
        report(&store, network, subject, REASON);
    }
    let noted = read(&registry, &moderator, "moderation.case.get", lookup).await;
    assert_eq!(noted["case"]["priority"], "high");
    assert!(noted.to_string().contains(NOTE), "staff read the note");
    assert!(noted.to_string().contains(REASON));

    while worker::ingest(&store).await.unwrap() {}
    let now = Timestamp::now();
    while worker::deliver(&store, Arc::new(Audit), now).await.unwrap() {}

    let facts = facts(&store).await;
    let count = |topic: &str| facts.iter().filter(|fact| fact.topic == topic).count();
    assert_eq!(count(atoll_moderation::notify::CASE_TOPIC), 2);
    assert!(
        facts
            .iter()
            .any(|fact| fact.payload["operation"] == "moderation.case.comment"),
        "the note itself left a fact"
    );
    let bodies = receiver.bodies.lock().unwrap().clone();
    assert_eq!(bodies.len(), 4, "both formats got both notifications");
    let mut surfaces: Vec<String> = bodies.iter().map(|(_, body)| body.to_string()).collect();
    surfaces.extend(facts.iter().map(|fact| fact.payload.to_string()));
    for id in &destinations {
        let history = history(&registry, &ctx, id).await;
        assert_eq!(history.as_array().unwrap().len(), 2);
        surfaces.push(history.to_string());
    }
    surfaces.push(AUDITED.lock().unwrap().clone());
    for surface in &surfaces {
        for marker in [NOTE, REASON] {
            assert!(!surface.contains(marker), "{marker} leaked in {surface}");
        }
    }
}

#[tokio::test]
async fn transport_failures_never_reveal_the_address_of_a_discord_webhook() {
    const TOKEN: &str = "address-token-5d20";
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let network = NetworkId::generate();
    let ctx = context(&store, network);
    let registry = Registry::standard().unwrap();
    // Port 1 is reserved and has no listener, so the connection is refused at
    // once. A bound socket that never listens would do so on Linux only: macOS
    // drops the packets and the attempt ends as a timeout.
    let url = format!("http://127.0.0.1:1/api/webhooks/1/{TOKEN}");
    let input = json!({
        "url": url, "description": "Moderation channel", "format": "discord",
        "events": ["case.opened"], "allow_private": true, "development_http": true,
    });
    let mut surfaces = Vec::new();
    let plan = Call {
        mode: Mode::Plan,
        input: input.clone(),
        plan_id: None,
    };
    let planned = registry
        .dispatch(&ctx.fresh(), "webhook.create", plan.clone())
        .await
        .unwrap();
    surfaces.push(planned.to_string());
    // A refused address is not repeated in the refusal.
    let mut refused = plan;
    refused.input["url"] = json!(format!("{url}?wait=true"));
    let error = registry
        .dispatch(&ctx.fresh(), "webhook.create", refused)
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    surfaces.push(format!("{error} {error:?}"));

    let created = apply(&registry, &ctx, "webhook.create", input).await;
    surfaces.push(created.to_string());
    let id = created["id"].clone();
    report(&store, network, PlayerRef::generate(), "Spams the lobby");
    assert!(worker::ingest(&store).await.unwrap());
    let mut now = Timestamp::now();
    for attempt in 1..=8usize {
        assert!(worker::deliver(&store, Arc::new(Audit), now).await.unwrap());
        let item = history(&registry, &ctx, &id).await[0].clone();
        let record = &item["attempts"][attempt - 1];
        assert_eq!(record["status"], Value::Null);
        assert_eq!(record["error"], "connect");
        if attempt < 8 {
            now = serde_json::from_value(item["next_attempt_at"].clone()).unwrap();
        } else {
            assert_eq!(item["status"], "failed");
        }
    }
    assert_eq!(audited(&id, "webhook.create"), 1);
    assert_eq!(audited(&id, "webhook.delivery.failed"), 1);

    let list = read(&registry, &ctx, "webhook.list", json!({})).await;
    assert_eq!(list[0]["url"], "http://127.0.0.1/…");
    assert_eq!(list[0]["failed"], 1);
    surfaces.push(list.to_string());
    surfaces.push(history(&registry, &ctx, &id).await.to_string());
    surfaces.extend(facts(&store).await.iter().map(|f| f.payload.to_string()));
    surfaces.push(AUDITED.lock().unwrap().clone());
    let stored = store.read(|tx| tx.scan(DESTINATIONS)).unwrap();
    surfaces.push(serde_json::to_string(&stored[0].1.value).unwrap());
    for surface in &surfaces {
        assert!(!surface.contains(TOKEN), "the address leaked in {surface}");
    }
}

#[tokio::test]
async fn every_format_hides_the_address_also_on_records_stored_in_full() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let network = NetworkId::generate();
    let ctx = context(&store, network);
    let registry = Registry::standard().unwrap();
    let (receiver, url) = fake_discord(0).await;
    // The default format: an ordinary receiver with a token in its path.
    let mut input = json!({
        "url": url, "description": "Releases", "events": ["case.opened"],
        "allow_private": true, "development_http": true,
    });
    let id = apply(&registry, &ctx, "webhook.create", input.clone()).await["id"].clone();
    let stored = |store: &Store| {
        let row = store.read(|tx| tx.scan(DESTINATIONS)).unwrap().remove(0);
        serde_json::to_string(&row.1.value).unwrap()
    };
    assert!(!stored(&store).contains("synthetic"), "sealed at rest");

    // Put the record into the form earlier versions wrote.
    store
        .write(|tx| {
            let (key, row) = tx.scan(DESTINATIONS)?.remove(0);
            let mut dest = row.value;
            dest.sealed_url = None;
            dest.view.url.clone_from(&url);
            tx.put(DESTINATIONS, &key, &dest, Some(row.version))?;
            Ok(())
        })
        .unwrap();
    assert!(stored(&store).contains("synthetic"));
    let shown = async || {
        let view = read(&registry, &ctx, "webhook.get", json!({ "id": id })).await;
        let list = read(&registry, &ctx, "webhook.list", json!({})).await;
        assert_eq!(view["url"], "http://127.0.0.1/…");
        assert_eq!(list[0]["url"], view["url"]);
        assert_eq!(list[0]["description"], "Releases");
    };
    shown().await;

    // The next update seals it, and deliveries still find the receiver.
    let fields = input.as_object_mut().unwrap();
    fields.remove("allow_private");
    fields.remove("development_http");
    fields.insert("id".into(), id.clone());
    apply(&registry, &ctx, "webhook.update", input).await;
    assert!(
        !stored(&store).contains("synthetic"),
        "sealed by the update"
    );
    shown().await;
    report(&store, network, PlayerRef::generate(), "Spams the lobby");
    assert!(worker::ingest(&store).await.unwrap());
    let now = Timestamp::now();
    assert!(worker::deliver(&store, Arc::new(Audit), now).await.unwrap());
    assert_eq!(receiver.bodies.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn updates_keep_what_they_leave_out_and_refuse_a_masked_address() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let network = NetworkId::generate();
    let ctx = context(&store, network);
    let registry = Registry::standard().unwrap();
    let (discord, url) = fake_discord(0).await;
    let created = apply(
        &registry,
        &ctx,
        "webhook.create",
        json!({
            "url": url, "description": "Moderation channel", "format": "discord",
            "studio_url": "https://studio.example.test", "events": ["appeal.filed"],
            "allow_private": true, "development_http": true,
        }),
    )
    .await;
    let id = created["id"].clone();
    let get = async || read(&registry, &ctx, "webhook.get", json!({ "id": id })).await;

    // A client that edits a read and sends it back is told what to do, also
    // when a URL library encoded the mask on the way.
    let masked = get().await["url"].as_str().unwrap().to_owned();
    for address in [
        masked.clone(),
        masked.replace('…', "%E2%80%A6"),
        masked.replace('…', "%e2%80%a6"),
    ] {
        let refused = registry
            .dispatch(
                &ctx.fresh(),
                "webhook.update",
                Call {
                    mode: Mode::Plan,
                    input: json!({
                        "id": id, "url": address, "description": "Moderation channel",
                        "events": ["case.opened"],
                    }),
                    plan_id: None,
                },
            )
            .await
            .unwrap_err();
        assert_eq!(refused.code, ErrorCode::InvalidInput, "{address}");
        assert!(refused.message.contains("full address"), "{address}");
    }

    // Only the events change; address, format and Studio link stay.
    report(&store, network, PlayerRef::generate(), "Before the update");
    let events = json!({
        "id": id, "description": "Moderation channel",
        "events": ["appeal.filed", "case.opened"],
    });
    apply(&registry, &ctx, "webhook.update", events.clone()).await;
    let view = get().await;
    assert_eq!(view["format"], "discord");
    assert_eq!(view["studio_url"], "https://studio.example.test");
    assert_eq!(view["events"], json!(["appeal.filed", "case.opened"]));
    let case = report(&store, network, PlayerRef::generate(), "After the update").case_id;
    assert!(worker::ingest(&store).await.unwrap());
    let queued = history(&registry, &ctx, &id).await;
    assert_eq!(queued.as_array().unwrap().len(), 1, "no retroactive event");
    // Repeating the update does not cancel the waiting delivery.
    apply(&registry, &ctx, "webhook.update", events.clone()).await;
    assert_eq!(history(&registry, &ctx, &id).await[0]["status"], "queued");
    let now = Timestamp::now();
    assert!(worker::deliver(&store, Arc::new(Audit), now).await.unwrap());
    let bodies = discord.bodies.lock().unwrap().clone();
    assert_eq!(bodies.len(), 1, "the stored address still works");
    let content = bodies[0].1["content"].as_str().unwrap();
    assert!(content.contains(&case.to_string()), "a Discord message");

    // An empty text removes the Studio link, a given format replaces it.
    let mut other = events;
    other["studio_url"] = json!("");
    other["format"] = json!("atoll");
    apply(&registry, &ctx, "webhook.update", other).await;
    let view = get().await;
    assert_eq!(view["studio_url"], Value::Null);
    assert_eq!(view["format"], "atoll");
    assert_eq!(view["url"], "http://127.0.0.1/…");
}

#[tokio::test]
async fn updating_a_discord_destination_reveals_no_address_and_stores_none() {
    const TOKENS: [&str; 2] = ["first-token-83ae", "second-token-c417"];
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let ctx = staff(
        &store,
        NetworkId::generate(),
        &[
            "webhooks.manage",
            "webhooks.read",
            "webhooks.private",
            "plans.read",
        ],
    );
    let registry = Registry::standard().unwrap();
    let address = |token: &str| format!("http://127.0.0.1:9/api/webhooks/1/{token}");
    let created = apply(
        &registry,
        &ctx,
        "webhook.create",
        json!({
            "url": address(TOKENS[0]), "description": "Moderation channel",
            "format": "discord", "events": ["case.opened"],
            "allow_private": true, "development_http": true,
        }),
    )
    .await;
    let mut call = Call {
        mode: Mode::Plan,
        input: json!({
            "id": created["id"], "url": address(TOKENS[1]),
            "description": "Moderation channel", "events": ["case.escalated"],
        }),
        plan_id: None,
    };
    let planned = registry
        .dispatch(&ctx.fresh(), "webhook.update", call.clone())
        .await
        .unwrap();
    let plan: Plan = serde_json::from_value(planned.clone()).unwrap();
    assert_eq!(plan.impact.changes["url"], "http://127.0.0.1/…");
    assert_eq!(plan.impact.changes["address_or_format_changed"], true);
    // Unlike the plan of a create, this one is stored for review.
    let review = json!({ "plan_id": plan.plan_id });
    let stored = read(&registry, &ctx, "plan.get", review).await;
    assert!(stored.to_string().contains("http://127.0.0.1/…"));
    let on_disk = || std::fs::read(dir.path().join(atoll_store::DATABASE)).unwrap();
    let find = |bytes: &[u8], text: &str| {
        bytes
            .windows(text.len())
            .any(|window| window == text.as_bytes())
    };
    let pending = on_disk();
    assert!(find(&pending, "address_or_format_changed"), "plan on disk");

    call.mode = Mode::Apply;
    call.plan_id = Some(plan.plan_id);
    let answer = registry
        .dispatch(&ctx.fresh(), "webhook.update", call)
        .await
        .unwrap();
    let applied = on_disk();
    for token in TOKENS {
        for surface in [&planned, &stored, &answer] {
            assert!(!surface.to_string().contains(token), "{surface}");
        }
        assert!(!find(&pending, token), "in the store before apply");
        assert!(!find(&applied, token), "in the store after apply");
        assert!(!AUDITED.lock().unwrap().contains(token), "in the audit");
    }
}

#[tokio::test]
async fn an_update_without_environments_keeps_the_limit() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let ctx = context(&store, NetworkId::generate());
    let registry = Registry::standard().unwrap();
    let created = apply(
        &registry,
        &ctx,
        "webhook.create",
        json!({
            "url": "https://receiver.invalid/events", "description": "Releases",
            "events": ["kraken.release.published"], "environments": ["production"],
        }),
    )
    .await;
    let id = created["id"].clone();
    let mut update = json!({
        "id": id, "description": "Releases", "events": ["kraken.release.rolled_back"],
    });
    apply(&registry, &ctx, "webhook.update", update.clone()).await;
    let view = read(&registry, &ctx, "webhook.get", json!({ "id": id })).await;
    assert_eq!(view["events"], json!(["kraken.release.rolled_back"]));
    assert_eq!(view["environments"], json!(["production"]));

    // Only an explicit empty list widens the destination.
    update["environments"] = json!([]);
    apply(&registry, &ctx, "webhook.update", update).await;
    let view = read(&registry, &ctx, "webhook.get", json!({ "id": id })).await;
    assert_eq!(view["environments"], json!([]));
}

#[tokio::test]
async fn a_missing_address_key_is_named_and_never_replaced_silently() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let ctx = staff(
        &store,
        NetworkId::generate(),
        &["webhooks.manage", "webhooks.read", "ops.production"],
    );
    let registry = Registry::standard().unwrap();
    let create = json!({
        "url": "https://receiver.invalid/events", "description": "Releases",
        "events": ["map.release.published"],
    });
    let id = apply(&registry, &ctx, "webhook.create", create.clone()).await["id"].clone();
    let update = json!({
        "id": id, "description": "Maps", "events": ["map.release.published"],
    });
    let key = dir.path().join("webhook-urls.key");
    let aside = dir.path().join("aside.key");
    std::fs::rename(&key, &aside).unwrap();

    // An update already needs the key to plan, a create only to apply.
    let plan = Call {
        mode: Mode::Plan,
        input: update.clone(),
        plan_id: None,
    };
    let updating = registry
        .dispatch(&ctx.fresh(), "webhook.update", plan)
        .await
        .unwrap_err();
    let mut call = Call {
        mode: Mode::Plan,
        input: create.clone(),
        plan_id: None,
    };
    let planned = registry
        .dispatch(&ctx.fresh(), "webhook.create", call.clone())
        .await
        .unwrap();
    call.mode = Mode::Apply;
    call.plan_id = Some(serde_json::from_value::<Plan>(planned).unwrap().plan_id);
    let creating = registry
        .dispatch(&ctx.fresh(), "webhook.create", call)
        .await
        .unwrap_err();
    for error in [updating, creating] {
        assert_eq!(error.code, ErrorCode::Unavailable);
        assert!(error.message.contains("webhook-urls.key"));
    }
    assert!(!key.exists(), "no silent replacement");

    // First way out: the original file.
    std::fs::rename(&aside, &key).unwrap();
    apply(&registry, &ctx, "webhook.update", update).await;

    // Second way out: without the file, delete and create again.
    std::fs::remove_file(&key).unwrap();
    let mut call = Call {
        mode: Mode::Plan,
        input: json!({ "id": id }),
        plan_id: None,
    };
    let planned = registry
        .dispatch(&ctx.fresh(), "webhook.delete", call.clone())
        .await
        .unwrap();
    let plan: Plan = serde_json::from_value(planned).unwrap();
    call.mode = Mode::Apply;
    call.plan_id = Some(plan.plan_id);
    let confirmed = ctx.fresh().with_approval(&plan, &ctx.principal);
    registry
        .dispatch(&confirmed, "webhook.delete", call)
        .await
        .unwrap();
    apply(&registry, &ctx, "webhook.create", create).await;
    assert!(key.exists());
}

#[tokio::test]
async fn a_first_address_key_that_cannot_be_used_asks_for_no_backup() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let ctx = context(&store, NetworkId::generate());
    let registry = Registry::standard().unwrap();
    let key = dir.path().join("webhook-urls.key");
    std::fs::write(&key, b"damaged").unwrap();
    let mut call = Call {
        mode: Mode::Plan,
        input: json!({
            "url": "https://receiver.invalid/events", "description": "Releases",
            "events": ["map.release.published"],
        }),
        plan_id: None,
    };
    let planned = registry
        .dispatch(&ctx.fresh(), "webhook.create", call.clone())
        .await
        .unwrap();
    call.mode = Mode::Apply;
    call.plan_id = Some(serde_json::from_value::<Plan>(planned).unwrap().plan_id);
    let error = registry
        .dispatch(&ctx.fresh(), "webhook.create", call)
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Unavailable);
    assert!(error.message.contains("webhook-urls.key"));
    assert!(error.message.contains("disk space"));
    assert!(!error.message.contains("backup"));
    assert_eq!(std::fs::read(&key).unwrap(), b"damaged", "never replaced");
}
