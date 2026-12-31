//! Menu clicks that a game server cannot carry out itself, and the network
//! values its menus show. See `docs/architecture/hud-menu-runtime.md`.
//!
//! | Operation | Grant | Caller |
//! |---|---|---|
//! | `node.live` | `node.assignments` | The node that runs the server |
//! | `menu.actions.list` | `network.read` | Staff |
//! | `menu.actions.approve` | `network.write` and the operation's own grant | Staff, confirmed |
//! | `menu.actions.revoke` | `network.write` | Staff, confirmed |
//!
//! A click names a slot of a menu, an NPC, a reply in its dialogue, a
//! hologram, or a request for a first-visit scene. The action comes from the immutable release that the
//! server's assignment pins, so a server cannot invent one. A request for the
//! list of an installed part takes the same way. Clicks live in
//! memory only: they are worthless after ten seconds, and a click from before
//! this process started is refused, so a restart cannot run one twice.

mod figures;
mod lists;
mod parts;
mod rewards;
mod signs;

use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

use atoll_control::{
    Boundary, CLICK_LIFETIME_MS, CLICKS_PER_EXCHANGE, ClickAnswer, ClickOutcome, DIRECT_CLICK,
    LiveExchange, LiveValues, MenuClick, MenuTransfer, NAMED_CLICK,
    settlement::interaction::{FIGURE_CLICKED, Interactions},
};
use atoll_kraken::{
    Kraken,
    builtin::{
        Action, FURNITURE, Furniture, HOLOGRAM, Hologram, MENU, Menu, NETWORK_SETTINGS, NPC,
        NetworkSettings, Npc, Parameter, Values,
    },
};
use atoll_ops::{
    Call, Changes, Context, Impact, Mode, Mutation, Operation, Plan, PlanId, Preview, Principal,
    PrincipalKind, ReadOperation, RegistrationError, Registry, Risk,
    audit::AuditRequest,
    control::{MENU_ACTIONS_APPROVE, NODE_ASSIGNMENTS, NODE_LIVE},
};
use atoll_store::{
    ReadTransaction, Storage, Store, Table, WriteTransaction, WriteTx,
    parts::{InstalledSet, SETS},
};
use atoll_types::{
    ApiError, ErrorCode, GroupId, InstanceId, NetworkId, PlayerId, ReleaseId, Timestamp,
    players::{PlayerRef, SessionEpoch},
    social::MoveOutcome,
};
use futures_util::{StreamExt, stream::FuturesUnordered};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tokio::sync::watch;

use super::{LIVE, PROFILES, Subject, operations::network};
use crate::{Authenticator, Service, forbidden, invalid};

/// Operations that players may start with a click, by network and name.
const APPROVED: Table<(NetworkId, String), ApprovedAction> =
    Table::new("control.menu_operations", 1);
/// Start of the subject of every operation that a click runs. The network's ID
/// follows after a colon, so no network uses up what another may have pending.
pub const ACTOR: &str = "menu-actions";
/// Grants an operator may lend to menu clicks. Everything that changes
/// accounts, content, policy or money needs a member of staff.
const LENDABLE: [&str; 2] = [CONSOLE, "network.scale"];
/// Operations with this grant share the console allowance of a server.
const CONSOLE: &str = "instance.console";
/// How long an ended click keeps its answer.
const ANSWERED: Duration = Duration::from_secs(60);
/// Longest time for one move.
const RUNNING: Duration = Duration::from_secs(20);
/// Longest time for one operation. Each network runs one after the other, so
/// this stays well below the lifetime of the clicks that wait behind it.
const OPERATING: Duration = Duration::from_secs(3);
/// The span for which an approval's limit for all players counts.
const MINUTE: Duration = Duration::from_secs(60);
/// Longest waiting time per player. The times live in memory only.
const MAX_WAIT_SECONDS: u32 = 3600;
const MAX_RUNS: u32 = 600;
const MAX_APPROVED: usize = 64;
/// How long the nodes of a network share one reading of its players.
const SHARED: Duration = Duration::from_secs(1);

type Key = (InstanceId, u64, u64);

#[derive(Clone, Debug)]
enum Task {
    Move(GroupId),
    Run {
        operation: String,
        values: Values,
    },
    FirstVisit(Box<Visit>),
    Interact(Arc<parts::Binding>),
    /// A character or a floating text that entries of parts name.
    Heard(Arc<figures::Heard>),
    /// Rows of the list that the click names, from this part.
    Read(String),
}

/// A request on the same spool as a direct click. The authority reads
/// the schedule and map restriction from the pinned scene, never the node.
#[derive(Clone, Debug)]
struct Visit {
    principal: Principal,
    expires: Instant,
    scope: Boundary,
    node: atoll_types::NodeId,
    map: Option<atoll_store::BlobId>,
}

impl Visit {
    fn claim(
        &self,
        store: &Store,
        network: NetworkId,
        release: ReleaseId,
        click: &MenuClick,
    ) -> Result<ClickOutcome, ApiError> {
        Ok(store.write(|tx| {
            let (running, _) = atoll_control::live_instances(tx, self.scope, network, self.node)?;
            if !running.iter().any(|server| {
                server.id == click.instance_id
                    && server.generation == click.generation
                    && server.release == Some(release)
                    && server.map == self.map
            }) {
                return Ok(ClickOutcome::Expired);
            }
            first_visit(
                tx,
                Subject {
                    network,
                    player: click.player,
                },
                click,
            )
        })?)
    }
}

// A reservation names the epoch just before entry. The proxy rotated it
// when it admitted the player to this exact visit. Use the same proof at
// intake and when recording the scene, even after a return to this server.
fn on_visit(live: &super::LiveSession, click: &MenuClick) -> bool {
    click.arrival.is_some()
        && live.transferred_from == click.arrival
        && live.session.destination.backend == click.instance_id
}

enum Presence {
    Here(PlayerRef, atoll_types::players::Session),
    Arriving,
    Gone,
}

fn first_visit(
    tx: &mut WriteTx,
    subject: Subject,
    click: &MenuClick,
) -> atoll_store::Result<ClickOutcome> {
    if !tx
        .get(LIVE, &subject)?
        .is_some_and(|row| on_visit(&row.value, click))
    {
        return Ok(ClickOutcome::Expired);
    }
    let Some(mut profile) = tx.get(PROFILES, &subject)? else {
        return Ok(ClickOutcome::Expired);
    };
    let Some(scene) = click.menu else {
        return Ok(ClickOutcome::Expired);
    };
    if !profile.value.arrival_scenes.insert(scene) {
        return Ok(ClickOutcome::AlreadyThere);
    }
    // Keep an oversized catalog from filling a player profile. Never evict
    // an older grant and accidentally play a first-visit scene again.
    if profile.value.arrival_scenes.len() > 1024 {
        return Ok(ClickOutcome::Full);
    }
    tx.put(PROFILES, &subject, &profile.value, Some(profile.version))?;
    super::record(tx, subject, "player.scene.arrival")?;
    Ok(ClickOutcome::Done)
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum State {
    Waiting,
    Running,
    Moving(InstanceId),
    Ended(ClickOutcome),
}

struct Row {
    network: NetworkId,
    release: ReleaseId,
    group: GroupId,
    click: MenuClick,
    task: Option<Task>,
    state: State,
    since: Instant,
    ready: Option<lists::Ready>,
}

/// When one approved operation ran.
#[derive(Default)]
struct Runs {
    recent: VecDeque<Instant>,
    players: BTreeMap<PlayerId, Instant>,
}

/// The players of one network, read once for all of its nodes.
pub(super) struct Players {
    read: Instant,
    /// Everyone online and their server, as every count shows it.
    pub(super) online: Vec<(PlayerId, InstanceId)>,
    /// Online too, but staff hid them, or they observe somebody. No count may
    /// give them away.
    concealed: Vec<(PlayerId, InstanceId)>,
    queue: BTreeMap<PlayerId, u32>,
}

/// The clicks in progress of every network of this process.
pub struct Clicks {
    signs: signs::Destinations,
    figures: figures::Figures,
    players: Mutex<BTreeMap<NetworkId, Arc<Players>>>,
    started: Timestamp,
    runs: Mutex<BTreeMap<(NetworkId, String), Runs>>,
    rows: Mutex<BTreeMap<Key, Row>>,
    commands: Mutex<BTreeMap<NetworkId, BTreeMap<String, String>>>,
    changed: watch::Sender<()>,
}

/// What the parts of a network offer to its players.
struct Offers {
    installed: InstalledSet,
    /// Commands that open a list now, from [Authenticator::part_commands].
    commands: BTreeMap<String, String>,
}

impl Default for Clicks {
    fn default() -> Self {
        Self {
            signs: signs::Destinations::default(),
            figures: figures::Figures::default(),
            players: Mutex::default(),
            started: Timestamp::now(),
            runs: Mutex::default(),
            rows: Mutex::default(),
            commands: Mutex::default(),
            changed: watch::Sender::new(()),
        }
    }
}

impl Clicks {
    fn lock(&self) -> MutexGuard<'_, BTreeMap<Key, Row>> {
        self.rows.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether the approval's limits allow this player another run now.
    fn limited(
        &self,
        key: &(NetworkId, String),
        player: PlayerId,
        limits: &ApprovedAction,
    ) -> Option<ClickOutcome> {
        let mut all = self.runs.lock().unwrap_or_else(PoisonError::into_inner);
        let runs = all.get_mut(key)?;
        let wait = Duration::from_secs(limits.player_wait_seconds.into());
        runs.players.retain(|_, at| at.elapsed() < wait);
        runs.recent.retain(|at| at.elapsed() < MINUTE);
        if runs.players.contains_key(&player) {
            Some(ClickOutcome::TooSoon)
        } else if runs.recent.len() >= limits.runs() as usize {
            Some(ClickOutcome::Busy)
        } else {
            None
        }
    }

    /// Start the player's waiting time, whatever becomes of the click.
    fn wait(&self, key: &(NetworkId, String), player: PlayerId) {
        let mut all = self.runs.lock().unwrap_or_else(PoisonError::into_inner);
        let runs = all.entry(key.clone()).or_default();
        runs.players.insert(player, Instant::now());
    }

    /// Count a run for all players before it starts, however it ends.
    fn count(&self, key: (NetworkId, String)) {
        let mut all = self.runs.lock().unwrap_or_else(PoisonError::into_inner);
        all.entry(key).or_default().recent.push_back(Instant::now());
    }

    fn known(&self, key: Key) -> bool {
        self.lock().contains_key(&key)
    }

    fn add(&self, key: Key, mut row: Row) {
        // Retrying a completed click needs only its answer. The binding
        // may include a large reward and a live credential proof.
        if matches!(row.state, State::Ended(_)) {
            row.task = None;
        }
        self.lock().entry(key).or_insert(row);
    }

    /// Whether a click is recent and newer than this process. Its age comes
    /// from the node's clock alone, so a clock that differs does not matter.
    fn timely(&self, click: &MenuClick, sent: Timestamp, now: Timestamp) -> bool {
        let age = sent.duration_since(click.at).unwrap_or_default();
        age < Duration::from_millis(CLICK_LIFETIME_MS)
            && now.checked_sub(age).is_some_and(|at| at >= self.started)
    }

    /// Forget old answers and give up on work that never ended.
    fn sweep(&self) {
        self.lock().retain(|_, row| {
            match row.state {
                State::Ended(_) => return row.since.elapsed() < ANSWERED,
                State::Waiting if row.since.elapsed().as_millis() < CLICK_LIFETIME_MS.into() => {
                    return true;
                }
                State::Running | State::Moving(_) if row.since.elapsed() < RUNNING * 2 => {
                    return true;
                }
                State::Waiting => row.state = State::Ended(ClickOutcome::Expired),
                State::Running | State::Moving(_) => row.state = State::Ended(ClickOutcome::Failed),
            }
            row.task = None;
            row.since = Instant::now();
            true
        });
    }

    fn end(&self, key: Key, network: NetworkId, expected: State, outcome: ClickOutcome) {
        let mut rows = self.lock();
        let Some(row) = rows
            .get_mut(&key)
            .filter(|r| r.network == network && r.state == expected)
        else {
            return;
        };
        row.state = State::Ended(outcome);
        row.task = None;
        row.since = Instant::now();
        drop(rows);
        // The player's next click may have waited for this one.
        self.changed.send_replace(());
    }

    /// Record the receiving proxy in the same step that claims a move.
    fn take(&self, key: Key, network: NetworkId, proxy: Option<InstanceId>) -> bool {
        let mut rows = self.lock();
        let Some(row) = rows.get_mut(&key).filter(|r| {
            r.network == network
                && r.state == State::Waiting
                && matches!(r.task, Some(Task::Move(_))) == proxy.is_some()
        }) else {
            return false;
        };
        row.since = Instant::now();
        row.state = proxy.map_or(State::Running, State::Moving);
        // The worker has the binding. Keep just the ordering marker.
        row.task = None;
        true
    }

    /// The next click of each player, once the earlier ones have ended. The
    /// click that waits longest comes first.
    fn next(&self) -> Vec<(Key, NetworkId, ReleaseId, GroupId, MenuClick, Task)> {
        self.sweep();
        let rows = self.lock();
        let mut seen = BTreeSet::new();
        let mut next: Vec<_> = rows
            .iter()
            .filter(|(_, row)| !matches!(row.state, State::Ended(_)))
            // Keys sort by server and sequence, so the first is the oldest.
            .filter(|(key, row)| seen.insert((key.0, row.click.player)))
            .filter(|(_, row)| row.state == State::Waiting)
            .filter_map(|(key, row)| {
                let task = row.task.clone()?;
                let click = row.click.clone();
                Some((
                    row.since,
                    (*key, row.network, row.release, row.group, click, task),
                ))
            })
            .collect();
        next.sort_by_key(|(since, _)| *since);
        next.into_iter().map(|(_, click)| click).collect()
    }

    fn answers(&self, instance: InstanceId, generation: u64) -> Vec<ClickAnswer> {
        self.lock()
            .range((instance, generation, 0)..=(instance, generation, u64::MAX))
            .filter_map(|(key, row)| match row.state {
                State::Ended(outcome) => Some(ClickAnswer {
                    sequence: key.2,
                    outcome,
                }),
                _ => None,
            })
            .collect()
    }
}

/// The action a stored entry has at the clicked place.
fn bound(schema: &str, payload: Value, click: &MenuClick) -> Option<Action> {
    let (page, slot) = (usize::from(click.page), click.slot);
    let direct = slot == DIRECT_CLICK && page == 0;
    match schema {
        MENU => {
            let menu: Menu = serde_json::from_value(payload).ok()?;
            let page = menu.pages.into_iter().nth(page)?;
            page.slots.into_iter().find(|s| s.index == slot)?.action
        }
        FURNITURE => {
            let piece: Furniture = serde_json::from_value(payload).ok()?;
            piece.on_use.filter(|_| direct)
        }
        NPC => {
            let npc: Npc = serde_json::from_value(payload).ok()?;
            if direct {
                return npc.on_click;
            }
            let node = npc.dialogue.into_iter().nth(page)?;
            node.choices.into_iter().nth(slot.into())?.action
        }
        HOLOGRAM => {
            let hologram: Hologram = serde_json::from_value(payload).ok()?;
            hologram.on_click.filter(|_| direct)
        }
        _ => None,
    }
}

pub(super) fn released_entry(
    cms: &Kraken,
    manifest: &atoll_kraken::ReleaseManifest,
    id: atoll_types::ContentId,
    schema: &str,
) -> Result<Option<Value>, ApiError> {
    let Some(row) = manifest.content.get(&id).filter(|row| row.schema == schema) else {
        return Ok(None);
    };
    Ok(cms.get(id, Some(row.revision))?.map(|row| row.payload))
}

/// The action of the clicked place, from the release and nothing else.
fn action(
    cms: &Kraken,
    source: (&Store, NetworkId),
    offers: &Offers,
    release: ReleaseId,
    click: &MenuClick,
    visit: Visit,
) -> Result<Option<Task>, ApiError> {
    let manifest = cms.release(release)?;
    if click.list.is_some() {
        return lists::task(cms, source, offers, &manifest, click, visit);
    }
    if click.slot == NAMED_CLICK {
        return Ok(figures::task(offers, &manifest, click, visit));
    }
    let entry = |id, schema: &str| released_entry(cms, &manifest, id, schema);
    let Some((place, row)) = click
        .menu
        .and_then(|id| Some((id, manifest.content.get(&id)?)))
    else {
        return Ok(None);
    };
    if row.schema == atoll_kraken::builtin::SCENE
        && row.schema_version == atoll_kraken::builtin::SCENE_VERSION
        && click.release == Some(release)
        && click.slot == DIRECT_CLICK
        && click.page == 0
    {
        let Some(scene) = entry(place, &row.schema)? else {
            return Ok(None);
        };
        let starts = &scene["starts"];
        let matches = starts["map_revision"].is_null()
            || visit
                .map
                .is_some_and(|revision| starts["map_revision"] == json!(revision));
        return Ok(
            (matches && starts["arrival"] == "once").then(|| Task::FirstVisit(Box::new(visit)))
        );
    }
    let action = entry(place, &row.schema)?.and_then(|payload| bound(&row.schema, payload, click));
    Ok(match action {
        Some(Action::Transfer { network, route }) => entry(network, NETWORK_SETTINGS)?
            .and_then(|payload| serde_json::from_value::<NetworkSettings>(payload).ok())
            .and_then(|settings| settings.routes.get(&route).copied())
            .map(Task::Move),
        Some(Action::RunOperation {
            operation,
            parameters,
        }) => Some(Task::Run {
            operation,
            values: parameters,
        }),
        Some(action @ (Action::Interact { .. } | Action::GiveReward { .. })) => {
            parts::binding(cms, offers, &manifest, click, visit, action)?
        }
        _ => None,
    })
}

struct Live;

impl Operation for Live {
    type Input = LiveExchange;
    type Output = Vec<LiveValues>;
    const NAME: &'static str = NODE_LIVE;
    const CAPABILITY: &'static str = NODE_ASSIGNMENTS;
    const SUMMARY: &'static str =
        "Hand over menu clicks and read the network values that a node's servers show";
    const DESCRIPTION: &'static str = "Each click names a slot of a menu, an NPC, a hologram or a piece of furniture in the server's pinned release and runs at most once. The answer has the player counts, names and queue places of each running server and how recent clicks ended.";
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for Live {
    async fn execute(
        &self,
        ctx: &Context,
        input: LiveExchange,
    ) -> Result<Vec<LiveValues>, ApiError> {
        if input.clicks.len() > CLICKS_PER_EXCHANGE {
            return Err(invalid("Send at most 64 clicks"));
        }
        let principal = ctx.principal.clone();
        let auth = ctx.service::<Service>()?.0.clone();
        tokio::task::spawn_blocking(move || auth.live(&principal, &input))
            .await
            .map_err(|_| ApiError::new(ErrorCode::Internal, "Live value worker stopped"))?
    }
}

fn network_of(principal: &Principal) -> Result<NetworkId, ApiError> {
    principal
        .scope
        .strip_prefix("network:")
        .and_then(|id| id.parse().ok())
        .ok_or_else(forbidden)
}

/// A move for the proxy that holds the player.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MenuMove {
    instance: InstanceId,
    generation: u64,
    sequence: u64,
    /// Player to move.
    pub player: atoll_types::PlayerId,
    /// Same player as the registry knows them.
    pub reference: PlayerRef,
    /// The move is for this session only.
    pub epoch: SessionEpoch,
    /// Destination.
    pub group: GroupId,
    /// A waiting room must go through limbo instead of a direct seat move.
    #[serde(default)]
    pub transfer: MenuTransfer,
}

impl Authenticator {
    fn live(
        &self,
        principal: &Principal,
        input: &LiveExchange,
    ) -> Result<Vec<LiveValues>, ApiError> {
        let credential = principal
            .credential()
            .filter(|_| principal.kind() == PrincipalKind::Node)
            .ok_or_else(forbidden)?;
        let scope = Boundary::Node(network_of(principal)?, credential);
        let received = Instant::now();
        let now = Timestamp::now();
        let network = input.network_id;
        // This checks the node before anything else is read.
        let (running, groups) = self.store.read(|tx| {
            Ok(atoll_control::live_instances(
                tx,
                scope,
                network,
                input.node_id,
            )?)
        })?;
        let players = self.network_players(network, now)?;
        let live = &players.online;
        let installed = self
            .store
            .read(|tx| tx.get(SETS, &network))?
            .map(|row| row.value)
            .unwrap_or_default();
        let offers = Offers {
            installed,
            commands: self.part_commands(network),
        };
        let cms = Kraken::new(self.store.clone(), network);
        let mut deferred = BTreeMap::<_, Vec<u64>>::new();
        for click in &input.clicks {
            let key = (click.instance_id, click.generation, click.sequence);
            // A retry after a lost answer, or a process that ended meanwhile.
            let Some(server) = running
                .iter()
                .find(|s| s.id == click.instance_id && s.generation == click.generation)
                .filter(|_| !self.clicks.known(key))
            else {
                continue;
            };
            let Some(release) = server.release else {
                continue;
            };
            let timely = self.clicks.timely(click, input.sent_at, now);
            if timely && click.release.is_some() && click.release == server.pending_release {
                // The click loop can beat the serving heartbeat. Keep the
                // original sequence and timestamp on the node until then.
                deferred
                    .entry((server.id, server.generation))
                    .or_default()
                    .push(click.sequence);
                continue;
            }
            // A sequence is scoped to a process, which can now serve several
            // releases. Never look up an old slot in a different menu.
            let stale = click.release.is_some_and(|pin| pin != release)
                || (click.release.is_none()
                    && server
                        .reload
                        .as_ref()
                        .is_some_and(|r| r.strategy == atoll_control::Strategy::Live));
            let task = if stale || !timely {
                None
            } else {
                let visit = Visit {
                    principal: principal.clone(),
                    expires: received
                        + Duration::from_millis(CLICK_LIFETIME_MS).saturating_sub(
                            input.sent_at.duration_since(click.at).unwrap_or_default(),
                        ),
                    scope,
                    node: input.node_id,
                    map: server.map,
                };
                let source = (&self.store, network);
                action(&cms, source, &offers, release, click, visit).unwrap_or_else(|error| {
                    tracing::warn!(code = ?error.code, menu = ?click.menu, "menu action not read");
                    None
                })
            };
            let state = if stale || !timely {
                State::Ended(ClickOutcome::Expired)
            } else {
                match self.presence(network, click)? {
                    Presence::Here(..)
                        if matches!(task, Some(Task::Read(_)))
                            && self.clicks.eager(network, click.player) =>
                    {
                        State::Ended(ClickOutcome::TooSoon)
                    }
                    Presence::Here(..) if task.is_some() => State::Waiting,
                    Presence::Here(..) => State::Ended(ClickOutcome::Failed),
                    // Loading can beat the proxy's confirmation. Only the
                    // reservation that is still current may wait for it.
                    Presence::Arriving if matches!(task, Some(Task::FirstVisit(_))) => {
                        deferred
                            .entry((server.id, server.generation))
                            .or_default()
                            .push(click.sequence);
                        continue;
                    }
                    Presence::Arriving | Presence::Gone => State::Ended(ClickOutcome::Expired),
                }
            };
            let row = Row {
                network,
                release,
                group: server.group_id,
                click: click.clone(),
                task,
                state,
                since: Instant::now(),
                ready: None,
            };
            self.clicks.add(key, row);
        }
        if !input.clicks.is_empty() {
            self.clicks.changed.send_replace(());
        }
        self.clicks.sweep();
        let figures = |release| {
            if !input.commands {
                return BTreeSet::new();
            }
            let installed = &offers.installed;
            let known = &self.clicks.figures;
            known.named(&self.store, network, release, installed)
        };
        let commands = if input.commands {
            offers.commands
        } else {
            BTreeMap::new()
        };
        let mut online = BTreeMap::<GroupId, u32>::new();
        for (_, at) in live {
            if let Some(group) = groups.get(at) {
                let count = online.entry(*group).or_default();
                *count = count.saturating_add(1);
            }
        }
        Ok(running
            .into_iter()
            .map(|server| LiveValues {
                online: u32::try_from(live.len()).unwrap_or(u32::MAX),
                group_online: online.get(&server.group_id).copied().unwrap_or_default(),
                destination_online: self.clicks.signs.counts(&cms, network, &server, &online),
                // Each player reads only their own place.
                queue: live
                    .iter()
                    .chain(&players.concealed)
                    .filter(|(_, at)| *at == server.id)
                    .filter_map(|(player, _)| players.queue.get(player).map(|n| (*player, *n)))
                    .collect(),
                answers: self.clicks.answers(server.id, server.generation),
                lists: self.clicks.lists(server.id, server.generation),
                commands: commands.clone(),
                figures: figures(server.release),
                deferred: deferred
                    .remove(&(server.id, server.generation))
                    .unwrap_or_default(),
                instance_id: server.id,
                generation: server.generation,
                reload: server.reload,
                server: server.server,
                group: server.group,
            })
            .collect())
    }

    /// Reading them visits every session of the store, so the nodes of one
    /// network share the result for a second.
    pub(super) fn network_players(
        &self,
        network: NetworkId,
        now: Timestamp,
    ) -> Result<Arc<Players>, ApiError> {
        let mut shared = self
            .clicks
            .players
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        shared.retain(|_, players| players.read.elapsed() < SHARED);
        if let Some(players) = shared.get(&network) {
            return Ok(players.clone());
        }
        let read = Instant::now();
        let (online, concealed, queue) = self.store.read(|tx| {
            let mut everyone = Vec::new();
            tx.visit(LIVE, |subject: Subject, row| {
                if subject.network == network {
                    everyone.push((subject.player, row.value.session.destination.backend));
                }
                Ok(())
            })?;
            let observers: BTreeSet<PlayerRef> = atoll_moderation::observe::running(tx, network)?
                .into_iter()
                .map(|(staff, _)| staff)
                .collect();
            let (mut online, mut concealed) = (Vec::new(), Vec::new());
            for entry in everyone {
                let subject = Subject {
                    network,
                    player: entry.0,
                };
                let hidden = match tx.get(PROFILES, &subject)? {
                    Some(row) => {
                        observers.contains(&row.value.reference)
                            || !row.value.visible(tx, network)?
                    }
                    None => false,
                };
                if hidden {
                    concealed.push(entry);
                } else {
                    online.push(entry);
                }
            }
            let queue = atoll_control::queue_ranks(tx, network, now)?;
            Ok((online, concealed, queue))
        })?;
        let players = Arc::new(Players {
            read,
            online,
            concealed,
            queue,
        });
        shared.insert(network, players.clone());
        Ok(players)
    }

    /// How many people online no count may include, because staff hid them or
    /// they observe somebody.
    pub fn concealed_players(&self, network: NetworkId) -> Result<u32, ApiError> {
        let players = self.network_players(network, Timestamp::now())?;
        Ok(u32::try_from(players.concealed.len()).unwrap_or(u32::MAX))
    }

    /// Offer the chat commands of parts to the players of a network, each
    /// with the list that it opens. Only the host of the parts knows which
    /// of them run, so a process without one offers none.
    pub fn offer_commands(&self, network: NetworkId, commands: BTreeMap<String, String>) {
        let mut offered = self
            .clicks
            .commands
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        offered.insert(network, commands);
    }

    /// Chat commands of parts that open a list now, without the slash.
    pub fn part_commands(&self, network: NetworkId) -> BTreeMap<String, String> {
        let offered = self
            .clicks
            .commands
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        offered.get(&network).cloned().unwrap_or_default()
    }

    /// Wait up to two seconds for a click that may need work.
    pub async fn wait_for_clicks(&self) {
        let mut changed = self.clicks.changed.subscribe();
        if self.clicks.next().is_empty() {
            let _ = tokio::time::timeout(Duration::from_secs(2), changed.changed()).await;
        }
    }

    /// Hand the moves of players on this proxy to it, each once. A player who
    /// left the server where they clicked is not moved.
    pub fn menu_moves(
        &self,
        network: NetworkId,
        proxy: InstanceId,
    ) -> Result<Vec<MenuMove>, ApiError> {
        let mut moves = Vec::new();
        for (key, owner, _, group, click, task) in self.clicks.next() {
            let Task::Move(target) = task else { continue };
            if owner != network {
                continue;
            }
            let Presence::Here(reference, session) = self.presence(network, &click)? else {
                self.clicks
                    .end(key, network, State::Waiting, ClickOutcome::Expired);
                continue;
            };
            if session.destination.proxy != proxy {
                continue;
            }
            if target == group {
                self.clicks
                    .end(key, network, State::Waiting, ClickOutcome::AlreadyThere);
                continue;
            }
            // Routing trusts a request that names a group. A menu's author is
            // not trusted to name every one.
            let transfer = self
                .store
                .read(|tx| Ok(atoll_control::menu_transfer(tx, network, group, target)?))?;
            let Some(transfer) = transfer else {
                tracing::info!(menu = ?click.menu, group = %target, "menu transfer refused");
                self.clicks
                    .end(key, network, State::Waiting, ClickOutcome::Unavailable);
                continue;
            };
            if self.clicks.take(key, network, Some(proxy)) {
                moves.push(MenuMove {
                    instance: key.0,
                    generation: key.1,
                    sequence: key.2,
                    player: click.player,
                    reference,
                    epoch: session.epoch,
                    group: target,
                    transfer,
                });
            }
        }
        Ok(moves)
    }

    fn presence(&self, network: NetworkId, click: &MenuClick) -> Result<Presence, ApiError> {
        let subject = Subject {
            network,
            player: click.player,
        };
        Ok(self.store.read(|tx| {
            let Some(live) = tx.get(LIVE, &subject)?.map(|row| row.value) else {
                return Ok(Presence::Gone);
            };
            if Some(live.session.epoch) == click.arrival {
                return Ok(Presence::Arriving);
            }
            if !on_visit(&live, click) {
                return Ok(Presence::Gone);
            }
            Ok(match tx.get(PROFILES, &subject)? {
                Some(row) => Presence::Here(row.value.reference, live.session),
                None => Presence::Gone,
            })
        })?)
    }

    /// The proxy's report about a move it was handed.
    pub fn menu_moved(
        &self,
        network: NetworkId,
        proxy: InstanceId,
        done: &MenuMove,
        outcome: MoveOutcome,
    ) {
        let outcome = match outcome {
            MoveOutcome::Arrived => ClickOutcome::Done,
            MoveOutcome::Queued => ClickOutcome::Queued,
            MoveOutcome::Full => ClickOutcome::Full,
            MoveOutcome::Unavailable => ClickOutcome::Unavailable,
            MoveOutcome::Stale => ClickOutcome::Expired,
        };
        self.clicks.end(
            (done.instance, done.generation, done.sequence),
            network,
            State::Moving(proxy),
            outcome,
        );
    }
}

/// Run approved operations for clicks until the host stops. Every network has
/// its own turn: one operation at a time, in the order of the clicks. A slow
/// one delays only its own network, and that for at most three seconds.
pub async fn run_clicks(registry: &Registry, auth: Authenticator) {
    run(registry, auth, None).await
}

/// Run the click worker with a network service host. A slow part cannot hold
/// up a transfer, an approved operation or another player's interaction.
pub async fn run_clicks_with_parts(
    registry: &Registry,
    auth: Authenticator,
    parts: Arc<dyn Interactions>,
) {
    run(registry, auth, Some(parts)).await
}

async fn run(registry: &Registry, auth: Authenticator, parts: Option<Arc<dyn Interactions>>) {
    let mut places = Places::default();
    let mut running = FuturesUnordered::new();
    loop {
        for (key, network, release, group, click, task) in auth.clicks.next() {
            let lane = match &task {
                Task::Move(_) => continue,
                Task::Interact(binding) => Lane::Click(network, binding.part.clone()),
                // It can concern several parts, so it takes the place of none.
                Task::Heard(_) => Lane::Click(network, FIGURE_CLICKED.into()),
                Task::Read(part) => Lane::Read(network, part.clone()),
                Task::Run { .. } | Task::FirstVisit(_) => Lane::Own(network),
            };
            // Part work has its own bound. The per-player order is already
            // enforced by Clicks::next, even across different kinds of click.
            if !places.free(&lane) || !auth.clicks.take(key, network, None) {
                continue;
            }
            places.take(lane.clone());
            let auth = &auth;
            let parts = parts.clone();
            running.push(async move {
                let outcome = match task {
                    Task::Interact(binding) => {
                        let host = auth.clone();
                        match tokio::task::spawn_blocking(move || {
                            binding.handle(&host, network, click, parts.as_deref())
                        }).await {
                            Ok(Ok(outcome)) => outcome,
                            Ok(Err(error)) => {
                                tracing::warn!(code = ?error.code, "The interaction did not finish");
                                unanswered(&error)
                            }
                            Err(_) => ClickOutcome::Failed,
                        }
                    }
                    Task::Heard(heard) => {
                        let host = auth.clone();
                        let handled = tokio::task::spawn_blocking(move || {
                            heard.handle(&host, network, &click, parts.as_deref())
                        });
                        match handled.await {
                            Ok(Ok(outcome)) => outcome,
                            Ok(Err(error)) => {
                                tracing::warn!(code = ?error.code, "A click on a figure was not passed on");
                                unanswered(&error)
                            }
                            Err(_) => ClickOutcome::Failed,
                        }
                    }
                    Task::Read(_) => {
                        let host = auth.clone();
                        let read = tokio::task::spawn_blocking(move || {
                            lists::read(&host, network, release, &click, parts.as_deref())
                        });
                        match read.await {
                            Ok(Ok(Ok(view))) => {
                                auth.clicks.ready(key, view);
                                ClickOutcome::Done
                            }
                            Ok(Ok(Err(outcome))) => outcome,
                            Ok(Err(error)) => {
                                tracing::warn!(code = ?error.code, "The list was not read");
                                unanswered(&error)
                            }
                            Err(_) => ClickOutcome::Failed,
                        }
                    }
                    Task::Run { operation, values } => {
                        Job {
                            network,
                            release,
                            group,
                            click,
                            operation,
                            values,
                            until: Instant::now() + OPERATING,
                            pending: Mutex::default(),
                        }
                        .finish(registry, auth)
                        .await
                    }
                    Task::FirstVisit(visit) => {
                        let store = auth.store.clone();
                        match tokio::task::spawn_blocking(move || {
                            visit.claim(&store, network, release, &click)
                        })
                        .await
                        {
                            Ok(Ok(outcome)) => outcome,
                            _ => ClickOutcome::Failed,
                        }
                    }
                    Task::Move(_) => unreachable!(),
                };
                auth.clicks.end(key, network, State::Running, outcome);
                lane
            });
        }
        let more = async {
            // A waiting move keeps the list filled, so do not spin on it.
            tokio::time::sleep(Duration::from_millis(50)).await;
            auth.wait_for_clicks().await;
        };
        tokio::select! {
            Some(lane) = running.next() => places.leave(&lane),
            () = more => {}
        }
    }
}

/// What the player reads when a part gave no answer.
fn unanswered(error: &ApiError) -> ClickOutcome {
    if error.code == ErrorCode::RateLimited {
        ClickOutcome::Busy
    } else {
        ClickOutcome::Failed
    }
}

/// Work that waits for the same places.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum Lane {
    /// Clicks for a part.
    Click(NetworkId, String),
    /// Lists of a part.
    Read(NetworkId, String),
    /// Everything else, one after the other for each network.
    Own(NetworkId),
}

/// What runs now. Reading a list must not take a place from a click, and a
/// slow part must leave some to the others.
#[derive(Default)]
struct Places(BTreeMap<Lane, usize>);

impl Places {
    fn free(&self, lane: &Lane) -> bool {
        let own = self.0.get(lane).copied().unwrap_or_default();
        let all = |same: fn(&Lane) -> bool| {
            let lanes = self.0.iter().filter(|(lane, _)| same(lane));
            lanes.map(|(_, taken)| taken).sum::<usize>()
        };
        match lane {
            Lane::Click(..) => own < 3 && all(|lane| matches!(lane, Lane::Click(..))) < 8,
            Lane::Read(..) => own < 2 && all(|lane| matches!(lane, Lane::Read(..))) < 4,
            Lane::Own(_) => own == 0,
        }
    }

    fn take(&mut self, lane: Lane) {
        *self.0.entry(lane).or_default() += 1;
    }

    fn leave(&mut self, lane: &Lane) {
        if let Some(taken) = self.0.get_mut(lane) {
            *taken -= 1;
            if *taken == 0 {
                self.0.remove(lane);
            }
        }
    }
}

struct Job {
    network: NetworkId,
    release: ReleaseId,
    group: GroupId,
    click: MenuClick,
    operation: String,
    values: Values,
    /// Nothing is written after this moment.
    until: Instant,
    /// The plan that is stored and not applied yet.
    pending: Mutex<Option<PlanId>>,
}

impl Job {
    /// Run the operation and leave no unused plan behind.
    async fn finish(&self, registry: &Registry, auth: &Authenticator) -> ClickOutcome {
        let run = tokio::time::timeout_at(self.until.into(), self.run(registry, auth));
        let outcome = match run.await {
            Ok(Ok(outcome)) => outcome,
            Ok(Err(error)) => {
                tracing::warn!(code = ?error.code, operation = %self.operation, menu = ?self.click.menu, "operation of a menu click failed");
                ClickOutcome::Failed
            }
            Err(_) => {
                tracing::warn!(operation = %self.operation, menu = ?self.click.menu, "operation of a menu click took too long");
                ClickOutcome::Failed
            }
        };
        self.forget(auth).await;
        outcome
    }

    /// Unused plans count against the network's limit until they expire.
    async fn forget(&self, auth: &Authenticator) {
        let plan = self.stored().take();
        let Some(plan) = plan else { return };
        let ctx = self.context(auth, None);
        let discard = move || atoll_ops::discard_plan(&ctx, plan);
        if !matches!(tokio::task::spawn_blocking(discard).await, Ok(Ok(()))) {
            tracing::warn!(operation = %self.operation, "unused plan of a menu click not removed");
        }
    }

    fn stored(&self) -> MutexGuard<'_, Option<PlanId>> {
        self.pending.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn context(&self, auth: &Authenticator, grant: Option<&str>) -> Context {
        let actor = format!("{ACTOR}:{}", self.network);
        let mut principal = Principal::new(actor, grant.map(str::to_owned));
        principal.scope = format!("network:{}", self.network);
        auth.context(principal)
    }

    async fn run(
        &self,
        registry: &Registry,
        auth: &Authenticator,
    ) -> Result<ClickOutcome, ApiError> {
        let (network, click) = (self.network, self.click.clone());
        let (worker, name) = (auth.clone(), self.operation.clone());
        let (present, approved) = tokio::task::spawn_blocking(move || {
            let present = matches!(worker.presence(network, &click)?, Presence::Here(..));
            let approved = worker
                .store
                .read(|tx| Ok(tx.get(APPROVED, &(network, name))?.map(|row| row.value)))?;
            Ok::<_, ApiError>((present, approved))
        })
        .await
        .map_err(|_| ApiError::new(ErrorCode::Internal, "Menu worker stopped"))??;
        if !present {
            return Ok(ClickOutcome::Expired);
        }
        let Some(approved) = approved else {
            return Ok(ClickOutcome::NotApproved);
        };
        // The approval names the grant, so an operation that needs another
        // one after an upgrade has to be approved again.
        let fits = registry
            .descriptor(&self.operation)
            .is_some_and(|op| op.risk == Risk::Write && op.capability == approved.capability);
        if !fits
            || !lendable(&self.operation, &approved.capability)
            || atoll_kraken::builtin::check_parameters(&approved.parameters, &self.values).is_err()
        {
            return Ok(ClickOutcome::NotApproved);
        }
        let limit = (network, self.operation.clone());
        if let Some(refused) = auth.clicks.limited(&limit, self.click.player, &approved) {
            return Ok(refused);
        }
        // A dry run that fails writes an audit row, so it costs the player's
        // waiting time as well. It takes nothing from the other players.
        auth.clicks.wait(&limit, self.click.player);
        let base = self.context(auth, Some(&approved.capability));
        let context = || {
            let mut ctx = base.fresh().with_audit_request(AuditRequest {
                surface: "menu".into(),
                tool: "menu.click".into(),
                mode: Mode::Apply,
                // An audit row outlives the erasure of a player, so it says
                // that a player clicked and not who.
                params: json!({
                    "player": crate::audit::PLAYER, "network": network,
                    "approval": self.operation, "release": self.release,
                    "menu": self.click.menu, "page": self.click.page, "slot": self.click.slot,
                    "action": {"kind": "run_operation", "operation": self.operation,
                        "parameters": self.values},
                    "instance": self.click.instance_id,
                }),
            });
            ctx.deadline = self.until;
            ctx
        };
        let decode = |_| ApiError::new(ErrorCode::Internal, "Invalid menu plan");
        let mut call = Call {
            input: self.input(&approved),
            mode: Mode::DryRun,
            plan_id: None,
        };
        // A dry run stores nothing, so a click that is refused here costs
        // neither a plan nor a place in the console queue.
        let impact = registry
            .dispatch(&context(), &self.operation, call.clone())
            .await?;
        let impact: Impact = serde_json::from_value(impact).map_err(decode)?;
        if !impact.approvals.is_empty() {
            // Somebody has to confirm this. A click is no confirmation.
            return Ok(ClickOutcome::NotApproved);
        }
        auth.clicks.count(limit);
        let mut attempts = 0;
        loop {
            call.mode = Mode::Plan;
            call.plan_id = None;
            let plan = registry
                .dispatch(&context(), &self.operation, call.clone())
                .await?;
            let plan: Plan = serde_json::from_value(plan).map_err(decode)?;
            *self.stored() = Some(plan.plan_id);
            if !plan.impact.approvals.is_empty() {
                return Ok(ClickOutcome::NotApproved);
            }
            call.mode = Mode::Apply;
            call.plan_id = Some(plan.plan_id);
            match registry
                .dispatch(&context(), &self.operation, call.clone())
                .await
            {
                Ok(_) => {
                    self.stored().take();
                    return Ok(ClickOutcome::Done);
                }
                // Another change came first, so nothing was applied.
                Err(error) if error.code == ErrorCode::Conflict && attempts < 2 => {
                    self.forget(auth).await;
                    attempts += 1;
                }
                Err(error) => return Err(error),
            }
        }
    }

    fn input(&self, approved: &ApprovedAction) -> Value {
        let mut input = approved.fixed.clone();
        for (name, value) in &self.values {
            input.insert(name.clone(), json!(value));
        }
        for (name, bound) in &approved.bind {
            let value = match bound {
                Bound::Player => json!(self.click.player),
                Bound::Network => json!(self.network),
                Bound::Group => json!(self.group),
                Bound::Instance => json!(self.click.instance_id),
                Bound::Generation => json!(self.click.generation),
                Bound::Release => json!(self.release),
            };
            input.insert(name.clone(), value);
        }
        Value::Object(input)
    }
}

/// Free console text could change authority, whoever approved it.
fn lendable(operation: &str, capability: &str) -> bool {
    // Fixed scene audiences contain player identities and cannot be bound
    // to the clicking player by the scalar menu binding.
    LENDABLE.contains(&capability)
        && !matches!(
            operation,
            "instance.console.send" | "scene.play" | "scene.stop"
        )
}

/// A value the control plane takes from the click itself.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Bound {
    /// The player who clicked.
    Player,
    /// The network.
    Network,
    /// The group of the server where they clicked.
    Group,
    /// That server.
    Instance,
    /// That server's process lifetime.
    Generation,
    /// The release that holds the menu, NPC, hologram or furniture.
    Release,
}

/// What a click may do with one operation.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ApprovedAction {
    /// The operation's own grant, which the approving account must hold.
    capability: String,
    /// Fields with a value the approval fixes.
    #[serde(default)]
    fixed: Map<String, Value>,
    /// Fields taken from the click.
    #[serde(default)]
    bind: BTreeMap<String, Bound>,
    /// Fields the menu entry chooses, each within these limits.
    #[serde(default)]
    parameters: BTreeMap<String, Parameter>,
    /// Seconds before the same player can run this operation again.
    #[serde(default = "player_wait_seconds")]
    #[schemars(range(min = 1, max = 3600))]
    player_wait_seconds: u32,
    /// Runs by all players of the network together within one minute. Without
    /// a value 30, and 10 for an operation with the grant `instance.console`.
    /// Those share the 30 console commands a minute of a server with staff.
    #[serde(default)]
    #[schemars(range(min = 1, max = 600))]
    runs_per_minute: Option<u32>,
}

impl ApprovedAction {
    fn runs(&self) -> u32 {
        let default = if self.capability == CONSOLE { 10 } else { 30 };
        self.runs_per_minute.unwrap_or(default)
    }

    /// Staff see and store the limit that holds, chosen or not.
    fn settled(mut self) -> Self {
        self.runs_per_minute = Some(self.runs());
        self
    }
}

fn player_wait_seconds() -> u32 {
    5
}

#[derive(Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Approve {
    /// Exact registry name.
    operation: String,
    /// Replaces an earlier approval of the same operation.
    action: ApprovedAction,
}

#[derive(Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Revoke {
    /// Exact registry name.
    operation: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ListInput {}

/// One approved operation.
#[derive(Clone, Serialize, JsonSchema)]
struct Entry {
    operation: String,
    action: ApprovedAction,
}

struct ListActions;
struct ApproveAction;
struct RevokeAction;

fn approved(tx: &impl ReadTransaction, network: NetworkId) -> atoll_store::Result<Vec<Entry>> {
    let mut entries = Vec::new();
    tx.visit(APPROVED, |(owner, operation), row| {
        if owner == network {
            entries.push(Entry {
                operation,
                action: row.value,
            });
        }
        Ok(())
    })?;
    Ok(entries)
}

impl Operation for ListActions {
    type Input = ListInput;
    type Output = Vec<Entry>;
    const NAME: &'static str = "menu.actions.list";
    const SUMMARY: &'static str = "List the operations that players may start with a click on a menu, NPC, hologram or piece of furniture";
    const DESCRIPTION: &'static str = "Shows each approved operation with its fixed values, the values taken from the click, the limits of the values a menu entry chooses, the waiting time per player and the runs per minute for the whole network.";
    const CAPABILITY: &'static str = "network.read";
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for ListActions {
    async fn execute(&self, ctx: &Context, _: ListInput) -> Result<Vec<Entry>, ApiError> {
        let network = network(ctx)?;
        let store: Store = ctx.service::<Service>()?.0.store.clone();
        tokio::task::spawn_blocking(move || Ok(store.read(|tx| approved(tx, network))?))
            .await
            .map_err(|_| ApiError::new(ErrorCode::Internal, "Menu worker stopped"))?
    }
}

impl Operation for ApproveAction {
    type Input = Approve;
    type Output = Entry;
    const NAME: &'static str = MENU_ACTIONS_APPROVE;
    const SUMMARY: &'static str = "Let players start one operation with a click on a menu, NPC, hologram or piece of furniture";
    const DESCRIPTION: &'static str = "The operation then runs with only its own grant for every player who can click a menu slot, an NPC, a reply in its dialogue or a hologram, or use a placed piece of furniture, that names it, until it is revoked. An approval given before NPCs, holograms and furniture could be clicked covers them as well. There is no way yet to allow it to some players only. The built-in roles developer and admin can approve, if they also hold the operation's grant, and a member of staff confirms. Only operations with the grant instance.console or network.scale can be approved, never instance.console.send and never one that needs a confirmation. Each player waits player_wait_seconds between two runs, and all players of the network together get runs_per_minute. Without a value that is 30, and 10 for an operation with the grant instance.console, which leaves most of a server's console allowance to staff.";
    const CAPABILITY: &'static str = "network.write";
    const RISK: Risk = Risk::Write;
    const IDEMPOTENT: bool = true;
}

impl Approve {
    fn check(&self, ctx: &Context) -> Result<(), ApiError> {
        let action = &self.action;
        if !ctx.principal.allows(&action.capability) {
            return Err(forbidden());
        }
        if !lendable(&self.operation, &action.capability) || self.operation.len() > 128 {
            return Err(invalid(
                "A menu click cannot run this operation. Choose one with the grant instance.console or network.scale, except instance.console.send",
            ));
        }
        let mut names: Vec<_> = action
            .fixed
            .keys()
            .chain(action.bind.keys())
            .chain(action.parameters.keys())
            .collect();
        let count = names.len();
        names.sort();
        names.dedup();
        if names.len() != count || count > 32 || action.parameters.len() > 16 {
            return Err(invalid(
                "Give each field one source, with at most 32 fields and 16 parameters",
            ));
        }
        if !(1..=MAX_WAIT_SECONDS).contains(&action.player_wait_seconds)
            || !(1..=MAX_RUNS).contains(&action.runs())
        {
            return Err(invalid(
                "Choose 1 to 3600 seconds per player and 1 to 600 runs a minute",
            ));
        }
        self.check_registered(ctx)?;
        if serde_json::to_vec(&action.fixed).map_or(true, |bytes| bytes.len() > 8192) {
            return Err(invalid("Fix at most 8 KiB of values"));
        }
        Ok(())
    }
}

impl Approve {
    /// Refuse an approval that no click could ever use.
    fn check_registered(&self, ctx: &Context) -> Result<(), ApiError> {
        let changes = &ctx.service::<Changes>()?.0;
        let Some(change) = changes.get(self.operation.as_str()) else {
            let mut near: Vec<_> = changes
                .iter()
                .filter(|(name, change)| {
                    lendable(name, change.capability)
                        && change.risk == Risk::Write
                        && !change.confirmed
                        && ctx.principal.allows(change.capability)
                })
                .map(|(name, _)| (distance(name, &self.operation), *name))
                .collect();
            near.sort_unstable();
            let names: Vec<_> = near.into_iter().take(3).map(|(_, name)| name).collect();
            let mut error = ApiError::new(
                ErrorCode::InvalidInput,
                format!(
                    "No change has this name. The nearest are {}",
                    names.join(", ")
                ),
            );
            error.details = json!({"path": "operation", "nearest": names});
            return Err(error);
        };
        if change.capability != self.action.capability {
            let mut error = ApiError::new(
                ErrorCode::InvalidInput,
                format!("This operation has the grant {}", change.capability),
            );
            error.details = json!({"path": "action.capability"});
            return Err(error);
        }
        if change.risk != Risk::Write || change.confirmed {
            return Err(invalid(
                "This operation needs a confirmation by staff, which a click cannot give",
            ));
        }
        Ok(())
    }
}

/// Edits that turn one name into the other. Both are at most 128 bytes long.
fn distance(a: &str, b: &str) -> usize {
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, x) in a.bytes().enumerate() {
        let mut corner = std::mem::replace(&mut row[0], i + 1);
        for (j, y) in b.bytes().enumerate() {
            let change = corner + usize::from(x != y);
            corner = row[j + 1];
            row[j + 1] = change.min(corner + 1).min(row[j] + 1);
        }
    }
    row[b.len()]
}

impl Mutation for ApproveAction {
    const HUMAN_CONFIRMATION: bool = true;

    fn preview(
        &self,
        ctx: &Context,
        input: &Approve,
        tx: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        let network = network(ctx)?;
        input.check(ctx)?;
        let others = approved(tx, network)?;
        if others.len() >= MAX_APPROVED && others.iter().all(|e| e.operation != input.operation) {
            return Err(invalid("Approve at most 64 operations"));
        }
        let before = others.into_iter().find(|e| e.operation == input.operation);
        Ok(crate::preview(
            &input.operation,
            json!(before),
            json!({"approve": input.operation, "action": input.action.clone().settled()}),
        ))
    }

    fn apply(&self, ctx: &Context, input: Approve, tx: &mut WriteTx) -> Result<Entry, ApiError> {
        let key = (network(ctx)?, input.operation.clone());
        input.check(ctx)?;
        let action = input.action.settled();
        tx.put(APPROVED, &key, &action, None)?;
        Ok(Entry {
            operation: input.operation,
            action,
        })
    }
}

impl Operation for RevokeAction {
    type Input = Revoke;
    type Output = bool;
    const NAME: &'static str = "menu.actions.revoke";
    const SUMMARY: &'static str = "Stop players from starting an operation with a click on a menu, NPC, hologram or piece of furniture";
    const DESCRIPTION: &'static str =
        "Takes effect with the next click. Returns whether the operation was approved.";
    const CAPABILITY: &'static str = "network.write";
    const RISK: Risk = Risk::Write;
    const IDEMPOTENT: bool = true;
}

impl Mutation for RevokeAction {
    const HUMAN_CONFIRMATION: bool = true;

    fn preview(
        &self,
        ctx: &Context,
        input: &Revoke,
        tx: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        let key = (network(ctx)?, input.operation.clone());
        let found = tx.get(APPROVED, &key)?.map(|row| row.value);
        Ok(crate::preview(
            &input.operation,
            json!(found),
            json!({"revoke": input.operation, "approved": found.is_some()}),
        ))
    }

    fn apply(&self, ctx: &Context, input: Revoke, tx: &mut WriteTx) -> Result<bool, ApiError> {
        let key = (network(ctx)?, input.operation);
        let found = tx.get(APPROVED, &key)?.is_some();
        if found {
            tx.delete(APPROVED, &key, None)?;
        }
        Ok(found)
    }
}

pub(super) fn register(registry: &mut Registry) -> Result<(), RegistrationError> {
    registry.register_read(Live)?;
    registry.register_read(ListActions)?;
    registry.register_mutation(ApproveAction)?;
    registry.register_mutation(RevokeAction)
}

#[cfg(test)]
mod tests {
    use atoll_control::ClickOutcome::{
        AlreadyThere, Busy, Done, Expired, NotApproved, TooSoon, Unavailable,
    };
    use atoll_ops::audit::Outcome;
    use atoll_types::{
        ContentId, OperationId,
        players::{Destination, Profile},
    };

    use super::*;
    use crate::{Scope, players::PlayerSession};

    mod interactions;
    mod lists;
    mod open_games;

    struct Host {
        auth: Authenticator,
        registry: Registry,
        store: Store,
        owner: Context,
        /// The owner on the whole installation, who alone reads the audit log.
        admin: Context,
        network: NetworkId,
        /// Group of the server where players click.
        home: GroupId,
        node: atoll_types::NodeId,
        /// The node's credential.
        token: String,
        login: String,
        /// Content of the servers that are created from now on.
        release: Option<ReleaseId>,
        dir: Arc<tempfile::TempDir>,
    }

    impl Host {
        async fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let store = Store::open(dir.path()).unwrap();
            let auth = Authenticator::new(store.clone());
            let password = OperationId::generate().to_string();
            auth.bootstrap("owner", "Owner", &password).unwrap();
            let session = auth.login("owner", &password, "test").unwrap();
            Self::create(auth, store, session.token, dir.into()).await
        }

        /// A second network of the same installation.
        async fn second(&self) -> Self {
            let (auth, store) = (self.auth.clone(), self.store.clone());
            Self::create(auth, store, self.login.clone(), self.dir.clone()).await
        }

        async fn create(
            auth: Authenticator,
            store: Store,
            login: String,
            dir: Arc<tempfile::TempDir>,
        ) -> Self {
            let staff = |scope| {
                let principal = auth
                    .authenticate(&login, PrincipalKind::Staff, scope)
                    .unwrap();
                auth.context(principal)
            };
            let mut host = Self {
                registry: crate::registry().unwrap(),
                store,
                owner: staff(None),
                admin: staff(None),
                network: NetworkId::generate(),
                home: GroupId::generate(),
                node: atoll_types::NodeId::generate(),
                token: String::new(),
                login: login.clone(),
                release: None,
                auth: auth.clone(),
                dir,
            };
            let network = host
                .change(
                    "network.create",
                    json!({"name":host.node.to_string().to_lowercase(),"budget":{"cpu_millis":1000,"memory_mib":1024}}),
                )
                .await
                .unwrap();
            host.network = serde_json::from_value(network["id"].clone()).unwrap();
            host.owner = staff(Some(Scope::Network(host.network)));
            let mut key = [0; 32];
            getrandom::fill(&mut key).unwrap();
            host.home = host.group("hub").await;
            // An installation has one bundled node. The second network does
            // without a node that can sign in.
            let (credential, token) = auth
                .bind_local_node(host.network, &key)
                .unwrap_or_else(|_| (atoll_types::TokenId::generate(), String::new()));
            let node = host
                .change(
                    "node.register",
                    json!({"network_id":host.network,"name":"local",
                        "credential_id":credential,
                        "environment":"hub",
                        "capacity":{"cpu_millis":1000,"memory_mib":1024},
                        "ports":[{"first":27000,"last":27001}]}),
                )
                .await
                .unwrap();
            host.node = serde_json::from_value(node["id"].clone()).unwrap();
            host.token = token;
            host
        }

        async fn change(&self, name: &str, input: Value) -> Result<Value, ApiError> {
            let mut call = Call {
                mode: Mode::Plan,
                input,
                plan_id: None,
            };
            let plan = self
                .registry
                .dispatch(&self.owner.fresh(), name, call.clone())
                .await?;
            let plan: Plan = serde_json::from_value(plan).unwrap();
            call.mode = Mode::Apply;
            call.plan_id = Some(plan.plan_id);
            let ctx = self
                .owner
                .fresh()
                .with_approval(&plan, &self.owner.principal);
            self.registry.dispatch(&ctx, name, call).await
        }

        /// A lobby group without servers in an environment of this name.
        async fn group(&self, environment: &str) -> GroupId {
            self.group_of(environment, environment, "lobby").await
        }

        /// A group without servers.
        async fn group_of(&self, name: &str, environment: &str, kind: &str) -> GroupId {
            let network = self.network;
            let size = json!({"cpu_millis":1000,"memory_mib":1024});
            if name == environment {
                let input = json!({"network_id":network,"name":environment});
                self.change("environment.create", input).await.unwrap();
            }
            let world = match kind {
                "build" | "survival" => "writable",
                _ => "read_only",
            };
            let template = self
                .change("template.create", json!({"network_id":network,"name":name}))
                .await
                .unwrap();
            let blob = |bytes: &[u8]| self.store.blobs().put(bytes).unwrap();
            self.change(
                "template.publish",
                json!({"network_id":network,"template_id":template["id"],"manifest":{
                    "runtime_digest":blob(b"runtime"),"configuration":blob(b"config"),
                    "protocol":779,"distro":kind,"world":world,
                    "content_release":self.release,"capacity":{"players":20},
                    "resources":{"steady":size,"startup":size}}}),
            )
            .await
            .unwrap();
            let group = self
                .change(
                    "group.create",
                    json!({"network_id":network,"name":name,"environment":environment,
                        "kind":kind,"template_id":template["id"],"revision":1,
                        "policy":{"fixed":{"replicas":0}}}),
                )
                .await
                .unwrap();
            serde_json::from_value(group["id"].clone()).unwrap()
        }

        fn login(&self, id: u128, backend: InstanceId) -> (PlayerId, PlayerSession) {
            let player: PlayerId =
                serde_json::from_value(json!(format!("00000000-0000-4000-8000-{id:012x}")))
                    .unwrap();
            let subject = Subject {
                network: self.network,
                player,
            };
            let profile = Profile {
                name: format!("Player{id}"),
                skin: None,
            };
            let destination = Destination {
                proxy: PROXY.parse().unwrap(),
                backend,
                world: "lobby".into(),
            };
            let holding = Destination {
                backend: destination.proxy,
                proxy: destination.proxy,
                world: "atoll:holding".into(),
            };
            let first = self.auth.player_login(subject, profile, holding).unwrap();
            let session = self.auth.player_transfer(&first, destination).unwrap();
            (player, session)
        }

        fn arrival(&self, player: PlayerId) -> Option<SessionEpoch> {
            let subject = Subject {
                network: self.network,
                player,
            };
            self.store
                .read(|tx| {
                    Ok(tx
                        .get(LIVE, &subject)?
                        .and_then(|row| row.value.transferred_from))
                })
                .unwrap()
        }

        fn add(&self, server: InstanceId, sequence: u64, player: PlayerId, task: Task) -> Key {
            self.add_from(server, sequence, player, self.arrival(player), task)
        }

        fn add_from(
            &self,
            server: InstanceId,
            sequence: u64,
            player: PlayerId,
            arrival: Option<SessionEpoch>,
            task: Task,
        ) -> Key {
            let key = (server, 1, sequence);
            let click = MenuClick {
                arrival,
                instance_id: server,
                release: None,
                generation: 1,
                sequence,
                player,
                menu: Some(ContentId::generate()),
                list: None,
                page: 0,
                slot: 4,
                at: Timestamp::now(),
            };
            self.auth.clicks.add(
                key,
                Row {
                    network: self.network,
                    release: ReleaseId::generate(),
                    group: self.home,
                    click,
                    task: Some(task),
                    state: State::Waiting,
                    since: Instant::now(),
                    ready: None,
                },
            );
            key
        }

        fn state(&self, key: Key) -> State {
            self.auth.clicks.lock()[&key].state
        }

        fn moves(&self) -> Vec<MenuMove> {
            self.auth
                .menu_moves(self.network, PROXY.parse().unwrap())
                .unwrap()
        }

        /// Run the worker until this click ended.
        async fn run(&self, key: Key) -> ClickOutcome {
            let ended = async {
                loop {
                    if let State::Ended(outcome) = self.state(key) {
                        return outcome;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            };
            tokio::select! {
                outcome = ended => outcome,
                () = run_clicks(&self.registry, self.auth.clone()) => unreachable!(),
                () = tokio::time::sleep(Duration::from_secs(30)) => panic!("click never ended"),
            }
        }
    }

    const PROXY: &str = "ins_01J00000000000000000000001";

    fn scale(replicas: i64) -> Task {
        Task::Run {
            operation: "group.scale".into(),
            values: Values::from([(
                "replicas".into(),
                atoll_kraken::builtin::Value::Int(replicas),
            )]),
        }
    }

    fn approval(group: GroupId, player_wait_seconds: u32, runs_per_minute: u32) -> Value {
        json!({"operation":"group.scale","action":{
            "capability":"network.scale","fixed":{"group_id":group},
            "bind":{"network_id":"network"},
            "player_wait_seconds":player_wait_seconds,"runs_per_minute":runs_per_minute,
            "parameters":{"replicas":{"kind":"integer","min":0,"max":1}}}})
    }

    #[tokio::test]
    async fn first_scene_visit_survives_reconnect_and_rejects_a_stale_route() {
        let host = Host::new().await;
        let here = InstanceId::generate();
        let (player, old) = host.login(1, here);
        let (_, new) = host.login(1, here);
        let mut click = MenuClick {
            arrival: old.transferred_from(),
            instance_id: here,
            release: Some(ReleaseId::generate()),
            generation: 1,
            sequence: 1,
            player,
            menu: Some(ContentId::generate()),
            list: None,
            page: 0,
            slot: DIRECT_CLICK,
            at: Timestamp::now(),
        };
        let claim = |session: &PlayerSession, click: &MenuClick| {
            host.store
                .write(|tx| first_visit(tx, session.subject(), click))
                .unwrap()
        };
        assert_eq!(claim(&old, &click), Expired);
        click.arrival = new.transferred_from();
        assert_eq!(claim(&new, &click), Done);
        assert_eq!(claim(&new, &click), AlreadyThere);
        let replica = InstanceId::generate();
        let (_, next) = host.login(1, replica);
        assert_eq!(claim(&next, &click), Expired);
        click.instance_id = replica;
        assert_eq!(claim(&next, &click), Expired);
        click.arrival = next.transferred_from();
        assert_eq!(claim(&next, &click), AlreadyThere);
        click.menu = Some(ContentId::generate());
        // A transfer receipt remembers the previous epoch for retries. It
        // cannot authorize a first visit at the new destination.
        let mut destination = next.session().destination.clone();
        destination.backend = here;
        let moved = host.auth.player_transfer(&next, destination).unwrap();
        click.instance_id = here;
        assert_eq!(claim(&next, &click), Expired);
        click.arrival = moved.transferred_from();
        assert_eq!(claim(&moved, &click), Done);
    }

    #[tokio::test]
    async fn each_move_is_handed_out_once_in_click_order_for_the_session_on_that_server() {
        let host = Host::new().await;
        let (here, elsewhere) = (InstanceId::generate(), InstanceId::generate());
        let (player, session) = host.login(1, here);
        let (gone, _) = host.login(2, elsewhere);
        let target = host.group_of("arcade", "hub", "lobby").await;
        let first = host.add(here, 1, player, Task::Move(target));
        let second = host.add(here, 2, player, Task::Move(host.home));
        let stale = host.add(here, 3, gone, Task::Move(target));

        let moves = host.moves();
        assert_eq!(moves.len(), 1);
        assert_eq!((moves[0].player, moves[0].group), (player, target));
        assert_eq!(moves[0].epoch, session.session().epoch);
        // Someone who is not on that server any more is not moved.
        assert_eq!(host.state(stale), State::Ended(Expired));
        // The next click of the same player waits for the first.
        assert!(host.moves().is_empty());
        assert_eq!(host.state(second), State::Waiting);
        let proxy = PROXY.parse().unwrap();
        host.auth.menu_moved(
            NetworkId::generate(),
            proxy,
            &moves[0],
            MoveOutcome::Arrived,
        );
        assert_eq!(host.state(first), State::Moving(proxy));
        host.auth
            .menu_moved(host.network, proxy, &moves[0], MoveOutcome::Unavailable);
        assert_eq!(host.state(first), State::Ended(Unavailable));
        assert!(host.moves().is_empty());
        assert_eq!(host.state(second), State::Ended(AlreadyThere));

        // The same click handed over again neither runs nor changes its end.
        host.add(here, 1, player, Task::Move(target));
        assert!(host.moves().is_empty());
        let ends: Vec<_> = host.auth.clicks.answers(here, 1);
        assert_eq!(ends.len(), 3);
        assert!(host.auth.clicks.answers(here, 2).is_empty());
    }

    #[tokio::test]
    async fn a_delayed_click_cannot_move_a_later_visit_to_the_same_lobby() {
        let host = Host::new().await;
        let lobby = InstanceId::generate();
        let target = host.group_of("arcade", "hub", "lobby").await;
        let (player, first) = host.login(1, lobby);
        let old = first.transferred_from();
        host.auth
            .player_disconnect(first.subject(), first.session().epoch)
            .unwrap();
        let (_, second) = host.login(1, lobby);
        assert_ne!(old, second.transferred_from());

        // The node first delivers the old file after the same server has
        // already admitted the new connection. An unpinned file is stale too.
        for (sequence, arrival) in [(1, old), (2, None)] {
            let key = host.add_from(lobby, sequence, player, arrival, Task::Move(target));
            assert!(host.moves().is_empty());
            assert_eq!(host.state(key), State::Ended(Expired));
        }
        host.add(lobby, 3, player, Task::Move(target));
        let moves = host.moves();
        assert_eq!(moves.len(), 1);
        assert_eq!(moves[0].epoch, second.session().epoch);
    }

    #[test]
    fn a_click_is_timely_by_the_nodes_clock_and_never_older_than_the_process() {
        let now = Timestamp::now();
        let back = |seconds| now.checked_sub(Duration::from_secs(seconds)).unwrap();
        let clicks = Clicks {
            started: back(5),
            ..Clicks::default()
        };
        let click = |at| MenuClick {
            arrival: None,
            release: None,
            instance_id: InstanceId::generate(),
            generation: 1,
            sequence: 1,
            player: PlayerId(Default::default()),
            menu: Some(ContentId::generate()),
            list: None,
            page: 0,
            slot: 0,
            at,
        };
        assert!(clicks.timely(&click(back(1)), now, now));
        assert!(!clicks.timely(&click(back(7)), now, now));
        // This node's clock is an hour behind. The click is two seconds old.
        assert!(clicks.timely(&click(back(3602)), back(3600), now));
        let old = Clicks {
            started: back(60),
            ..Clicks::default()
        };
        assert!(!old.timely(&click(back(11)), now, now));
    }

    #[tokio::test]
    async fn only_an_approved_operation_runs_with_bound_values_and_leaves_an_audit_row() {
        let host = Host::new().await;
        let dev = host.group_of("arcade", "hub", "lobby").await;
        let live = host.group("production").await;
        let server = InstanceId::generate();
        let ((player, _), (other, _)) = (host.login(1, server), host.login(2, server));
        let approve = |group| approval(group, 5, 30);
        let replicas = async |group| {
            let call = Call {
                input: json!({"network_id":host.network,"group_id":group}),
                ..Call::default()
            };
            let ctx = host.owner.fresh();
            let state = host.registry.dispatch(&ctx, "group.get", call).await;
            state.unwrap()["policy"]["fixed"]["replicas"].clone()
        };

        // The release alone gives no right to run anything.
        let key = host.add(server, 1, player, scale(1));
        assert_eq!(host.run(key).await, NotApproved);
        assert_eq!(replicas(dev).await, json!(0));

        host.change("menu.actions.approve", approve(dev))
            .await
            .unwrap();
        let key = host.add(server, 2, player, scale(1));
        assert_eq!(host.run(key).await, Done);
        assert_eq!(replicas(dev).await, json!(1));
        // Values outside the approved range never reach the operation.
        let key = host.add(server, 3, player, scale(2));
        assert_eq!(host.run(key).await, NotApproved);
        assert_eq!(replicas(dev).await, json!(1));

        // The audit row names the menu entry, the approval and the network.
        let call = Call {
            input: json!({"operation":"group.scale","actor":format!("{ACTOR}:{}", host.network)}),
            ..Call::default()
        };
        let page = host
            .registry
            .dispatch(&host.admin.fresh(), "audit.query", call)
            .await
            .unwrap();
        let rows = page["items"].as_array().unwrap();
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0]["outcome"], json!(Outcome::Success));
        let request = &rows[0]["metadata"]["request"];
        assert_eq!(request["surface"], "menu");
        assert_eq!(request["params"]["slot"], 4);
        for field in ["menu", "release"] {
            assert!(request["params"][field].is_string(), "{request}");
        }
        assert_eq!(request["params"]["network"], json!(host.network));
        assert_eq!(request["params"]["approval"], "group.scale");
        let action = json!({"kind":"run_operation","operation":"group.scale",
            "parameters":{"replicas":1}});
        assert_eq!(request["params"]["action"], action);

        // A change that a person has to confirm is not started by a click.
        host.change("menu.actions.approve", approve(live))
            .await
            .unwrap();
        let key = host.add(server, 4, other, scale(1));
        assert_eq!(host.run(key).await, NotApproved);
        assert_eq!(replicas(live).await, json!(0));

        // Revoking works for the next click.
        host.change("menu.actions.approve", approve(dev))
            .await
            .unwrap();
        host.change("menu.actions.revoke", json!({"operation":"group.scale"}))
            .await
            .unwrap();
        let key = host.add(server, 5, player, scale(0));
        assert_eq!(host.run(key).await, NotApproved);
        assert_eq!(replicas(dev).await, json!(1));

        // A player who is not online there runs nothing.
        let key = host.add(server, 6, PlayerId(Default::default()), scale(0));
        assert_eq!(host.run(key).await, Expired);
    }

    #[tokio::test]
    async fn operations_that_change_authority_cannot_be_approved() {
        let host = Host::new().await;
        for (operation, capability) in [
            ("moderation.staff.set", "moderation.staff"),
            ("menu.actions.approve", "network.write"),
            ("node.register", "network.write"),
            ("kraken.release.publish", "content.publish"),
            ("instance.console.send", "instance.console"),
            ("scene.play", "instance.console"),
            ("scene.stop", "instance.console"),
        ] {
            let input = json!({"operation":operation,"action":{"capability":capability}});
            let error = host
                .change("menu.actions.approve", input)
                .await
                .unwrap_err();
            assert_eq!(error.code, ErrorCode::InvalidInput, "{operation}");
        }
        // One field cannot come from two places.
        let input = json!({"operation":"group.scale","action":{"capability":"network.scale",
            "fixed":{"network_id":"x"},"bind":{"network_id":"network"}}});
        let error = host
            .change("menu.actions.approve", input)
            .await
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
        let call = Call {
            input: json!({}),
            ..Call::default()
        };
        let listed = host
            .registry
            .dispatch(&host.owner.fresh(), "menu.actions.list", call)
            .await
            .unwrap();
        assert_eq!(listed, json!([]));
    }

    impl Host {
        fn job(&self, player: PlayerId, server: InstanceId, task: Task) -> Job {
            let Task::Run { operation, values } = task else {
                panic!("not an operation");
            };
            Job {
                network: self.network,
                release: ReleaseId::generate(),
                group: self.home,
                click: MenuClick {
                    arrival: self.arrival(player),
                    release: None,
                    instance_id: server,
                    generation: 1,
                    sequence: 1,
                    player,
                    menu: Some(ContentId::generate()),
                    list: None,
                    page: 0,
                    slot: 4,
                    at: Timestamp::now(),
                },
                operation,
                values,
                until: Instant::now() + Duration::from_secs(20),
                pending: Mutex::default(),
            }
        }

        async fn approve(&self, input: Value) {
            self.change("menu.actions.approve", input).await.unwrap();
        }
    }

    #[tokio::test]
    async fn refused_clicks_leave_no_plan_that_blocks_an_approved_operation() {
        let host = Host::new().await;
        let arcade = host.group_of("arcade", "hub", "lobby").await;
        let live = host.group("production").await;
        let server = InstanceId::generate();
        host.approve(approval(live, 1, 600)).await;
        // Each player has a waiting time, so every click is another player's.
        for id in 0..260 {
            let (player, _) = host.login(100 + id, server);
            let job = host.job(player, server, scale(1));
            let outcome = job.finish(&host.registry, &host.auth).await;
            assert_eq!(outcome, NotApproved);
        }
        // Neither this network nor another one of the installation notices.
        host.approve(approval(arcade, 1, 600)).await;
        let (player, _) = host.login(1, server);
        let job = host.job(player, server, scale(1));
        assert_eq!(job.finish(&host.registry, &host.auth).await, Done);
        let second = host.second().await;
        let group = second.group_of("arcade", "hub", "lobby").await;
        second.approve(approval(group, 1, 600)).await;
        let (player, _) = second.login(1, server);
        let job = second.job(player, server, scale(1));
        assert_eq!(job.finish(&second.registry, &second.auth).await, Done);
    }

    #[tokio::test]
    async fn pending_plans_are_counted_per_network_and_an_unused_one_is_removed() {
        let host = Host::new().await;
        let second = host.second().await;
        let server = InstanceId::generate();
        let mut clicks = Vec::new();
        for host in [&host, &second] {
            let group = host.group_of("arcade", "hub", "lobby").await;
            host.approve(approval(group, 1, 600)).await;
            let (player, _) = host.login(1, server);
            clicks.push((group, player));
        }
        let job = host.job(clicks[0].1, server, scale(1));
        let mut last = None;
        for _ in 0..256 {
            let call = Call {
                input: json!({"network_id":host.network,"group_id":clicks[0].0,"replicas":1}),
                mode: Mode::Plan,
                plan_id: None,
            };
            let ctx = job.context(&host.auth, Some("network.scale"));
            let plan = host.registry.dispatch(&ctx, "group.scale", call).await;
            let plan: Plan = serde_json::from_value(plan.unwrap()).unwrap();
            last = Some(plan.plan_id);
        }
        assert_eq!(
            job.finish(&host.registry, &host.auth).await,
            ClickOutcome::Failed
        );
        let other = second.job(clicks[1].1, server, scale(1));
        assert_eq!(other.finish(&second.registry, &second.auth).await, Done);

        // A plan that was not applied makes room again.
        *job.stored() = last;
        job.forget(&host.auth).await;
        let (player, _) = host.login(2, server);
        let next = host.job(player, server, scale(1));
        assert_eq!(next.finish(&host.registry, &host.auth).await, Done);
    }

    #[tokio::test]
    async fn an_approval_limits_each_player_and_all_players_together() {
        let host = Host::new().await;
        let group = host.group_of("arcade", "hub", "lobby").await;
        let server = InstanceId::generate();
        let players: Vec<_> = (1..=3).map(|id| host.login(id, server).0).collect();
        host.approve(approval(group, 3600, 2)).await;
        let run = async |player: usize, replicas| {
            let job = host.job(players[player], server, scale(replicas));
            job.finish(&host.registry, &host.auth).await
        };
        assert_eq!(run(0, 1).await, Done);
        assert_eq!(run(0, 0).await, TooSoon);
        assert_eq!(run(1, 0).await, Done);
        assert_eq!(run(2, 1).await, Busy);
        assert_eq!(run(1, 1).await, TooSoon);

        // Without a choice an approval has the safe limits, and staff see them.
        let mut input = approval(group, 1, 1);
        let action = input["action"].as_object_mut().unwrap();
        action.remove("player_wait_seconds");
        action.remove("runs_per_minute");
        host.approve(input).await;
        let call = Call {
            input: json!({}),
            ..Call::default()
        };
        let listed = host
            .registry
            .dispatch(&host.owner.fresh(), "menu.actions.list", call)
            .await
            .unwrap();
        assert_eq!(listed[0]["action"]["player_wait_seconds"], 5);
        assert_eq!(listed[0]["action"]["runs_per_minute"], 30);

        // Console commands share a server's allowance with staff.
        for (chosen, expected) in [(None, 10), (Some(25), 25)] {
            let mut input = json!({"operation":"menu.open",
                "action":{"capability":CONSOLE}});
            if let Some(runs) = chosen {
                input["action"]["runs_per_minute"] = json!(runs);
            }
            let entry = host.change("menu.actions.approve", input).await.unwrap();
            assert_eq!(entry["action"]["runs_per_minute"], expected);
        }
        for (wait, runs) in [(0, 30), (3601, 30), (5, 0), (5, 601)] {
            let refused = host
                .change("menu.actions.approve", approval(group, wait, runs))
                .await;
            assert_eq!(refused.unwrap_err().code, ErrorCode::InvalidInput);
        }
    }

    #[tokio::test]
    async fn the_audit_rows_of_clicks_identify_nobody_before_and_after_an_erasure() {
        use crate::players::privacy::PrivacyRegistry;

        let host = Host::new().await;
        let group = host.group_of("arcade", "hub", "lobby").await;
        let server = InstanceId::generate();
        let (player, _) = host.login(1, server);
        let subject = Subject {
            network: host.network,
            player,
        };
        let profile = host.store.read(|tx| tx.get(PROFILES, &subject)).unwrap();
        let reference = profile.unwrap().value.reference.to_string();
        // One run and one failure, so both ways into the log are covered.
        for (group, expected) in [(group, Done), (GroupId::generate(), ClickOutcome::Failed)] {
            host.approve(approval(group, 1, 30)).await;
            let job = host.job(player, server, scale(1));
            let outcome = job.finish(&host.registry, &host.auth).await;
            assert_eq!(outcome, expected);
            // The waiting time is not the subject here.
            host.auth.clicks.runs.lock().unwrap().clear();
        }
        let rows = async || {
            let call = Call {
                input: json!({"actor":format!("{ACTOR}:{}", host.network)}),
                ..Call::default()
            };
            let ctx = host.admin.fresh();
            let page = host.registry.dispatch(&ctx, "audit.query", call).await;
            page.unwrap()["items"].clone()
        };
        let before = rows().await;
        host.store
            .write(|tx| Ok(PrivacyRegistry::default().erase(tx, subject)?))
            .unwrap();
        let gone = host.store.read(|tx| tx.get(PROFILES, &subject)).unwrap();
        assert!(gone.is_none());
        let after = rows().await;
        assert_eq!(after, before);
        assert_eq!(after.as_array().unwrap().len(), 2, "{after}");
        for row in after.as_array().unwrap() {
            let params = &row["metadata"]["request"]["params"];
            assert_eq!(params["player"], "player", "{row}");
            assert!(params["menu"].is_string());
            assert!(params["approval"].is_string());
        }
        let text = after.to_string();
        for person in [reference, player.to_string(), "Player1".into()] {
            assert!(!text.contains(&person), "{person}");
        }
    }

    #[tokio::test]
    async fn a_failing_dry_run_starts_the_waiting_time_and_leaves_one_audit_row() {
        let host = Host::new().await;
        let server = InstanceId::generate();
        let (player, _) = host.login(1, server);
        let (other, _) = host.login(2, server);
        // The approved group is gone, so already the dry run fails.
        host.approve(approval(GroupId::generate(), 60, 1)).await;
        let rows = async || {
            let call = Call {
                input: json!({"operation":"group.scale"}),
                ..Call::default()
            };
            let ctx = host.admin.fresh();
            let page = host.registry.dispatch(&ctx, "audit.query", call).await;
            page.unwrap()["items"].as_array().unwrap().len()
        };
        let first = host.add(server, 1, player, scale(1));
        let second = host.add(server, 2, player, scale(1));
        assert_eq!(host.run(second).await, TooSoon);
        assert_eq!(host.state(first), State::Ended(ClickOutcome::Failed));
        assert_eq!(rows().await, 1);
        // It used nothing of the one run a minute that all players share.
        let key = host.add(server, 3, other, scale(1));
        assert_eq!(host.run(key).await, ClickOutcome::Failed);
        assert_eq!(rows().await, 2);
    }

    /// An operation that takes longer than a click may.
    struct Slow;

    impl Operation for Slow {
        type Input = Map<String, Value>;
        type Output = bool;
        const NAME: &'static str = "test.slow";
        const SUMMARY: &'static str = "Slow";
        const DESCRIPTION: &'static str = "Slow";
        const CAPABILITY: &'static str = "network.scale";
        const RISK: Risk = Risk::Write;
        const IDEMPOTENT: bool = true;
    }

    impl Mutation for Slow {
        fn preview(
            &self,
            _: &Context,
            _: &Self::Input,
            _: &impl ReadTransaction,
        ) -> Result<Preview, ApiError> {
            std::thread::sleep(OPERATING + Duration::from_secs(1));
            Ok(crate::preview("slow", json!(null), json!({})))
        }

        fn apply(&self, _: &Context, _: Self::Input, _: &mut WriteTx) -> Result<bool, ApiError> {
            Ok(true)
        }
    }

    #[tokio::test]
    async fn a_slow_operation_ends_early_and_delays_no_other_network() {
        let mut host = Host::new().await;
        host.registry.register_mutation(Slow).unwrap();
        let second = host.second().await;
        let group = second.group_of("arcade", "hub", "lobby").await;
        second.approve(approval(group, 1, 600)).await;
        host.approve(json!({"operation":"test.slow","action":{"capability":"network.scale"}}))
            .await;
        let server = InstanceId::generate();
        let slow = Task::Run {
            operation: "test.slow".into(),
            values: Values::new(),
        };
        let (first, _) = host.login(1, server);
        let (other, _) = second.login(2, server);
        let slow = host.add(server, 1, first, slow);
        let quick = second.add(server, 2, other, scale(1));
        let started = Instant::now();
        // One worker for both networks. It is stopped with the second click.
        let ended = async {
            while !matches!(host.state(quick), State::Ended(_)) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            assert_eq!(host.state(quick), State::Ended(Done));
            assert_eq!(host.state(slow), State::Running);
            while !matches!(host.state(slow), State::Ended(_)) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        tokio::select! {
            () = ended => {}
            () = run_clicks(&host.registry, host.auth.clone()) => unreachable!(),
            () = tokio::time::sleep(Duration::from_secs(30)) => panic!("click never ended"),
        }
        assert_eq!(host.state(slow), State::Ended(ClickOutcome::Failed));
        // The clicks behind it live for ten seconds.
        assert!(started.elapsed() < Duration::from_millis(CLICK_LIFETIME_MS / 2));
    }

    #[tokio::test]
    async fn a_menu_refuses_staff_servers_and_other_environments_and_never_skips_a_queue() {
        let host = Host::new().await;
        let server = InstanceId::generate();
        let elsewhere = host.group("staging").await;
        let build = host.group_of("build", "hub", "build").await;
        let dev = host.group_of("dev", "dev", "dev").await;
        let duel = host.group_of("duel", "hub", "game").await;
        let survival = host.group_of("survival", "hub", "survival").await;
        host.change(
            "queue.settings.set",
            json!({"network_id":host.network,"expected_revision":0,"policy":{"rooms":[
                {"host":"duel.example","group":duel,"minimum":2,"shorten_at":2,"capacity":4,
                    "countdown_seconds":10,"short_seconds":5}]}}),
        )
        .await
        .unwrap();
        for (id, group, expected) in [
            (1, elsewhere, Unavailable),
            (2, build, Unavailable),
            (3, dev, Unavailable),
            (4, GroupId::generate(), Unavailable),
        ] {
            let (player, _) = host.login(id, server);
            let key = host.add(server, id as u64, player, Task::Move(group));
            assert!(host.moves().is_empty(), "{group}");
            assert_eq!(host.state(key), State::Ended(expected), "{id}");
        }
        // The game has no replicas. The proxy can still put the player in
        // its line, and only the click from the current lobby epoch can run.
        let (player, session) = host.login(5, server);
        let first = host.add(server, 5, player, Task::Move(duel));
        let second = host.add(server, 6, player, Task::Move(duel));
        let moves = host.moves();
        assert_eq!(moves.len(), 1);
        assert_eq!(moves[0].transfer, MenuTransfer::WaitingRoom);
        assert_eq!(moves[0].group, duel);
        assert_eq!(moves[0].epoch, session.session().epoch);
        assert!(host.moves().is_empty());
        let proxy = PROXY.parse().unwrap();
        let held = host
            .auth
            .player_transfer(
                &session,
                Destination {
                    proxy,
                    backend: proxy,
                    world: "atoll:holding".into(),
                },
            )
            .unwrap();
        // Even a quick cancel back to the very same server cannot turn
        // the second click into a fresh move.
        host.auth
            .player_transfer(
                &held,
                Destination {
                    proxy,
                    backend: server,
                    world: "lobby".into(),
                },
            )
            .unwrap();
        host.auth
            .menu_moved(host.network, proxy, &moves[0], MoveOutcome::Queued);
        assert!(host.moves().is_empty());
        assert_eq!(host.state(first), State::Ended(ClickOutcome::Queued));
        assert_eq!(host.state(second), State::Ended(Expired));
        // A server selector may offer a survival world.
        let (player, _) = host.login(6, server);
        host.add(server, 7, player, Task::Move(survival));
        let moves = host.moves();
        assert_eq!(moves.len(), 1);
        assert_eq!(moves[0].group, survival);
        assert_eq!(moves[0].transfer, MenuTransfer::Direct);
    }

    #[tokio::test]
    async fn an_approval_that_no_click_could_use_is_refused_with_the_reason() {
        let host = Host::new().await;
        let refused = async |operation: &str, capability: &str| {
            let input = json!({"operation":operation,"action":{"capability":capability}});
            let error = host
                .change("menu.actions.approve", input)
                .await
                .unwrap_err();
            assert_eq!(error.code, ErrorCode::InvalidInput, "{operation}");
            error
        };
        let error = refused("group.scal", "network.scale").await;
        assert_eq!(error.details["nearest"][0], "group.scale", "{error:?}");
        // A read operation exists, but is no change.
        let error = refused("group.get", "network.scale").await;
        assert!(
            error.message.starts_with("No change has this name"),
            "{error:?}"
        );
        // The name exists, but with another grant.
        let error = refused("group.scale", "instance.console").await;
        assert_eq!(error.details["path"], "action.capability");
        // Everything that staff have to confirm.
        for op in host.registry.all_descriptors() {
            if LENDABLE.contains(&op.capability) && op.risk != Risk::Write {
                refused(op.name, op.capability).await;
            }
        }
    }

    #[tokio::test]
    async fn saving_and_releasing_routes_names_the_kind_and_environment_of_each_group() {
        let host = Host::new().await;
        let arcade = host.group_of("arcade", "hub", "lobby").await;
        let build = host.group_of("workshop", "hub", "build").await;
        host.change("kraken.schema.install_gameplay", json!({}))
            .await
            .unwrap();
        let draft = host
            .change(
                "kraken.draft.create",
                json!({"environment":"dev","name":"Routes"}),
            )
            .await
            .unwrap();
        let plan = async |name: &str, input: Value| {
            let call = Call {
                input,
                ..Call::default()
            };
            let impact = host
                .registry
                .dispatch(&host.owner.fresh(), name, call)
                .await;
            serde_json::from_value::<Impact>(impact.unwrap()).unwrap()
        };
        let input = json!({"draft_id":draft["draft_id"],"expected":0,"key":"hub:network",
            "schema":NETWORK_SETTINGS,"version":1,"payload":{"routes":{
                "arcade":arcade,"build":build,"gone":GroupId::generate()}}});
        let saved = plan("kraken.draft.add", input.clone()).await;
        host.change("kraken.draft.add", input).await.unwrap();
        assert!(
            saved
                .warnings
                .iter()
                .any(|line| line.contains("hub:network gone names a group that does not exist"))
        );
        // A draft can wait for its group, a release cannot.
        let review = |expected: u64| json!({"draft_id":draft["draft_id"],"expected":expected});
        let call = Call {
            input: review(1),
            ..Call::default()
        };
        let refused = host
            .registry
            .dispatch(&host.owner.fresh(), "kraken.review.request", call)
            .await
            .unwrap_err();
        assert_eq!(refused.details["path"], "/routes/gone", "{refused:?}");
        host.change(
            "kraken.draft.patch",
            json!({"draft_id":draft["draft_id"],"expected":1,"id":refused.details["id"],
                "edits":[{"remove":"/routes/gone"}]}),
        )
        .await
        .unwrap();
        let released = plan("kraken.review.request", review(2)).await;
        for impact in [saved, released] {
            let routes = &impact.changes["routes"];
            assert_eq!(routes[0]["group"]["kind"], "lobby", "{routes}");
            assert_eq!(routes[0]["group"]["environment"], "hub");
            assert_eq!(routes[1]["group"]["kind"], "build");
            let warned = |text: &str| impact.warnings.iter().any(|line| line.contains(text));
            assert!(warned("workshop, a Build group"), "{:?}", impact.warnings);
            assert!(warned("arcade, a Lobby group"));
        }
    }

    /// Vouches for a node that the test makes up.
    struct Anyone;

    impl atoll_ops::Authority for Anyone {
        fn check(&self, _: &Principal, _: &str, _: Option<&WriteTx>) -> Result<(), ApiError> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn destination_signs_count_only_pinned_public_groups_in_the_same_environment() {
        use atoll_kraken::{
            DraftEdit,
            builtin::{BindingCatalog, HOLOGRAM_VERSION},
        };

        let mut host = Host::new().await;
        let private = host.group("elsewhere").await;
        let build = host.group_of("workshop", "hub", "build").await;
        let cms =
            Kraken::new(host.store.clone(), host.network).with_binding_permissions(["cms.write"]);
        cms.register_builtins(&BindingCatalog::default()).unwrap();
        let settings = cms
            .create(
                "hub:network".parse().unwrap(),
                NETWORK_SETTINGS,
                1,
                json!({"routes":{"home":host.home,"private":private,"build":build}}),
            )
            .unwrap();
        let mut pins = vec![DraftEdit::Pin(settings.reference())];
        for route in ["home", "private", "build"] {
            let sign = json!({
                "locales":{"network_default":"en","required":[]},
                "lines":[{"translations":{},"packaged":"<destination_online:int>"}],
                "placements":[{"place":{"kind":"map","map":"duel"},"position":[0,64,0]}],
                "destination":{"network":settings.id,"route":route,
                    "empty":{"translations":{},"packaged":"The house is empty"}}
            });
            let key = format!("hub:sign_{route}").parse().unwrap();
            let row = cms.create(key, HOLOGRAM, HOLOGRAM_VERSION, sign).unwrap();
            pins.push(DraftEdit::Pin(row.reference()));
        }
        let author = atoll_types::AccountId::generate();
        let draft = cms.create_draft("dev", "Signs", author).unwrap();
        let draft = cms.save_draft(draft.id, draft.edit_version, &pins).unwrap();
        let candidate = cms.submit_draft(draft.id, draft.edit_version).unwrap();
        let release = cms.publish(draft.id, candidate.digest, author).unwrap();
        host.release = Some(release.release);
        let lobby = host.group_of("live", "hub", "lobby").await;
        // A later save must not silently retarget the running sign.
        cms.update(
            settings.id,
            settings.revision,
            1,
            json!({"routes":{"home":lobby,"private":private,"build":build}}),
        )
        .unwrap();
        let input = json!({"network_id":host.network,"group_id":lobby,"replicas":1});
        host.change("group.scale", input).await.unwrap();
        let principal = host
            .auth
            .authenticate(
                &host.token,
                PrincipalKind::Node,
                Some(Scope::Network(host.network)),
            )
            .unwrap();
        let scope = Boundary::Node(host.network, principal.credential().unwrap());
        let request = LiveExchange {
            network_id: host.network,
            node_id: host.node,
            sent_at: Timestamp::now(),
            clicks: Vec::new(),
            commands: false,
        };
        // The destination is allowed but has not started a replica yet.
        let values = host.auth.live(&principal, &request).unwrap();
        assert_eq!(
            values[0].destination_online,
            BTreeMap::from([(host.home, 0)])
        );

        // Keep the release and change the session totals. The unlisted
        // lobby, the build group and the other environment stay private.
        let (running, _) = host
            .store
            .read(|tx| {
                Ok(atoll_control::live_instances(
                    tx,
                    scope,
                    host.network,
                    host.node,
                )?)
            })
            .unwrap();
        let online = BTreeMap::from([(host.home, 4), (private, 5), (build, 7), (lobby, 1)]);
        let counts = host
            .auth
            .clicks
            .signs
            .counts(&cms, host.network, &running[0], &online);
        assert_eq!(counts, BTreeMap::from([(host.home, 4)]));
    }

    #[tokio::test]
    async fn only_the_node_hands_over_clicks_of_its_current_servers() {
        use atoll_kraken::{
            DraftEdit,
            builtin::{BindingCatalog, INTERACTION_VERSION, ITEM, SCENE, SCENE_VERSION},
        };

        let mut host = Host::new().await;
        let cms =
            Kraken::new(host.store.clone(), host.network).with_binding_permissions(["cms.write"]);
        cms.register_builtins(&BindingCatalog::default()).unwrap();
        let gem = json!({"display_name":[{"text":"Gem"}],"material":"minecraft:emerald"});
        let item = cms
            .create("hub:gem".parse().unwrap(), ITEM, 1, gem)
            .unwrap();
        let text = json!({"translations":{},"packaged":"Gem"});
        let menu = json!({"locales":{"network_default":"en","required":[]},
            "pages":[{"title":text,"rows":1,"slots":[
                {"index":0,"item":item.id,"label":text,"action":{"kind":"run_operation",
                    "operation":"group.scale","parameters":{"replicas":1}}},
                {"index":1,"item":item.id,"label":text,"action":null}]}]});
        let menu = cms
            .create("hub:menu".parse().unwrap(), MENU, INTERACTION_VERSION, menu)
            .unwrap();
        let arrival = |name: &str, starts: Value| {
            cms.create(
                name.parse().unwrap(),
                SCENE,
                SCENE_VERSION,
                json!({
                    "duration_ticks":10, "cancellation":"skippable", "starts":starts,
                    "tracks":[{"kind":"text","cues":[{"tick":0,"value":[{"text":"Welcome"}]}]}]
                }),
            )
            .unwrap()
        };
        let welcome = arrival("hub:welcome", json!({"arrival":"once"}));
        let elsewhere = arrival(
            "hub:elsewhere",
            json!({
                "arrival":"once", "map_revision":"ab".repeat(32)
            }),
        );
        let author = atoll_types::AccountId::generate();
        let draft = cms.create_draft("dev", "Menu", author).unwrap();
        let pins = [&item, &menu, &welcome, &elsewhere].map(|row| DraftEdit::Pin(row.reference()));
        let draft = cms.save_draft(draft.id, draft.edit_version, &pins).unwrap();
        let candidate = cms.submit_draft(draft.id, draft.edit_version).unwrap();
        let release = cms.publish(draft.id, candidate.digest, author).unwrap();
        host.release = Some(release.release);

        let group = host.group_of("live", "hub", "lobby").await;
        let input = json!({"network_id":host.network,"group_id":group,"replicas":1});
        host.change("group.scale", input).await.unwrap();
        let call = Call {
            input: json!({"network_id":host.network}),
            ..Call::default()
        };
        let servers = host
            .registry
            .dispatch(&host.owner.fresh(), "instance.list", call)
            .await
            .unwrap();
        let server: InstanceId = serde_json::from_value(servers[0]["id"].clone()).unwrap();
        let generation = servers[0]["generation"].as_u64().unwrap();
        assert_eq!(servers[0]["node_id"], json!(host.node));
        let (player, visit) = host.login(1, server);

        let principal = host
            .auth
            .authenticate(
                &host.token,
                PrincipalKind::Node,
                Some(Scope::Network(host.network)),
            )
            .unwrap();
        let node = host.auth.context(principal);
        let click = |instance_id, generation, sequence, slot| MenuClick {
            arrival: host.arrival(player),
            release: host.release,
            instance_id,
            generation,
            sequence,
            player,
            menu: Some(menu.id),
            list: None,
            page: 0,
            slot,
            at: Timestamp::now(),
        };
        let exchange_as = async |ctx: &Context, node_id, clicks: Vec<MenuClick>| {
            let request = LiveExchange {
                network_id: host.network,
                node_id,
                sent_at: Timestamp::now(),
                clicks,
                commands: false,
            };
            let call = Call {
                input: json!(request),
                ..Call::default()
            };
            let values = host
                .registry
                .dispatch(&ctx.fresh(), NODE_LIVE, call)
                .await?;
            Ok::<Vec<LiveValues>, ApiError>(serde_json::from_value(values).unwrap())
        };

        let exchange = async |ctx: &Context, clicks| exchange_as(ctx, host.node, clicks).await;

        // Another node of the same network knows a server that is running, but
        // not on this node. It hands over no click for it and reads nothing.
        let credential = atoll_types::TokenId::generate();
        let other = host
            .change(
                "node.register",
                json!({"network_id":host.network,"name":"other","environment":"hub",
                    "credential_id":credential,
                    "capacity":{"cpu_millis":1000,"memory_mib":1024},
                    "ports":[{"first":27000,"last":27001}]}),
            )
            .await
            .unwrap();
        let other: atoll_types::NodeId = serde_json::from_value(other["id"].clone()).unwrap();
        let mut principal = Principal::new("other", [NODE_ASSIGNMENTS]).authenticated(
            PrincipalKind::Node,
            credential,
            Anyone,
        );
        principal.scope = format!("network:{}", host.network);
        let stranger = host.auth.context(principal);
        let foreign = vec![click(server, generation, 1, 0)];
        let values = exchange_as(&stranger, other, foreign).await.unwrap();
        assert!(values.is_empty());
        assert!(host.auth.clicks.lock().is_empty());

        // Staff hold more grants than a node, but they are not the node.
        let refused = exchange(&host.owner, vec![click(server, generation, 1, 0)]).await;
        assert_eq!(refused.unwrap_err().code, ErrorCode::Forbidden);
        let many = (0..65).map(|n| click(server, generation, n, 0)).collect();
        let refused = exchange(&node, many).await;
        assert_eq!(refused.unwrap_err().code, ErrorCode::InvalidInput);
        assert!(host.auth.clicks.lock().is_empty());

        // An unknown server and an old lifetime have no say.
        let strange = vec![
            click(InstanceId::generate(), generation, 2, 0),
            click(server, generation + 1, 3, 0),
        ];
        let values = exchange(&node, strange).await.unwrap();
        assert!(host.auth.clicks.lock().is_empty());
        assert_eq!((values[0].online, values[0].group_online), (1, 1));

        // A slot without an action, or without anything, ends as failed.
        let clicks = vec![
            click(server, generation, 4, 0),
            click(server, generation, 5, 1),
            click(server, generation, 6, 8),
        ];
        let values = exchange(&node, clicks).await.unwrap();
        let failed = |sequence| ClickAnswer {
            sequence,
            outcome: ClickOutcome::Failed,
        };
        assert_eq!(values[0].answers, [failed(5), failed(6)]);
        assert_eq!(host.state((server, generation, 4)), State::Waiting);

        // The lifetime survives an update. A delayed click on an old menu
        // cannot trigger an action in its replacement.
        let mut stale = click(server, generation, 7, 0);
        stale.release = Some(ReleaseId::generate());
        let values = exchange(&node, vec![stale]).await.unwrap();
        assert!(values[0].answers.contains(&ClickAnswer {
            sequence: 7,
            outcome: ClickOutcome::Expired,
        }));

        // A node cannot deliver a pending operation to a later visit or
        // supply a click without any arrival proof.
        let delayed = click(server, generation, 8, 0);
        let mut unpinned = click(server, generation, 9, 0);
        unpinned.arrival = None;
        host.auth
            .player_disconnect(visit.subject(), visit.session().epoch)
            .unwrap();
        host.login(1, server);
        let current = click(server, generation, 10, 0);
        let values = exchange(&node, vec![delayed, unpinned, current])
            .await
            .unwrap();
        for sequence in [8, 9] {
            assert!(values[0].answers.contains(&ClickAnswer {
                sequence,
                outcome: Expired
            }));
        }
        assert_eq!(host.state((server, generation, 10)), State::Waiting);

        // The nodes of a network share one reading of its players for a
        // moment. The next one has the new player.
        let (second, _) = host.login(2, server);
        let fresh = async {
            while exchange(&node, Vec::new()).await.unwrap()[0].online != 2 {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(10), fresh)
            .await
            .unwrap();

        // A server can request a first visit only on the release and map
        // selected by the controller. Even two requests in one batch grant it once.
        let request = |sequence, scene| MenuClick {
            arrival: host.arrival(second),
            player: second,
            menu: Some(scene),
            ..click(server, generation, sequence, DIRECT_CLICK)
        };
        // A delayed request belongs to a dead socket. The same player has
        // since returned to the same process, without seeing this scene.
        let delayed = request(11, welcome.id);
        let mut missing = request(12, welcome.id);
        missing.arrival = None;
        let (_, current) = host.login(2, server);
        let mut pending = request(13, welcome.id);
        pending.arrival = Some(current.session().epoch);
        let values = exchange(&node, vec![delayed, missing, pending.clone()])
            .await
            .unwrap();
        for sequence in [11, 12] {
            assert!(values[0].answers.contains(&ClickAnswer {
                sequence,
                outcome: Expired
            }));
        }
        assert_eq!(values[0].deferred, [13]);
        // Confirmation rotates the epoch. Retrying the same file now grants
        // the scene once, even alongside a second claim in the same batch.
        host.auth
            .player_transfer(&current, current.session().destination.clone())
            .unwrap();
        let values = exchange(
            &node,
            vec![
                pending.clone(),
                request(14, welcome.id),
                request(15, elsewhere.id),
            ],
        )
        .await
        .unwrap();
        assert!(values[0].answers.contains(&failed(15)));
        assert_eq!(host.run((server, generation, 14)).await, AlreadyThere);
        assert_eq!(host.state((server, generation, 13)), State::Ended(Done));
        let retried = exchange(&node, vec![pending]).await.unwrap();
        assert!(retried[0].answers.contains(&ClickAnswer {
            sequence: 13,
            outcome: Done
        }));
    }

    #[test]
    fn a_click_on_furniture_finds_only_its_own_action() {
        let run = |name: &str| json!({"kind":"run_operation","operation":name,"parameters":{}});
        let piece = json!({"item": ContentId::generate(), "on_use": run("direct"), "shape": {
            "model": {"path": "demo:stool.json", "hash": "a".repeat(64)}, "rotation": "fixed",
            "collision_boxes": [{"min": [0, 0, 0], "max": [1, 1, 1]}]}});
        let found = |schema, page, slot| {
            let click = MenuClick {
                arrival: None,
                instance_id: InstanceId::generate(),
                release: None,
                generation: 1,
                sequence: 1,
                player: serde_json::from_value(json!("00000000-0000-4000-8000-000000000001"))
                    .unwrap(),
                menu: Some(ContentId::generate()),
                list: None,
                page,
                slot,
                at: Timestamp::now(),
            };
            match bound(schema, piece.clone(), &click) {
                Some(Action::RunOperation { operation, .. }) => Some(operation.to_string()),
                _ => None,
            }
        };
        assert_eq!(found(FURNITURE, 0, DIRECT_CLICK).as_deref(), Some("direct"));
        assert_eq!(found(FURNITURE, 1, DIRECT_CLICK), None);
        assert_eq!(found(FURNITURE, 0, 0), None);
        assert_eq!(found(MENU, 0, DIRECT_CLICK), None);
    }

    #[test]
    fn a_click_on_a_figure_finds_only_its_own_actions() {
        let click = |page, slot| MenuClick {
            arrival: None,
            release: None,
            instance_id: InstanceId::generate(),
            generation: 1,
            sequence: 1,
            player: serde_json::from_value(json!("00000000-0000-4000-8000-000000000001")).unwrap(),
            menu: Some(ContentId::generate()),
            list: None,
            page,
            slot,
            at: Timestamp::now(),
        };
        let run = |name: &str| json!({"kind":"run_operation","operation":name,"parameters":{}});
        let text = json!({"translations":{},"packaged":"Text"});
        let locales = json!({"network_default":"en","required":[]});
        let npc = json!({"locales":locales,"name":text,"on_click":run("direct"),"dialogue":[
            {"id":"a","text":text,"choices":[{"label":text,"next":"b"}]},
            {"id":"b","text":text,"choices":[{"label":text,"action":run("reply")}]}]});
        let hologram = json!({"locales":locales,"lines":[text],"on_click":run("direct")});
        let found = |schema, payload: &Value, page, slot| match bound(
            schema,
            payload.clone(),
            &click(page, slot),
        ) {
            Some(Action::RunOperation { operation, .. }) => Some(operation.to_string()),
            _ => None,
        };
        for (page, slot, expected) in [
            (0, DIRECT_CLICK, Some("direct")),
            (1, DIRECT_CLICK, None),
            (0, 0, None),
            (1, 0, Some("reply")),
            (1, 1, None),
            (2, 0, None),
        ] {
            assert_eq!(found(NPC, &npc, page, slot).as_deref(), expected);
        }
        assert_eq!(
            found(HOLOGRAM, &hologram, 0, DIRECT_CLICK).as_deref(),
            Some("direct")
        );
        assert_eq!(found(HOLOGRAM, &hologram, 0, 0), None);
        assert_eq!(found(MENU, &npc, 0, DIRECT_CLICK), None);
    }
}
