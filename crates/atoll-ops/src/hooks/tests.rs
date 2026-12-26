use std::{
    net::Ipv4Addr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use atoll_store::{Storage, Store, WriteTransaction, WriteTx};
use atoll_types::{AccountId, TokenId};
use axum::{
    Router,
    body::Bytes,
    http::{HeaderMap, StatusCode},
    routing::post,
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use ring::hmac;
use serde_json::{Value, json};
use tokio::net::TcpListener;

use super::*;
use crate::{
    AuditEvent, AuditSink, Authority, Call, Context, Mode, Plan, Principal, PrincipalKind,
    Registry, WriteServices, audit::AuditRow,
};

const ALERTS: Table<OperationId, AuditRow> = Table::new("testing.webhook_audit", 1);

struct Audit;

impl AuditSink for Audit {
    fn record(&self, _: &mut WriteTx, _: &AuditEvent<'_>) -> Result<(), ApiError> {
        Ok(())
    }

    fn access(&self, tx: &mut WriteTx, row: AuditRow) -> Result<(), ApiError> {
        tx.put(ALERTS, &OperationId::generate(), &row, Some(0))?;
        Ok(())
    }
}

struct Staff;

impl Authority for Staff {
    fn check(&self, _: &Principal, _: &str, _: Option<&WriteTx>) -> Result<(), ApiError> {
        Ok(())
    }
}

#[derive(Default)]
struct Receiver {
    requests: Mutex<Vec<(HeaderMap, Bytes)>>,
    effects: Mutex<BTreeSet<String>>,
    reject: AtomicBool,
}

async fn listen() -> (Arc<Receiver>, String) {
    let receiver = Arc::new(Receiver::default());
    let sink = receiver.clone();
    let app = Router::new().route(
        "/",
        post(move |headers: HeaderMap, body: Bytes| async move {
            let event: Value = serde_json::from_slice(&body).unwrap();
            let id = event["id"].as_str().unwrap();
            assert_eq!(headers["idempotency-key"], id);
            assert_eq!(headers["x-atoll-event-id"], id);
            sink.requests.lock().unwrap().push((headers, body));
            if sink.reject.load(Ordering::SeqCst) {
                (StatusCode::TOO_MANY_REQUESTS, "Too many requests")
            } else {
                sink.effects.lock().unwrap().insert(id.to_owned());
                (StatusCode::OK, "accepted")
            }
        }),
    );
    let socket = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let url = format!("http://{}/", socket.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
    (receiver, url)
}

struct Host {
    registry: Registry,
    ctx: Context,
}

impl Host {
    fn new(store: &Store) -> Self {
        let principal = Principal::new(
            AccountId::generate().to_string(),
            [
                "webhooks.manage",
                "webhooks.read",
                "webhooks.replay",
                "webhooks.private",
            ],
        )
        .authenticated(PrincipalKind::Staff, TokenId::generate(), Staff);
        Self {
            registry: Registry::standard().unwrap(),
            ctx: Context::new(principal).with_service(WriteServices::new(store.clone(), Audit)),
        }
    }

    async fn apply(&self, op: &str, input: Value, confirm: bool) -> Result<Value, ApiError> {
        let mut call = Call {
            mode: Mode::Plan,
            input,
            plan_id: None,
        };
        let plan: Plan = serde_json::from_value(
            self.registry
                .dispatch(&self.ctx.fresh(), op, call.clone())
                .await?,
        )
        .unwrap();
        call.mode = Mode::Apply;
        call.plan_id = Some(plan.plan_id);
        let mut ctx = self.ctx.fresh();
        if confirm {
            ctx = ctx.with_approval(&plan, &self.ctx.principal);
        }
        self.registry.dispatch(&ctx, op, call).await
    }

    async fn subscribe(&self, url: &str, envs: &[&str]) -> (Id, String) {
        let issued = self.apply("webhook.create", json!({
            "url":url, "description":"Receiver", "allow_private":true, "development_http":true,
            "events":["map.release.published"], "environments":envs,
        }), false).await.unwrap();
        (
            serde_json::from_value(issued["id"].clone()).unwrap(),
            issued["secret"].as_str().unwrap().into(),
        )
    }

    async fn test_event(&self, id: Id) -> String {
        self.apply("webhook.test", json!({"id":id}), false)
            .await
            .unwrap()["event_id"]
            .as_str()
            .unwrap()
            .into()
    }

    async fn read(&self, op: &str, id: Id) -> Value {
        self.registry
            .dispatch(
                &self.ctx.fresh(),
                op,
                Call {
                    input: json!({"id":id}),
                    ..Call::default()
                },
            )
            .await
            .unwrap()
    }
}

fn verify(secret: &str, now: i64, headers: &HeaderMap, body: &[u8]) -> bool {
    let sent = headers["x-atoll-timestamp"].to_str().unwrap();
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes());
    let signed = [sent.as_bytes(), b".", body].concat();
    now.abs_diff(sent.parse().unwrap()) <= 300
        && headers["x-atoll-signature"]
            .to_str()
            .unwrap()
            .split(',')
            .filter_map(|s| s.strip_prefix("v1="))
            .filter_map(|v| URL_SAFE_NO_PAD.decode(v).ok())
            .any(|tag| hmac::verify(&key, &signed, &tag).is_ok())
}

#[tokio::test]
async fn lost_ack_is_recovered_after_restart_with_one_receiver_effect() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let host = Host::new(&store);
    let (receiver, url) = listen().await;
    let (id, secret) = host.subscribe(&url, &[]).await;
    let event = host.test_event(id).await;
    assert!(worker::ingest(&store).await.unwrap());
    let now = Timestamp::now();
    let mut claim = worker::claim(&store, &Audit, now).unwrap().unwrap();
    let response = worker::post(&store, &mut claim, now).await.unwrap();
    assert_eq!(response.status, Some(200));
    let after_lease = now.checked_add(Duration::from_secs(31)).unwrap();
    assert!(
        worker::claim(&store, &Audit, after_lease)
            .unwrap()
            .is_none()
    );
    drop(claim); // Process dies between receiving the response and saving it.
    drop(host);
    drop(store);

    let store = Store::open(dir.path()).unwrap();
    assert!(!worker::ingest(&store).await.unwrap());
    assert!(!worker::deliver(&store, Arc::new(Audit), now).await.unwrap());
    assert!(
        worker::deliver(&store, Arc::new(Audit), after_lease)
            .await
            .unwrap()
    );
    let host = Host::new(&store);
    let history = host.read("webhook.history", id).await;
    assert_eq!(history.as_array().unwrap().len(), 1);
    assert_eq!(history[0]["status"], "delivered");
    assert_eq!(history[0]["attempts"][0]["error"], "interrupted");
    assert_eq!(history[0]["attempts"][1]["status"], 200);
    assert_eq!(receiver.effects.lock().unwrap().len(), 1);
    assert!(receiver.effects.lock().unwrap().contains(&event));
    let requests = receiver.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].1, requests[1].1);
    for (headers, body) in requests.iter() {
        let sent = headers["x-atoll-timestamp"]
            .to_str()
            .unwrap()
            .parse::<i64>()
            .unwrap();
        assert!(verify(&secret, sent, headers, body));
        assert!(!verify(&secret, sent + 301, headers, body));
        assert!(!verify(&secret, sent, headers, b"tampered"));
    }
}

#[tokio::test]
async fn concurrent_consumers_fan_out_once_only_to_matching_subscriptions() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let host = Host::new(&store);
    let (receiver, url) = listen().await;
    let (a, first) = host.subscribe(&url, &[]).await;
    let (b, second) = host.subscribe(&url, &["network"]).await;
    let (filtered, _) = host.subscribe(&url, &["dev"]).await;
    let release = atoll_world::MapReleaseId::generate();
    store
        .write(|tx| {
            let map = atoll_world::MapId::generate();
            events::map_published(tx, "local", map, release)?;
            events::map_published(tx, "other", map, atoll_world::MapReleaseId::generate())?;
            Ok(())
        })
        .unwrap();
    let (late, _) = host.subscribe(&url, &[]).await;
    let (l, r) = tokio::join!(worker::ingest(&store), worker::ingest(&store));
    l.unwrap();
    r.unwrap();
    for _ in 0..3 {
        let now = Timestamp::now();
        let (l, r) = tokio::join!(
            worker::deliver(&store, Arc::new(Audit), now),
            worker::deliver(&store, Arc::new(Audit), now)
        );
        l.unwrap();
        r.unwrap();
    }
    for id in [filtered, late] {
        assert_eq!(host.read("webhook.history", id).await, json!([]));
    }
    for id in [a, b] {
        let history = host.read("webhook.history", id).await;
        assert_eq!(history[0]["event"]["id"], json!(release));
        assert_eq!(history[0]["attempts"].as_array().unwrap().len(), 1);
    }
    let requests = receiver.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    for secret in [first, second] {
        assert_eq!(
            requests
                .iter()
                .filter(|(headers, body)| {
                    verify(
                        &secret,
                        Timestamp::now().into_jiff().as_second(),
                        headers,
                        body,
                    )
                })
                .count(),
            1
        );
    }
}

#[tokio::test]
async fn exhaustion_alert_pause_resume_and_confirmed_window_replay() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let host = Host::new(&store);
    let (receiver, url) = listen().await;
    let (id, _) = host.subscribe(&url, &[]).await;
    receiver.reject.store(true, Ordering::SeqCst);
    let mut failures = Vec::new();
    let mut now = Timestamp::now();
    for _ in 0..3 {
        let event = host.test_event(id).await;
        worker::ingest(&store).await.unwrap();
        now = now.max(Timestamp::now());
        for attempt in 1..=8 {
            assert!(worker::deliver(&store, Arc::new(Audit), now).await.unwrap());
            let item = &host.read("webhook.history", id).await[0];
            assert_eq!(item["attempts"].as_array().unwrap().len(), attempt);
            let record = &item["attempts"][attempt - 1];
            assert_eq!(record["status"], 429);
            assert_eq!(record["error"], "http");
            assert_eq!(record["excerpt"], "Too many requests");
            assert!(record["latency_ms"].is_u64());
            if attempt < 8 {
                let next: Timestamp =
                    serde_json::from_value(item["next_attempt_at"].clone()).unwrap();
                assert!(!worker::deliver(&store, Arc::new(Audit), now).await.unwrap());
                assert!(next > now);
                now = next;
            } else {
                assert_eq!(item["status"], "failed");
                assert_eq!(item["failure"], "attempt_limit");
                failures.push((event.clone(), item["updated_at"].clone()));
            }
        }
        now = now.checked_add(Duration::from_secs(1)).unwrap();
    }
    let view = host.read("webhook.get", id).await;
    assert_eq!(view["state"], "paused");
    assert_eq!(view["failed"], 3);
    assert!(view["pause_reason"].is_string());
    let alerts = store.read(|tx| tx.scan(ALERTS)).unwrap();
    for (operation, count) in [
        ("webhook.delivery.failed", 3),
        ("webhook.destination.paused", 1),
    ] {
        assert_eq!(
            alerts
                .iter()
                .filter(|(_, row)| row.value.operation == operation)
                .count(),
            count
        );
    }
    assert!(
        host.apply("webhook.test", json!({"id":id}), false)
            .await
            .is_err()
    );
    host.apply("webhook.resume", json!({"id":id}), false)
        .await
        .unwrap();
    let window = json!({"id":id, "from":failures[0].1, "until":failures[2].1});
    let rejected = host
        .apply("webhook.replay_failed", window.clone(), false)
        .await
        .unwrap_err();
    assert_eq!(rejected.code, ErrorCode::Forbidden);
    let bulk = host
        .apply("webhook.replay_failed", window, true)
        .await
        .unwrap();
    assert_eq!(bulk["queued"], 2);
    assert_eq!(host.read("webhook.get", id).await["failed"], 1);
    let one = json!({"id":id, "event_id":failures[2].0});
    host.apply("webhook.replay", one.clone(), false)
        .await
        .unwrap();
    assert_eq!(
        host.apply("webhook.replay", one, false)
            .await
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );
    receiver.reject.store(false, Ordering::SeqCst);
    for _ in 0..3 {
        assert!(worker::deliver(&store, Arc::new(Audit), now).await.unwrap());
    }
    let history = host.read("webhook.history", id).await;
    for item in history.as_array().unwrap() {
        assert_eq!(item["status"], "delivered");
        assert_eq!(item["replays"], 1);
        assert_eq!(item["attempts"].as_array().unwrap().len(), 9);
        assert_eq!(item["cycle_attempts"], 1);
    }
    assert_eq!(receiver.requests.lock().unwrap().len(), 27);
    assert_eq!(receiver.effects.lock().unwrap().len(), 3);
}

#[test]
fn retry_delay_is_exponential_jittered_and_capped() {
    for (attempt, secs) in (1..=8).zip([5, 10, 20, 40, 80, 160, 300, 300]) {
        let base = Duration::from_secs(secs);
        assert_eq!(worker::backoff(attempt, 0), base);
        assert_eq!(
            worker::backoff(attempt, 255),
            (base + base / 4).min(Duration::from_secs(300))
        );
    }
}

#[tokio::test]
async fn aged_out_work_fails_without_contacting_the_receiver() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let host = Host::new(&store);
    let (receiver, url) = listen().await;
    let (id, _) = host.subscribe(&url, &[]).await;
    host.test_event(id).await;
    worker::ingest(&store).await.unwrap();
    let tomorrow = Timestamp::now()
        .checked_add(Duration::from_secs(86400))
        .unwrap();
    assert!(
        !worker::deliver(&store, Arc::new(Audit), tomorrow)
            .await
            .unwrap()
    );
    assert_eq!(
        host.read("webhook.history", id).await[0]["failure"],
        "age_limit"
    );
    assert!(receiver.requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn filter_widening_cannot_retroactively_subscribe_or_drop_matching_events() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let host = Host::new(&store);
    let (_receiver, url) = listen().await;
    let (a, _) = host.subscribe(&url, &["dev"]).await;
    let (b, _) = host.subscribe(&url, &["network"]).await;
    let publish = || {
        let release = atoll_world::MapReleaseId::generate();
        store
            .write(|tx| {
                events::map_published(tx, "local", atoll_world::MapId::generate(), release)?;
                Ok(())
            })
            .unwrap();
        release
    };
    let before = publish();
    for id in [a, b] {
        host.apply(
            "webhook.update",
            json!({
                "id":id, "url":url, "description":"Both environments",
                "events":["map.release.published"], "environments":[],
            }),
            false,
        )
        .await
        .unwrap();
    }
    let after = publish();
    worker::ingest(&store).await.unwrap();
    let widened = host.read("webhook.history", a).await;
    assert_eq!(widened.as_array().unwrap().len(), 1);
    assert_eq!(widened[0]["event"]["id"], json!(after));
    let retained = host.read("webhook.history", b).await;
    assert_eq!(retained.as_array().unwrap().len(), 2);
    assert_eq!(retained[1]["event"]["id"], json!(before));
}

#[tokio::test]
async fn control_host_worker_sends_signed_tests_and_protects_live_claims() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let mut host = Host::new(&store);
    host.registry.enable_webhook_worker(Audit);
    let (receiver, url) = listen().await;
    let (id, first) = host.subscribe(&url, &[]).await;
    let rotated = host
        .apply("webhook.rotate", json!({"id":id}), false)
        .await
        .unwrap();
    host.test_event(id).await;
    worker::ingest(&store).await.unwrap();
    let claim = worker::claim(&store, &Audit, Timestamp::now())
        .unwrap()
        .unwrap();
    assert_eq!(
        host.apply("webhook.disable", json!({"id":id}), false)
            .await
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );
    drop(claim);
    // A second test can be consumed while the abandoned first claim is leased.
    let event = host.test_event(id).await;
    let registry = Arc::new(host.registry);
    let task = tokio::spawn(registry.run_jobs(store, |_| Err(internal())));
    tokio::time::timeout(Duration::from_secs(5), async {
        while !receiver.effects.lock().unwrap().contains(&event) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    task.abort();
    let requests = receiver.requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    for secret in [first.as_str(), rotated["secret"].as_str().unwrap()] {
        assert!(verify(
            secret,
            Timestamp::now().into_jiff().as_second(),
            &requests[0].0,
            &requests[0].1
        ));
    }
}

#[tokio::test]
async fn erase_only_the_creator_and_expire_history_without_replaying() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let host = Host::new(&store);
    let account = host.ctx.principal.id.parse().unwrap();
    let (receiver, url) = listen().await;
    let (id, key) = host.subscribe(&url, &[]).await;
    host.test_event(id).await;
    worker::ingest(&store).await.unwrap();
    let now = Timestamp::now();
    store
        .write(|tx| {
            assert!(privacy::discover(tx, account)?);
            assert!(privacy::export(tx, AccountId::generate())?.is_empty());
            let rows = privacy::export(tx, account)?;
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].as_object().unwrap().len(), 2);
            for private in [&url, &key, &host.ctx.principal.id] {
                assert!(!json!(rows).to_string().contains(private.as_str()));
            }
            privacy::erase(tx, account)?;
            assert!(!privacy::discover(tx, account)?);
            assert_eq!(privacy::retain(tx, now, now)?, 0);
            Ok(())
        })
        .unwrap();
    assert_eq!(host.read("webhook.get", id).await["owner"], "unassigned");
    worker::deliver(&store, Arc::new(Audit), now).await.unwrap();
    let history = host.read("webhook.history", id).await;
    let cutoff = serde_json::from_value(history[0]["updated_at"].clone()).unwrap();
    store
        .write(|tx| {
            assert_eq!(privacy::expired(tx, cutoff, cutoff)?, 1);
            assert_eq!(privacy::retain(tx, cutoff, cutoff)?, 1);
            assert_eq!(privacy::retain(tx, cutoff, cutoff)?, 0);
            assert!(tx.scan(PENDING)?.is_empty());
            Ok(())
        })
        .unwrap();
    worker::ingest(&store).await.unwrap();
    assert_eq!(host.read("webhook.history", id).await, json!([]));
    assert_eq!(receiver.requests.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn inactive_retries_age_out_only_after_the_window_and_the_last_lease() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let host = Host::new(&store);
    let url = format!("http://{}/", Ipv4Addr::LOCALHOST);
    let (id, _) = host.subscribe(&url, &[]).await;
    let key = (id, host.test_event(id).await);
    worker::ingest(&store).await.unwrap();
    let start = store
        .read(|tx| Ok(tx.get(DELIVERIES, &key)?.unwrap().value.cycle_started_at))
        .unwrap();
    let end = start.checked_add(Duration::from_secs(24 * 3600)).unwrap();
    let last = end.checked_sub(Duration::from_secs(1)).unwrap();
    host.apply("webhook.disable", json!({"id": id}), false)
        .await
        .unwrap();
    store
        .write(|tx| {
            assert_eq!(privacy::retain(tx, last, last)?, 0, "still retryable");
            assert_eq!(
                privacy::expired(tx, end, end)?,
                1,
                "disabled at the deadline"
            );
            Ok(())
        })
        .unwrap();
    host.apply("webhook.resume", json!({"id": id}), false)
        .await
        .unwrap();
    store
        .write(|tx| {
            assert_eq!(
                privacy::retain(tx, end, end)?,
                0,
                "active failures use the worker"
            );
            Ok(())
        })
        .unwrap();

    let claim = worker::claim(&store, &Audit, last).unwrap().unwrap();
    let lease = last.checked_add(Duration::from_secs(30)).unwrap();
    store
        .write(|tx| {
            // A different delivery for this destination can trip the pause
            // threshold while this one is still being sent.
            let mut dest = tx.get(DESTINATIONS, &id)?.unwrap();
            dest.value.view.state = State::Paused;
            tx.put(DESTINATIONS, &id, &dest.value, Some(dest.version))?;
            assert_eq!(privacy::retain(tx, lease, lease)?, 0, "sender still live");
            Ok(())
        })
        .unwrap();
    drop(claim);
    store
        .write(|tx| {
            assert_eq!(privacy::retain(tx, end, end)?, 0, "lease not expired");
            assert_eq!(privacy::retain(tx, lease, start)?, 0, "recent attempt");
            assert_eq!(privacy::expired(tx, lease, last)?, 1);
            assert_eq!(privacy::retain(tx, lease, last)?, 1);
            assert_eq!(privacy::retain(tx, lease, last)?, 0);
            assert!(tx.get(PENDING, &key)?.is_none());
            assert!(tx.get(DELIVERIES, &key)?.is_none());
            Ok(())
        })
        .unwrap();
    host.apply("webhook.resume", json!({"id": id}), false)
        .await
        .unwrap();
    worker::ingest(&store).await.unwrap();
    assert_eq!(host.read("webhook.history", id).await, json!([]));
}
