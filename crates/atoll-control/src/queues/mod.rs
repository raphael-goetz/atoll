//! One admission line and independent, host-selected waiting rooms. The
//! worker clock drives ranking, lease expiry and roster closure. Inspection
//! never advances a countdown or turns a ticket into a seat.

mod operations;
mod state;

use std::collections::BTreeMap;

use atoll_routing::seats::ReservationId;
use atoll_types::{ApiError, GroupId, Timestamp};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::invalid;

pub(crate) use operations::{BOOK, PendingSettings, demand, load, save, settings};
pub use operations::{GetQueueSettings, InspectQueues, SetQueueSettings};
pub(crate) use state::Book;
pub use state::matching::run_once;

/// Active policy revision. Edges apply changes to newly issued tickets.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct QueueSettings {
    /// Compare before publishing a new policy.
    pub revision: u64,
    /// Admission settings and waiting rooms.
    pub policy: QueuePolicy,
}

fn is_true(value: &bool) -> bool {
    *value
}

/// Admission policy for a single network.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct QueuePolicy {
    /// Maximum number of outstanding admission tickets, including grace.
    pub capacity: u32,
    /// Add one priority point per interval up to 255. Zero disables aging.
    pub aging_seconds: u32,
    /// Keep a disconnected ticket this long. Zero disables restoration.
    pub grace_seconds: u32,
    /// Compute one ranking per interval, irrespective of waiter count.
    pub update_seconds: u32,
    /// Apply the highest matching trusted permission boost.
    pub priorities: BTreeMap<String, u8>,
    /// Optional lobby that receives admission demand even at zero replicas.
    pub lobby: Option<GroupId>,
    /// Exact Java virtual hosts mapped to independent rooms.
    pub rooms: Vec<RoomPolicy>,
    /// Tell players who arrive in a lobby which games are open, unless the
    /// lobby's own content leads to a game. `/play` works either way. Stored
    /// only when off, so that an earlier version can still read the settings.
    #[serde(skip_serializing_if = "is_true")]
    pub announce_games: bool,
    /// Let the proxy answer `/play`, `/lobby` and `/hub` on every server. When
    /// off, these commands reach the servers. Stored only when off.
    #[serde(skip_serializing_if = "is_true")]
    pub player_commands: bool,
}

impl Default for QueuePolicy {
    fn default() -> Self {
        Self {
            capacity: 4096,
            aging_seconds: 30,
            grace_seconds: 30,
            update_seconds: 1,
            priorities: BTreeMap::new(),
            lobby: None,
            rooms: Vec::new(),
            announce_games: true,
            player_commands: true,
        }
    }
}

/// One mode. A locked roster stays closed until released or cancelled.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RoomPolicy {
    /// Enable managed matchmaking. A single team can start below its size at the room minimum.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matchmaking: Option<atoll_routing::matchmaking::Rules>,
    /// Lowercase virtual host used to request the mode.
    pub host: String,
    /// Destination and demand owner.
    pub group: GroupId,
    /// Minimum ready population that starts the clock.
    pub minimum: u32,
    /// Population that shortens an already running countdown.
    pub shorten_at: u32,
    /// Maximum admitted roster.
    pub capacity: u32,
    /// Initial countdown in seconds.
    pub countdown_seconds: u32,
    /// Remaining countdown at the higher threshold.
    pub short_seconds: u32,
}

impl RoomPolicy {
    /// Outstanding tickets, including reconnect grace. Managed rooms can
    /// hold several rounds while the allocator waits for complete parties.
    /// A larger configured capacity still applies, up to the room limit.
    pub fn queue_depth(&self) -> u32 {
        self.matchmaking.as_ref().map_or(self.capacity, |rules| {
            self.capacity
                .max(rules.seats().saturating_mul(4))
                .clamp(32, 4096)
        })
    }
}

/// Measurements supplied by the host's trusted proxy integration. A room
/// author cannot turn them on through queue settings. The bundled proxy
/// supplies neither.
#[derive(Clone, Copy, Debug, Default)]
pub struct MatchInputs {
    /// Every participating proxy supplies player ratings.
    pub rating: bool,
    /// Every participating proxy supplies measured player latency.
    pub latency: bool,
}

impl MatchInputs {
    /// Refuse a filter that would leave every ticket waiting indefinitely.
    pub fn check(self, room: &RoomPolicy) -> Result<(), ApiError> {
        let Some(rules) = &room.matchmaking else {
            return Ok(());
        };
        if rules.rating.is_some() && !self.rating {
            return Err(invalid(
                "policy.rooms.matchmaking.rating",
                "Remove the rating filter. The proxy does not supply player ratings",
            ));
        }
        if rules.max_latency_ms.is_some() && !self.latency {
            return Err(invalid(
                "policy.rooms.matchmaking.max_latency_ms",
                "Remove the latency limit. The proxy does not supply player latency",
            ));
        }
        Ok(())
    }
}

impl QueuePolicy {
    pub(crate) fn accepts_counter(&self, group: &crate::Group) -> bool {
        let Some(counter) = &group.counter else {
            return true;
        };
        let room = self.rooms.iter().find(|room| room.group == group.id);
        counter.unit == "players"
            || (self.lobby != Some(group.id) && room.is_none())
            || (room.is_some_and(|r| r.matchmaking.is_some())
                && matches!(
                    (group.kind, counter.unit.as_str()),
                    (crate::GroupKind::Arena, "matches")
                        | (crate::GroupKind::Game, "exclusive_rounds")
                ))
    }

    /// Validate independent of any deployment or group directory.
    pub fn validate(&self) -> Result<(), ApiError> {
        if !(1..=65536).contains(&self.capacity)
            || self.grace_seconds > 3600
            || self.aging_seconds > 86400
            || !(1..=10).contains(&self.update_seconds)
            || self.priorities.len() > 64
            || self
                .priorities
                .keys()
                .any(|key| key.is_empty() || key.len() > 128 || key.trim() != key)
            || self.rooms.len() > 128
        {
            return Err(invalid(
                "policy",
                "Invalid capacity, clock interval, grace or priority map",
            ));
        }
        let mut hosts = std::collections::BTreeSet::new();
        let mut groups = std::collections::BTreeSet::new();
        for room in &self.rooms {
            if room.host.ends_with('.') {
                return Err(invalid(
                    "policy.rooms",
                    "Remove the trailing dot from the room host",
                ));
            }
            if room.host.is_empty()
                || room.host.len() > 253
                || !room
                    .host
                    .bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'.' || c == b'-')
                || !hosts.insert(&room.host)
                || !groups.insert(room.group)
                || Some(room.group) == self.lobby
                || room.matchmaking.as_ref().is_some_and(|r| {
                    !r.valid()
                        || r.seats() > room.capacity
                        || (r.teams != 1 && room.minimum < r.seats())
                })
                || room.minimum == 0
                || room.minimum > room.shorten_at
                || room.shorten_at > room.capacity
                || room.capacity > 4096
                || room.short_seconds > room.countdown_seconds
                || room.countdown_seconds > 3600
            {
                return Err(invalid(
                    "policy.rooms",
                    "Check unique room hosts and groups, population thresholds and countdowns",
                ));
            }
        }
        Ok(())
    }

    pub(crate) fn room(&self, host: &str) -> Option<&RoomPolicy> {
        self.rooms
            .iter()
            .find(|r| r.host.eq_ignore_ascii_case(host.trim_end_matches('.')))
    }
}

/// Opaque handle bound to a single connection, separate from the durable ticket.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Attachment {
    pub(crate) player: atoll_types::PlayerId,
    pub(crate) owner: atoll_types::players::SessionEpoch,
}

impl Attachment {
    /// Subject for trusted ownership checks. Only the exact opaque handle
    /// can change the associated ticket.
    pub fn player(&self) -> atoll_types::PlayerId {
        self.player
    }
}

/// What selected the line. The proxy supplies the group from the reviewed
/// menu route. The authority resolves it against the current room policy.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum Entrance {
    /// Java virtual host. An empty host always asks for lobby admission.
    Address(String),
    /// A player already on the network chose a game.
    Menu {
        /// Exact destination, even if a different game now uses its address.
        group: GroupId,
    },
    /// A world ended. Resume a retained pre-start ticket, otherwise wait
    /// for a lobby. A network without one uses the original address again.
    Fallback {
        /// Java virtual host of this connection.
        host: String,
    },
    /// Renew the same menu visit in grace. Never open a replacement ticket.
    Resume {
        /// Exact attachment that missed its renewal.
        ticket: Attachment,
    },
}

/// A position comes from the last shared ranking. None means a new ticket
/// has not yet been included in a ranking pass.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Position {
    /// Use the selected room's address for gameplay routing. A menu ticket
    /// keeps this distinction on reconnect so cancellation returns to a lobby.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub menu_host: Option<String>,
    /// The arena could not run this ticket's round. A menu entrant returns
    /// to a lobby, even if the group has since recovered.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub game_refused: bool,
    /// Last server-verified reason to keep waiting.
    pub deferred: Option<atoll_routing::matchmaking::Deferred>,
    /// One-use claim handoff to an exact generation, only after readiness.
    pub offer: Option<(atoll_routing::seats::RequestId, atoll_routing::Target)>,
    /// Current place within admission or the selected room.
    pub rank: Option<u32>,
    /// Target group for the next placement attempt.
    pub group: Option<GroupId>,
    /// True for a mode waiting room.
    pub room: bool,
    /// Seconds left in the countdown. Zero means this ticket's game is being prepared.
    pub remaining: Option<u64>,
    /// Whether this connection may attempt one named seat reservation.
    pub may_try: bool,
}

/// A listener's batch of positions and network-wide metrics at the same instant.
#[derive(Serialize, Deserialize)]
pub struct QueuePulse {
    /// Replies in the same order as the connection handles.
    pub positions: Vec<Result<Position, atoll_routing::seats::SeatError>>,
    /// Live waiting tickets, excluding reconnect grace and in-flight moves.
    pub queued: u32,
    /// Waiting players with an active reservation.
    pub connecting: u32,
    /// Age of the oldest waiting ticket.
    pub oldest_seconds: u64,
}

/// Redacted operator view of one outstanding ticket.
#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct TicketView {
    /// Last match deferral, without ratings or peer details.
    pub deferred: Option<atoll_routing::matchmaking::Deferred>,
    /// Correlation identifier. Cannot authorize release.
    pub ticket: ReservationId,
    /// Admission when absent.
    pub room: Option<GroupId>,
    /// Stable network arrival sequence.
    pub sequence: u64,
    /// Position on the last ranking tick.
    pub rank: Option<u32>,
    /// Time since the original arrival.
    pub age_seconds: u64,
    /// Whether the client answered its limbo keepalive.
    pub ready: bool,
    /// The order is retained without a connected client.
    pub detached: bool,
    /// Destination preparation in progress with a valid seat.
    pub connecting: bool,
}

/// Frozen tickets are the handoff to the match allocator.
#[derive(Clone, Default, Debug, Serialize, Deserialize, JsonSchema, Eq, PartialEq)]
pub struct Countdown {
    /// Exclusive deadline on the authority clock.
    pub deadline: Option<Timestamp>,
    /// Ordered, immutable roster. Empty while the room accepts tickets.
    pub locked: Vec<ReservationId>,
}

/// Network-wide queue state with no account, session or permission data.
#[derive(Clone, Debug, Default, Serialize, JsonSchema)]
pub struct QueueView {
    /// Generation-pinned match leases with no player identifiers.
    pub matches: Vec<MatchView>,
    /// Eligible or waiting for readiness.
    pub queued: u32,
    /// Holding a seat during placement.
    pub connecting: u32,
    /// Tickets awaiting a reconnect.
    pub retained: u32,
    /// Seconds since the oldest live ticket entered.
    pub oldest_seconds: u64,
    /// Ranking passes since the first arrival.
    pub rankings: u64,
    /// Room deadlines and closed rosters.
    pub rooms: BTreeMap<GroupId, Countdown>,
    /// Groups whose matches cannot run their game, until one does. Kept after
    /// the refused match and its waiting players are gone.
    pub failures: BTreeMap<GroupId, MatchFailure>,
    /// Outstanding tickets in arrival order.
    pub tickets: Vec<TicketView>,
}

/// Match state is advanced only under the queue writer.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MatchPhase {
    /// The roster owns an exclusive process or a pending arena slot.
    Preparing,
    /// All party seats are held. Runtime arrivals are pending.
    Transferring,
    /// Every member arrived and the runtime is starting its round.
    Starting,
    /// The serving generation acknowledged the round.
    Running,
    /// Pending transfers are cancelled. Wait for slot retirement.
    Closing,
}

/// Why the matches of a group do not get their game.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct MatchFailure {
    /// What the arena or the allocator refused.
    pub reason: String,
    /// First match that failed for this reason.
    pub since: Timestamp,
}

/// Redacted allocation lifecycle for operators.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct MatchView {
    /// Stable allocation key.
    pub id: ReservationId,
    /// Mode owner.
    pub group: GroupId,
    /// Selected process.
    pub instance: atoll_types::InstanceId,
    /// Required generation.
    pub generation: u64,
    /// Selected arena slot after creation.
    pub slot: Option<u32>,
    /// Current lease state.
    pub phase: MatchPhase,
    /// Timeout on the authority clock.
    pub deadline: Timestamp,
    /// Number of players in the frozen roster.
    pub players: u32,
    /// Why the lease closed before its round, such as a game the arena
    /// refused to run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}
