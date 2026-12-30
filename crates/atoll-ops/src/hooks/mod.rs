//! Durable webhook subscriptions. The only paths to the signing key are
//! credential issuance and the delivery worker, never a read or a receipt.

mod endpoint;
pub(crate) mod events;
mod operations;
pub mod privacy;
mod redact;
mod secrets;
mod transport;
mod worker;

#[cfg(test)]
pub(crate) async fn ingest_for_test(store: &atoll_store::Store) -> Result<(), ApiError> {
    while worker::ingest(store).await? {}
    Ok(())
}

#[cfg(test)]
pub(crate) fn claim_for_test(
    store: &atoll_store::Store,
    restore: &worker::Restore,
    audit: &dyn crate::AuditSink,
) -> Result<bool, ApiError> {
    Ok(worker::claim_as(store, restore, audit, Timestamp::now())?.is_some())
}

use std::collections::{BTreeMap, BTreeSet};

use atoll_store::{ReadTransaction, Record, Table};
use atoll_types::{ApiError, ErrorCode, OperationId, Timestamp};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use events::Envelope;
pub(super) use operations::register;
pub(crate) use redact::scrub;
pub(crate) use transport::{Answer, Reach, reach, resolve};
pub(super) use worker::run;

type Id = OperationId;
type DeliveryKey = (Id, String);

const DESTINATIONS: Table<Id, Destination> = Table::new("webhooks.destinations", 1);
const CURSOR: Table<(), u64> = Table::new("webhooks.cursor", 1);
// The scheduler visits only outstanding work, never terminal history.
const PENDING: Table<DeliveryKey, Timestamp> = Table::new("webhooks.pending", 1);
const DELIVERIES: Table<DeliveryKey, Delivery> = Table::new("webhooks.deliveries", 1);

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum State {
    Active,
    Disabled,
    Paused,
}

#[derive(Serialize, Deserialize)]
struct Destination {
    #[serde(default)]
    subscriptions: events::Subscriptions,
    scope: String,
    // Prevent a new subscription from receiving a pre-existing outbox backlog.
    after: u64,
    // Keep only boundaries still ahead of the durable consumer cursor. A
    // widening edit must not authorize earlier events retroactively.
    previous: Vec<PreviousFilter>,
    secrets: secrets::Secrets,
    view: View,
    /// The full address. The view then holds only its masked form. Absent on
    /// records from before every address was sealed, until their next update.
    #[serde(default)]
    sealed_url: Option<crate::sealing::Sealed>,
}

#[derive(Serialize, Deserialize)]
struct PreviousFilter {
    through: u64,
    #[serde(default)]
    pins: BTreeMap<String, events::EventPin>,
    events: BTreeSet<String>,
    environments: BTreeSet<String>,
}

impl PreviousFilter {
    fn accepts(&self, source: &events::Source) -> bool {
        let event = &source.envelope;
        self.pins.get(&event.kind) == source.pin.as_ref()
            && matches_filter(event, &self.events, &self.environments)
    }
}

impl Destination {
    fn accepts(&self, sequence: u64, source: &events::Source) -> bool {
        let event = &source.envelope;
        sequence > self.after
            && self.subscriptions.accepts(&event.kind, source.pin.as_ref())
            && self.view.state != State::Disabled
            && self.view.accepts(event)
            && self
                .previous
                .iter()
                .find(|f| f.through >= sequence)
                .is_none_or(|f| f.accepts(source))
    }
}

#[derive(Serialize, Deserialize, JsonSchema)]
struct View {
    id: Id,
    owner: String,
    /// Scheme and host only. The full address is never returned.
    url: String,
    description: String,
    events: BTreeSet<String>,
    environments: BTreeSet<String>,
    allow_private: bool,
    development_http: bool,
    overlap_until: Option<Timestamp>,
    state: State,
    pause_reason: Option<String>,
    /// Unresolved persistent failures, including those from before a resume.
    failed: u64,
    consecutive_failures: u32,
    last_failure_at: Option<Timestamp>,
    /// Body format. Destinations created before step 88 use the envelope.
    #[serde(default)]
    format: redact::Format,
    /// Studio address that moderation notifications link to, behind sign-in.
    #[serde(default)]
    studio_url: Option<String>,
}

impl View {
    fn accepts(&self, event: &Envelope) -> bool {
        matches_filter(event, &self.events, &self.environments)
    }
}

fn matches_filter(
    event: &Envelope,
    events: &BTreeSet<String>,
    environments: &BTreeSet<String>,
) -> bool {
    event.kind == events::TEST
        || events.contains(&event.kind)
            && (environments.is_empty() || environments.contains(&event.environment))
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum Status {
    Queued,
    InFlight,
    Delivered,
    Failed,
    Cancelled,
}

#[derive(Serialize, Deserialize, JsonSchema)]
struct Delivery {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(skip)]
    pin: Option<events::EventPin>,
    sequence: u64,
    event: Envelope,
    status: Status,
    updated_at: Timestamp,
    next_attempt_at: Option<Timestamp>,
    failure: Option<String>,
    /// Attempts and age are bounded independently for each explicit replay.
    cycle_started_at: Timestamp,
    cycle_attempts: u8,
    replays: u32,
    attempts: Vec<Attempt>,
}

impl Delivery {
    fn new(sequence: u64, event: Envelope, now: Timestamp) -> Self {
        Self {
            sequence,
            pin: None,
            cycle_started_at: event.occurred_at,
            event,
            status: Status::Queued,
            updated_at: now,
            next_attempt_at: Some(now),
            failure: None,
            cycle_attempts: 0,
            replays: 0,
            attempts: Vec::new(),
        }
    }
}

#[derive(Serialize, Deserialize, JsonSchema)]
struct Attempt {
    at: Timestamp,
    replay: u32,
    status: Option<u16>,
    latency_ms: Option<u64>,
    excerpt: String,
    error: Option<String>,
}

fn internal() -> ApiError {
    ApiError::new(ErrorCode::Internal, "Webhook worker unavailable")
}

fn invalid(message: &'static str) -> ApiError {
    ApiError::new(ErrorCode::InvalidInput, message)
}

fn conflict(message: &'static str) -> ApiError {
    ApiError::new(ErrorCode::Conflict, message)
}

fn destination(
    tx: &impl ReadTransaction,
    scope: &str,
    id: Id,
) -> Result<Record<Destination>, ApiError> {
    tx.get(DESTINATIONS, &id)?
        .filter(|row| row.value.scope == scope)
        .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "Webhook destination not found"))
}

#[cfg(test)]
mod discord_tests;
#[cfg(test)]
mod tests;
