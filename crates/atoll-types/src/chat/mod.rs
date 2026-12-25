//! Chat policy, final dispatch and evidence contracts. Only trusted connection
//! adapters construct messages. Never expose a dispatch or its audience to clients.

pub mod filter;
pub mod limits;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    CaseId, Timestamp, define_id,
    players::{PlayerRef, SessionEpoch},
};
use filter::{FilterSet, Rule};
use limits::{LimitReason, RateLimits};

define_id!(MessageId, "msg");
define_id!(ChatGroupId, "cgrp");

/// The final route after command processing. Replies share the direct channel.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Route {
    /// Public chat in the sender's current audience.
    Public,
    /// One resolved player.
    Direct(PlayerRef),
    /// Resolve the last successfully delivered direct conversation at dispatch.
    Reply,
    /// A specific party.
    Party(ChatGroupId),
    /// A specific clan.
    Clan(ChatGroupId),
    /// A registered, canonical channel name.
    Custom(String),
}

impl Route {
    /// Canonical moderation, quota and configuration key.
    pub fn channel(&self) -> &str {
        match self {
            Self::Public => "public",
            Self::Direct(_) | Self::Reply => "direct",
            Self::Party(_) => "party",
            Self::Clan(_) => "clan",
            Self::Custom(name) => name,
        }
    }
}

/// A channel's membership boundary.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AudienceRule {
    /// Current public audience.
    Public,
    /// Exactly one direct conversation partner.
    Direct,
    /// Members of the specified party.
    Party,
    /// Members of the specified clan.
    Clan,
    /// Members of a registered custom channel.
    Members,
}

/// Hard limits on one rolling buffer, including the space for its index.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Window {
    /// Exclusive lifetime from trusted capture time.
    pub seconds: u32,
    /// Maximum retained bytes. Oversized entries are dropped whole.
    pub bytes: u32,
}

impl Default for Window {
    fn default() -> Self {
        Self {
            seconds: 15 * 60,
            bytes: 64 * 1024 * 1024,
        }
    }
}

/// Private channels can opt into a separate, independently bounded capture.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Retention {
    /// Use the shared public buffer.
    Public,
    /// No private capture unless a window is explicitly specified.
    Private(Option<Window>),
}

/// A canonical channel, shared by every producer including commands.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Channel {
    /// Canonical dispatch key.
    pub name: String,
    /// Who can send and receive.
    pub audience: AudienceRule,
    /// Which capture policy applies.
    pub retention: Retention,
    /// Name of the active filter set.
    pub filter: String,
    /// Player and channel quotas.
    pub limits: RateLimits,
}

/// An atomic, network-local configuration snapshot.
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Configuration {
    /// Monotonic revision, initially zero.
    pub revision: u64,
    /// Public evidence limits.
    pub public_window: Window,
    /// Registered channels including the four built-in routes.
    pub channels: Vec<Channel>,
    /// Current immutable versions of all named profiles.
    pub filters: Vec<FilterSet>,
}

impl Default for Configuration {
    fn default() -> Self {
        let channels = [
            ("public", AudienceRule::Public, Retention::Public),
            ("direct", AudienceRule::Direct, Retention::Private(None)),
            ("party", AudienceRule::Party, Retention::Private(None)),
            ("clan", AudienceRule::Clan, Retention::Private(None)),
        ]
        .into_iter()
        .map(|(name, audience, retention)| Channel {
            name: name.into(),
            audience,
            retention,
            filter: "default".into(),
            limits: RateLimits::default(),
        })
        .collect();
        Self {
            revision: 0,
            public_window: Window::default(),
            channels,
            filters: vec![FilterSet {
                name: "default".into(),
                revision: 1,
                rules: vec![],
            }],
        }
    }
}

/// A single change to a network's chat policy.
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Change {
    /// Publish a new immutable version, assigning its revision on the authority.
    Filter {
        /// Canonical profile name.
        name: String,
        /// Complete replacement rule list.
        rules: Vec<Rule>,
    },
    /// Retire an unused profile. Existing version references stay valid.
    RemoveFilter(String),
    /// Add a registered channel or replace a descriptor.
    Channel(Channel),
    /// Unregister a custom route.
    RemoveChannel(String),
    /// Resize the public rolling buffer.
    PublicWindow(Window),
}

/// A revision-checked configuration change.
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Configure {
    /// Last observed configuration revision.
    pub expected_revision: u64,
    /// Proposed policy change.
    pub change: Change,
}

/// Result of preprocessing and verification by the trusted Java adapter.
/// The adapter retains the immutable original packet and acknowledgement state.
#[derive(Clone, Copy, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Origin {
    /// No signed original is available for forwarding.
    Unsigned,
    /// The adapter verified the original. These are correlation fields only.
    Verified {
        /// Authenticated sender's session.
        epoch: SessionEpoch,
        /// Position in that session's signed stream.
        index: u32,
        /// BLAKE3 of the original validated UTF-8 body, before mutable handlers.
        body_digest: [u8; 32],
        /// Opaque fingerprint of the original signature.
        signature_digest: [u8; 32],
    },
    /// Validation or command preprocessing failed.
    Invalid,
    /// A handler already cancelled dispatch.
    Cancelled,
}

/// Final input, including programmatic sends and chat-producing commands.
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Message {
    /// Authenticated sender, checked against the trusted moderation context.
    pub sender: PlayerRef,
    /// Final resolved route.
    pub route: Route,
    /// Final candidate body. Never use as a log field or policy clock.
    pub raw: String,
    /// Signature and preprocessing state from the host.
    pub origin: Origin,
    /// Original client timestamp. Required for signed messages.
    pub client_timestamp: Option<Timestamp>,
}

/// How to encode a recipient's approved display.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Presentation {
    /// Forward the matching original verified packet without editing it.
    PreserveOriginal,
    /// Unsigned source.
    Unsigned,
    /// Rewritten or masked. Never attribute a signature to this body.
    Modified,
}

/// Exact approved literal text and its provenance.
#[derive(Clone, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Representation {
    /// Literal body after filtering, the same for every recipient.
    pub text: String,
    /// Encoding instruction for the host.
    pub presentation: Presentation,
}

/// A single permitted send. No denied identity appears in a dispatch.
#[derive(Clone, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Delivery {
    /// Stable source for correlating acknowledgements and reports.
    pub id: MessageId,
    /// Internal destination. Never include it in sender feedback.
    pub recipient: PlayerRef,
    /// The only representation authorized for this destination.
    pub display: Representation,
}

/// Redacted routing and filter denial categories.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Rejection {
    /// Validation failed, the sender changed or the attempt was cancelled.
    Invalid,
    /// Sanction or incomplete enforcement facts.
    Restricted,
    /// No eligible audience. Deliberately hides the cause.
    Unavailable,
    /// Abuse protection.
    Limited(LimitReason),
    /// Reviewed rule explanation, rendered as literal text.
    Filtered(String),
    /// Filter evaluation failed. No body is retained.
    EvaluationFailed,
}

/// Ordered history for one attempt.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    /// Entered the final pipeline.
    Attempted,
    /// No delivery permitted.
    Rejected(Rejection),
    /// Awaiting review. No delivery permitted.
    Held,
    /// At least one representation was modified.
    Transformed,
    /// One or more authorized sends failed at the host.
    DeliveryFailed,
    /// At least one representation was successfully dispatched.
    Delivered,
    /// Approved and handed to the cross-proxy relay. Says nothing about
    /// delivery on other proxies, which keep their own records.
    Relayed,
    /// The relay could not take the message for at least one other proxy.
    RelayUnavailable,
    /// Arrived from another proxy after the sender's proxy approved it.
    /// Restrictions, filters and rate limits ran there, not here.
    Received,
}

/// One approved display and the players to whom it was actually sent.
#[derive(Clone, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Displayed {
    /// Exact variant.
    pub display: Representation,
    /// Only destinations acknowledged by the host.
    pub recipients: Vec<PlayerRef>,
}

/// Redacted delivery ledger entry. Its message ID joins to the actual variants.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DeliveryRecord {
    /// Stable source reference.
    pub id: MessageId,
    /// Server capture time.
    pub at: Timestamp,
    /// Opaque author reference.
    pub sender: PlayerRef,
    /// Canonical dispatch channel.
    pub channel: String,
    /// Applied policy snapshot.
    pub configuration_revision: u64,
    /// Filter profile used for this attempt.
    pub filter: String,
    /// Active rule version.
    pub filter_revision: u64,
    /// Ordered events, including partial delivery failures.
    pub outcomes: Vec<Outcome>,
    /// Count of successful recipients across all variants.
    pub delivered: u32,
}

/// Trusted host result. Sender feedback must exclude the recipient lists.
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
pub struct Dispatch {
    /// Final disposition.
    pub record: DeliveryRecord,
    /// Grouped by exact representation. No speculative sends.
    pub displayed: Vec<Displayed>,
}

/// Captured record including checked but withheld text for review.
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
pub struct Evidence {
    /// Approved variants and actual delivery outcomes.
    pub dispatch: Dispatch,
    /// Present only on a successful hold decision.
    pub held_text: Option<String>,
}

/// Participant view excludes all other recipients and staff-only details.
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
pub struct ParticipantView {
    /// Source reference.
    pub id: MessageId,
    /// Capture time.
    pub at: Timestamp,
    /// Canonical channel.
    pub channel: String,
    /// Only representations visible to this participant.
    pub displays: Vec<Representation>,
}

/// An immutable copy, independent of subsequent ordinary buffer eviction.
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
pub struct CaseSnapshot {
    /// The case holding this source.
    pub case_id: CaseId,
    /// Time of preservation.
    pub frozen_at: Timestamp,
    /// Captured public message.
    pub evidence: Evidence,
    /// BLAKE3 of the case, preservation time and evidence tuple encoded as JSON.
    pub digest: String,
}

/// One approved message on its way from the sender's proxy to another proxy
/// of the same network. Only the sender's proxy may create it, after
/// sanctions, filters and rate limits approved the body.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Relayed {
    /// Message ID shared by the records on every proxy.
    pub id: MessageId,
    /// Author, checked against the session owner by the relay.
    pub sender: PlayerRef,
    /// Display name shown to recipients.
    pub name: String,
    /// Final route. A reply is already resolved to a direct route.
    pub route: Route,
    /// Network-approved representation before recipient preferences.
    pub display: Representation,
}
