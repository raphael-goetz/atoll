//! Party operations and distinct player and routing projections.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::InviteRequest;
use crate::{Timestamp, define_id, players::PlayerRef};

define_id!(PartyId, "pty");
define_id!(InviteId, "inv");

/// One offer. An old response cannot consume a replacement invitation.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PartyInvite {
    /// Single-use invitation generation.
    pub id: InviteId,
    /// Party to join.
    pub party: PartyId,
    /// Leader who issued the invitation.
    pub inviter: PlayerRef,
    /// Only this player can accept or decline.
    pub recipient: PlayerRef,
    /// Exclusive deadline on the authority's clock.
    pub expires_at: Timestamp,
}

/// A player acts on their own party or a specific incoming offer.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum PartyAction {
    /// Start a party as its sole member and leader.
    Create,
    /// Offer a place without reserving it.
    Invite {
        /// Cross-server delivery request.
        request: InviteRequest,
    },
    /// Join while the offer and its policy are still valid.
    Accept {
        /// Party named on the offer.
        party: PartyId,
        /// Exact invitation generation.
        invite: InviteId,
    },
    /// Refuse a pending offer.
    Decline {
        /// Party named on the offer.
        party: PartyId,
        /// Exact invitation generation.
        invite: InviteId,
    },
    /// Withdraw an offer as leader.
    Revoke {
        /// Exact invitation generation.
        invite: InviteId,
    },
    /// Leave, choosing a successor if necessary.
    Leave,
    /// Expel another member as leader.
    Kick {
        /// Member to remove.
        member: PlayerRef,
    },
    /// Hand leadership to another member.
    Transfer {
        /// New leader.
        member: PlayerRef,
    },
    /// End the party and cancel all invitations.
    Disband,
    /// Manage a member's party chat mute independently of network sanctions.
    Mute {
        /// Member to moderate.
        member: PlayerRef,
        /// Whether party chat is locally muted.
        muted: bool,
    },
}

/// Player-facing projection. Hidden and blocked identities are omitted.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PartyView {
    /// Party identity.
    pub party: PartyId,
    /// Current membership revision, independent of pending invitations.
    pub revision: u64,
    /// Absent if the leader is hidden from the viewer.
    pub leader: Option<PlayerRef>,
    /// Visible members in join order, including the viewer.
    pub members: Vec<PlayerRef>,
    /// Visible members with a local party mute.
    pub muted: Vec<PlayerRef>,
    /// Pending offers to visible recipients, for the leader only.
    pub invites: Vec<PartyInvite>,
}

/// Trusted routing snapshot. Never expose this unfiltered roster to players.
/// Recheck the revision and sessions before reserving every seat together.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PartyRoster {
    /// Stable party identity.
    pub party: PartyId,
    /// Changes on joining, leaving or changing leadership.
    pub revision: u64,
    /// Current leader.
    pub leader: PlayerRef,
    /// Complete seat requirement, including members in reconnect grace.
    pub members: Vec<PlayerRef>,
    /// Exclusive deadlines for disconnected members still on the roster.
    pub reconnecting: BTreeMap<PlayerRef, Timestamp>,
}
