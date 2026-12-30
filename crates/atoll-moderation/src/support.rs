//! Live support: one private conversation per player between the game or the
//! web and the staff in Studio.
//!
//! The store gives every message its sequence number in the transaction that
//! writes it, so a sender only hears "sent" about a durable message. Every
//! send carries a key chosen by the sender. The same key again returns the
//! first result and writes nothing.
//!
//! Delivery is two marks per conversation, not a flag per message: messages
//! reach each side in order, so everything up to the mark has arrived.
//!
//! | Mark | Set by |
//! |---|---|
//! | delivered to the player | the proxy after it wrote the line to the player's connection, or `support.mine` |
//! | read by the player | `/support` without text, `support.mine`, or a later message of the player |
//! | delivered to staff | `support.get` |
//!
//! Whether a staff member has read a message is not known and not claimed.
//!
//! Staff [Note]s live in their own table. Player surfaces read
//! [PlayerTicket], which has no place for one.

use std::{collections::BTreeMap, time::Duration};

use atoll_store::{
    ReadTransaction, Record, Storage, Table, WriteTransaction,
    insights::{self, Fact},
};
use atoll_types::{
    AccountId, ApiError, ErrorCode, NetworkId, OperationId, TicketId, Timestamp, players::PlayerRef,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub mod privacy;

type Key = (NetworkId, TicketId);

const TICKETS: Table<Key, Ticket> = Table::new("support.tickets", 1);
// The conversation a player's next message belongs to.
const CURRENT: Table<(NetworkId, PlayerRef), TicketId> = Table::new("support.current", 1);
const MESSAGES: Table<(Key, u64), Message> = Table::new("support.messages", 1);
// Sequence written for each sender-chosen key.
const KEYS: Table<(Key, OperationId), u64> = Table::new("support.keys", 1);
const NOTES: Table<(Key, OperationId), Note> = Table::new("support.notes", 1);
// Present while a staff message has not reached the player.
const PENDING: Table<(NetworkId, (PlayerRef, TicketId)), ()> = Table::new("support.pending", 1);
// Present while a player waits for an answer, since the first unanswered message.
const WAITING: Table<Key, Timestamp> = Table::new("support.waiting", 1);
const QUOTA: Table<(NetworkId, PlayerRef), Vec<Timestamp>> = Table::new("support.quota", 1);
// Numbers only. Kept when a conversation is deleted.
const COUNTERS: Table<NetworkId, Counters> = Table::new("support.counters", 1);

/// Outbox topic of every change to a conversation. Carries the network only.
pub const TOPIC: &str = "support.changed";
/// Longest player message in characters.
pub const MAX_MESSAGE: usize = 512;
/// Longest staff reply in characters.
pub const MAX_REPLY: usize = 1024;
/// Longest staff note in characters.
pub const MAX_NOTE: usize = 2000;
/// Shortest time between two messages of one player.
pub const SPACING: Duration = Duration::from_secs(3);
/// Most messages of one player within [WINDOW].
pub const BURST: usize = 20;
/// Window of [BURST].
pub const WINDOW: Duration = Duration::from_secs(600);
/// Most player messages in a row without a staff reply.
pub const UNANSWERED: u32 = 30;
/// How long a new player message reopens an ended conversation.
pub const REOPEN: Duration = Duration::from_secs(14 * 24 * 3600);
/// Default lifetime after a conversation ended or last changed.
pub const KEEP: Duration = Duration::from_secs(180 * 24 * 3600);
const MAX_HISTORY: usize = 100;
// Text that one page for a player holds at most, in bytes. The game sends it
// as one string, which must stay below 65,535 bytes.
const PAGE_BYTES: usize = 24_000;
// Messages in a page that starts at an unread reply.
const PAGE: u64 = 20;

/// Announces a change without saying whose conversation it was.
#[derive(Serialize, Deserialize)]
pub struct Changed {
    /// Unique event ID.
    pub id: OperationId,
    /// Network the conversation belongs to.
    pub network: NetworkId,
}

/// Where a conversation stands.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "SupportState")]
pub enum State {
    /// Nobody owns it.
    Unassigned,
    /// A staff member owns it and has not answered yet.
    Assigned,
    /// Staff answered and wait for the player.
    WaitingPlayer,
    /// The player wrote and waits for the owner.
    WaitingStaff,
    /// Waits for someone who may assign conversations.
    Escalated,
    /// Staff consider it solved. The player can still answer.
    Resolved,
    /// Ended.
    Closed,
}

impl State {
    /// Whether the conversation has ended.
    pub fn ended(self) -> bool {
        matches!(self, Self::Resolved | Self::Closed)
    }

    fn owned(self) -> bool {
        matches!(
            self,
            Self::Assigned | Self::WaitingPlayer | Self::WaitingStaff
        )
    }

    fn label(self) -> &'static str {
        match self {
            Self::Unassigned => "unassigned",
            Self::Assigned => "assigned",
            Self::WaitingPlayer => "waiting for the player",
            Self::WaitingStaff => "waiting for staff",
            Self::Escalated => "escalated",
            Self::Resolved => "resolved",
            Self::Closed => "closed",
        }
    }
}

/// What moves a conversation from one [State] to another.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "SupportAction")]
pub enum Action {
    /// Take it yourself.
    Claim,
    /// Give it to a staff member.
    Assign,
    /// Give it back to the unassigned ones.
    Release,
    /// Mark that the player has to act.
    WaitPlayer,
    /// Mark that staff have to act.
    WaitStaff,
    /// Hand it to those who may assign.
    Escalate,
    /// Mark it as solved.
    Resolve,
    /// End it.
    Close,
    /// Open an ended one again.
    Reopen,
    /// Staff answer the player.
    Reply,
    /// The player writes.
    Message,
}

impl Action {
    /// Every action.
    pub const ALL: [Self; 11] = [
        Self::Claim,
        Self::Assign,
        Self::Release,
        Self::WaitPlayer,
        Self::WaitStaff,
        Self::Escalate,
        Self::Resolve,
        Self::Close,
        Self::Reopen,
        Self::Reply,
        Self::Message,
    ];

    /// The only table of transitions. `None` is an illegal one. A state that
    /// needs an owner becomes unassigned when the owner is gone.
    pub fn next(self, from: State) -> Option<State> {
        use State::{
            Assigned, Closed, Escalated, Resolved, Unassigned, WaitingPlayer, WaitingStaff,
        };
        match (self, from) {
            (Self::Claim | Self::Assign, Unassigned | Escalated) => Some(Assigned),
            // A new owner inherits who has to act.
            (Self::Assign, state) if state.owned() => Some(state),
            (Self::Release, state) if state.owned() => Some(Unassigned),
            (Self::WaitPlayer, Assigned | WaitingStaff) => Some(WaitingPlayer),
            (Self::WaitStaff, Assigned | WaitingPlayer) => Some(WaitingStaff),
            (Self::Escalate, state) if state.owned() || state == Unassigned => Some(Escalated),
            (Self::Resolve, state) if state.owned() => Some(Resolved),
            (Self::Close, state) if state != Closed => Some(Closed),
            (Self::Reopen, Resolved | Closed) => Some(Unassigned),
            (Self::Reply, state) if state.owned() => Some(WaitingPlayer),
            (Self::Message, Unassigned | Closed) => Some(Unassigned),
            (Self::Message, Escalated) => Some(Escalated),
            // A solved conversation goes back to its owner.
            (Self::Message, Resolved) => Some(WaitingStaff),
            (Self::Message, state) if state.owned() => Some(WaitingStaff),
            _ => None,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Claim => "claim",
            Self::Assign => "assign",
            Self::Release => "release",
            Self::WaitPlayer => "wait for the player",
            Self::WaitStaff => "wait for staff",
            Self::Escalate => "escalate",
            Self::Resolve => "resolve",
            Self::Close => "close",
            Self::Reopen => "reopen",
            Self::Reply => "reply",
            Self::Message => "message",
        }
    }
}

/// One step in a conversation's history.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "SupportChange")]
pub struct Change {
    /// Commit time.
    pub at: Timestamp,
    /// Staff member. Absent for a player's message, and for the release of a
    /// conversation whose owner's account was erased.
    pub by: Option<AccountId>,
    /// What happened.
    pub action: Action,
    /// State afterwards.
    pub to: State,
    /// Owner afterwards.
    pub assignee: Option<AccountId>,
}

/// One conversation as staff see it, without its messages and notes.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "SupportTicket")]
pub struct Ticket {
    /// Stable reference.
    pub id: TicketId,
    /// Whose conversation this is.
    pub player: PlayerRef,
    /// Increases on each message, reply, state change or reassignment. Supply it with a change.
    pub revision: u64,
    /// Where it stands.
    pub state: State,
    /// Owner. An ended conversation keeps its last one.
    pub assignee: Option<AccountId>,
    /// First message.
    pub opened_at: Timestamp,
    /// First message, or the latest reopening.
    pub started_at: Timestamp,
    /// Latest message or change.
    pub updated_at: Timestamp,
    /// First staff reply.
    pub first_reply_at: Option<Timestamp>,
    /// When it was resolved or closed.
    pub ended_at: Option<Timestamp>,
    /// Since when the player waits for an answer.
    pub waiting_since: Option<Timestamp>,
    /// Sequence number of the newest message.
    pub last: u64,
    /// Player messages since the last staff reply.
    pub unanswered: u32,
    /// Everything up to here has reached the player.
    pub player_delivered: u64,
    /// Everything up to here was read by the player.
    pub player_read: u64,
    /// Player messages up to this sequence count as delivered to staff.
    pub staff_delivered: u64,
    /// The newest changes, oldest first.
    pub history: Vec<Change>,
}

/// Who wrote a message.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "SupportAuthor")]
pub enum Author {
    /// The player.
    Player,
    /// This staff member.
    Staff(AccountId),
}

/// How a message was sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "SupportVia")]
pub enum Via {
    /// The `/support` command.
    Game,
    /// The web: the player's session or Studio.
    Web,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Message {
    at: Timestamp,
    from: Author,
    body: String,
    via: Via,
}

/// How far a message has come.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "SupportDelivery")]
pub enum Delivery {
    /// Stored, not shown to the recipient yet.
    Queued,
    /// Shown to the player or covered by the staff delivery marker.
    Delivered,
    /// The player opened the conversation or answered.
    Read,
}

/// A message as staff see it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "SupportMessage")]
pub struct StaffMessage {
    /// Original position in the conversation. Older messages can expire.
    pub seq: u64,
    /// Commit time.
    pub at: Timestamp,
    /// Author.
    pub from: Author,
    /// Literal text. Render as plain text.
    pub body: String,
    /// How it was sent.
    pub via: Via,
    /// How far it has come.
    pub delivery: Delivery,
}

/// A page of a conversation for staff.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "SupportThread")]
pub struct Thread {
    /// The conversation.
    pub ticket: Ticket,
    /// What you can do with it now.
    pub actions: Vec<Action>,
    /// Messages in order.
    pub messages: Vec<StaffMessage>,
    /// Whether older messages exist.
    pub more: bool,
}

/// A private staff note. Never part of anything a player reads.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "SupportNote")]
pub struct Note {
    /// The key its author chose.
    pub id: OperationId,
    /// Commit time.
    pub at: Timestamp,
    /// Author.
    pub by: AccountId,
    /// Literal text. Render as plain text.
    pub body: String,
}

/// A conversation's state in the words a player needs. It does not say who
/// owns the conversation or that it was escalated.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "SupportPlayerState")]
pub enum PlayerState {
    /// Staff have to act.
    WaitingForStaff,
    /// The player has to act.
    WaitingForYou,
    /// Staff consider it solved.
    Resolved,
    /// Ended.
    Closed,
}

impl From<State> for PlayerState {
    fn from(state: State) -> Self {
        match state {
            State::WaitingPlayer => Self::WaitingForYou,
            State::Resolved => Self::Resolved,
            State::Closed => Self::Closed,
            State::Unassigned | State::Assigned | State::WaitingStaff | State::Escalated => {
                Self::WaitingForStaff
            }
        }
    }
}

/// A message as the player sees it, without the staff member's identity.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "SupportPlayerMessage")]
pub struct PlayerMessage {
    /// Position in the conversation.
    pub seq: u64,
    /// Commit time.
    pub at: Timestamp,
    /// Whether staff wrote it. Otherwise it is the player's own.
    pub staff: bool,
    /// Literal text. Render as plain text.
    pub body: String,
}

/// The player's own conversation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "SupportPlayerTicket")]
pub struct PlayerTicket {
    /// Reference to quote.
    pub id: TicketId,
    /// Where it stands.
    pub state: PlayerState,
    /// The newest messages in order. If older staff replies are unread, the
    /// page starts at the oldest of them instead.
    pub messages: Vec<PlayerMessage>,
    /// Whether newer messages follow. Read again to get them.
    pub more: bool,
    /// Whether further messages are refused because 30 have no answer. A
    /// staff reply ends that. An ended conversation has to be opened by staff
    /// first, or a new one starts 14 days after the end.
    pub must_wait: bool,
}

/// What a player's message did to the conversation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "SupportStart")]
pub enum Start {
    /// A new conversation began.
    Opened,
    /// The open conversation goes on.
    Continued,
    /// An ended conversation is open again.
    Reopened,
}

/// Receipt of a stored message.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "SupportSent")]
pub struct Sent {
    /// Conversation it belongs to.
    pub ticket: TicketId,
    /// Its position.
    pub seq: u64,
    /// What it did. A repeated send reports `continued`.
    pub start: Start,
}

/// The staff member behind a change.
#[derive(Clone, Copy, Debug)]
pub struct Actor {
    /// Their account.
    pub account: AccountId,
    /// Whether they may assign conversations, escalate, and act on those of others.
    pub assigns: bool,
}

/// A change by staff that sends nothing to the player.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// [Action::Claim].
    Claim,
    /// [Action::Assign] to this account.
    Assign(AccountId),
    /// [Action::Release].
    Release,
    /// [Action::WaitPlayer].
    WaitPlayer,
    /// [Action::WaitStaff].
    WaitStaff,
    /// [Action::Escalate].
    Escalate,
    /// [Action::Resolve].
    Resolve,
    /// [Action::Close].
    Close,
    /// [Action::Reopen].
    Reopen,
}

impl Step {
    /// The action behind it.
    pub fn action(self) -> Action {
        match self {
            Self::Claim => Action::Claim,
            Self::Assign(_) => Action::Assign,
            Self::Release => Action::Release,
            Self::WaitPlayer => Action::WaitPlayer,
            Self::WaitStaff => Action::WaitStaff,
            Self::Escalate => Action::Escalate,
            Self::Resolve => Action::Resolve,
            Self::Close => Action::Close,
            Self::Reopen => Action::Reopen,
        }
    }
}

/// Which conversations to list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Filter {
    /// Every one that has not ended.
    Open,
    /// Open ones this account owns.
    Mine(AccountId),
    /// Those nobody owns, escalated ones included.
    Unassigned,
    /// Those in which a player waits for an answer.
    WaitingForStaff,
    /// Resolved and closed ones.
    Ended,
}

/// Upper bounds of the duration buckets, in seconds. One more bucket holds
/// everything longer.
pub const BOUNDS: [u64; 11] = [
    60, 300, 900, 1_800, 3_600, 14_400, 43_200, 86_400, 259_200, 604_800, 2_592_000,
];

/// Durations as numbers that can be updated one at a time.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "SupportDurations")]
pub struct Durations {
    /// How many were measured.
    pub count: u64,
    /// Their sum in seconds.
    pub total_seconds: u64,
    /// How many fell into each bucket of 1, 5, 15 and 30 minutes, 1, 4 and
    /// 12 hours, 1, 3, 7 and 30 days, and longer.
    pub buckets: [u64; BOUNDS.len() + 1],
}

impl Durations {
    pub(crate) fn add(&mut self, seconds: u64) {
        self.count += 1;
        self.total_seconds = self.total_seconds.saturating_add(seconds);
        let bucket = BOUNDS.iter().position(|bound| seconds <= *bound);
        self.buckets[bucket.unwrap_or(BOUNDS.len())] += 1;
    }

    /// Upper bound in seconds of the bucket that holds this percentile, zero
    /// without measurements. Beyond the last bound it is that bound.
    pub fn percentile(&self, percent: u64) -> u64 {
        if self.count == 0 {
            return 0;
        }
        let rank = (self.count * percent).div_ceil(100).max(1);
        let mut seen = 0;
        for (index, found) in self.buckets.iter().enumerate() {
            seen += found;
            if seen >= rank {
                return BOUNDS[index.min(BOUNDS.len() - 1)];
            }
        }
        BOUNDS[BOUNDS.len() - 1]
    }
}

/// Totals of one network, updated with every change.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Counters {
    /// Stored conversations by state.
    pub states: BTreeMap<State, u64>,
    /// From the first message to the first staff reply.
    pub first_reply: Durations,
    /// From the first message, or a reopening, to the end.
    pub resolution: Durations,
}

fn missing() -> ApiError {
    ApiError::new(ErrorCode::NotFound, "Unknown support conversation")
}

fn conflict(message: impl Into<String>) -> ApiError {
    ApiError::new(ErrorCode::Conflict, message)
}

/// Trimmed plain text of 1 to `max` characters, without line breaks.
pub fn text(value: &str, max: usize) -> Result<String, ApiError> {
    // `§` starts formatting in the game. The others break a line or change
    // the direction of the text around them.
    let refused = |c: char| {
        c.is_control()
            || matches!(c, '§' | '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{2028}' | '\u{2029}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    };
    let value = value.trim();
    if value.is_empty() || value.chars().count() > max || value.chars().any(refused) {
        return Err(ApiError::new(
            ErrorCode::InvalidInput,
            format!(
                "Write plain text of 1 to {max} characters without line breaks, formatting or text direction characters"
            ),
        ));
    }
    Ok(value.into())
}

fn seconds(from: Timestamp, to: Timestamp) -> u64 {
    to.duration_since(from).map_or(0, |age| age.as_secs())
}

/// Redacted reference for audit records.
pub fn audit_reference(id: TicketId) -> String {
    blake3::hash(&id.into_ulid().to_bytes())
        .to_hex()
        .to_string()
}

fn load(tx: &impl ReadTransaction, key: Key) -> Result<Record<Ticket>, ApiError> {
    tx.get(TICKETS, &key)?.ok_or_else(missing)
}

fn announce(tx: &mut impl WriteTransaction, network: NetworkId) -> Result<(), ApiError> {
    tx.append(
        TOPIC,
        Changed {
            id: OperationId::generate(),
            network,
        },
    )?;
    Ok(())
}

fn count(
    tx: &mut impl WriteTransaction,
    network: NetworkId,
    update: impl FnOnce(&mut Counters),
) -> Result<(), ApiError> {
    let row = tx.get(COUNTERS, &network)?;
    let version = row.as_ref().map_or(0, |row| row.version);
    let mut counters = row.map(|row| row.value).unwrap_or_default();
    update(&mut counters);
    tx.put(COUNTERS, &network, &counters, Some(version))?;
    Ok(())
}

fn leave(counters: &mut Counters, state: State) {
    if let Some(count) = counters.states.get_mut(&state) {
        *count = count.saturating_sub(1);
    }
}

// Every write of a conversation goes through here, so that its indexes, the
// totals and the announcement always belong to the same commit.
fn save(
    tx: &mut impl WriteTransaction,
    network: NetworkId,
    before: Option<&Record<Ticket>>,
    after: &Ticket,
) -> Result<(), ApiError> {
    let key = (network, after.id);
    tx.put(TICKETS, &key, after, Some(before.map_or(0, |r| r.version)))?;
    let old = before.map(|row| &row.value);
    let replied = old
        .is_some_and(|t| t.first_reply_at.is_none())
        .then_some(after.first_reply_at)
        .flatten();
    let ended = old
        .is_some_and(|t| t.ended_at.is_none())
        .then_some(after.ended_at)
        .flatten();
    if old.map(|t| t.state) != Some(after.state) || replied.is_some() {
        count(tx, network, |counters| {
            if let Some(old) = old {
                leave(counters, old.state);
            }
            *counters.states.entry(after.state).or_default() += 1;
            if let Some(at) = replied {
                counters.first_reply.add(seconds(after.opened_at, at));
            }
            if let Some(at) = ended {
                counters.resolution.add(seconds(after.started_at, at));
            }
        })?;
    }
    if let Some(at) = replied {
        insights::record(
            tx,
            network,
            after.id,
            at,
            Fact::FirstReply(seconds(after.opened_at, at)),
        )?;
    }
    if let Some(at) = ended {
        insights::record(
            tx,
            network,
            (after.id, after.revision),
            at,
            Fact::Resolution(seconds(after.started_at, at)),
        )?;
    }
    match after.waiting_since {
        Some(at) => {
            tx.put(WAITING, &key, &at, None)?;
        }
        None => {
            tx.delete(WAITING, &key, None)?;
        }
    }
    announce(tx, network)
}

// Move a loaded conversation. Illegal transitions change nothing.
fn advance(
    ticket: &mut Ticket,
    action: Action,
    by: Option<AccountId>,
    assignee: Option<AccountId>,
    now: Timestamp,
) -> Result<(), ApiError> {
    let from = ticket.state;
    let to = match allowed(from, action)? {
        to if to.owned() && assignee.is_none() => State::Unassigned,
        to => to,
    };
    ticket.updated_at = now;
    let changed = (from, ticket.assignee) != (to, assignee);
    if changed || matches!(action, Action::Message | Action::Reply) {
        ticket.revision = ticket
            .revision
            .checked_add(1)
            .ok_or_else(|| ApiError::new(ErrorCode::Internal, "Conversation revision exhausted"))?;
    }
    if !changed {
        return Ok(());
    }
    ticket.state = to;
    ticket.assignee = assignee;
    if to.ended() {
        ticket.ended_at = ticket.ended_at.or(Some(now));
    } else if from.ended() {
        ticket.ended_at = None;
        ticket.started_at = now;
    }
    ticket.history.push(Change {
        at: now,
        by,
        action,
        to,
        assignee,
    });
    let excess = ticket.history.len().saturating_sub(MAX_HISTORY);
    ticket.history.drain(..excess);
    Ok(())
}

fn allowed(from: State, action: Action) -> Result<State, ApiError> {
    action.next(from).ok_or_else(|| {
        let others: Vec<_> = Action::ALL
            .into_iter()
            .filter(|a| *a != Action::Message && a.next(from).is_some())
            .map(Action::label)
            .collect();
        conflict(format!(
            "This conversation is {} and does not allow \"{}\". It allows: {}",
            from.label(),
            action.label(),
            others.join(", ")
        ))
    })
}

fn append(
    tx: &mut impl WriteTransaction,
    network: NetworkId,
    ticket: &mut Ticket,
    key: OperationId,
    message: &Message,
) -> Result<u64, ApiError> {
    let conversation = (network, ticket.id);
    ticket.last += 1;
    tx.put(MESSAGES, &(conversation, ticket.last), message, Some(0))?;
    tx.put(KEYS, &(conversation, key), &ticket.last, Some(0))?;
    Ok(ticket.last)
}

fn quota(
    tx: &mut impl WriteTransaction,
    network: NetworkId,
    player: PlayerRef,
    now: Timestamp,
) -> Result<(), ApiError> {
    let row = tx.get(QUOTA, &(network, player))?;
    let version = row.as_ref().map_or(0, |row| row.version);
    let mut recent = row.map(|row| row.value).unwrap_or_default();
    // A time ahead of the clock counts as now.
    recent.retain(|at| now.duration_since(*at).is_none_or(|age| age < WINDOW));
    if recent
        .last()
        .is_some_and(|at| now.duration_since(*at).is_none_or(|age| age < SPACING))
    {
        return Err(ApiError::new(
            ErrorCode::RateLimited,
            "Wait three seconds between support messages",
        ));
    }
    if recent.len() >= BURST {
        return Err(ApiError::new(
            ErrorCode::RateLimited,
            "You sent 20 support messages in ten minutes. Wait before you write again",
        ));
    }
    recent.push(now);
    tx.put(QUOTA, &(network, player), &recent, Some(version))?;
    Ok(())
}

fn current(
    tx: &impl ReadTransaction,
    network: NetworkId,
    player: PlayerRef,
) -> Result<Option<Record<Ticket>>, ApiError> {
    match tx.get(CURRENT, &(network, player))? {
        Some(row) => Ok(tx.get(TICKETS, &(network, row.value))?),
        None => Ok(None),
    }
}

/// Store a message of the authenticated `player`. It continues the open
/// conversation, reopens one that ended less than [REOPEN] ago or starts a
/// new one.
pub fn send(
    tx: &mut impl WriteTransaction,
    network: NetworkId,
    player: PlayerRef,
    key: OperationId,
    body: &str,
    via: Via,
    now: Timestamp,
) -> Result<Sent, ApiError> {
    let body = text(body, MAX_MESSAGE)?;
    let found = current(tx, network, player)?;
    if let Some(row) = &found
        && let Some(seq) = tx.get(KEYS, &((network, row.value.id), key))?
    {
        return Ok(Sent {
            ticket: row.value.id,
            seq: seq.value,
            start: Start::Continued,
        });
    }
    if let Some(row) = &found
        && must_wait(&row.value, now)
    {
        return Err(conflict(format!(
            "You sent {UNANSWERED} messages without an answer. {}",
            if row.value.state.ended() {
                "You can write again when staff open the conversation and answer, or 14 days after its end"
            } else {
                "You can write again when staff answer"
            }
        )));
    }
    quota(tx, network, player, now)?;
    let before = found.filter(|row| !expired(&row.value, now));
    let mut start = Start::Continued;
    let mut ticket = match &before {
        Some(row) => {
            let mut ticket = row.value.clone();
            if ticket.state.ended() {
                start = Start::Reopened;
            }
            let assignee = ticket.assignee.filter(|_| ticket.state != State::Closed);
            advance(&mut ticket, Action::Message, None, assignee, now)?;
            ticket
        }
        None => {
            start = Start::Opened;
            let ticket = Ticket {
                id: TicketId::generate(),
                player,
                revision: 1,
                state: State::Unassigned,
                assignee: None,
                opened_at: now,
                started_at: now,
                updated_at: now,
                first_reply_at: None,
                ended_at: None,
                waiting_since: None,
                last: 0,
                unanswered: 0,
                player_delivered: 0,
                player_read: 0,
                staff_delivered: 0,
                history: vec![],
            };
            tx.put(CURRENT, &(network, player), &ticket.id, None)?;
            ticket
        }
    };
    ticket.waiting_since = ticket.waiting_since.or(Some(now));
    ticket.unanswered += 1;
    // Someone who answers has read what was shown to them.
    ticket.player_read = ticket.player_delivered;
    let message = Message {
        at: now,
        from: Author::Player,
        body,
        via,
    };
    let seq = append(tx, network, &mut ticket, key, &message)?;
    save(tx, network, before.as_ref(), &ticket)?;
    Ok(Sent {
        ticket: ticket.id,
        seq,
        start,
    })
}

// Whether the player's next message starts a new conversation.
fn expired(ticket: &Ticket, now: Timestamp) -> bool {
    ticket
        .ended_at
        .is_some_and(|at| now.duration_since(at).is_some_and(|age| age >= REOPEN))
}

// Whether the player's next message is refused, however slowly they write.
fn must_wait(ticket: &Ticket, now: Timestamp) -> bool {
    ticket.unanswered >= UNANSWERED && !expired(ticket, now)
}

fn others() -> ApiError {
    ApiError::new(
        ErrorCode::Forbidden,
        "Another staff member owns this conversation, or it is escalated. This needs support.assign",
    )
}

// Whether `actor` may act on the conversation as it is.
fn permitted(ticket: &Ticket, actor: Actor, action: Action) -> bool {
    let own = ticket.assignee == Some(actor.account);
    match action {
        // Nobody answers in the place of the owner. They take it over first.
        Action::Reply => own,
        _ if actor.assigns => true,
        Action::Assign => false,
        Action::Escalate => own,
        Action::Reopen => true,
        _ if ticket.state.owned() => own,
        _ => ticket.state != State::Escalated,
    }
}

// Check a staff change against one snapshot. The claim is judged first, so
// that the loser of a race learns who won instead of "the revision changed".
fn check(
    tx: &impl ReadTransaction,
    network: NetworkId,
    id: TicketId,
    expected_revision: u64,
    actor: Actor,
    step: Step,
) -> Result<Record<Ticket>, ApiError> {
    let row = load(tx, (network, id))?;
    let ticket = &row.value;
    if step == Step::Claim
        && ticket.state.owned()
        && let Some(owner) = ticket.assignee
    {
        return Err(conflict(if owner == actor.account {
            "You already own this conversation".into()
        } else {
            format!("{owner} already owns this conversation")
        }));
    }
    allowed(ticket.state, step.action())?;
    if ticket.revision != expected_revision {
        return Err(conflict(
            "The conversation changed. Refresh it and retry with the current revision",
        ));
    }
    if !permitted(ticket, actor, step.action()) {
        return Err(others());
    }
    if let Step::Assign(account) = step
        && ticket.assignee == Some(account)
    {
        return Err(conflict("This staff member already owns the conversation"));
    }
    if step == Step::Reopen
        && let Some(newer) = newer(tx, network, ticket)?
    {
        return Err(conflict(format!(
            "The player has a newer open conversation, {newer}"
        )));
    }
    Ok(row)
}

// The player's open conversation if it is another one than `ticket`.
fn newer(
    tx: &impl ReadTransaction,
    network: NetworkId,
    ticket: &Ticket,
) -> Result<Option<TicketId>, ApiError> {
    Ok(current(tx, network, ticket.player)?
        .filter(|row| row.value.id != ticket.id && !row.value.state.ended())
        .map(|row| row.value.id))
}

/// Check a change without making it.
pub fn inspect(
    tx: &impl ReadTransaction,
    network: NetworkId,
    id: TicketId,
    expected_revision: u64,
    actor: Actor,
    step: Step,
) -> Result<Ticket, ApiError> {
    Ok(check(tx, network, id, expected_revision, actor, step)?.value)
}

/// Change the state or the owner. `expected_revision` makes this a
/// compare-and-set: of two staff who claim at once, one wins.
pub fn change(
    tx: &mut impl WriteTransaction,
    network: NetworkId,
    id: TicketId,
    expected_revision: u64,
    actor: Actor,
    step: Step,
    now: Timestamp,
) -> Result<Ticket, ApiError> {
    let before = check(tx, network, id, expected_revision, actor, step)?;
    let mut ticket = before.value.clone();
    let assignee = match step {
        Step::Claim => Some(actor.account),
        Step::Assign(account) => Some(account),
        Step::Release | Step::Escalate | Step::Reopen => None,
        Step::WaitPlayer | Step::WaitStaff | Step::Resolve | Step::Close => ticket.assignee,
    };
    advance(
        &mut ticket,
        step.action(),
        Some(actor.account),
        assignee,
        now,
    )?;
    match step {
        Step::WaitPlayer | Step::Resolve | Step::Close => ticket.waiting_since = None,
        Step::WaitStaff => ticket.waiting_since = ticket.waiting_since.or(Some(now)),
        Step::Reopen => {
            tx.put(CURRENT, &(network, ticket.player), &id, None)?;
        }
        _ => {}
    }
    save(tx, network, Some(&before), &ticket)?;
    Ok(ticket)
}

/// Check a reply without sending it. Returns the conversation and, for a
/// repeated key, the sequence number of the first send.
pub fn inspect_reply(
    tx: &impl ReadTransaction,
    network: NetworkId,
    id: TicketId,
    account: AccountId,
    key: OperationId,
    body: &str,
) -> Result<(Ticket, Option<u64>), ApiError> {
    let (row, _, sent) = check_reply(tx, network, id, account, key, body)?;
    Ok((row.value, sent))
}

type CheckedReply = (Record<Ticket>, String, Option<u64>);

fn check_reply(
    tx: &impl ReadTransaction,
    network: NetworkId,
    id: TicketId,
    account: AccountId,
    key: OperationId,
    body: &str,
) -> Result<CheckedReply, ApiError> {
    let body = text(body, MAX_REPLY)?;
    let row = load(tx, (network, id))?;
    let sent = tx.get(KEYS, &((network, id), key))?.map(|row| row.value);
    if sent.is_none() {
        allowed(row.value.state, Action::Reply)?;
        if let Some(owner) = row.value.assignee
            && owner != account
        {
            return Err(ApiError::new(
                ErrorCode::Forbidden,
                format!(
                    "{owner} owns this conversation, and only the owner replies. Someone with support.assign can give it to you"
                ),
            ));
        }
    }
    Ok((row, body, sent))
}

/// Store a reply of the conversation's owner. It stays queued until the
/// player is online on any proxy or opens the conversation on the web.
pub fn reply(
    tx: &mut impl WriteTransaction,
    network: NetworkId,
    id: TicketId,
    account: AccountId,
    key: OperationId,
    body: &str,
    now: Timestamp,
) -> Result<Sent, ApiError> {
    let (before, body, sent) = check_reply(tx, network, id, account, key, body)?;
    let receipt = |seq| Sent {
        ticket: id,
        seq,
        start: Start::Continued,
    };
    if let Some(seq) = sent {
        return Ok(receipt(seq));
    }
    let mut ticket = before.value.clone();
    advance(
        &mut ticket,
        Action::Reply,
        Some(account),
        Some(account),
        now,
    )?;
    ticket.waiting_since = None;
    ticket.first_reply_at = ticket.first_reply_at.or(Some(now));
    ticket.unanswered = 0;
    // Only fetched() advances staff delivery. A follow-up may have arrived
    // while the owner was writing this reply.
    let message = Message {
        at: now,
        from: Author::Staff(account),
        body,
        via: Via::Web,
    };
    let seq = append(tx, network, &mut ticket, key, &message)?;
    tx.put(PENDING, &(network, (ticket.player, id)), &(), None)?;
    save(tx, network, Some(&before), &ticket)?;
    Ok(receipt(seq))
}

/// Check a note without storing it.
pub fn inspect_note(
    tx: &impl ReadTransaction,
    network: NetworkId,
    id: TicketId,
    body: &str,
) -> Result<(), ApiError> {
    text(body, MAX_NOTE)?;
    load(tx, (network, id)).map(|_| ())
}

/// Add a private note in any state. The same key again changes nothing.
pub fn note(
    tx: &mut impl WriteTransaction,
    network: NetworkId,
    id: TicketId,
    account: AccountId,
    key: OperationId,
    body: &str,
    now: Timestamp,
) -> Result<Note, ApiError> {
    let body = text(body, MAX_NOTE)?;
    let before = load(tx, (network, id))?;
    let place = ((network, id), key);
    if let Some(row) = tx.get(NOTES, &place)? {
        if row.value.body.is_empty() {
            return Err(conflict("This staff note has expired"));
        }
        return Ok(row.value);
    }
    let note = Note {
        id: key,
        at: now,
        by: account,
        body,
    };
    tx.put(NOTES, &place, &note, Some(0))?;
    let mut ticket = before.value.clone();
    ticket.updated_at = now;
    save(tx, network, Some(&before), &ticket)?;
    Ok(note)
}

/// The notes of one conversation, oldest first.
pub fn notes(
    tx: &impl ReadTransaction,
    network: NetworkId,
    id: TicketId,
) -> Result<Vec<Note>, ApiError> {
    load(tx, (network, id))?;
    let mut notes = vec![];
    tx.visit_group(NOTES, &(network, id), |_, row| {
        if !row.value.body.is_empty() {
            notes.push(row.value);
        }
        Ok(())
    })?;
    notes.sort_by_key(|note| (note.at, note.id));
    Ok(notes)
}

fn message_at(tx: &impl ReadTransaction, key: Key, seq: u64) -> Result<Message, ApiError> {
    let row = tx
        .get(MESSAGES, &(key, seq))?
        .ok_or_else(|| ApiError::new(ErrorCode::Internal, "Support transcript damaged"))?;
    Ok(row.value)
}

// The messages in `(after, until]`, in order. Empty slots are expired.
fn range(
    tx: &impl ReadTransaction,
    key: Key,
    after: u64,
    until: u64,
) -> Result<Vec<(u64, Message)>, ApiError> {
    messages(tx, key, after, until, usize::MAX, |_| true)
}

fn messages(
    tx: &impl ReadTransaction,
    key: Key,
    after: u64,
    until: u64,
    limit: usize,
    include: impl Fn(Author) -> bool,
) -> Result<Vec<(u64, Message)>, ApiError> {
    let mut found = vec![];
    let mut seq = after;
    while seq < until && found.len() < limit {
        seq += 1;
        let message = message_at(tx, key, seq)?;
        if !message.body.is_empty() && include(message.from) {
            found.push((seq, message));
        }
    }
    Ok(found)
}

/// The newest `limit` messages, or those before `before`, and what `viewer`
/// can do.
pub fn thread(
    tx: &impl ReadTransaction,
    network: NetworkId,
    id: TicketId,
    viewer: Actor,
    before: Option<u64>,
    limit: u64,
) -> Result<Thread, ApiError> {
    let ticket = load(tx, (network, id))?.value;
    let until = before.map_or(ticket.last, |b| b.saturating_sub(1).min(ticket.last));
    let after = until.saturating_sub(limit);
    let messages = range(tx, (network, id), after, until)?
        .into_iter()
        .map(|(seq, message)| StaffMessage {
            seq,
            at: message.at,
            from: message.from,
            body: message.body,
            via: message.via,
            delivery: match message.from {
                Author::Player if seq <= ticket.staff_delivered => Delivery::Delivered,
                Author::Staff(_) if seq <= ticket.player_read => Delivery::Read,
                Author::Staff(_) if seq <= ticket.player_delivered => Delivery::Delivered,
                _ => Delivery::Queued,
            },
        })
        .collect();
    let superseded = newer(tx, network, &ticket)?.is_some();
    let actions = Action::ALL
        .into_iter()
        .filter(|a| {
            *a != Action::Message
                && !(*a == Action::Reopen && superseded)
                && a.next(ticket.state).is_some()
                && permitted(&ticket, viewer, *a)
        })
        .collect();
    Ok(Thread {
        ticket,
        actions,
        messages,
        more: after > 0 && !range(tx, (network, id), after - 1, after)?.is_empty(),
    })
}

/// Advance staff delivery through the newest sequence on the fetched page.
pub fn fetched(
    tx: &mut impl WriteTransaction,
    network: NetworkId,
    id: TicketId,
    seq: u64,
) -> Result<(), ApiError> {
    let before = load(tx, (network, id))?;
    let seq = seq.min(before.value.last);
    if seq > before.value.staff_delivered {
        let mut ticket = before.value.clone();
        ticket.staff_delivered = seq;
        save(tx, network, Some(&before), &ticket)?;
    }
    Ok(())
}

/// Conversations without their history. Those with a waiting player come
/// first, the longest wait on top. The rest follows, newest first.
pub fn list(
    tx: &impl ReadTransaction,
    network: NetworkId,
    filter: Filter,
    limit: usize,
) -> Result<Vec<Ticket>, ApiError> {
    let mut found = vec![];
    tx.visit_group(TICKETS, &network, |_, row| {
        let mut ticket = row.value;
        let open = !ticket.state.ended();
        if match filter {
            Filter::Open => open,
            Filter::Mine(account) => open && ticket.assignee == Some(account),
            Filter::Unassigned => open && ticket.assignee.is_none(),
            Filter::WaitingForStaff => ticket.waiting_since.is_some(),
            Filter::Ended => !open,
        } {
            ticket.history.clear();
            found.push(ticket);
        }
        Ok(())
    })?;
    found.sort_by_key(|ticket| {
        (
            ticket.waiting_since.is_none(),
            ticket.waiting_since,
            std::cmp::Reverse(ticket.updated_at),
        )
    });
    found.truncate(limit);
    Ok(found)
}

fn shown(found: Vec<(u64, Message)>) -> Vec<PlayerMessage> {
    found
        .into_iter()
        .map(|(seq, message)| PlayerMessage {
            seq,
            at: message.at,
            staff: matches!(message.from, Author::Staff(_)),
            body: message.body,
        })
        .collect()
}

// The first staff message after `after`, if any.
fn staff_message(
    tx: &impl ReadTransaction,
    key: Key,
    after: u64,
    until: u64,
) -> Result<Option<u64>, ApiError> {
    let replies = messages(tx, key, after, until, 1, |from| from != Author::Player)?;
    Ok(replies.first().map(|(seq, _)| *seq))
}

// How many of these messages fit into one page.
fn fitting<'a>(messages: impl Iterator<Item = &'a PlayerMessage>) -> usize {
    messages
        .scan(0, |size, message| {
            *size += message.body.len();
            Some(*size)
        })
        .take_while(|size| *size <= PAGE_BYTES)
        .count()
}

/// A page of the player's own conversation: the newest `limit` messages, or
/// from the oldest unread staff reply on if that lies further back. Always
/// without a gap, so acknowledging the last message of the page is honest.
pub fn mine(
    tx: &impl ReadTransaction,
    network: NetworkId,
    player: PlayerRef,
    limit: u64,
    now: Timestamp,
) -> Result<Option<PlayerTicket>, ApiError> {
    let Some(ticket) = current(tx, network, player)?.map(|row| row.value) else {
        return Ok(None);
    };
    let key = (network, ticket.id);
    let mut messages = shown(range(
        tx,
        key,
        ticket.last.saturating_sub(limit),
        ticket.last,
    )?);
    let kept = fitting(messages.iter().rev());
    messages.drain(..messages.len() - kept);
    let first = messages.first().map_or(ticket.last, |m| m.seq);
    if let Some(unread) = staff_message(tx, key, ticket.player_read, ticket.last)?
        && unread < first
    {
        let until = ticket.last.min(unread - 1 + PAGE.max(limit));
        messages = shown(range(tx, key, unread - 1, until)?);
        messages.truncate(fitting(messages.iter()));
    }
    Ok(Some(PlayerTicket {
        id: ticket.id,
        state: ticket.state.into(),
        more: messages.last().is_some_and(|m| m.seq < ticket.last),
        must_wait: must_wait(&ticket, now),
        messages,
    }))
}

/// Whether a staff reply counts as delivered but nothing shows that the
/// player saw it. Its line may have gone to a connection that was breaking.
pub fn unread(
    tx: &impl ReadTransaction,
    network: NetworkId,
    player: PlayerRef,
) -> Result<bool, ApiError> {
    let Some(ticket) = current(tx, network, player)?.map(|row| row.value) else {
        return Ok(false);
    };
    let key = (network, ticket.id);
    Ok(staff_message(tx, key, ticket.player_read, ticket.player_delivered)?.is_some())
}

/// Read the conversation for its player and record that they read it.
pub fn open(
    store: &impl Storage,
    network: NetworkId,
    player: PlayerRef,
    limit: u64,
) -> Result<Option<PlayerTicket>, ApiError> {
    let (ticket, news) = store.read(|tx| {
        let found = current(tx, network, player)?.map(|row| row.value);
        let news = found.is_some_and(|ticket| ticket.player_read < ticket.last);
        Ok((mine(tx, network, player, limit, Timestamp::now())?, news))
    })?;
    if let Some(ticket) = &ticket
        && let Some(newest) = ticket.messages.last()
        && news
    {
        let (id, seq) = (ticket.id, newest.seq);
        store.write(|tx| Ok(acknowledge(tx, network, player, id, seq, true)?))?;
    }
    Ok(ticket)
}

/// Players with a staff message that has not reached them.
pub fn pending(
    tx: &impl ReadTransaction,
    network: NetworkId,
) -> Result<Vec<(PlayerRef, TicketId)>, ApiError> {
    let mut found = vec![];
    tx.visit_group(PENDING, &network, |key, _| {
        found.push(key);
        Ok(())
    })?;
    Ok(found)
}

/// The oldest staff messages that have not reached the player, in order.
pub fn queued(
    tx: &impl ReadTransaction,
    network: NetworkId,
    id: TicketId,
    limit: usize,
) -> Result<Vec<PlayerMessage>, ApiError> {
    let ticket = load(tx, (network, id))?.value;
    Ok(shown(messages(
        tx,
        (network, id),
        ticket.player_delivered,
        ticket.last,
        limit,
        |from| from != Author::Player,
    )?))
}

/// Record that everything up to `seq` was shown to `player`, and `read` it if
/// they asked for it. A repeated or older acknowledgement changes nothing.
pub fn acknowledge(
    tx: &mut impl WriteTransaction,
    network: NetworkId,
    player: PlayerRef,
    id: TicketId,
    seq: u64,
    read: bool,
) -> Result<(), ApiError> {
    let before = load(tx, (network, id))?;
    let mut ticket = before.value.clone();
    if ticket.player != player {
        return Err(missing());
    }
    let seq = seq.min(ticket.last);
    ticket.player_delivered = ticket.player_delivered.max(seq);
    if read {
        ticket.player_read = ticket.player_read.max(seq);
    }
    let marks = |t: &Ticket| (t.player_delivered, t.player_read);
    if marks(&ticket) != marks(&before.value) {
        save(tx, network, Some(&before), &ticket)?;
    }
    if staff_message(tx, (network, id), ticket.player_delivered, ticket.last)?.is_none() {
        tx.delete(PENDING, &(network, (player, id)), None)?;
    }
    Ok(())
}

/// Totals of the network and how long the longest waiting player has waited,
/// in seconds. Reads no conversation.
pub fn totals(
    tx: &impl ReadTransaction,
    network: NetworkId,
    now: Timestamp,
) -> Result<(Counters, u64), ApiError> {
    let counters = tx.get(COUNTERS, &network)?;
    let mut oldest = 0;
    tx.visit_group(WAITING, &network, |_, row| {
        oldest = oldest.max(seconds(row.value, now));
        Ok(())
    })?;
    Ok((counters.map(|row| row.value).unwrap_or_default(), oldest))
}

// Remove a conversation with everything that belongs to it.
fn delete(tx: &mut impl WriteTransaction, key: Key) -> Result<(), ApiError> {
    let row = load(tx, key)?;
    let ticket = row.value;
    let (mut keys, mut notes) = (vec![], vec![]);
    tx.visit_group(KEYS, &key, |id, _| {
        keys.push(id);
        Ok(())
    })?;
    tx.visit_group(NOTES, &key, |id, _| {
        notes.push(id);
        Ok(())
    })?;
    for seq in 1..=ticket.last {
        tx.delete(MESSAGES, &(key, seq), None)?;
    }
    for id in keys {
        tx.delete(KEYS, &(key, id), None)?;
    }
    for id in notes {
        tx.delete(NOTES, &(key, id), None)?;
    }
    let place = (key.0, ticket.player);
    if tx
        .get(CURRENT, &place)?
        .is_some_and(|row| row.value == key.1)
    {
        tx.delete(CURRENT, &place, None)?;
    }
    tx.delete(PENDING, &(key.0, (ticket.player, key.1)), None)?;
    tx.delete(WAITING, &key, None)?;
    tx.delete(TICKETS, &key, Some(row.version))?;
    count(tx, key.0, |counters| leave(counters, ticket.state))?;
    announce(tx, key.0)
}
