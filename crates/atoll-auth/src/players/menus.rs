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
//! A click names a slot. The action comes from the immutable release that the
//! server's assignment pins, so a server cannot invent one. Clicks live in
//! memory only: they are worthless after ten seconds, and a click from before
//! this process started is refused, so a restart cannot run one twice.

use std::{
    collections::BTreeMap,
    sync::{Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

use atoll_control::{
    Boundary, CLICK_LIFETIME_MS, CLICKS_PER_EXCHANGE, ClickAnswer, ClickOutcome, LiveExchange,
    LiveValues, MenuClick,
};
use atoll_kraken::{
    Kraken,
    builtin::{Action, MENU, Menu, NETWORK_SETTINGS, NetworkSettings, Parameter, Values},
};
use atoll_ops::{
    Call, Context, Mode, Mutation, Operation, Plan, Preview, Principal, PrincipalKind,
    ReadOperation, RegistrationError, Registry, Risk,
    audit::AuditRequest,
    control::{NODE_ASSIGNMENTS, NODE_LIVE},
};
use atoll_store::{ReadTransaction, Storage, Store, Table, WriteTransaction, WriteTx};
use atoll_types::{
    ApiError, ErrorCode, GroupId, InstanceId, NetworkId, ReleaseId, Timestamp,
    players::{PlayerRef, SessionEpoch},
    social::MoveOutcome,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tokio::sync::watch;

use super::{LIVE, PROFILES, Subject, operations::network};
use crate::{Authenticator, Service, forbidden, invalid};

/// Operations that players may start with a click, by network and name.
const APPROVED: Table<(NetworkId, String), ApprovedAction> =
    Table::new("control.menu_operations", 1);
/// Subject of every operation that a click runs.
pub const ACTOR: &str = "menu-actions";
/// Grants an operator may lend to menu clicks. Everything that changes
/// accounts, content, policy or money needs a member of staff.
const LENDABLE: [&str; 2] = ["instance.console", "network.scale"];
/// How long an ended click keeps its answer.
const ANSWERED: Duration = Duration::from_secs(60);
/// Longest time for one move or operation.
const RUNNING: Duration = Duration::from_secs(20);
const MAX_APPROVED: usize = 64;

type Key = (InstanceId, u64, u64);

#[derive(Clone, Debug)]
enum Task {
    Move(GroupId),
    Run { operation: String, values: Values },
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum State {
    Waiting,
    Running,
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
}

/// The clicks in progress of every network of this process.
pub struct Clicks {
    started: Timestamp,
    rows: Mutex<BTreeMap<Key, Row>>,
    changed: watch::Sender<()>,
}

impl Default for Clicks {
    fn default() -> Self {
        Self {
            started: Timestamp::now(),
            rows: Mutex::default(),
            changed: watch::Sender::new(()),
        }
    }
}

impl Clicks {
    fn lock(&self) -> MutexGuard<'_, BTreeMap<Key, Row>> {
        self.rows.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn known(&self, key: Key) -> bool {
        self.lock().contains_key(&key)
    }

    fn add(&self, key: Key, row: Row) {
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
                State::Running if row.since.elapsed() < RUNNING * 2 => return true,
                State::Waiting => row.state = State::Ended(ClickOutcome::Expired),
                State::Running => row.state = State::Ended(ClickOutcome::Failed),
            }
            row.since = Instant::now();
            true
        });
    }

    fn end(&self, key: Key, outcome: ClickOutcome) {
        if let Some(row) = self.lock().get_mut(&key)
            && !matches!(row.state, State::Ended(_))
        {
            row.state = State::Ended(outcome);
            row.since = Instant::now();
        }
        // The player's next click may have waited for this one.
        self.changed.send_replace(());
    }

    /// Take a click for good. A second taker gets false.
    fn take(&self, key: Key) -> bool {
        let mut rows = self.lock();
        let Some(row) = rows.get_mut(&key).filter(|r| r.state == State::Waiting) else {
            return false;
        };
        row.state = State::Running;
        row.since = Instant::now();
        true
    }

    /// The next click of each player, once the earlier ones have ended.
    fn next(&self) -> Vec<(Key, NetworkId, ReleaseId, GroupId, MenuClick, Task)> {
        self.sweep();
        let rows = self.lock();
        let mut seen = std::collections::BTreeSet::new();
        rows.iter()
            .filter(|(_, row)| !matches!(row.state, State::Ended(_)))
            // Keys sort by server and sequence, so the first is the oldest.
            .filter(|(key, row)| seen.insert((key.0, row.click.player)))
            .filter(|(_, row)| row.state == State::Waiting)
            .filter_map(|(key, row)| {
                let task = row.task.clone()?;
                Some((
                    *key,
                    row.network,
                    row.release,
                    row.group,
                    row.click.clone(),
                    task,
                ))
            })
            .collect()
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

/// The action of the clicked slot, from the release and nothing else.
fn action(cms: &Kraken, release: ReleaseId, click: &MenuClick) -> Result<Option<Task>, ApiError> {
    let manifest = cms.release(release)?;
    let entry = |id, schema: &str| -> Result<Option<Value>, ApiError> {
        let Some(row) = manifest.content.get(&id).filter(|row| row.schema == schema) else {
            return Ok(None);
        };
        Ok(cms.get(id, Some(row.revision))?.map(|row| row.payload))
    };
    let Some(menu) = entry(click.menu, MENU)? else {
        return Ok(None);
    };
    let action = serde_json::from_value::<Menu>(menu)
        .ok()
        .and_then(|menu| menu.pages.into_iter().nth(click.page.into()))
        .and_then(|page| page.slots.into_iter().find(|slot| slot.index == click.slot))
        .and_then(|slot| slot.action);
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
    const DESCRIPTION: &'static str = "Each click names a slot of a menu in the server's pinned release and runs at most once. The answer has the player counts, names and queue places of each running server and how recent clicks ended.";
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
        let principal = &ctx.principal;
        let credential = principal
            .credential()
            .filter(|_| principal.kind() == PrincipalKind::Node)
            .ok_or_else(forbidden)?;
        let scope = Boundary::Node(network_of(principal)?, credential);
        let auth = ctx.service::<Service>()?.0.clone();
        tokio::task::spawn_blocking(move || auth.live(scope, &input))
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
}

impl Authenticator {
    fn live(&self, scope: Boundary, input: &LiveExchange) -> Result<Vec<LiveValues>, ApiError> {
        let now = Timestamp::now();
        let network = input.network_id;
        let (running, groups, mut queue, live) = self.store.read(|tx| {
            let (running, groups) =
                atoll_control::live_instances(tx, scope, network, input.node_id)?;
            let mut live = Vec::new();
            tx.visit(LIVE, |subject: Subject, row| {
                if subject.network == network {
                    live.push((subject.player, row.value.destination.backend));
                }
                Ok(())
            })?;
            let queue = atoll_control::queue_ranks(tx, network, now)?;
            Ok((running, groups, queue, live))
        })?;
        let cms = Kraken::new(self.store.clone(), network);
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
            let task = action(&cms, release, click).unwrap_or_else(|error| {
                tracing::warn!(code = ?error.code, menu = %click.menu, "menu action not read");
                None
            });
            let state = if !self.clicks.timely(click, input.sent_at, now) {
                State::Ended(ClickOutcome::Expired)
            } else if task.is_none() {
                State::Ended(ClickOutcome::Failed)
            } else {
                State::Waiting
            };
            let row = Row {
                network,
                release,
                group: server.group_id,
                click: click.clone(),
                task,
                state,
                since: Instant::now(),
            };
            self.clicks.add(key, row);
        }
        if !input.clicks.is_empty() {
            self.clicks.changed.send_replace(());
        }
        self.clicks.sweep();
        let count = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
        Ok(running
            .into_iter()
            .map(|server| LiveValues {
                online: count(live.len()),
                group_online: count(
                    live.iter()
                        .filter(|(_, at)| groups.get(at) == Some(&server.group_id))
                        .count(),
                ),
                queue: live
                    .iter()
                    .filter(|(_, at)| *at == server.id)
                    .filter_map(|(player, _)| queue.remove_entry(player))
                    .collect(),
                answers: self.clicks.answers(server.id, server.generation),
                instance_id: server.id,
                generation: server.generation,
                server: server.server,
                group: server.group,
            })
            .collect())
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
            let Some((reference, session)) = self.present(network, &click)? else {
                self.clicks.end(key, ClickOutcome::Expired);
                continue;
            };
            if session.destination.proxy != proxy {
                continue;
            }
            if target == group {
                self.clicks.end(key, ClickOutcome::AlreadyThere);
            } else if self.clicks.take(key) {
                moves.push(MenuMove {
                    instance: key.0,
                    generation: key.1,
                    sequence: key.2,
                    player: click.player,
                    reference,
                    epoch: session.epoch,
                    group: target,
                });
            }
        }
        Ok(moves)
    }

    /// The player's reference and session if they still are on the server
    /// where they clicked.
    fn present(
        &self,
        network: NetworkId,
        click: &MenuClick,
    ) -> Result<Option<(PlayerRef, atoll_types::players::Session)>, ApiError> {
        let subject = Subject {
            network,
            player: click.player,
        };
        Ok(self.store.read(|tx| {
            let Some(session) = tx.get(LIVE, &subject)?.map(|row| row.value) else {
                return Ok(None);
            };
            if session.destination.backend != click.instance_id {
                return Ok(None);
            }
            Ok(tx
                .get(PROFILES, &subject)?
                .map(|row| (row.value.reference, session)))
        })?)
    }

    /// The proxy's report about a move it was handed.
    pub fn menu_moved(&self, done: &MenuMove, outcome: MoveOutcome) {
        let outcome = match outcome {
            MoveOutcome::Arrived | MoveOutcome::Queued => ClickOutcome::Done,
            MoveOutcome::Full => ClickOutcome::Full,
            MoveOutcome::Unavailable => ClickOutcome::Unavailable,
            MoveOutcome::Stale => ClickOutcome::Expired,
        };
        self.clicks
            .end((done.instance, done.generation, done.sequence), outcome);
    }
}

/// Run approved operations for clicks until the host stops. One at a time, so
/// the order of the clicks is kept.
pub async fn run_clicks(registry: &Registry, auth: Authenticator) {
    loop {
        let mut worked = false;
        for (key, network, release, group, click, task) in auth.clicks.next() {
            let Task::Run { operation, values } = task else {
                continue;
            };
            if !auth.clicks.take(key) {
                continue;
            }
            worked = true;
            let job = Job {
                network,
                release,
                group,
                click,
                operation,
                values,
            };
            let run = tokio::time::timeout(RUNNING, job.run(registry, &auth));
            let outcome = match run.await {
                Ok(Ok(outcome)) => outcome,
                Ok(Err(error)) => {
                    tracing::warn!(code = ?error.code, operation = %job.operation, menu = %job.click.menu, "operation of a menu click failed");
                    ClickOutcome::Failed
                }
                Err(_) => ClickOutcome::Failed,
            };
            auth.clicks.end(key, outcome);
        }
        if !worked {
            // A waiting move keeps the list filled, so do not spin on it.
            tokio::time::sleep(Duration::from_millis(50)).await;
            auth.wait_for_clicks().await;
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
}

impl Job {
    async fn run(
        &self,
        registry: &Registry,
        auth: &Authenticator,
    ) -> Result<ClickOutcome, ApiError> {
        let (network, click) = (self.network, self.click.clone());
        let (worker, name) = (auth.clone(), self.operation.clone());
        let (present, approved) = tokio::task::spawn_blocking(move || {
            let present = worker.present(network, &click)?;
            let approved = worker
                .store
                .read(|tx| Ok(tx.get(APPROVED, &(network, name))?.map(|row| row.value)))?;
            Ok::<_, ApiError>((present, approved))
        })
        .await
        .map_err(|_| ApiError::new(ErrorCode::Internal, "Menu worker stopped"))??;
        let Some((player, _)) = present else {
            return Ok(ClickOutcome::Expired);
        };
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
        let mut principal = Principal::new(ACTOR, [approved.capability.clone()]);
        principal.scope = format!("network:{network}");
        let base = auth.context(principal);
        let context = || {
            base.fresh().with_audit_request(AuditRequest {
                surface: "menu".into(),
                tool: "menu.click".into(),
                mode: Mode::Apply,
                params: json!({
                    "player": player, "release": self.release, "menu": self.click.menu,
                    "page": self.click.page, "slot": self.click.slot,
                    "instance": self.click.instance_id,
                }),
            })
        };
        let mut attempts = 0;
        loop {
            let mut call = Call {
                input: self.input(&approved),
                mode: Mode::Plan,
                plan_id: None,
            };
            let plan = registry
                .dispatch(&context(), &self.operation, call.clone())
                .await?;
            let plan: Plan = serde_json::from_value(plan)
                .map_err(|_| ApiError::new(ErrorCode::Internal, "Invalid menu plan"))?;
            if !plan.impact.approvals.is_empty() {
                // Somebody has to confirm this. A click is no confirmation.
                return Ok(ClickOutcome::NotApproved);
            }
            call.mode = Mode::Apply;
            call.plan_id = Some(plan.plan_id);
            match registry.dispatch(&context(), &self.operation, call).await {
                Ok(_) => return Ok(ClickOutcome::Done),
                // Another change came first, so nothing was applied.
                Err(error) if error.code == ErrorCode::Conflict && attempts < 2 => attempts += 1,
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
    LENDABLE.contains(&capability) && operation != "instance.console.send"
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
    /// The release that holds the menu.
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
    const SUMMARY: &'static str = "List the operations that players may start with a menu click";
    const DESCRIPTION: &'static str = "Shows each approved operation with its fixed values, the values taken from the click and the limits of the values a menu entry chooses.";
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
    const NAME: &'static str = "menu.actions.approve";
    const SUMMARY: &'static str = "Let players start one operation with a menu click";
    const DESCRIPTION: &'static str = "The operation then runs with only its own grant for every player who may click a menu entry that names it, until it is revoked. The approving account must hold that grant. Operations that change accounts, content or policy, run console text or need a confirmation cannot be approved.";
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
        if serde_json::to_vec(&action.fixed).map_or(true, |bytes| bytes.len() > 8192) {
            return Err(invalid("Fix at most 8 KiB of values"));
        }
        Ok(())
    }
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
            json!({"approve": input.operation, "action": input.action}),
        ))
    }

    fn apply(&self, ctx: &Context, input: Approve, tx: &mut WriteTx) -> Result<Entry, ApiError> {
        let key = (network(ctx)?, input.operation.clone());
        input.check(ctx)?;
        tx.put(APPROVED, &key, &input.action, None)?;
        Ok(Entry {
            operation: input.operation,
            action: input.action,
        })
    }
}

impl Operation for RevokeAction {
    type Input = Revoke;
    type Output = bool;
    const NAME: &'static str = "menu.actions.revoke";
    const SUMMARY: &'static str = "Stop players from starting an operation with a menu click";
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
    use atoll_control::ClickOutcome::{AlreadyThere, Done, Expired, NotApproved, Unavailable};
    use atoll_ops::audit::Outcome;
    use atoll_types::{
        ContentId, OperationId, PlayerId,
        players::{Destination, Profile},
    };

    use super::*;
    use crate::{Scope, players::PlayerSession};

    struct Host {
        auth: Authenticator,
        registry: Registry,
        store: Store,
        owner: Context,
        /// The owner on the whole installation, who alone reads the audit log.
        admin: Context,
        network: NetworkId,
        _dir: tempfile::TempDir,
    }

    impl Host {
        async fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let store = Store::open(dir.path()).unwrap();
            let auth = Authenticator::new(store.clone());
            let password = OperationId::generate().to_string();
            auth.bootstrap("owner", "Owner", &password).unwrap();
            let session = auth.login("owner", &password, "test").unwrap();
            let staff = |scope| {
                let principal = auth
                    .authenticate(&session.token, PrincipalKind::Staff, scope)
                    .unwrap();
                auth.context(principal)
            };
            let mut host = Self {
                registry: crate::registry().unwrap(),
                store,
                owner: staff(None),
                admin: staff(None),
                network: NetworkId::generate(),
                auth: auth.clone(),
                _dir: dir,
            };
            let network = host
                .change(
                    "network.create",
                    json!({"name":"test","budget":{"cpu_millis":1000,"memory_mib":1024}}),
                )
                .await
                .unwrap();
            host.network = serde_json::from_value(network["id"].clone()).unwrap();
            host.owner = staff(Some(Scope::Network(host.network)));
            host.change(
                "node.register",
                json!({"network_id":host.network,"name":"local",
                    "credential_id":atoll_types::TokenId::generate(),
                    "capacity":{"cpu_millis":1000,"memory_mib":1024},
                    "ports":[{"first":27000,"last":27001}]}),
            )
            .await
            .unwrap();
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

        /// A group without servers in an environment of this name.
        async fn group(&self, environment: &str) -> GroupId {
            let network = self.network;
            let size = json!({"cpu_millis":1000,"memory_mib":1024});
            self.change(
                "environment.create",
                json!({"network_id":network,"name":environment}),
            )
            .await
            .unwrap();
            let template = self
                .change(
                    "template.create",
                    json!({"network_id":network,"name":environment}),
                )
                .await
                .unwrap();
            let blob = |bytes: &[u8]| self.store.blobs().put(bytes).unwrap();
            self.change(
                "template.publish",
                json!({"network_id":network,"template_id":template["id"],"manifest":{
                    "runtime_digest":blob(b"runtime"),"configuration":blob(b"config"),
                    "protocol":779,"distro":"lobby","capacity":{"players":20},
                    "resources":{"steady":size,"startup":size}}}),
            )
            .await
            .unwrap();
            let group = self
                .change(
                    "group.create",
                    json!({"network_id":network,"name":environment,"environment":environment,
                        "kind":"lobby","template_id":template["id"],"revision":1,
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
            let session = self
                .auth
                .player_login(subject, profile, destination)
                .unwrap();
            (player, session)
        }

        fn add(&self, server: InstanceId, sequence: u64, player: PlayerId, task: Task) -> Key {
            let key = (server, 1, sequence);
            let click = MenuClick {
                instance_id: server,
                generation: 1,
                sequence,
                player,
                menu: ContentId::generate(),
                page: 0,
                slot: 4,
                at: Timestamp::now(),
            };
            self.auth.clicks.add(
                key,
                Row {
                    network: self.network,
                    release: ReleaseId::generate(),
                    group: GROUP.parse().unwrap(),
                    click,
                    task: Some(task),
                    state: State::Waiting,
                    since: Instant::now(),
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
    const GROUP: &str = "grp_01J00000000000000000000001";

    #[tokio::test]
    async fn each_move_is_handed_out_once_in_click_order_for_the_session_on_that_server() {
        let host = Host::new().await;
        let (here, elsewhere) = (InstanceId::generate(), InstanceId::generate());
        let (player, session) = host.login(1, here);
        let (gone, _) = host.login(2, elsewhere);
        let target = GroupId::generate();
        let first = host.add(here, 1, player, Task::Move(target));
        let second = host.add(here, 2, player, Task::Move(GROUP.parse().unwrap()));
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
        host.auth.menu_moved(&moves[0], MoveOutcome::Unavailable);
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

    #[test]
    fn a_click_is_timely_by_the_nodes_clock_and_never_older_than_the_process() {
        let now = Timestamp::now();
        let back = |seconds| now.checked_sub(Duration::from_secs(seconds)).unwrap();
        let clicks = Clicks {
            started: back(5),
            ..Clicks::default()
        };
        let click = |at| MenuClick {
            instance_id: InstanceId::generate(),
            generation: 1,
            sequence: 1,
            player: PlayerId(Default::default()),
            menu: ContentId::generate(),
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
        let (dev, live) = (host.group("staging").await, host.group("production").await);
        let server = InstanceId::generate();
        let (player, _) = host.login(1, server);
        let scale = |replicas| Task::Run {
            operation: "group.scale".into(),
            values: Values::from([(
                "replicas".into(),
                atoll_kraken::builtin::Value::Int(replicas),
            )]),
        };
        let approve = |group: GroupId| {
            json!({"operation":"group.scale","action":{
                "capability":"network.scale","fixed":{"group_id":group},
                "bind":{"network_id":"network"},
                "parameters":{"replicas":{"kind":"integer","min":0,"max":1}}}})
        };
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

        // The audit row names the player, the menu entry and the release.
        let call = Call {
            input: json!({"operation":"group.scale","actor":ACTOR}),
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
        for field in ["player", "menu", "release"] {
            assert!(request["params"][field].is_string(), "{request}");
        }

        // A change that a person has to confirm is not started by a click.
        host.change("menu.actions.approve", approve(live))
            .await
            .unwrap();
        let key = host.add(server, 4, player, scale(1));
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
}
