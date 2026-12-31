//! What a game server knows about the network around it, and the menu clicks
//! it cannot carry out itself.
//!
//! A server has no connection of its own to the control plane. It writes one
//! file per click into its `clicks` directory. The owning node hands them over
//! with `node.live` and writes the answer, which also carries the current
//! network values, to [`LIVE_FILE`]. Both are bound to one process generation.
//!
//! The control plane is updated before the nodes. A node ignores what it does
//! not know in an answer, while a request with an unknown field is refused.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use atoll_kraken::operations::{ServerDelivery, ServerDeployment};
use atoll_store::ReadTransaction;
use atoll_types::{
    ApiError, ContentId, ErrorCode, GroupId, InstanceId, NetworkId, NodeId, PlayerId, ReleaseId,
    Timestamp,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{Boundary, Desired, GroupKind, Intent, repository::Snapshot};

/// Directory below a server's data directory with one file per click.
pub const CLICKS_DIR: &str = "clicks";
/// File in a server's data directory with the latest [`LiveFile`].
pub const LIVE_FILE: &str = "live.json";
/// Clicks accepted in one exchange.
pub const CLICKS_PER_EXCHANGE: usize = 64;
/// A click older than this many milliseconds is no longer carried out.
pub const CLICK_LIFETIME_MS: u64 = 10_000;

/// [`MenuClick::slot`] of a click on an NPC, a hologram or a placed piece of
/// furniture itself.
pub const DIRECT_CLICK: u8 = u8::MAX;
/// [`MenuClick::slot`] of a click on an NPC or a hologram that an entry of a
/// part names. The figure's own action or dialogue goes its usual way.
pub const NAMED_CLICK: u8 = DIRECT_CLICK - 1;

/// Rows that one server gets in one exchange, in bytes of their JSON. The
/// others follow with the next exchange.
pub const LISTS_PER_EXCHANGE: usize = 512 * 1024;
/// Longest list for one player, in bytes of its JSON. Later rows are left out.
pub const LIST_BYTES: usize = 96 * 1024;

/// Rows that a player opened, or a click on one of them.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListRequest {
    /// List of an installed part, such as `trail.quest_list`.
    pub list: String,
    /// Language of the player, such as `de`.
    pub locale: String,
    /// The clicked row. Without one the server asks for all of them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub row: Option<RowClick>,
}

/// A click on a row, which the control plane checks like one on a slot.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RowClick {
    /// Entry of the row.
    pub entry: ContentId,
    /// Word that the row sends.
    pub word: String,
}

/// A list for one player, in the player's language and ready to draw.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ListView {
    /// Above the rows.
    pub title: String,
    /// Takes the place of the rows when there are none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// One for each entry that the player sees.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rows: Vec<ListRow>,
}

/// One entry in a list.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ListRow {
    /// Entry that a click belongs to.
    pub entry: ContentId,
    /// Item of Minecraft that stands for it, such as `minecraft:compass`, or
    /// the ID of an item of the release.
    pub picture: String,
    /// First line.
    pub name: String,
    /// Lines below the name.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lines: Vec<String>,
    /// Word that a click sends.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub click: Option<String>,
}

/// The rows for one request.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ListAnswer {
    /// Sequence of the click that asked.
    pub sequence: u64,
    /// What to show.
    pub view: ListView,
}

/// One click on a menu slot, an NPC, a hologram or a piece of furniture whose
/// action needs the control plane. It names the place only: the control plane
/// reads the action from the release.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MenuClick {
    /// Server the player clicked on.
    pub instance_id: InstanceId,
    /// Its process lifetime.
    pub generation: u64,
    /// Release that rendered the interaction. Older servers omit this pin.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release: Option<ReleaseId>,
    /// Position among the clicks of this lifetime. A repeated number is the
    /// same click and never runs twice.
    pub sequence: u64,
    /// Player who clicked.
    pub player: PlayerId,
    /// Epoch of the reservation that admitted the player to this visit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arrival: Option<atoll_types::players::SessionEpoch>,
    /// Menu, NPC, hologram or furniture in the server's release. A list that
    /// a player opened with a chat command has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub menu: Option<ContentId>,
    /// The list this menu shows, or the one that the command opens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub list: Option<ListRequest>,
    /// Zero-based page of a menu, or node of an NPC's dialogue.
    pub page: u8,
    /// Slot on that page, zero-based reply of that node, or 255 for the NPC,
    /// the hologram or the piece of furniture itself. 254 stands for an NPC or
    /// a hologram too, for entries of parts that name it.
    pub slot: u8,
    /// When the player clicked, by the clock of the server's host.
    pub at: Timestamp,
}

/// How a click ended.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ClickOutcome {
    /// The player was moved, or the operation was applied.
    Done,
    /// The player already is in the destination group.
    AlreadyThere,
    /// No free place at the destination.
    Full,
    /// The destination does not exist, does not run or refuses the player.
    Unavailable,
    /// The player joined the destination's waiting room.
    Queued,
    /// No operator approved this operation with these parameters.
    NotApproved,
    /// The same player ran this operation a moment ago.
    TooSoon,
    /// The players of the network ran this operation too often.
    Busy,
    /// The operation was refused or failed. The audit log has the reason.
    Failed,
    /// Too old, or the player or the release was gone. Nothing happened.
    Expired,
}

/// The end of one click.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ClickAnswer {
    /// The click's sequence.
    pub sequence: u64,
    /// How it ended.
    pub outcome: ClickOutcome,
}

/// Hand over clicks and read the current values of the node's servers.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LiveExchange {
    /// Owning network.
    pub network_id: NetworkId,
    /// Must match the caller's registered identity.
    pub node_id: NodeId,
    /// Time of this request by the node's clock, which also dated the clicks.
    pub sent_at: Timestamp,
    /// New clicks, at most [`CLICKS_PER_EXCHANGE`].
    #[serde(default)]
    pub clicks: Vec<MenuClick>,
    /// This agent reads what parts add to an answer, their chat commands and
    /// the figures they listen to. An earlier version refuses such an answer.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub commands: bool,
}

/// What one server may show and which clicks ended.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct LiveValues {
    /// Server.
    pub instance_id: InstanceId,
    /// Process lifetime the values are for.
    pub generation: u64,
    /// How this group delivers its latest content release.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reload: Option<ReloadStatus>,
    /// Name of the server: its group and its number in the group.
    pub server: String,
    /// Name of its group.
    pub group: String,
    /// Players on the network.
    pub online: u32,
    /// Players on all servers of the group.
    pub group_online: u32,
    /// Players in each same-environment destination named by a sign in the release.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub destination_online: BTreeMap<GroupId, u32>,
    /// Places of this server's players who wait in a queue.
    pub queue: BTreeMap<PlayerId, u32>,
    /// Clicks that ended within the last minute.
    pub answers: Vec<ClickAnswer>,
    /// Rows that players of this server asked for. They are repeated a few
    /// times, so one lost answer does no harm.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lists: Vec<ListAnswer>,
    /// Chat commands of installed parts and the list that each one opens.
    /// Only for an agent that asks for them.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub commands: BTreeMap<String, String>,
    /// NPCs and holograms of the server's release that entries of parts name.
    /// Those parts want to hear about a click on them. Only for an agent that
    /// asks for the commands.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub figures: BTreeSet<ContentId>,
    /// Clicks to resend with their original timestamps after the next report.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deferred: Vec<u64>,
}

/// Last content rollout of one group, including the reason for replacement.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ReloadStatus {
    /// Release the rollout attempted.
    pub release: ReleaseId,
    /// Switch in play or replace the process.
    pub strategy: crate::Strategy,
    /// Progress of the group, including rollback.
    pub status: crate::RolloutStatus,
    /// Reason for a replacement or rejection, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl crate::Desired {
    pub(crate) fn reload_status(
        &self,
        group: &crate::Group,
    ) -> Result<Option<ReloadStatus>, ApiError> {
        let Some(rollout) = &group.rollout else {
            return Ok(None);
        };
        Ok(self
            .manifest(group.template_id, rollout.to)?
            .content_release
            .map(|release| ReloadStatus {
                release,
                strategy: rollout.strategy,
                status: rollout.status,
                reason: rollout.reason.clone(),
            }))
    }
}

/// Managed consumers for the network's CMS reviewer. The deployment and
/// heartbeat come from the transaction used to read the delivery page.
pub fn server_delivery(
    tx: &impl ReadTransaction,
    network_id: NetworkId,
    now: Timestamp,
) -> Result<Vec<ServerDelivery>, ApiError> {
    let state = match Snapshot::load(tx, network_id) {
        Ok(state) => state,
        Err(error) if error.code == ErrorCode::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let instances = crate::ListInstances {
        network_id,
        group_id: None,
    }
    .project_snapshot(tx, &state, now, false, std::convert::identity)?;
    let mut servers = Vec::new();
    for instance in instances.into_iter().filter(|i| !i.phase.terminal()) {
        let a = &instance.assignment;
        let group = state.desired.group(a.group_id)?;
        let instruction = crate::rollout::reload::instruction(&state.desired, a)?;
        let blocked = group
            .content
            .as_ref()
            .and_then(|policy| policy.blocked.as_ref())
            .and_then(|block| {
                block.release.map(|release| {
                    // This projection is authorized by CMS review alone.
                    // Network readers can see the details in group.get.
                    let mut message = block.message.clone();
                    crate::hide_placement_details(&mut message);
                    (release, message)
                })
            });
        let Some(desired) = state
            .desired
            .manifest(a.template_id, instruction.revision)?
            .content_release
            .or_else(|| blocked.as_ref().map(|(release, _)| *release))
        else {
            continue;
        };
        let status = state.desired.reload_status(group)?;
        // A preflight failure has no rollout of its own. Don't attribute the
        // preceding deployment's decision to this publication.
        let rollout = group.rollout.as_ref().filter(|_| {
            blocked
                .as_ref()
                .is_none_or(|(id, _)| status.as_ref().is_some_and(|status| status.release == *id))
        });
        let live = rollout.is_some_and(|r| r.strategy == crate::Strategy::Live);
        let rejected = match (rollout.and_then(|r| r.failure), status) {
            (Some(failure), Some(status))
                if live
                    && !matches!(
                        failure.gate,
                        crate::GateFailure::Requested | crate::GateFailure::Interrupted
                    )
                    && failure
                        .lifetime
                        .is_some_and(|l| l.instance == a.id && l.generation == a.generation) =>
            {
                status.reason.map(|message| (status.release, message))
            }
            _ => None,
        };
        servers.push(ServerDelivery {
            instance: a.id,
            desired,
            blocked,
            active: instance
                .runtime
                .as_ref()
                .filter(|r| r.phase.accepting())
                .and_then(|r| r.release),
            rejected,
            server: ServerDeployment {
                group: group.name.clone(),
                generation: a.generation,
                live,
                replacement_reason: rollout.filter(|_| !live).and_then(|r| r.reason.clone()),
            },
        });
    }
    Ok(servers)
}

/// The file a node writes for one server.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LiveFile {
    /// When the node received the values, by its own clock.
    pub at: Timestamp,
    /// The values.
    pub values: LiveValues,
}

#[test]
fn a_node_reads_what_it_knows_in_the_answer_of_a_later_version() {
    let entry = ContentId::generate();
    let values = serde_json::json!({
        "instance_id":InstanceId::generate(), "generation":1, "server":"lobby-1", "group":"lobby",
        "online":1, "group_online":1, "queue":{}, "later":1,
        "answers":[{"sequence":7, "outcome":"done", "later":1}],
        "lists":[{"sequence":7, "later":1, "view":{"title":"Quests", "later":1, "rows":[
            {"entry":entry, "picture":"minecraft:compass", "name":"First steps", "later":1}
        ]}}],
    });
    let file = serde_json::json!({"at":Timestamp::now(), "values":values, "later":1});
    let file: LiveFile = serde_json::from_value(file).unwrap();
    assert_eq!(file.values.answers[0].sequence, 7);
    assert_eq!(file.values.lists[0].view.rows[0].entry, entry);
}

/// One running server of a node.
#[derive(Clone, Debug)]
pub struct LiveInstance {
    /// Groups in this environment that can receive players from a menu.
    /// Includes groups at zero replicas so an empty sign can still be shown.
    pub destinations: Arc<BTreeSet<GroupId>>,
    /// Reviewed world for scene restrictions, before any private light bake.
    pub map: Option<atoll_store::BlobId>,
    /// Server.
    pub id: InstanceId,
    /// Current process lifetime.
    pub generation: u64,
    /// Its group.
    pub group_id: GroupId,
    /// Name of the group.
    pub group: String,
    /// Group and number in the group.
    pub server: String,
    /// Content release it runs.
    pub release: Option<ReleaseId>,
    /// The release offered to this generation but not yet acknowledged.
    pub pending_release: Option<ReleaseId>,
    /// How the group delivers the content release.
    pub reload: Option<ReloadStatus>,
}

/// The node's running servers, and the group of every server of the network.
/// Only the node's own credential may ask.
pub fn live_instances(
    tx: &impl ReadTransaction,
    scope: Boundary,
    network: NetworkId,
    node: NodeId,
) -> Result<(Vec<LiveInstance>, BTreeMap<InstanceId, GroupId>), ApiError> {
    let state = Snapshot::for_node(tx, scope, network, node)?;
    let all = &state.desired.assignments;
    let groups = all.iter().map(|(id, a)| (*id, a.group_id)).collect();
    let mut running = Vec::new();
    let mut destinations = BTreeMap::new();
    for (id, a) in all {
        if a.node_id != node || a.intent != Intent::Run {
            continue;
        }
        let Some(group) = state.desired.groups.get(&a.group_id) else {
            continue;
        };
        // Replica IDs are kept across restarts, so the number is as well.
        let number = all
            .iter()
            .filter(|(other, b)| b.group_id == a.group_id && *other <= id)
            .count();
        let target = crate::rollout::reload::instruction(&state.desired, a)?;
        let pending_release = if target.revision != a.revision {
            state
                .desired
                .manifest(a.template_id, target.revision)?
                .content_release
        } else {
            None
        };
        let visible = destinations.entry(&group.environment).or_insert_with(|| {
            Arc::new(
                state
                    .desired
                    .groups
                    .iter()
                    .filter(|(_, other)| {
                        other.environment == group.environment && takes_menu_transfers(other.kind)
                    })
                    .map(|(id, _)| *id)
                    .collect(),
            )
        });
        running.push(LiveInstance {
            destinations: Arc::clone(visible),
            map: atoll_world::MapStore::instance_pin(tx, a.id, a.generation)?
                .map(|pin| pin.source()),
            pending_release,
            id: *id,
            generation: a.generation,
            group_id: a.group_id,
            group: group.name.clone(),
            server: format!("{}-{number}", group.name),
            release: state
                .desired
                .manifest(a.template_id, a.revision)?
                .content_release,
            reload: state.desired.reload_status(group)?,
        });
    }
    Ok((running, groups))
}

/// What an author has to know about the group behind a route.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct RouteTarget {
    /// Name of the group.
    pub name: String,
    /// Its role.
    pub kind: GroupKind,
    /// Its environment. A menu moves players within one environment only.
    pub environment: String,
}

/// Every group of the network. Empty for a network without deployments.
pub fn route_targets(
    tx: &impl ReadTransaction,
    network: NetworkId,
) -> Result<BTreeMap<GroupId, RouteTarget>, ApiError> {
    let state = match Snapshot::load(tx, network) {
        Ok(state) => state,
        Err(error) if error.code == ErrorCode::NotFound => return Ok(BTreeMap::new()),
        Err(error) => return Err(error),
    };
    let groups = state.desired.groups.iter();
    Ok(groups
        .map(|(id, group)| {
            let target = RouteTarget {
                name: group.name.clone(),
                kind: group.kind,
                environment: group.environment.clone(),
            };
            (*id, target)
        })
        .collect())
}

/// Whether a menu may send players to a group of this kind. Building and
/// development servers are for staff, and nobody plays on a proxy or in limbo.
pub fn takes_menu_transfers(kind: GroupKind) -> bool {
    match kind {
        GroupKind::Lobby | GroupKind::Game | GroupKind::Arena | GroupKind::Survival => true,
        GroupKind::Proxy | GroupKind::Limbo | GroupKind::Build | GroupKind::Dev => false,
    }
}

/// How the proxy should handle an authorized transfer from a menu.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MenuTransfer {
    /// Ask for an ordinary seat in the group.
    #[default]
    Direct,
    /// Enter limbo and join the group's line, even at zero replicas.
    WaitingRoom,
}

// A route names a group, not a publication. Check the release at the time
// of the click and again under the writer when a ticket or seat is issued.
// During a rolling upgrade the actual slot may still have the old revision.
pub(crate) fn menu_game_open(
    tx: &impl ReadTransaction,
    desired: &Desired,
    group: GroupId,
    revision: Option<u64>,
) -> Result<bool, ApiError> {
    let group = desired.group(group)?;
    let revision = revision.unwrap_or(group.revision);
    match crate::rollout::unavailable_arena(tx, desired, group, revision) {
        Ok(reason) => Ok(reason.is_none()),
        Err(error) if matches!(error.code, ErrorCode::NotFound | ErrorCode::Conflict) => Ok(false),
        Err(error) => Err(error),
    }
}

// A published game needs the managed room to check the actual revision of
// the allocated match. Removing that room must not turn a gate into a direct
// transfer, including when a click was handed to the proxy before the edit.
pub(crate) fn menu_entry_open(
    tx: &impl ReadTransaction,
    desired: &Desired,
    id: GroupId,
    room: Option<&crate::queues::RoomPolicy>,
) -> Result<bool, ApiError> {
    let group = desired.group(id)?;
    if group.kind == GroupKind::Arena && room.is_none_or(|room| room.matchmaking.is_none()) {
        let manifest = desired.manifest(group.template_id, group.revision)?;
        if manifest.game.is_some() && manifest.content_release.is_some() {
            return Ok(false);
        }
    }
    menu_game_open(tx, desired, id, None)
}

/// Resolve the group's entry point in the same snapshot as the environment
/// and kind checks. An unavailable group has no route from this server.
pub fn menu_transfer(
    tx: &impl ReadTransaction,
    network: NetworkId,
    from: GroupId,
    to: GroupId,
) -> Result<Option<MenuTransfer>, ApiError> {
    let state = match Snapshot::load(tx, network) {
        Ok(state) => state,
        Err(error) if error.code == ErrorCode::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let groups = &state.desired.groups;
    let (Some(source), Some(target)) = (groups.get(&from), groups.get(&to)) else {
        return Ok(None);
    };
    if !takes_menu_transfers(target.kind) || source.environment != target.environment {
        return Ok(None);
    }
    let rooms = crate::queues::settings(tx, network)?.policy.rooms;
    let room = rooms.iter().find(|room| room.group == to);
    if !menu_entry_open(tx, &state.desired, to, room)? {
        return Ok(None);
    }
    Ok(Some(if room.is_some() {
        MenuTransfer::WaitingRoom
    } else {
        MenuTransfer::Direct
    }))
}

/// The place of every waiting player in the network's queues.
pub fn queue_ranks(
    tx: &impl ReadTransaction,
    network: NetworkId,
    now: Timestamp,
) -> Result<BTreeMap<PlayerId, u32>, ApiError> {
    Ok(crate::queues::load(tx, network)?.ranks(now))
}
