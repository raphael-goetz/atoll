//! Network-scoped social contracts. Player reads contain opaque references and
//! coarse presence only. Routing and session inputs belong to trusted hosts.

mod party;
mod policy;

pub use party::*;
pub use policy::*;

use crate::{
    GroupId, InstanceId, NetworkId,
    players::{PlayerRef, SessionEpoch},
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// One change to a relationship. The authenticated principal supplies the actor.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FriendChange {
    /// Other player in this network.
    pub target: PlayerRef,
    /// Requested transition.
    pub action: FriendAction,
}

/// Friendship and unilateral block transitions.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FriendAction {
    /// Request a new friendship.
    Request,
    /// Accept an incoming request.
    Accept,
    /// Decline an incoming request.
    Refuse,
    /// End a friendship or withdraw an outgoing request.
    Remove,
    /// Sever the relationship and prevent contact in both directions.
    Block,
    /// Remove only the caller's block. Previous relationships stay removed.
    Unblock,
}

/// A staff concealment decision independent of player preferences.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Hide {
    /// Network-local subject.
    pub target: PlayerRef,
    /// Suppress this identity in all social projections.
    pub hidden: bool,
}

/// Inspect one player's visible presence.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Lookup {
    /// Network-local subject.
    pub target: PlayerRef,
}

/// Read the authenticated player's own social state.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Overview {}

/// Public destination category, without a route, game phase or session proof.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Category {
    /// Hub or social space.
    Lobby,
    /// Waiting, playing or watching.
    Game,
    /// Admission or matchmaking queue.
    Queue,
}

/// Visible status for a known player.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Presence {
    /// The registry has confirmed an open session.
    pub online: bool,
    /// Absent when offline or awaiting a confirmed activity after a move.
    pub destination: Option<Category>,
}

/// A viewer-specific snapshot. An omitted person must not be inferred from counts.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SocialView {
    /// Opaque version of the player's own row, zero before the first change.
    pub revision: u64,
    /// The player's own settings.
    pub preferences: Preferences,
    /// The player's own status.
    pub presence: Presence,
    /// Accepted friends currently visible to this player.
    pub friends: Vec<PlayerRef>,
    /// Visible incoming friend requests.
    pub incoming: Vec<PlayerRef>,
    /// Visible outgoing friend requests.
    pub outgoing: Vec<PlayerRef>,
    /// The caller's own block list, excluding concealed identities.
    pub blocked: Vec<PlayerRef>,
    /// The caller's current party, if any.
    pub party: Option<PartyView>,
    /// Actionable offers, filtered again at delivery and acceptance.
    pub invites: Vec<PartyInvite>,
}

/// Authoritative session events. Only the player registry opens and closes
/// epochs. An activity report carries an increasing number within that epoch.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "event", rename_all = "snake_case", deny_unknown_fields)]
pub enum SessionEvent {
    /// A confirmed login or transfer invalidates the previous activity.
    Connected {
        /// Fresh ownership generation.
        epoch: SessionEpoch,
        /// Confirmed backend.
        server: InstanceId,
    },
    /// A trusted runtime classified the current destination.
    Activity {
        /// Generation being reported.
        epoch: SessionEpoch,
        /// Monotonic report sequence, starting at one.
        sequence: u64,
        /// Confirmed activity for follow eligibility.
        activity: Activity,
        /// Confirmed group for scoped policy checks.
        group: Option<GroupId>,
    },
    /// Close only the specified epoch.
    Disconnected {
        /// Last authenticated generation.
        epoch: SessionEpoch,
    },
}

/// Receipt for a committed operation. The registry stores it under the scoped
/// request ID, so a retry never creates a second invitation or event.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SocialReceipt {
    /// Network change sequence at commit.
    pub revision: u64,
    /// Offer outcome when this command concerned an invitation.
    pub invite: Option<InviteOutcome>,
}

/// Durable invalidation for trusted proxy consumers. Resolve the audience from
/// current state, including on replay. No permanent player directory is emitted.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SocialEvent {
    /// Only edges serving this network may consume the change.
    pub network: NetworkId,
    /// Monotonic within the network, independent of the global outbox cursor.
    pub revision: u64,
    /// Which state needs refreshing.
    pub kind: SocialEventKind,
}

/// Class of change committed by the authority.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SocialEventKind {
    /// A relationship, possibly including invalidated invitations.
    Relationship,
    /// Membership, leadership, invitations or local mutes.
    Party,
    /// Preferences or staff concealment changed the audience.
    Visibility,
    /// Session, activity or reconnect grace changed.
    Presence,
    /// An invitation or reconnect grace deadline passed.
    Expiry,
    /// Previously cached social state must be discarded.
    Erasure,
}
