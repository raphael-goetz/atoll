//! Fan out an ordered batch and advance the cursor in one commit. Network I/O
//! is always outside the transaction. An interrupted POST may already have
//! reached its receiver, so the next attempt keeps the same idempotency key.

use std::{
    collections::BTreeSet,
    sync::{Arc, Mutex},
    time::Duration,
};

use atoll_store::{EventStream, ReadTransaction, Storage, Store, WriteTransaction, WriteTx};
use atoll_types::{ApiError, ErrorCode, OperationId, Timestamp};
use tokio::task::spawn_blocking;

use super::{
    Attempt, CURSOR, DELIVERIES, DESTINATIONS, Delivery, DeliveryKey, Destination, PENDING, State,
    Status, events, internal, secrets, transport,
};
use crate::{
    AuditSink, PrincipalKind, Registry,
    audit::{AuditMetadata, AuditRow, Outcome},
};

const POLL: Duration = Duration::from_millis(250);
const LEASE: Duration = Duration::from_secs(30);
const MAX_AGE: Duration = Duration::from_secs(24 * 3600);
const MAX_ATTEMPTS: u8 = 8;
const PAUSE_AFTER: u32 = 3;

impl Registry {
    /// Run webhook delivery and automatic map previews alongside jobs using
    /// the installation's audit log. Standard authentication installs this sink.
    pub fn enable_webhook_worker(&mut self, audit: impl AuditSink) {
        self.worker_audit = Some(Arc::new(audit));
    }
}

pub(super) type Restore =
    dyn Fn(&crate::jobs::JobOwner) -> Result<crate::Context, ApiError> + Send + Sync;

pub(crate) async fn run(
    store: Store,
    audit: Arc<dyn AuditSink>,
    restore: Arc<Restore>,
) -> Result<(), ApiError> {
    tokio::join!(
        supervise("intake", || ingest(&store)),
        supervise("delivery", || deliver_as(
            &store,
            restore.clone(),
            audit.clone(),
            Timestamp::now()
        ))
    );
    Ok(())
}

// A transient storage or audit outage must not take down unrelated host jobs.
async fn supervise<F>(stage: &'static str, step: impl Fn() -> F + Send)
where
    F: Future<Output = Result<bool, ApiError>> + Send,
{
    loop {
        match step().await {
            Ok(true) => continue,
            Ok(false) => tokio::time::sleep(POLL).await,
            Err(error) => {
                tracing::warn!(stage, code = %error.code, "Webhook worker will retry");
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
        }
    }
}

pub(super) async fn ingest(store: &Store) -> Result<bool, ApiError> {
    let reader = store.clone();
    let (after, tail) = spawn_blocking(move || {
        reader.read(|tx| Ok((tx.get(CURSOR, &())?.map(|row| row.value), tx.outbox_tail()?)))
    })
    .await
    .map_err(|_| internal())??;
    // Creation initializes the cursor. An installation with no subscriptions
    // needs neither a key file nor a checkpoint for unrelated outbox traffic.
    let Some(after) = after.filter(|n| *n < tail) else {
        return Ok(false);
    };
    let mut stream = store.subscribe_from(after);
    let mut batch = Vec::new();
    for _ in 0..(tail - after).min(64) {
        batch.push(stream.recv().await?.ok_or_else(internal)?);
    }
    let store = store.clone();
    spawn_blocking(move || {
        let mut projected = Vec::new();
        let mut through = after;
        for event in batch {
            through = event.seq;
            if let Some(source) = events::project(&store, &event)? {
                projected.push((through, source));
            }
        }
        store
            .write(|tx| {
                let cursor = tx.get(CURSOR, &())?.ok_or_else(internal)?;
                if cursor.value != after {
                    return Ok(true); // A concurrent consumer already committed this batch.
                }
                if !projected.is_empty() {
                    let now = Timestamp::now();
                    for (id, row) in tx.scan(DESTINATIONS)? {
                        let dest = row.value;
                        for (seq, source) in &projected {
                            if source.scope != dest.scope
                                || source.target.is_some_and(|target| target != id)
                                || !dest.accepts(*seq, &source.envelope)
                                || !dest
                                    .subscriptions
                                    .accepts(&source.envelope.kind, source.pin.as_ref())
                            {
                                continue;
                            }
                            let key = (id, source.envelope.id.clone());
                            if tx.get(DELIVERIES, &key)?.is_none() {
                                let mut delivery =
                                    Delivery::new(*seq, source.envelope.clone(), now);
                                delivery.pin = source.pin.clone();
                                tx.put(DELIVERIES, &key, &delivery, Some(0))?;
                                tx.put(PENDING, &key, &now, Some(0))?;
                            }
                        }
                    }
                }
                tx.put(CURSOR, &(), &through, Some(cursor.version))?;
                Ok(true)
            })
            .map_err(ApiError::from)
    })
    .await
    .map_err(|_| internal())?
}

// The embedded database has a single process owner. In addition to a durable
// claim and revision fence, keep a guard until the HTTP future drops. Even a
// clock jump past the lease cannot create a second live sender in that process.
static LIVE: Mutex<BTreeSet<DeliveryKey>> = Mutex::new(BTreeSet::new());

// Called under the store writer. Any later claim rechecks current state.
pub(super) fn require_idle(id: OperationId) -> Result<(), ApiError> {
    if LIVE
        .lock()
        .map_err(|_| internal())?
        .iter()
        .any(|key| key.0 == id)
    {
        return Err(super::conflict("Wait for the current attempt to finish"));
    }
    Ok(())
}

struct Guard(DeliveryKey);

impl Guard {
    fn acquire(key: DeliveryKey) -> Result<Option<Self>, ApiError> {
        let mut active = LIVE.lock().map_err(|_| internal())?;
        Ok(active.insert(key.clone()).then(|| Self(key)))
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        if let Ok(mut active) = LIVE.lock() {
            active.remove(&self.0);
        }
    }
}

pub(super) struct Claim {
    guard: Guard,
    revision: u64,
    dest: Destination,
    body: Vec<u8>,
}

fn expired(delivery: &Delivery, now: Timestamp) -> bool {
    now.duration_since(delivery.cycle_started_at)
        .is_some_and(|age| age >= MAX_AGE)
}

// An inactive destination does not run through claim(), even when the
// retry window has ended. A clock jump past the durable lease must never
// discard a POST that is still live in this process.
pub(super) fn abandoned(key: &DeliveryKey, delivery: &Delivery, now: Timestamp) -> bool {
    expired(delivery, now) && LIVE.lock().is_ok_and(|live| !live.contains(key))
}

fn alert(
    tx: &mut WriteTx,
    audit: &dyn AuditSink,
    dest: &Destination,
    key: &DeliveryKey,
    operation: &'static str,
    now: Timestamp,
) -> Result<(), ApiError> {
    let request_id = OperationId::generate();
    audit.access(
        tx,
        AuditRow {
            actor: "webhook-worker".into(),
            kind: PrincipalKind::Local,
            delegation: None,
            operation: operation.into(),
            scope: dest.scope.clone(),
            target: key.0.to_string(),
            request_id,
            timestamp: now,
            outcome: Outcome::Failed,
            metadata: AuditMetadata {
                reason: Some(ErrorCode::Unavailable),
                ..Default::default()
            },
        },
    )?;
    tx.append(
        operation,
        serde_json::json!({
            "destination": key.0, "event_id": key.1, "request_id": request_id, "at": now,
        }),
    )?;
    Ok(())
}

fn fail(
    tx: &mut WriteTx,
    audit: &dyn AuditSink,
    key: &DeliveryKey,
    delivery: &mut Delivery,
    dest: &mut Destination,
    now: Timestamp,
) -> Result<(), ApiError> {
    delivery.status = Status::Failed;
    delivery.updated_at = now;
    delivery.next_attempt_at = None;
    delivery.failure = Some(
        if expired(delivery, now) {
            "age_limit"
        } else {
            "attempt_limit"
        }
        .into(),
    );
    tx.delete(PENDING, key, None)?;
    dest.view.failed = dest.view.failed.saturating_add(1);
    dest.view.last_failure_at = Some(now);
    dest.view.consecutive_failures = dest.view.consecutive_failures.saturating_add(1);
    alert(tx, audit, dest, key, "webhook.delivery.failed", now)?;
    if dest.view.consecutive_failures >= PAUSE_AFTER && dest.view.state == State::Active {
        dest.view.state = State::Paused;
        dest.view.pause_reason =
            Some("Three consecutive deliveries exhausted their retry budget".into());
        alert(tx, audit, dest, key, "webhook.destination.paused", now)?;
    }
    tx.put(DESTINATIONS, &key.0, dest, None)?;
    Ok(())
}

#[cfg(test)]
pub(super) fn claim(
    store: &Store,
    audit: &dyn AuditSink,
    now: Timestamp,
) -> Result<Option<Claim>, ApiError> {
    claim_as(store, &|_| Err(internal()), audit, now)
}

pub(super) fn claim_as(
    store: &Store,
    restore: &Restore,
    audit: &dyn AuditSink,
    now: Timestamp,
) -> Result<Option<Claim>, ApiError> {
    let next = store.read(|tx| {
        let mut next: Option<(Timestamp, DeliveryKey)> = None;
        tx.visit(PENDING, |key, row| {
            if row.value <= now
                && next.as_ref().is_none_or(|(time, _)| row.value < *time)
                && tx
                    .get(DESTINATIONS, &key.0)?
                    .is_some_and(|r| r.value.view.state == State::Active)
            {
                next = Some((row.value, key));
            }
            Ok(())
        })?;
        Ok(next)
    })?;
    let Some((_, key)) = next else {
        return Ok(None);
    };
    let Some(guard) = Guard::acquire(key)? else {
        return Ok(None);
    };
    // Restoring an expired credential can itself audit a refusal. Do this
    // outside the writer and compare the identity again inside the claim.
    let listener = store.read(|tx| {
        if tx
            .get(DELIVERIES, &guard.0)?
            .is_none_or(|row| row.value.pin.is_none())
        {
            return Ok(None);
        }
        Ok(tx
            .get(DESTINATIONS, &guard.0.0)?
            .and_then(|row| row.value.subscriptions.listener))
    })?;
    let restored = match listener.as_ref().map(restore).transpose() {
        Ok(ctx) => ctx,
        Err(e) if matches!(e.code, ErrorCode::Unauthorized | ErrorCode::Forbidden) => None,
        Err(e) => return Err(e),
    };
    store
        .write(|tx| {
            let key = &guard.0;
            if tx.get(PENDING, key)?.is_none_or(|row| row.value > now) {
                return Ok(None);
            }
            let mut dest = tx.get(DESTINATIONS, &key.0)?.ok_or_else(internal)?.value;
            if dest.view.state != State::Active {
                return Ok(None);
            }
            let row = tx.get(DELIVERIES, key)?.ok_or_else(internal)?;
            let mut delivery = row.value;
            if let Some(pin) = &delivery.pin {
                if dest.subscriptions.listener != listener {
                    return Ok(None);
                }
                if let Err(error) = dest.subscriptions.check_delivery(
                    restored.as_ref(),
                    tx,
                    &delivery.event.kind,
                    pin,
                ) {
                    // A storage or identity service outage must leave this
                    // item scheduled. Only a lost entitlement needs an edit.
                    if !matches!(
                        error.code,
                        ErrorCode::Unauthorized | ErrorCode::Forbidden | ErrorCode::Conflict
                    ) {
                        return Err(error.into());
                    }
                    dest.view.state = State::Paused;
                    dest.view.pause_reason = Some(
                        "Check the event permission and update this subscription before resuming"
                            .into(),
                    );
                    tx.put(DESTINATIONS, &key.0, &dest, None)?;
                    alert(tx, audit, &dest, key, "webhook.destination.paused", now)?;
                    return Ok(None);
                }
            }
            if delivery.status == Status::InFlight {
                delivery.attempts.last_mut().ok_or_else(internal)?.error =
                    Some("interrupted".into());
            }
            if expired(&delivery, now) || delivery.cycle_attempts >= MAX_ATTEMPTS {
                fail(tx, audit, key, &mut delivery, &mut dest, now)?;
                tx.put(DELIVERIES, key, &delivery, Some(row.version))?;
                return Ok(None);
            }
            let deadline = now.checked_add(LEASE).ok_or_else(internal)?;
            delivery.status = Status::InFlight;
            delivery.next_attempt_at = None;
            delivery.updated_at = now;
            delivery.cycle_attempts += 1;
            delivery.attempts.push(Attempt {
                at: now,
                replay: delivery.replays,
                status: None,
                latency_ms: None,
                excerpt: String::new(),
                error: None,
            });
            let body = super::redact::body(&dest, &delivery.event)?;
            let revision = tx.put(DELIVERIES, key, &delivery, Some(row.version))?;
            tx.put(PENDING, key, &deadline, None)?;
            Ok(Some(Claim {
                guard,
                revision,
                dest,
                body,
            }))
        })
        .map_err(Into::into)
}

/// Longest pause between two attempts, whoever asks for it.
pub(super) const MAX_DELAY: Duration = Duration::from_secs(300);

/// Wait at least as long as a rate-limited receiver asked for, up to the cap.
fn pause(backoff: Duration, retry_after: Option<Duration>) -> Duration {
    backoff.max(retry_after.unwrap_or_default().min(MAX_DELAY))
}

pub(super) fn backoff(attempt: u8, jitter: u8) -> Duration {
    let millis = 5_000_u64 << attempt.saturating_sub(1).min(6);
    Duration::from_millis(millis + millis * u64::from(jitter) / 1020).min(MAX_DELAY)
}

fn complete(
    store: &Store,
    audit: &dyn AuditSink,
    claim: Claim,
    result: transport::Outcome,
    now: Timestamp,
) -> Result<(), ApiError> {
    let key = &claim.guard.0;
    store
        .write(|tx| {
            let Some(row) = tx.get(DELIVERIES, key)? else {
                return Ok(());
            };
            if row.version != claim.revision {
                return Ok(());
            }
            let mut delivery = row.value;
            let mut dest = tx.get(DESTINATIONS, &key.0)?.ok_or_else(internal)?.value;
            let attempt = delivery.attempts.last_mut().ok_or_else(internal)?;
            attempt.latency_ms = Some(result.latency_ms);
            attempt.status = result.status;
            attempt.excerpt = result.excerpt;
            attempt.error = result.error;
            delivery.updated_at = now;
            if attempt.error.is_none() {
                delivery.status = Status::Delivered;
                tx.delete(PENDING, key, None)?;
                if dest.view.consecutive_failures != 0 {
                    dest.view.consecutive_failures = 0;
                    tx.put(DESTINATIONS, &key.0, &dest, None)?;
                }
            } else if delivery.cycle_attempts >= MAX_ATTEMPTS || expired(&delivery, now) {
                fail(tx, audit, key, &mut delivery, &mut dest, now)?;
            } else {
                let jitter = getrandom::u32().map_err(|_| internal())? as u8;
                let deadline = delivery
                    .cycle_started_at
                    .checked_add(MAX_AGE)
                    .ok_or_else(internal)?;
                let due = now
                    .checked_add(pause(
                        backoff(delivery.cycle_attempts, jitter),
                        result.retry_after,
                    ))
                    .ok_or_else(internal)?
                    .min(deadline);
                delivery.status = Status::Queued;
                delivery.next_attempt_at = Some(due);
                tx.put(PENDING, key, &due, None)?;
            }
            tx.put(DELIVERIES, key, &delivery, Some(row.version))?;
            Ok(())
        })
        .map_err(Into::into)
}

pub(super) async fn post(
    store: &Store,
    claim: &mut Claim,
    now: Timestamp,
) -> Result<transport::Outcome, ApiError> {
    let data = store.data_dir().to_owned();
    let key = spawn_blocking(move || secrets::Key::existing(&data))
        .await
        .map_err(|_| internal())??;
    let view = &claim.dest.view;
    let signature = key.sign(&view.id.to_string(), &claim.dest.secrets, now, &claim.body)?;
    let url = super::endpoint::target(store.data_dir(), &claim.dest)?;
    Ok(transport::send(
        &url,
        view.allow_private,
        view.development_http,
        &claim.guard.0.1,
        &secrets::timestamp(now),
        &signature,
        std::mem::take(&mut claim.body),
    )
    .await)
}

#[cfg(test)]
pub(super) async fn deliver(
    store: &Store,
    audit: Arc<dyn AuditSink>,
    now: Timestamp,
) -> Result<bool, ApiError> {
    deliver_as(store, Arc::new(|_| Err(internal())), audit, now).await
}

async fn deliver_as(
    store: &Store,
    restore: Arc<Restore>,
    audit: Arc<dyn AuditSink>,
    now: Timestamp,
) -> Result<bool, ApiError> {
    let reader = store.clone();
    let sink = audit.clone();
    let Some(mut work) = spawn_blocking(move || claim_as(&reader, &*restore, &*sink, now))
        .await
        .map_err(|_| internal())??
    else {
        return Ok(false);
    };
    let result = post(store, &mut work, now)
        .await
        .unwrap_or_else(|_| transport::Outcome {
            status: None,
            latency_ms: 0,
            excerpt: String::new(),
            error: Some("signing_key".into()),
            retry_after: None,
        });
    let store = store.clone();
    spawn_blocking(move || complete(&store, &*audit, work, result, Timestamp::now().max(now)))
        .await
        .map_err(|_| internal())??;
    Ok(true)
}
