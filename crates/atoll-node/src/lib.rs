//! Reconcile an enrolled host's assignments against durable process monitors.
//!
//! The agent polls the authenticated registry. Each detached monitor keeps its
//! child handle and pipes until exit, including while the agent is offline.
//! See the [operator guide](../README.md) for provisioning and host limits.

mod access;
mod arena_map;
mod artifacts;
mod content;
pub use arena_map::ArenaMap;
mod game_reload;
mod inventory;
mod live;
mod local;
mod monitor;
mod outbox;
mod reload;
mod runtime;
mod transfer;
mod world;

pub use game_reload::read_game_reload;
pub use reload::{Reload, ReloadSource, managed_content_dir};
pub use runtime::{CONSOLE_CAPABILITY, RuntimeLink};

use std::{
    collections::{HashMap, HashSet},
    fs::{self, File},
    io,
    net::{Ipv4Addr, TcpListener},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use atoll_client::Client;
use atoll_control::{
    Assignments, Enroll, Intent, MAX_RESTARTS, Node, Phase, Poll, Report, ReportResults,
    ResultsReceipt, RuntimeOutcome, RuntimePhase, Transition, Work,
};
use atoll_ops::{
    control::{NODE_ASSIGNMENTS, NODE_ENROLL, NODE_HEARTBEAT, NODE_REPORT, NODE_RESULTS},
    instances::{Exchange, NODE_ACCESS, Response, Work as Access},
};
use atoll_types::{ApiError, ErrorCode, InstanceId, NetworkId, NodeId, Scope, Timestamp};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use tracing::{info, warn};

use local::Processes;
/// Failure reason reported for a generation whose monitor died. The node
/// reports it only after confirming that no process of the generation runs.
pub use monitor::MONITOR_LOST;
use monitor::Survivor;
#[doc(hidden)]
pub use monitor::{exec_server, supervise};

// A dev assignment can point at an earlier lifetime's files until transfer
// has checked the workspace. Do not relay, remove or publish anything there
// before the monitor has started.
fn relay_enabled(work: &Work) -> bool {
    work.assignment.intent == Intent::Run
        && (work.manifest.distro != "dev"
            || matches!(
                work.phase,
                Phase::Starting | Phase::Ready | Phase::Allocated
            ))
}

/// Versioned template pin for the server entry point bundled with `atoll up`.
/// Publish these bytes as the runtime artifact only for a local node. This
/// identifies the launch contract. The operator supplies the executable.
pub const LOCAL_RUNTIME: &[u8] = b"atoll:local-server:v1";

/// Non-secret installation settings from `node.toml`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// Network authorized by the operator.
    pub network_id: NetworkId,
    /// Host returned by node.register.
    pub node_id: NodeId,
    /// One deployment boundary per data root and OS account.
    pub environment: String,
    /// Placement labels without hostnames or other private information.
    #[serde(default)]
    pub labels: Vec<String>,
    /// Operator-declared link capacity, if known.
    pub network_mbps: Option<u64>,
    /// Absolute, writable delegated Linux cgroup v2 subtree, if available.
    pub cgroup_root: Option<PathBuf>,
    /// Local safety limits and retry policy.
    #[serde(default)]
    pub supervision: Policy,
}

/// Local policy cannot raise the control plane's reservations or retry ceiling.
#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Policy {
    /// Maximum wait for readiness.
    pub startup_ms: u64,
    /// Time from a drain signal to forced termination.
    pub grace_ms: u64,
    /// Initial delay before a replacement. Doubles up to one minute.
    pub backoff_ms: u64,
    /// Automatic retries per operator assignment.
    pub restart_limit: u32,
    /// Maximum size of each current or previous log file, per stream.
    pub log_bytes: u64,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            startup_ms: 60_000,
            grace_ms: 15_000,
            backoff_ms: 1_000,
            restart_limit: 3,
            log_bytes: 1024 * 1024,
        }
    }
}

impl Policy {
    fn delay(&self, retries: u32) -> Duration {
        if retries == 0 {
            return Duration::ZERO;
        }
        let factor = 1 << (retries.min(MAX_RESTARTS) - 1);
        Duration::from_millis(self.backoff_ms.saturating_mul(factor).min(60_000))
    }
}

/// A server process that outlived its monitor. The node keeps its generation
/// claimed, and starts no replacement, until the process has exited. Two
/// servers must never write one world.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Orphan {
    /// Replica whose replacement is held back.
    pub instance: InstanceId,
    /// Process lifetime that outlived its monitor.
    pub generation: u64,
    /// Game server PID, if a live process matches the recorded PID and start
    /// time. Absent when the lease alone shows a surviving process.
    pub pid: Option<u32>,
    /// Stopped by a signal. Only `SIGKILL` or `SIGCONT` reaches it.
    pub suspended: bool,
    /// Generation directory. Server processes start in it and hold its lease.
    pub directory: PathBuf,
}

/// List server processes that outlived their monitors under a node data
/// directory. This only reads. The agent releases each generation, and
/// requests a replacement, as soon as every process of it has exited.
pub fn orphans(data_dir: &Path) -> Result<Vec<Orphan>, Error> {
    let config: Config = toml::from_str(&fs::read_to_string(data_dir.join("node.toml"))?)
        .map_err(|_| Error::Config)?;
    Ok(local::orphans(
        &data_dir.canonicalize()?.join(&config.environment),
    )?)
}

/// Failures omit credentials, host paths and child output.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// Invalid or conflicting local settings.
    #[error("check node.toml, data directory ownership and the registered identity")]
    Config,
    /// Only one agent may own the local process inventory.
    #[error("this node directory already has an agent")]
    Busy,
    /// An authenticated request failed.
    #[error("node control request failed ({})", .0.code)]
    Control(#[from] ApiError),
    /// Reject mismatched or invalid snapshots before taking any action.
    #[error("inconsistent assignment, identity or resource reservation")]
    Assignment,
    /// The local ownership record or process state could not be verified.
    #[error("cannot verify or update local process state")]
    Local(#[from] io::Error),
    /// Unable to read a complete system sample.
    #[error("host inventory unavailable")]
    Inventory,
}

impl Error {
    /// Stable error category for the CLI without forwarding private diagnostics.
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::Config => ErrorCode::InvalidInput,
            Self::Busy | Self::Assignment => ErrorCode::Conflict,
            Self::Control(e) => e.code,
            Self::Local(_) | Self::Inventory => ErrorCode::Unavailable,
        }
    }
}

// Count from assignment, like the rollout's readiness deadline. Reconnecting
// to the same instruction must not start another wait.
const WRITER_PORT_WAIT: Duration = Duration::from_secs(20);

// Only the next poll can say which ports a move consumed or an exit freed.
// A failed start may also have been replaced in its exit transaction.
#[derive(Default)]
struct PortChanges {
    moved: bool,
    exited: bool,
}

impl PortChanges {
    fn record_exit(&mut self, sent: bool) -> bool {
        self.exited |= sent;
        sent
    }
}

/// One instance of the reconciliation loop. Dropping it leaves children running.
pub struct Agent {
    config: Config,
    client: Client,
    enrollment: Option<Client>,
    processes: Processes,
    inventory: inventory::Inventory,
    snapshot: Option<Assignments>,
    last_sample: Option<Instant>,
    last_ready: HashMap<(InstanceId, u64), reload::Ready>,
    reloads: HashMap<(InstanceId, u64), reload::Transfer>,
    /// Held by whatever still writes the live content cache of a lifetime.
    staging: HashMap<(InstanceId, u64), Arc<tokio::sync::Mutex<()>>>,
    /// Game builds for development servers, independent of content offers.
    game_reloads: game_reload::Stager,
    orphans: HashMap<(InstanceId, u64), Survivor>,
    local_forwarding: Option<PathBuf>,
    /// Local assignments still waiting for their first successful recovery.
    recovering: HashSet<InstanceId>,
    /// Downloads of lifetimes that have not started yet.
    transfers: HashMap<(InstanceId, u64), transfer::Running>,
    /// The store must record restoration before a backup can capture a
    /// checkpoint from a writer accepting new player changes.
    restores: HashMap<(InstanceId, u64), File>,
    /// One transfer at a time fills the artifact cache.
    filling: Arc<tokio::sync::Mutex<()>>,
    /// Answers to relayed reads, sent with the next exchange.
    responses: Vec<Response>,
    live: live::Clock,
    _lease: File,
}

impl Agent {
    /// Open a private data root. No process action is permitted before a
    /// successful authenticated snapshot. Credentials are only held in memory.
    pub fn open(
        control: &str,
        data_dir: &Path,
        identity: String,
        enrollment: Option<String>,
    ) -> Result<Self, Error> {
        Self::connect(control, data_dir, identity, enrollment, None)
    }

    /// Open the integrated node with a pre-enrolled identity. Its private root
    /// and network binding survive changes to the loopback API's ephemeral port.
    /// Only the bundled runtime can use this node's forwarding key.
    pub fn open_local(control: &str, data_dir: &Path, identity: String) -> Result<Self, Error> {
        if !control
            .strip_prefix("http://")
            .and_then(|host| host.parse::<std::net::SocketAddr>().ok())
            .is_some_and(|addr| addr.ip().is_loopback() && addr.port() != 0)
        {
            return Err(Error::Config);
        }
        let secret = data_dir.canonicalize()?.join("forwarding.secret");
        if !secret.is_file() {
            return Err(Error::Config);
        }
        Self::connect(control, data_dir, identity, None, Some(secret))
    }

    fn connect(
        control: &str,
        data_dir: &Path,
        identity: String,
        enrollment: Option<String>,
        local_forwarding: Option<PathBuf>,
    ) -> Result<Self, Error> {
        let config: Config = toml::from_str(&fs::read_to_string(data_dir.join("node.toml"))?)
            .map_err(|_| Error::Config)?;
        let policy = &config.supervision;
        if identity.is_empty()
            || policy.restart_limit > MAX_RESTARTS
            || policy.startup_ms == 0
            || policy.backoff_ms == 0
            || policy.log_bytes == 0
            || config.environment.is_empty()
            || config.environment.len() > 64
            || !config
                .environment
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"-_".contains(&b))
            || config
                .cgroup_root
                .as_ref()
                .is_some_and(|p| !p.is_absolute())
        {
            return Err(Error::Config);
        }
        let base = Client::new(control)?.with_scope(Scope::Network(config.network_id));
        let binding = if local_forwarding.is_some() {
            "atoll:local"
        } else {
            control
        };
        let (processes, lease) = Processes::open(data_dir, binding, &config)?;
        if config.cgroup_root.is_none() {
            let text =
                "no delegated cgroup, CPU, memory and process budgets lack hard kernel limits";
            // Only Linux has such limits, so elsewhere nothing is missing.
            if cfg!(target_os = "linux") {
                warn!("{text}");
            } else {
                info!("{text}");
            }
        }
        Ok(Self {
            inventory: inventory::Inventory::new()?,
            processes,
            snapshot: None,
            last_sample: None,
            last_ready: HashMap::new(),
            reloads: HashMap::new(),
            staging: HashMap::new(),
            game_reloads: game_reload::Stager::default(),
            live: live::Clock::default(),
            orphans: HashMap::new(),
            local_forwarding,
            recovering: HashSet::new(),
            transfers: HashMap::new(),
            restores: HashMap::new(),
            filling: Arc::default(),
            responses: Vec::new(),
            client: base.clone().bearer(identity),
            enrollment: enrollment.map(|token| base.bearer(token)),
            config,
            _lease: lease,
        })
    }

    /// Stop all locally owned children and wait for monitor exit receipts.
    /// Normally the caller drains through control first to record each
    /// transition. This final cleanup also works if control has stopped.
    /// Dropping an agent without calling this method preserves running games.
    pub async fn shutdown(&mut self) -> Result<(), Error> {
        let grace = Duration::from_millis(self.config.supervision.grace_ms);
        let started = Instant::now();
        loop {
            self.withdraw_transfers(&[])?;
            self.withdraw_reloads(&[]);
            self.processes.reap()?;
            if !self.processes.retire_absent(&[])?
                && self.processes.reaped()
                && self.transfers.is_empty()
                && self.staging.is_empty()
            {
                return Ok(());
            }
            if started.elapsed() > grace.saturating_add(Duration::from_secs(5)) {
                return Err(Error::Local(io::Error::other("monitor exit unconfirmed")));
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    fn withdraw_transfers(&mut self, assignments: &[Work]) -> Result<HashSet<InstanceId>, Error> {
        let mut discarded = Vec::new();
        // A blocking filesystem call can outlive cancellation. Withhold
        // both exit acknowledgement and reuse for just this instance.
        let mut fenced = HashSet::new();
        self.transfers.retain(|&(id, generation), running| {
            if !running.cancelled()
                && assignments.iter().any(|w| {
                    w.assignment.id == id
                        && w.assignment.generation == generation
                        && w.assignment.intent == Intent::Run
                })
            {
                return true;
            }
            if running.cancelled_and_done() {
                discarded.push((id, generation));
                return false;
            }
            fenced.insert(id);
            true
        });
        for key in discarded {
            self.processes.discard_staging(key)?;
        }
        Ok(fenced)
    }

    /// Drop content offers that nobody asks for any more. Cache cleanup can
    /// outlive the canceled task, and the next lifetime reads the same cache,
    /// so fence just that instance until the cleanup has ended.
    fn withdraw_reloads(&mut self, assignments: &[Work]) -> HashSet<InstanceId> {
        let running = |id, generation| {
            assignments.iter().find(|w| {
                w.assignment.id == id
                    && w.assignment.generation == generation
                    && w.assignment.intent == Intent::Run
            })
        };
        self.reloads.retain(|&(id, generation), transfer| {
            running(id, generation)
                .is_some_and(|w| w.manifest.content_release == Some(transfer.target))
        });
        let mut fenced = HashSet::new();
        self.staging.retain(|&(id, generation), writing| {
            if running(id, generation).is_some() {
                return true;
            }
            let busy = writing.try_lock().is_err();
            if busy {
                fenced.insert(id);
            }
            busy
        });
        fenced
    }

    /// Keep polling. During an outage existing monitors keep their children
    /// alive. Only an authenticated refresh can initiate new work.
    pub async fn run(&mut self) -> Result<(), Error> {
        let mut delay = 1;
        loop {
            match self.tick().await {
                Ok(()) => delay = 1,
                Err(Error::Control(e))
                    if e.retryable
                        || matches!(
                            e.code,
                            ErrorCode::Conflict | ErrorCode::RateLimited | ErrorCode::Unavailable
                        ) =>
                {
                    warn!(code = %e.code, "refreshing node assignments after a control failure");
                    self.snapshot = None;
                    delay = (delay * 2).min(15);
                }
                Err(error) => return Err(error),
            }
            // A click must not wait for the next full pass.
            let next = tokio::time::Instant::now() + Duration::from_secs(delay);
            while delay == 1 && tokio::time::Instant::now() < next {
                tokio::time::sleep(Duration::from_millis(100)).await;
                if self.clicks_waiting() {
                    self.exchange_live().await;
                }
            }
            tokio::time::sleep_until(next).await;
        }
    }

    /// Apply one authenticated snapshot and advance each assignment by at most
    /// one transition. A lost apply response is reconciled from the next poll.
    pub async fn tick(&mut self) -> Result<(), Error> {
        let after = self.snapshot.as_ref().map_or(0, |s| s.generation);
        let poll = Poll {
            network_id: self.config.network_id,
            node_id: self.config.node_id,
            after,
            world_recovery: true,
        };
        let response = self
            .client
            .read::<Assignments>(NODE_ASSIGNMENTS, &poll)
            .await;
        let latest = match response {
            Err(e) if e.code == ErrorCode::Forbidden && self.enrollment.is_some() => {
                let bootstrap = self.enrollment.as_ref().ok_or(Error::Config)?;
                let input = Enroll {
                    network_id: poll.network_id,
                    node_id: poll.node_id,
                };
                let _: Node = commit(bootstrap, NODE_ENROLL, &input).await?;
                self.client
                    .read::<Assignments>(NODE_ASSIGNMENTS, &poll)
                    .await?
                    .output
            }
            other => other?.output,
        };
        self.enrollment = None;
        let mut snapshot = if latest.unchanged {
            if latest.generation != after || !latest.assignments.is_empty() {
                return Err(Error::Assignment);
            }
            self.snapshot.take().ok_or(Error::Assignment)?
        } else {
            if latest.generation < self.processes.last_cursor() {
                return Err(Error::Assignment);
            }
            self.validate(&latest)?;
            latest
        };
        self.game_reloads.retain(&snapshot.assignments);
        // A lost Ready response is settled by the next authenticated poll.
        // Control removes the restore instruction in that same transaction.
        self.restores.retain(|&(id, generation), _| {
            snapshot.assignments.iter().any(|w| {
                w.assignment.id == id
                    && w.assignment.generation == generation
                    && w.world_change.is_some()
            })
        });
        let mut fenced = self.withdraw_transfers(&snapshot.assignments)?;
        fenced.extend(self.withdraw_reloads(&snapshot.assignments));
        self.processes.reap()?;
        let settled = self
            .processes
            .reconcile(&snapshot.assignments, &self.config)?;
        self.track_recovery(&snapshot.assignments)?;
        // Publish this host's inventory before asking for any restart.
        // Lost-monitor receipts can outlive the one-time restore marker.
        if self.last_sample.is_none() || (self.processes.restored && self.heartbeat_due()) {
            self.snapshot = Some(snapshot);
            return self.heartbeat().await;
        }
        let mut changed = self.processes.retire_absent(&snapshot.assignments)?;
        let mut ports = PortChanges::default();
        // Release confirmed exits before admitting any new starts.
        for work in snapshot
            .assignments
            .iter()
            .filter(|w| w.assignment.intent != Intent::Run && !fenced.contains(&w.assignment.id))
        {
            changed |= self.stop(work, &mut ports).await?;
        }
        // An unstarted preparation from the backup must not get ahead of
        // the lobby. Keep servicing live neighbours and every stop request.
        let lobby_first = snapshot.assignments.iter().any(|work| {
            work.manifest.distro == "lobby" && self.recovering.contains(&work.assignment.id)
        });
        if lobby_first {
            snapshot
                .assignments
                .sort_by_key(|work| work.manifest.distro != "lobby");
        }
        let mut starting = snapshot.assignments.iter().any(|work| {
            work.assignment.intent == Intent::Run
                && (!lobby_first || work.manifest.distro == "lobby")
                && matches!(
                    work.phase,
                    Phase::Pending | Phase::Assigned | Phase::Preparing | Phase::Starting
                )
        });
        // A spare must be free both in control (including siblings that
        // haven't bound yet) and on this host. A move invalidates this
        // poll's view of free ports, even if the iterator has more entries.
        let held: HashSet<_> = if starting {
            snapshot
                .assignments
                .iter()
                .map(|w| w.assignment.port)
                .collect()
        } else {
            HashSet::new()
        };
        let mut spares = snapshot
            .node
            .ports
            .iter()
            .flat_map(|r| r.first..=r.last)
            .filter(|port| !held.contains(port));
        for work in snapshot
            .assignments
            .iter_mut()
            .filter(|w| w.assignment.intent == Intent::Run && !fenced.contains(&w.assignment.id))
        {
            if lobby_first
                && work.manifest.distro != "lobby"
                && matches!(work.phase, Phase::Assigned | Phase::Preparing)
                && self.processes.status(work)?.is_none()
            {
                continue;
            }
            changed |= self
                .run_instance(work, &mut starting, &mut spares, &mut ports)
                .await?;
        }
        self.processes.checkpoint(snapshot.generation)?;
        if settled {
            self.processes.finish_restore()?;
        }
        self.snapshot = Some(snapshot);
        if changed || self.heartbeat_due() {
            self.heartbeat().await?;
        }
        // Operator reads must never stall supervision. A host without the
        // relay, or a transient failure, only delays them to the next tick.
        if let Err(error) = self.access().await {
            warn!(code = %error.code, "instance access exchange failed");
        }
        // Failures are logged per instance and retried on the next tick.
        let _logged = self.results().await;
        self.exchange_live().await;
        Ok(())
    }

    /// Submit sealed game rounds from each local instance's `data/results`,
    /// one bounded report per instance and tick, and delete each file once
    /// control stored it. A record refused as invalid moves to `data/refused`.
    /// After any other error the files stay for the next tick; the remaining
    /// instances still report. Returns the first such error.
    pub async fn results(&mut self) -> Result<(), ApiError> {
        let outboxes = self.processes.result_outboxes();
        let (network_id, node_id) = (self.config.network_id, self.config.node_id);
        outbox::drain(&outboxes, |instance_id, generation, records| {
            let client = self.client.clone();
            async move {
                let request = ReportResults {
                    network_id,
                    node_id,
                    instance_id,
                    generation,
                    records,
                };
                let plan = client.plan(NODE_RESULTS, &request).await?;
                let receipt = client
                    .apply::<ResultsReceipt>(NODE_RESULTS, &request, plan.plan_id, None)
                    .await?;
                Ok(receipt.output)
            }
        })
        .await
    }

    /// Hand console commands to running generations and answer relayed log
    /// and workspace reads. Each response body stays below the API limit.
    pub async fn access(&mut self) -> Result<(), ApiError> {
        const BODY: usize = 160 * 1024;
        let Some(snapshot) = &self.snapshot else {
            return Ok(());
        };
        let running: Vec<_> = snapshot
            .assignments
            .iter()
            .filter(|w| relay_enabled(w))
            .map(|w| {
                (
                    w.assignment.id,
                    w.assignment.generation,
                    self.processes.directory(w),
                )
            })
            .collect();
        let mut console: Vec<_> = running
            .iter()
            .map(
                |(instance_id, generation, dir)| atoll_control::ConsoleCursor {
                    instance_id: *instance_id,
                    generation: *generation,
                    after: access::console_after(dir),
                },
            )
            .collect();
        for _ in 0..4 {
            let mut size = 0;
            let mut batch = Vec::new();
            while let Some(response) = self.responses.first() {
                size += serde_json::to_vec(response).map_or(BODY, |v| v.len());
                if !batch.is_empty() && size > BODY {
                    break;
                }
                batch.push(self.responses.remove(0));
            }
            let exchange = Exchange {
                network_id: self.config.network_id,
                node_id: self.config.node_id,
                responses: batch,
                console: std::mem::take(&mut console),
            };
            let work: Access = self.client.read(NODE_ACCESS, &exchange).await?.output;
            for delivery in work.console {
                let Some((_, _, dir)) = running.iter().find(|(id, generation, _)| {
                    *id == delivery.instance_id && *generation == delivery.queued.generation
                }) else {
                    continue;
                };
                if let Err(error) = access::spool(
                    dir,
                    delivery.queued.sequence,
                    &delivery.queued.command,
                    delivery.queued.accepted_at,
                ) {
                    warn!(instance = %delivery.instance_id, %error, "could not spool a console command");
                }
            }
            for request in &work.requests {
                self.responses.push(Response {
                    id: request.id,
                    outcome: access::serve(&self.processes.root, request),
                });
            }
            if work.requests.is_empty() && self.responses.is_empty() {
                break;
            }
        }
        Ok(())
    }

    fn track_recovery(&mut self, assignments: &[Work]) -> Result<(), Error> {
        if self.local_forwarding.is_none()
            || (!self.processes.restored
                && self.last_sample.is_some()
                && self.recovering.is_empty())
        {
            return Ok(());
        }
        let mut pending = HashSet::new();
        for work in assignments
            .iter()
            .filter(|w| w.assignment.intent == Intent::Run)
        {
            let id = work.assignment.id;
            let recovering = self.processes.restored || self.recovering.contains(&id);
            if !recovering && self.last_sample.is_some() {
                continue;
            }
            if (recovering
                && matches!(
                    work.phase,
                    Phase::Assigned | Phase::Preparing | Phase::Starting
                ))
                || self
                    .processes
                    .status(work)?
                    .is_some_and(|s| s.exit.as_deref() == Some(MONITOR_LOST))
            {
                pending.insert(id);
            }
        }
        self.recovering = pending;
        Ok(())
    }

    fn heartbeat_due(&self) -> bool {
        self.last_sample
            .is_none_or(|t| t.elapsed() >= Duration::from_secs(10))
    }

    /// Publish current host pressure and generation-specific process samples.
    pub async fn heartbeat(&mut self) -> Result<(), Error> {
        let snapshot = self.snapshot.as_ref().ok_or(Error::Assignment)?;
        let sample = self
            .inventory
            .collect(&self.config, &self.processes, snapshot)?;
        for page in sample.clone().requests()? {
            let _: Timestamp = commit(&self.client, NODE_HEARTBEAT, &page).await?;
        }
        self.last_ready = sample
            .instances
            .iter()
            .filter(|s| s.ready)
            .filter_map(|s| {
                Some((
                    (s.instance_id, s.generation),
                    reload::Ready::from(s.runtime.as_ref()?),
                ))
            })
            .collect();
        self.last_sample = Some(Instant::now());
        Ok(())
    }

    fn validate(&self, snapshot: &Assignments) -> Result<(), Error> {
        let node = &snapshot.node;
        if snapshot.generation == 0
            || node.id != self.config.node_id
            || node.enrollment_id.is_some()
            || node
                .environment
                .as_ref()
                .is_some_and(|env| env != &self.config.environment)
        {
            return Err(Error::Assignment);
        }
        let mut ports = HashSet::new();
        let mut replicas = HashSet::new();
        let mut cpu = u64::from(node.headroom.cpu_millis);
        let mut memory = u64::from(node.headroom.memory_mib);
        for w in &snapshot.assignments {
            let a = &w.assignment;
            if a.node_id != node.id
                || (w.manifest.distro == "dev"
                    && w.environment != "dev"
                    && (a.intent == Intent::Run || w.dev_command.is_some()))
                || w.dev_command.is_some_and(|command| {
                    w.manifest.distro != "dev"
                        || command.instance_id != a.id
                        || command.generation != a.generation
                        || command.sequence == 0
                })
                || w.arena_command.is_some_and(|command| {
                    command.instance_id != a.id
                        || command.generation != a.generation
                        || command.sequence == 0
                })
                || a.generation == 0
                || a.port == 0
                || w.environment != self.config.environment
                || !ports.insert(a.port)
                || !replicas.insert(a.id)
                || !node
                    .ports
                    .iter()
                    .any(|r| (r.first..=r.last).contains(&a.port))
            {
                return Err(Error::Assignment);
            }
            let profile = w.manifest.resources;
            let reserved = match w.phase {
                Phase::Assigned | Phase::Preparing | Phase::Starting => profile.startup,
                Phase::Ready | Phase::Allocated | Phase::Draining | Phase::Saving => profile.steady,
                _ => return Err(Error::Assignment),
            };
            cpu += u64::from(reserved.cpu_millis);
            memory += u64::from(reserved.memory_mib);
        }
        if cpu > u64::from(node.capacity.cpu_millis) || memory > u64::from(node.capacity.memory_mib)
        {
            return Err(Error::Assignment);
        }
        Ok(())
    }

    // Polls repeat every second. Log each orphaned server once per change.
    fn orphaned(&mut self, work: &Work, orphan: Option<Survivor>) {
        let key = (work.assignment.id, work.assignment.generation);
        let Some(orphan) = orphan else {
            self.orphans.remove(&key);
            return;
        };
        if self.orphans.insert(key, orphan) != Some(orphan) {
            warn!(instance = %key.0, generation = key.1, pid = orphan.pid, suspended = orphan.suspended,
                "lost monitor, a server process still runs, withholding readiness and replacement until it exits");
        }
    }

    async fn stop(&mut self, work: &Work, ports: &mut PortChanges) -> Result<bool, Error> {
        let status = self.processes.stop(work)?;
        self.orphaned(work, status.orphan);
        // The engine may have completed several phases between polls. Replay
        // the monitor's acknowledgements in order, even after agent restart.
        if matches!(work.phase, Phase::Ready | Phase::Allocated) {
            if status.drained {
                return self
                    .report(work, Phase::Draining, "admission_closed", false, None)
                    .await;
            }
            if status.exit.as_deref() == Some("forced_stop") {
                return self
                    .report(work, Phase::Draining, "drain_timeout", false, None)
                    .await;
            }
        } else if work.phase == Phase::Draining && status.saving {
            return self
                .report(work, Phase::Saving, "runtime_saving", false, None)
                .await;
        }
        let Some(reason) = status.exit else {
            return Ok(self
                .last_ready
                .contains_key(&(work.assignment.id, work.assignment.generation)));
        };
        let phase = match (reason.as_str(), &status.outcome) {
            (
                _,
                Some(
                    RuntimeOutcome::StartupFailed
                    | RuntimeOutcome::EngineFailed
                    | RuntimeOutcome::SaveFailed,
                ),
            ) => Phase::Failed,
            ("graceful_stop" | "cancelled" | "forced_stop", _) => Phase::Stopped,
            _ => Phase::Failed,
        };
        let sent = self
            .report(work, phase, &reason, false, status.outcome)
            .await?;
        Ok(ports.record_exit(sent))
    }

    async fn run_instance(
        &mut self,
        work: &mut Work,
        starting: &mut bool,
        spares: &mut impl Iterator<Item = u16>,
        ports: &mut PortChanges,
    ) -> Result<bool, Error> {
        let a = &work.assignment;
        if work.phase == Phase::Assigned {
            let elapsed = Timestamp::now()
                .duration_since(work.observed_at)
                .unwrap_or_default();
            if elapsed < self.config.supervision.delay(a.restarts + a.port_tries) {
                return Ok(false);
            }
            // Ask before staging, so even a rollout can switch ports without
            // failing its candidate. Only the next poll authorizes the port.
            let probe = |port| TcpListener::bind((Ipv4Addr::LOCALHOST, port));
            if probe(a.port).is_err_and(|error| error.kind() == io::ErrorKind::AddrInUse)
                && self.processes.status(work)?.is_none()
                && !self.processes.handing_off(work)?
            {
                if ports.moved || (work.world_change.is_some() && elapsed < WRITER_PORT_WAIT) {
                    return Ok(false);
                }
                if let Some(spare) = spares.find(|&port| probe(port).is_ok()) {
                    ports.moved = true;
                    let reason = Report::busy_port(spare);
                    return match self
                        .report(work, Phase::Preparing, &reason, false, None)
                        .await
                    {
                        // Another assignment may have claimed it since the
                        // poll. Keep serving siblings and their heartbeat.
                        Err(Error::Control(e)) if e.code == ErrorCode::Conflict => Ok(false),
                        result => result,
                    };
                }
                // This snapshot still lists the exiting server as a port
                // owner. Give the next poll a chance to offer that port.
                if ports.exited {
                    return Ok(false);
                }
            }
            return self
                .report(work, Phase::Preparing, "verifying_artifacts", false, None)
                .await;
        }
        if let Some(status) = self.processes.status(work)? {
            // A monitor can outlive the agent. On adoption, fence Ready
            // behind any backup which began during the interruption.
            if status.exit.is_none()
                && matches!(
                    work.world_change,
                    Some(
                        atoll_control::WorldChange::Restore(_)
                            | atoll_control::WorldChange::RestoreLatest
                    )
                )
                && let Some(local) = self.local_forwarding.as_deref().and_then(Path::parent)
                && let std::collections::hash_map::Entry::Vacant(slot) =
                    self.restores.entry((a.id, a.generation))
            {
                match transfer::world_lease(local) {
                    Ok(lease) => {
                        slot.insert(lease);
                    }
                    Err(fs::TryLockError::WouldBlock) => return Ok(false),
                    Err(fs::TryLockError::Error(error)) => return Err(error.into()),
                }
            }
            self.orphaned(work, status.orphan);
            if let Some(reason) = status.exit {
                // Parent EOF can stop a bundled server before control records
                // a drain. Only an authenticated Run intent reaches this path.
                // Normal drains go through stop() and never consume a retry.
                // A lost monitor is reported only after a confirmed exit.
                let interrupted = self.local_forwarding.is_some()
                    && matches!(reason.as_str(), "graceful_stop" | "cancelled");
                // Another port is no restart. Control limits these tries itself.
                let port_taken = reason == "port_busy";
                let retry = port_taken
                    || a.restarts < self.config.supervision.restart_limit
                        && (interrupted
                            || matches!(
                                reason.as_str(),
                                "process_exit"
                                    | "engine_failed"
                                    | "startup_timeout"
                                    | "health_timeout"
                                    | "spawn_failed"
                                    | "secret_handoff_failed"
                                    | MONITOR_LOST
                            ));
                if retry
                    && self.recovering.contains(&a.id)
                    && reason == MONITOR_LOST
                    && matches!(work.phase, Phase::Ready | Phase::Allocated)
                {
                    if *starting {
                        return Ok(false);
                    }
                    *starting = true;
                }
                let outcome = status.runtime.and_then(|r| r.outcome);
                // A failed final bind can have control pick a spare for
                // the retry without telling us which one until we repoll.
                ports.moved |= port_taken;
                let sent = self
                    .report(work, Phase::Failed, &reason, retry, outcome)
                    .await?;
                return Ok(ports.record_exit(sent));
            }
            let runtime = status.runtime.as_ref().map(|r| r.phase);
            let ready = status.ready
                && runtime.is_some_and(RuntimePhase::accepting)
                && status.runtime.as_ref().and_then(|report| report.map) == work.manifest.map;
            if ready && let Some(report) = &status.runtime {
                self.reload(work, report).await;
            }
            let current = status
                .runtime
                .as_ref()
                .filter(|_| ready)
                .map(reload::Ready::from);
            if let Some(state) = current
                && let Some(command) = work.arena_command
                && state.arena.unwrap_or_default() < command.sequence
            {
                let path = self.processes.directory(work).join(runtime::ARENA_FILE);
                publish_arena(&path, &command);
            }
            if let Some((sequence, _)) = current.and_then(|state| state.dev)
                && let Some(command) = work.dev_command
                && sequence.checked_add(1) == Some(command.sequence)
            {
                let directory = self.processes.directory(work);
                let path = directory.join(runtime::DEV_FILE);
                if runtime::dev_command(&path) != Some(command)
                    && self
                        .game_reloads
                        .ready(&self.client, self.config.network_id, work, &directory)
                        .await
                {
                    publish_dev(&path, &command);
                }
            }
            return match (work.phase, runtime) {
                (Phase::Preparing, _) if status.pid.is_some() => {
                    self.report(work, Phase::Starting, "process_started", false, None)
                        .await
                }
                (Phase::Starting, _) if ready => {
                    self.report(work, Phase::Ready, "runtime_ready", false, None)
                        .await?;
                    // The pin and Ready transition committed atomically. A
                    // heartbeat can run before the next assignment poll.
                    work.phase = Phase::Ready;
                    Ok(true)
                }
                (Phase::Ready, Some(RuntimePhase::Serving)) if ready => {
                    self.report(work, Phase::Allocated, "runtime_serving", false, None)
                        .await
                }
                (Phase::Allocated, Some(RuntimePhase::Ready)) if ready => {
                    self.report(work, Phase::Ready, "runtime_idle", false, None)
                        .await
                }
                // Two consecutive samples can both be serving yet have
                // different occupancy. Don't wait for the periodic heartbeat.
                _ => Ok(current != self.last_ready.get(&(a.id, a.generation)).copied()),
            };
        }
        if work.phase != Phase::Preparing {
            // A missing record for an acknowledged process is ambiguous. Do
            // not create a replacement based on an unverified PID or timeout.
            return Err(Error::Assignment);
        }
        if self.processes.retiring() {
            return Ok(false);
        }
        let key = (a.id, a.generation);
        // The monitor may have started without publishing its claim yet.
        // Never fetch a second set of values for it.
        if self.processes.handing_off(work)? {
            return Ok(false);
        }
        // Transfers run beside this loop. Only a fresh one gets a moment, so
        // that a lifetime with everything in the cache starts in this tick.
        let policy = &self.config.supervision;
        let mut wait = Duration::ZERO;
        if !self.transfers.contains_key(&key) {
            if work.manifest.secrets.is_empty() {
                wait = Duration::from_millis(500);
            }
            let transfer = transfer::Transfer {
                client: self.client.clone(),
                limit: Duration::from_millis(policy.startup_ms),
                filling: self.filling.clone(),
                network_id: self.config.network_id,
                node_id: self.config.node_id,
                cache: self.processes.cache(),
                directory: self.processes.directory(work),
                grace_ms: policy.grace_ms,
                forwarding: self.local_forwarding.clone(),
            };
            self.transfers.insert(key, transfer.spawn(work.clone()));
        }
        let Some(result) = (match self.transfers.get_mut(&key) {
            Some(running) => running.result(wait).await,
            None => None,
        }) else {
            return Ok(false);
        };
        self.transfers.remove(&key);
        if result.is_err() {
            self.processes.discard_staging(key)?;
        }
        let prepared = match result {
            Ok(prepared) => prepared,
            Err(transfer::Failure::Secret(error)) => {
                let sent = self.secret_failure(work, error).await?;
                return Ok(ports.record_exit(sent));
            }
            Err(transfer::Failure::Agent(error)) => return Err(error),
            Err(transfer::Failure::Report { reason, retry }) => {
                let retry = retry && a.restarts < policy.restart_limit;
                let sent = self
                    .report(work, Phase::Failed, reason, retry, None)
                    .await?;
                return Ok(ports.record_exit(sent));
            }
        };
        // A transfer can outlast the original instruction. Recheck the
        // generation, intent and pins before handing off to the monitor.
        if !self.current(work).await? {
            self.processes.discard_staging(key)?;
            return Ok(false);
        }
        if let Some(lease) = prepared.lease {
            self.restores.insert(key, lease);
        }
        self.processes
            .start(work, prepared.executable, &self.config, prepared.secrets)?;
        Ok(false)
    }

    async fn current(&self, work: &Work) -> Result<bool, Error> {
        let poll = Poll {
            network_id: self.config.network_id,
            node_id: work.assignment.node_id,
            after: 0,
            world_recovery: true,
        };
        let current = self
            .client
            .read::<Assignments>(NODE_ASSIGNMENTS, &poll)
            .await?
            .output;
        self.validate(&current)?;
        Ok(
            current.generation >= self.processes.last_cursor()
                && current.assignments.contains(work),
        )
    }

    async fn secret_failure(&self, work: &Work, error: ApiError) -> Result<bool, Error> {
        // A stop, replacement or monitor claim during the request is not a
        // pre-spawn failure. A claimed generation needs an exit receipt.
        if !self.current(work).await? || self.processes.status(work)?.is_some() {
            return Ok(false);
        }
        let (reason, retry) = match error.code {
            ErrorCode::NotFound => {
                // Only an index crosses the bounded report field. Control
                // renders both names from the immutable template revision.
                let index = error.details["secret"].as_str().and_then(|missing| {
                    work.manifest
                        .secrets
                        .iter()
                        .position(|name| name == missing)
                });
                let reason = index.map_or_else(
                    || "secret_unavailable".into(),
                    |i| format!("missing_secret_{i}"),
                );
                (reason, false)
            }
            ErrorCode::Conflict if error.details["reason"] == "secret_rotated" => {
                ("secret_rotated".into(), true)
            }
            ErrorCode::Forbidden => ("secret_access_denied".into(), false),
            ErrorCode::Unavailable | ErrorCode::Internal => ("secret_unavailable".into(), true),
            _ => return Err(error.into()),
        };
        let retry = retry && work.assignment.restarts < self.config.supervision.restart_limit;
        self.report(work, Phase::Failed, &reason, retry, None).await
    }

    async fn report(
        &self,
        work: &Work,
        phase: Phase,
        reason: &str,
        restart: bool,
        outcome: Option<RuntimeOutcome>,
    ) -> Result<bool, Error> {
        let a = &work.assignment;
        let request = Report {
            network_id: self.config.network_id,
            node_id: a.node_id,
            instance_id: a.id,
            generation: a.generation,
            phase,
            map: if phase == Phase::Ready {
                work.manifest.map
            } else {
                None
            },
            reason: reason.into(),
            capacity: matches!(phase, Phase::Ready | Phase::Allocated)
                .then(|| work.manifest.capacity.clone()),
            outcome,
            restart,
        };
        let plan = self.client.plan(NODE_REPORT, &request).await?;
        let receipt = self
            .client
            .apply::<Transition>(NODE_REPORT, &request, plan.plan_id, None)
            .await?;
        info!(operation = %receipt.trace_id, instance = %a.id, generation = receipt.output.generation,
            template = %a.template_id, revision = a.revision,
            ?phase, reason, restart, "node transition");
        Ok(true)
    }
}

// Control keeps unacknowledged commands outstanding. Retry missing files
// on the next poll without interrupting supervision of other instances.
fn publish_arena(path: &std::path::Path, command: &atoll_control::ArenaCommand) {
    if runtime::arena_command(path) != Some(*command)
        && let Err(error) = local::publish(path, command)
    {
        warn!(instance = %command.instance_id, generation = command.generation,
            sequence = command.sequence, reason = ?error.kind(),
            "Arena command delivery failed, retrying on the next poll");
    }
}

fn publish_dev(path: &std::path::Path, command: &atoll_control::DevCommand) {
    if let Err(error) = local::publish(path, command) {
        warn!(instance = %command.instance_id, generation = command.generation,
            sequence = command.sequence, reason = ?error.kind(),
            "Development command delivery failed, retrying on the next poll");
    }
}

async fn commit<T: DeserializeOwned>(
    client: &Client,
    name: &str,
    input: &impl Serialize,
) -> Result<T, Error> {
    let plan = client.plan(name, input).await?;
    Ok(client.apply(name, input, plan.plan_id, None).await?.output)
}

#[cfg(test)]
mod tests {
    use super::*;

    mod ports;

    #[test]
    fn arena_delivery_retries_without_blocking_a_sibling() -> std::io::Result<()> {
        let root = tempfile::tempdir()?;
        let blocked = root.path().join("blocked");
        fs::create_dir(&blocked)?;
        let sibling = root.path().join("sibling");
        let command = atoll_control::ArenaCommand {
            instance_id: atoll_types::InstanceId::generate(),
            generation: 1,
            sequence: 1,
            action: atoll_control::ArenaAction::Create { revision: 1 },
        };
        let other = atoll_control::ArenaCommand {
            instance_id: atoll_types::InstanceId::generate(),
            ..command
        };
        publish_arena(&blocked, &command);
        assert_eq!(runtime::arena_command(&blocked), None);
        publish_arena(&sibling, &other);
        assert_eq!(runtime::arena_command(&sibling), Some(other));
        fs::remove_dir(&blocked)?;
        publish_arena(&blocked, &command);
        assert_eq!(runtime::arena_command(&blocked), Some(command));
        Ok(())
    }

    #[test]
    fn dev_delivery_retries_without_blocking_a_sibling() -> std::io::Result<()> {
        let root = tempfile::tempdir()?;
        let broken = root.path().join("broken");
        fs::create_dir(&broken)?;
        let other = root.path().join("other");
        let command = atoll_control::DevCommand {
            instance_id: atoll_types::InstanceId::generate(),
            generation: 1,
            sequence: 1,
            action: atoll_control::DevAction::Stop,
        };
        publish_dev(&broken, &command);
        assert_eq!(runtime::dev_command(&broken), None);
        publish_dev(&other, &command);
        assert_eq!(runtime::dev_command(&other), Some(command));
        fs::remove_dir(&broken)?;
        publish_dev(&broken, &command);
        assert_eq!(runtime::dev_command(&broken), Some(command));
        Ok(())
    }

    #[test]
    fn a_cache_that_is_still_written_holds_back_only_its_own_server()
    -> Result<(), Box<dyn std::error::Error>> {
        let root = tempfile::tempdir()?;
        installation(root.path())?;
        let identity = atoll_types::OperationId::generate().to_string();
        let mut agent = Agent::open_local("http://127.0.0.1:8080", root.path(), identity)?;
        let digest = atoll_store::BlobId::digest;
        let resources = serde_json::json!({"cpu_millis": 250, "memory_mib": 128});
        let work = || {
            serde_json::from_value::<Work>(serde_json::json!({
                "id": InstanceId::generate(), "group_id": atoll_types::GroupId::generate(),
                "node_id": NodeId::generate(), "generation": 1, "port": 25565, "intent": "run",
                "template_id": atoll_types::TemplateId::generate(), "revision": 1,
                "manifest": {
                    "runtime_digest": digest(b"runtime"),
                    "configuration": digest(b"configuration"), "protocol": 779,
                    "distro": "lobby", "capacity": {"players": 10},
                    "resources": {"steady": resources, "startup": resources}
                },
                "environment": "dev", "phase": "ready", "observed_at": Timestamp::now()
            }))
        };
        let (leaving, staying) = (work()?, work()?);
        let mut writing = Vec::new();
        for work in [&leaving, &staying] {
            let lock = Arc::new(tokio::sync::Mutex::new(()));
            writing.push(lock.clone().try_lock_owned()?);
            let key = (work.assignment.id, work.assignment.generation);
            agent.staging.insert(key, lock);
        }
        let assigned = [staying];
        let fenced = agent.withdraw_reloads(&assigned);
        assert_eq!(fenced, HashSet::from([leaving.assignment.id]));
        // The canceled task has ended. Its server can start again at once.
        drop(writing.remove(0));
        assert!(agent.withdraw_reloads(&assigned).is_empty());
        let left: Vec<_> = agent.staging.keys().map(|(id, _)| *id).collect();
        assert_eq!(left, [assigned[0].assignment.id]);
        Ok(())
    }

    fn installation(dir: &Path) -> std::io::Result<()> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
        }
        fs::write(
            dir.join("node.toml"),
            format!(
                "network_id = '{}'\nnode_id = '{}'\nenvironment = 'dev'",
                NetworkId::generate(),
                NodeId::generate()
            ),
        )?;
        File::create_new(dir.join("forwarding.secret"))?;
        Ok(())
    }

    #[test]
    fn integrated_node_allows_only_loopback_and_keeps_a_distinct_binding() -> Result<(), Error> {
        let root = tempfile::tempdir()?;
        let dir = root.path();
        installation(dir)?;
        let identity = atoll_types::OperationId::generate().to_string();
        let local = |control: &str| Agent::open_local(control, dir, identity.clone());
        assert!(matches!(
            local("https://control.example.invalid"),
            Err(Error::Config)
        ));
        let origin = |port| format!("http://{}:{port}", std::net::Ipv4Addr::LOCALHOST);
        drop(local(&origin(8080))?);
        drop(local(&origin(8081))?);
        assert!(matches!(
            Agent::open(&origin(8081), dir, identity, None),
            Err(Error::Config)
        ));
        Ok(())
    }

    #[test]
    fn retries_double_and_saturate() {
        let policy = Policy::default();
        for (retry, seconds) in [(0, 0), (1, 1), (2, 2), (3, 4), (7, 60), (8, 60)] {
            assert_eq!(policy.delay(retry), Duration::from_secs(seconds));
        }
    }
}
