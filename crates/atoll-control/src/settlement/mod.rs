//! Network service calls. The control process owns durable state, while the
//! executable supplies the sandbox and the live authority checks. No match
//! or engine type crosses this boundary.

use atoll_kraken::RevisionRef;
use atoll_store::{View, WriteTx};
use atoll_types::{ApiError, ErrorCode, NetworkId, ReleaseId, players::PlayerRef};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Immutable graph selected by the host. A later change of the active
/// release cannot change an existing enrolment's terms.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Pins {
    /// Published graph, including all referenced definitions.
    pub release: ReleaseId,
    /// Permanent entry and its exact revision.
    pub root: RevisionRef,
    /// Expected type of the root.
    pub family: String,
}

/// Verified by the host independently of the event body.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Evidence {
    /// Registered evidence schema.
    pub kind: String,
    /// Schema revision.
    pub version: u32,
    /// Host-authenticated fields.
    pub body: Value,
}

/// One occurrence. Preserve all fields when retrying after a lost response.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Trigger {
    /// Stable source delivery identity.
    pub id: String,
    /// Registered event or operation.
    pub kind: String,
    /// Event version.
    pub version: u32,
    /// Authenticated producer.
    pub source: String,
    /// Trusted UTC milliseconds.
    pub occurred_at: u64,
    /// Public input. Never used as evidence.
    pub body: Value,
    /// Only a trusted adapter can provide this.
    pub proof: Option<Evidence>,
}

/// Identity established by the host, separate from the affected player.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub enum Caller {
    /// Opaque network reference.
    Player(PlayerRef),
    /// Authenticated principal.
    Staff(String),
    /// Trusted event producer.
    Part(String),
    /// Durable named alarm.
    Clock,
}

/// One independently receipted consumer. Never deserialize from a client.
/// For operations the adapter checks caller scope and confirmation and
/// repeats that check in the transaction consuming the prepared answer.
#[derive(Clone, Debug, Serialize)]
pub struct DeliveryRequest {
    /// Authenticated network.
    pub network: NetworkId,
    /// Generation the adapter authorized.
    pub generation: u64,
    /// Subscribed recipe or registered operation, never an arbitrary function.
    pub consumer: String,
    /// Origin and occurrence time.
    pub trigger: Trigger,
    /// Authenticated actor.
    pub caller: Caller,
    /// Affected player, if any.
    pub subject: Option<PlayerRef>,
    /// Host-selected entry, if any.
    pub pins: Option<Pins>,
    /// Named operation inputs or recipe inputs.
    pub arguments: Value,
}

/// Caller-private projection. The adapter authorizes the caller for the
/// fact's right before reading and repeats the check at apply.
pub struct FactRequest {
    /// Authenticated network.
    pub network: NetworkId,
    /// Generation whose schema and grants the caller saw.
    pub generation: u64,
    /// Qualified fact ID.
    pub fact: String,
    /// Every player key must refer to this caller.
    pub caller: PlayerRef,
    /// Complete resolved key, including any entry.
    pub key: Value,
}

/// The first accepted answer, also returned on replay.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Answer {
    /// Named output of the operation or recipe.
    pub output: Value,
    /// Approved message keys for the affected player.
    pub messages: Vec<String>,
    /// Opaque movement receipts, in proposal order.
    pub movements: Vec<String>,
}

/// Preparation runs in a blocking worker, never under a writer or on a tick.
pub trait Service: Send + Sync {
    /// Resolve and execute against one snapshot. No effects escape here.
    fn prepare(&self, request: &DeliveryRequest) -> Result<Box<dyn PreparedDelivery>, ApiError>;
    /// Evaluate only the named projection, without opening the guest.
    fn fact(&self, tx: View<'_>, request: &FactRequest) -> Result<Value, ApiError>;
}

/// Use the same writer as the enclosing operation's audit and retry receipt.
pub trait PreparedDelivery: Send {
    /// For a read or a preview. This is not a payment receipt.
    fn output(&self) -> &Value;
    /// The proposal for a reviewer, one entry per effect. Name declared
    /// things and amounts only, never a player, a record key or guest text.
    fn effects(&self) -> Value;
    /// The version of every read. A plan binds itself to this state without
    /// showing it to anyone.
    fn observed(&self) -> Value;
    /// Recheck authority, evidence and all reads before accepting effects.
    /// Propagate errors to abort the enclosing transaction.
    fn commit(self: Box<Self>, tx: &mut WriteTx) -> atoll_store::Result<Answer>;
    /// Apply a player order with the separate confirmation obtained by the
    /// trusted host. Reject an approval from another network or caller.
    fn commit_confirmed(
        self: Box<Self>,
        _tx: &mut WriteTx,
        _approval: &ledger::Approval,
    ) -> atoll_store::Result<Answer> {
        Err(unavailable().into())
    }
}

/// Fail closed on hosts that have not attached a service worker.
pub struct Unavailable;

impl Service for Unavailable {
    fn prepare(&self, _: &DeliveryRequest) -> Result<Box<dyn PreparedDelivery>, ApiError> {
        Err(unavailable())
    }

    fn fact(&self, _: View<'_>, _: &FactRequest) -> Result<Value, ApiError> {
        Err(unavailable())
    }
}

fn unavailable() -> ApiError {
    ApiError::new(ErrorCode::Unavailable, "This network cannot run parts yet")
}

pub mod clock;
pub mod failures;
pub mod interaction;
pub mod ledger;
pub mod publication;
pub mod receipts;
pub mod records;
