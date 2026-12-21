//! Transactional seat accounting. The control plane serializes the ledger,
//! current directory, policy, verified roster and request receipt together.
//! A destination never obtains authority from a count or a forwarded UUID.

mod ledger;
mod metrics;
mod pressure;

use atoll_types::{
    PlayerId, Timestamp,
    players::{PlayerRef, SessionEpoch},
    social::PartyId,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{RouteRequest, Target};

pub use atoll_types::OperationId as RequestId;
pub use ledger::{Allocation, Ledger};
pub use metrics::SeatMetrics;
pub use pressure::Pressure;

atoll_types::define_id!(ReservationId, "seat");

/// Independent global ceilings. The Java server-list maximum is presentation only.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Limits {
    /// Players taking part in gameplay.
    pub participants: u32,
    /// Authorized observers.
    pub spectators: u32,
    /// Both roles combined.
    pub connections: u32,
    /// Seconds to complete arrival. Expiry is exclusive.
    pub hold_seconds: u32,
    /// Seconds to protect a seat after edge loss. Zero disables protection.
    pub reconnect_seconds: u32,
    /// Seconds to remember a committed request ID. A request ID dated before
    /// this window is refused instead of applied, and its receipt is pruned.
    #[serde(default = "default_replay_seconds")]
    pub replay_seconds: u32,
}

/// Default replay window for request IDs: 24 hours.
pub const REPLAY_SECONDS: u32 = 24 * 60 * 60;

fn default_replay_seconds() -> u32 {
    REPLAY_SECONDS
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            participants: u32::MAX,
            spectators: u32::MAX,
            connections: u32::MAX,
            hold_seconds: 30,
            reconnect_seconds: 30,
            replay_seconds: REPLAY_SECONDS,
        }
    }
}

/// A connection consumes one seat in exactly one role.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// Plays the game.
    Participant,
    /// Observes gameplay without taking part.
    Spectator,
}

impl RouteRequest {
    /// Role requested by the trusted routing context.
    pub fn role(&self) -> Role {
        if self.player_state.as_deref() == Some("spectator") {
            Role::Spectator
        } else {
            Role::Participant
        }
    }

    pub(crate) fn role_allowed(&self) -> bool {
        self.role() != Role::Spectator || self.permissions.iter().any(|p| p == "network.spectate")
    }
}

/// A verified login. Never include these fields in traces or operator views.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Member {
    /// Authenticated Java profile.
    pub player: PlayerId,
    /// Owner at issue time. Transfers must prove the new epoch at confirmation.
    pub epoch: SessionEpoch,
    /// Registry subject. Required on managed networks.
    pub reference: Option<PlayerRef>,
}

/// Fence supplied by a party queue or matchmaking caller.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct PartyRevision {
    /// Owning social party.
    pub party: PartyId,
    /// Exact membership revision captured by the caller.
    pub revision: u64,
}

/// Host-verified assignment bound to the exact seat and signed handoff.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct MatchPlacement {
    /// Allocation lifetime. Distinct from the process generation.
    pub lease: ReservationId,
    /// Instance-local slot for shared hosts, absent on a dedicated host.
    pub slot: Option<u32>,
    /// Reset counter at allocation, fencing any subsequent round.
    pub resets: u64,
    /// Immutable rules revision.
    pub revision: u64,
    /// One-based team.
    pub team: u8,
    /// Team damage policy.
    pub friendly_fire: bool,
}

/// Claim for a single member. A party shares one reservation identifier.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Claim {
    /// Set only by the match allocator under the admission writer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placement: Option<MatchPlacement>,
    /// Stable identifier for reconciliation.
    pub reservation: ReservationId,
    /// Exact destination lifetime.
    pub target: Target,
    /// Independently authenticated claimant.
    pub member: Member,
    /// Runtime must enforce this role before confirming.
    pub role: Role,
    /// Exclusive deadline on the authority's clock.
    pub expires_at: Timestamp,
}

/// State of one claim. Uncertain seats stay charged until explicitly resolved.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// Allocated, before forwarding.
    Held,
    /// The named destination is preparing this arrival.
    Redeemed,
    /// Awaiting proof of arrival or absence by reservation ID.
    Uncertain,
    /// Confirmed by the runtime.
    Occupied,
    /// Protected after edge loss.
    Grant,
    /// No longer active.
    Released,
}

/// Fixed-cardinality refusal reasons. No request or identity data is exposed.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error, Serialize, Deserialize)]
pub enum SeatError {
    /// Destination role or total limit.
    #[error("destination full")]
    Full,
    /// Network role or total limit.
    #[error("network full")]
    GlobalFull,
    /// Authority or verified inputs unavailable.
    #[error("admission authority unavailable")]
    Unavailable,
    /// Another claim is in progress or the request ID has a different binding.
    #[error("conflicting seat request")]
    Conflict,
    /// Resolve a previous outcome before trying another destination.
    #[error("arrival requires reconciliation")]
    Uncertain,
    /// A policy, lease, phase or readiness check failed.
    #[error("destination ineligible")]
    Ineligible,
    /// Wrong destination lifetime, session or player.
    #[error("stale seat binding")]
    Stale,
    /// The deadline passed before arrival.
    #[error("reservation expired")]
    Expired,
    /// Stale, incomplete or ineligible roster.
    #[error("party changed or unavailable")]
    Party,
    /// Already committed. Do not start a second move.
    #[error("request already committed")]
    Replay,
    /// The request ID is dated before the replay window, or too far ahead of
    /// the authority clock. Its receipt may be gone, so nothing was applied.
    /// Check the earlier outcome, then retry with a new request ID.
    #[error("request ID outside the replay window")]
    RequestExpired,
}

/// Redacted per-seat explanation. Only the reservation ID links party rows.
#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct SeatView {
    /// Correlation handle. This alone cannot authorize a transition.
    pub reservation: ReservationId,
    /// Exact backend lifetime.
    pub target: Target,
    /// Gameplay phase at allocation.
    pub phase: Option<String>,
    /// Connection role.
    pub role: Role,
    /// Current charge.
    pub status: Status,
    /// Time since the reservation was issued.
    pub age_seconds: u64,
    /// Automatic release deadline, if one applies.
    pub expires_at: Option<Timestamp>,
}

/// A non-mutating view at one authority timestamp.
#[derive(Clone, Debug, Default, Serialize, JsonSchema)]
pub struct Inspection {
    /// Includes pending, uncertain and protected reconnect seats.
    pub held: u32,
    /// Runtime-confirmed connections.
    pub occupied: u32,
    /// Protected reconnect seats included in held.
    pub grants: u32,
    /// New commitments are suspended.
    pub suspended: bool,
    /// Live seats. Expired claims are omitted even without a new writer.
    pub reservations: Vec<SeatView>,
}
