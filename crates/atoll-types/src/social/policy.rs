//! Social preferences and the edge's cross-server delivery contracts.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::PartyId;
use crate::{
    GroupId, InstanceId,
    players::{PlayerRef, SessionEpoch},
};

/// Which other players may see a presence or initiate an action.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Visibility {
    /// Any otherwise eligible player.
    Everyone,
    /// An accepted friend, in either direction.
    Friends,
    /// No other player.
    Nobody,
}

/// Player-controlled social settings. Staff concealment is a separate host fact.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Preferences {
    /// Who can discover this player's presence.
    pub visibility: Visibility,
    /// Who can send this player a friend request.
    pub friend_requests: Visibility,
    /// Who can invite this player to a party.
    pub invites: Visibility,
    /// Who can send this player messages.
    pub messages: Visibility,
    /// Who can follow this player as their party leader.
    pub follow: Visibility,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            visibility: Visibility::Everyone,
            friend_requests: Visibility::Everyone,
            invites: Visibility::Friends,
            messages: Visibility::Friends,
            follow: Visibility::Friends,
        }
    }
}

/// Confirmed activity on an online session. Only the edge supplies this fact.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Activity {
    /// Lobby or hub.
    Lobby,
    /// Waiting for an unstarted game.
    WaitingGame,
    /// Participating in a running match.
    ActiveGame,
    /// Holding a queue ticket.
    Queue,
    /// Watching a match.
    Spectating,
}

/// An action by a sender towards one recipient. For a lookup the sender is
/// the viewer. For automatic following the sender is the follower.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AudienceAction {
    /// Discover a player's visible presence.
    Lookup,
    /// Send a new friendship request.
    FriendRequest,
    /// Send a party invitation.
    Invite,
    /// Dispatch a direct message or reply.
    DirectMessage,
    /// Dispatch a message within the current party.
    PartyMessage,
    /// Follow a party leader's move.
    Follow,
}

/// The authenticated party leader requests delivery to one network-local player.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InviteRequest {
    /// Intended recipient.
    pub recipient: PlayerRef,
}

/// Cross-server invitation state. Denied contacts reveal no cause or identity.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum InviteOutcome {
    /// An invitation awaits a decision until its deadline.
    Pending,
    /// The invitation cannot be offered or delivered.
    Unavailable,
    /// The deadline passed before acceptance.
    Expired,
    /// The recipient joined the party.
    Accepted,
    /// The leader withdrew the invitation.
    Revoked,
    /// The recipient refused the invitation.
    Declined,
}

/// The authenticated follower asks to join a leader at a confirmed destination.
/// A transfer replaces the leader's epoch even if they later return.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FollowRequest {
    /// A delayed automatic move cannot act on a replacement connection.
    pub follower_epoch: SessionEpoch,
    /// Current party leader.
    pub leader: PlayerRef,
    /// Expected party identity.
    pub party: PartyId,
    /// Roster revision to recheck when reserving seats.
    pub membership_revision: u64,
    /// Confirmed session generation at the proposed destination.
    pub leader_epoch: SessionEpoch,
}

/// Social eligibility precedes routing. No outcome grants a seat.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FollowOutcome {
    /// Continue with normal admission, capacity and queue checks.
    Eligible(MoveRequest),
    /// Denied, unknown or hidden target. Do not reveal which.
    Unavailable,
    /// A visible leader's session or party generation changed.
    Stale,
    /// Leave the current activity undisturbed.
    Ineligible,
}

/// Trusted runtime request for ordinary admission. Never treat this value as a
/// reservation or accept an unauthenticated caller's choice of player.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MoveRequest {
    /// Verified moving player in the runtime's network.
    pub player: PlayerRef,
    /// Current source session.
    pub epoch: SessionEpoch,
    /// Destination subject to the same admission rules as any other move.
    pub target: MoveTarget,
}

/// A runtime may name a group, an instance or a player's current destination.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum MoveTarget {
    /// Resolve a compatible instance in this group.
    Group(GroupId),
    /// Resolve the current generation of this instance.
    Instance(InstanceId),
    /// Revalidate the party, both epochs and visibility before moving.
    PartyLeader(FollowRequest),
}

/// Final result reported by the proxy or routing authority.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MoveOutcome {
    /// Destination confirmed arrival.
    Arrived,
    /// The admission queue still owns the request.
    Queued,
    /// Capacity cannot accommodate the request as a whole.
    Full,
    /// The route is missing, inaccessible or concealed.
    Unavailable,
    /// The verified session or membership revision changed.
    Stale,
}
