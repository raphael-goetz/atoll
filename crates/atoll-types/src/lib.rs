//! Shared transport-independent values for Atoll clients and services.
//!
//! Resource identifiers carry their type prefix on the wire. Player identities
//! retain Minecraft's UUID representation. Chat, moderation and
//! [social operations](social) refer to network-scoped opaque players.
//! Timestamps serialize in UTC.

pub mod access;
pub mod bedrock;
pub mod calendar;
pub mod chat;
mod error;
pub mod game;
mod id;
pub mod insights;
pub mod instances;
pub mod moderation;
mod operations;
pub mod play;
pub mod players;
pub mod sanctions;
pub mod social;
mod time;

pub use error::{ApiError, ErrorCode};
pub use id::{
    AccountId, AppealId, CaseId, ContentId, GroupId, InstanceId, NetworkId, NodeId, OperationId,
    ParseIdError, PlayerId, ReleaseId, TemplateId, TicketId, TokenId,
};
pub use operations::{
    CallRequest, CallResponse, CsrfToken, EventAck, EventEnvelope, EventFrame, EventSubscription,
    EventTicket, Impact, Mode, OperationDescriptor, Plan, PlanId, Risk, Scope,
};
pub use time::{ParseTimestampError, Timestamp};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Dependencies used by the exported `define_id!` expansion.
#[doc(hidden)]
pub mod __private {
    pub use {schemars, serde, ulid};
}

/// An opaque continuation token. Clients pass the exact string back to the
/// issuing operation without interpreting it or changing the query.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(transparent)]
pub struct Cursor(String);

impl Cursor {
    /// Wrap a token produced by the operation's pagination implementation.
    pub fn new(token: impl Into<String>) -> Self {
        Self(token.into())
    }

    /// Borrow the unmodified token for a subsequent request.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A batch of results and an optional continuation for the same query.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Page<T> {
    /// Results in the order defined by the operation.
    pub items: Vec<T>,
    /// Continuation token, or `null` when this is the last page.
    pub next_cursor: Option<Cursor>,
}
