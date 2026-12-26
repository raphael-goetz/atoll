//! The build projects of a host as players and the build operations use them:
//! opens worlds on demand, lets builders in and out, runs their edits and
//! closes a world some time after the last visit.

mod runs;
mod visits;

use std::{
    collections::{HashMap, HashSet},
    net::SocketAddr,
    path::PathBuf,
    pin::Pin,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use atoll_ops::{
    Principal,
    build::{ProjectRef, RUN_TOPIC, RunRequest},
};
use atoll_pumpkin::{ForwardingConfig, WandClick};
use atoll_store::{EventStream, ReadTransaction, Storage, Store};
use atoll_types::{ApiError, ErrorCode, GroupId, InstanceId, OperationId};
use atoll_world::{MapAction, MapStore};
use serde_json::Value;
use tokio::{sync::watch, task::spawn_blocking, time::sleep};
use uuid::Uuid;

use self::{runs::Run, visits::Guest};
use crate::{Error, Hosting, Physics, Project, Slots, UnsavedReason, edit::EditError};

/// A world without visitors, edits and prepared runs is saved and closed
/// after this time.
const GRACE: Duration = Duration::from_secs(60);
/// Worlds that may be open at the same time. Each is a whole engine in the
/// process that also runs the proxy and the API.
const MAX_OPEN: usize = 8;
/// A world is published this often while somebody uses it.
const INTERVAL: Duration = Duration::from_secs(300);
/// How long a stopping host waits for a world that is still in use, and then
/// for its running edit, before it saves the world as it is.
const PATIENCE: Duration = Duration::from_secs(30);
/// Players in one build world.
const CAPACITY: u32 = 32;

/// What a boxed asynchronous call of [`Players`] returns.
pub type Pending<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// The players of the network, as the proxy and the account system know them.
pub trait Players: Send + Sync + 'static {
    /// The staff account behind an authenticated player, with its rights on
    /// this network. Blocks. An error means that there is none.
    fn builder(&self, player: Uuid) -> Result<Principal, ApiError>;

    /// Move a player to a build world and wait for the arrival. The world may
    /// have been announced a moment ago.
    fn send(&self, player: Uuid, server: InstanceId) -> Pending<'_, bool>;

    /// Move a player back to a lobby and wait for the arrival.
    fn home(&self, player: Uuid) -> Pending<'_, bool>;

    /// Show a player a message. It may be lost if they just left.
    fn tell(&self, player: Uuid, text: String);

    /// Enter what a builder did in the game into the audit log. Blocks.
    fn record(&self, builder: &Principal, event: GameEvent) -> Result<(), ApiError>;
}

/// Something a builder did in the game, for the audit log. Blocks placed by
/// hand are none of these.
#[derive(Clone, Debug)]
pub struct GameEvent {
    /// Name of the operation that does the same through the API, or
    /// `build.open`.
    pub operation: &'static str,
    /// The project.
    pub project: ProjectRef,
    /// Kind, box, counts and result. Holds nothing that a person wrote.
    pub details: Value,
    /// Why it had no effect, if it had none.
    pub error: Option<ErrorCode>,
}

/// A project whose world this host could not save.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UnsavedProject {
    /// Name of the map.
    pub name: String,
    /// Its branch.
    pub branch: String,
    /// Folder with the world, as far as it is known.
    pub folder: PathBuf,
    /// What went wrong.
    pub reason: UnsavedReason,
}

/// What the host decides about its build worlds.
#[derive(Clone)]
pub struct Settings {
    /// Folder for the open worlds. Nothing else may use it.
    pub root: PathBuf,
    /// Scope of the network the players are on, such as `network:<id>`.
    pub scope: String,
    /// How the proxy forwards logins. Without it, players join directly.
    pub forwarding: Option<ForwardingConfig>,
}

/// An open build world that the proxy can send players to.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HostedServer {
    /// Group of its own, for routing and sanctions.
    pub group: GroupId,
    /// Stable for a project as long as this host runs.
    pub instance: InstanceId,
    /// Rises whenever the world opens again.
    pub generation: u64,
    /// Loopback Java listener.
    pub address: SocketAddr,
    /// Players it takes.
    pub capacity: u32,
}

/// Times that only tests change.
#[derive(Clone, Copy)]
pub(crate) struct Timing {
    pub(crate) interval: Duration,
    pub(crate) patience: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            interval: INTERVAL,
            patience: PATIENCE,
        }
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
struct Key {
    scope: String,
    project: ProjectRef,
}

struct Entry {
    project: Project,
    group: GroupId,
    instance: InstanceId,
    /// Generation and address, once it was open.
    open: Option<(u64, SocketAddr)>,
    generation: u64,
    /// Since when only visitors are in it.
    unattended: Option<Instant>,
    /// Scope and account whose plan, export or edit opened it, until an edit
    /// starts or somebody enters.
    planned: Option<(String, String)>,
}

/// All build projects of one host. The host must own the store alone: it takes
/// over the worlds that an earlier host left behind.
pub struct BuildNetwork {
    store: Store,
    settings: Settings,
    players: Arc<dyn Players>,
    own: Weak<Self>,
    projects: Mutex<HashMap<Key, Entry>>,
    guests: Mutex<HashMap<Uuid, Guest>>,
    runs: Mutex<HashMap<OperationId, Run>>,
    servers: watch::Sender<Vec<HostedServer>>,
    slots: Slots,
    timing: Timing,
    /// Whether nothing starts edits any more.
    stopping: AtomicBool,
}

/// Ends the admission of edits with the task that starts them.
struct Serving(Arc<BuildNetwork>);

impl Drop for Serving {
    fn drop(&mut self) {
        self.0.refuse();
    }
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl BuildNetwork {
    /// Build worlds open on the first visit or edit. Blocks for a moment: the
    /// branches that a killed host left claimed are free again afterwards,
    /// apart from those whose last save has not finished.
    pub fn new(
        store: Store,
        settings: Settings,
        players: Arc<dyn Players>,
    ) -> Result<Arc<Self>, Error> {
        Self::timed(store, settings, players, Timing::default())
    }

    pub(crate) fn timed(
        store: Store,
        settings: Settings,
        players: Arc<dyn Players>,
        timing: Timing,
    ) -> Result<Arc<Self>, Error> {
        for (map, branch, generation) in
            MapStore::new(store.clone()).retire_writers(&settings.scope)?
        {
            tracing::warn!(
                %map,
                branch,
                generation,
                "an earlier host did not save this build world, it continues from its last revision"
            );
        }
        Ok(Arc::new_cyclic(|own| Self {
            store,
            settings,
            players,
            own: own.clone(),
            projects: Mutex::default(),
            guests: Mutex::default(),
            runs: Mutex::default(),
            servers: watch::Sender::default(),
            slots: Slots::new(MAX_OPEN),
            timing,
            stopping: AtomicBool::new(false),
        }))
    }

    /// The open worlds, for the proxy's directory.
    pub fn servers(&self) -> watch::Receiver<Vec<HostedServer>> {
        self.servers.subscribe()
    }

    /// Check that the caller may read a project.
    fn readable(&self, caller: &Principal, project: &ProjectRef) -> Result<(), Error> {
        if !caller.allows("maps.read") {
            return Err(Error::Forbidden);
        }
        let maps = MapStore::new(self.store.clone());
        self.store.read(|tx| {
            Ok(maps.authorize_branch(
                tx,
                &caller.scope,
                project.map,
                &project.branch,
                &caller.id,
                MapAction::Read,
            )?)
        })?;
        Ok(())
    }

    /// Whether the caller may build in a project, apart from its regions.
    fn builds(&self, caller: &Principal, project: &ProjectRef) -> Result<bool, Error> {
        let maps = MapStore::new(self.store.clone());
        Ok(caller.allows("maps.write")
            && self.store.read(|tx| {
                Ok(maps.edits_world(tx, &caller.scope, project.map, &project.branch, &caller.id)?)
            })?)
    }

    /// A project that the caller may read, open or not.
    pub(crate) fn project(
        &self,
        caller: &Principal,
        project: &ProjectRef,
    ) -> Result<Project, Error> {
        self.readable(caller, project)?;
        let key = Key {
            scope: caller.scope.clone(),
            project: project.clone(),
        };
        let mut projects = locked(&self.projects);
        let entry = projects.entry(key).or_insert_with_key(|key| {
            let host = self.own.clone();
            Entry {
                project: Project::hosted(
                    self.store.clone(),
                    self.settings.root.clone(),
                    key.scope.clone(),
                    key.project.map,
                    key.project.branch.clone(),
                    Physics::default(),
                    GRACE,
                    Hosting {
                        forwarding: self.settings.forwarding.clone(),
                        wand: Some(Arc::new(move |click: WandClick| {
                            if let Some(host) = host.upgrade() {
                                host.clicked(click);
                            }
                        })),
                        sole: true,
                        slots: Some(self.slots.clone()),
                    },
                ),
                group: GroupId::generate(),
                instance: InstanceId::generate(),
                open: None,
                generation: 0,
                unattended: None,
                planned: None,
            }
        });
        Ok(entry.project.clone())
    }

    /// Note where an open world listens. Returns the name of its server.
    fn opened(&self, key: &Key, address: SocketAddr) -> Option<InstanceId> {
        let instance = {
            let mut projects = locked(&self.projects);
            let entry = projects.get_mut(key)?;
            if entry.open.is_none_or(|(_, known)| known != address) {
                entry.generation += 1;
                entry.open = Some((entry.generation, address));
            }
            entry.instance
        };
        self.announce();
        Some(instance)
    }

    fn announce(&self) {
        // Read under the lock of the channel, so that the last word is right.
        self.servers.send_if_modified(|servers| {
            let next: Vec<_> = locked(&self.projects)
                .values()
                .filter_map(|entry| {
                    let (generation, address) = entry.open?;
                    Some(HostedServer {
                        group: entry.group,
                        instance: entry.instance,
                        generation,
                        address,
                        capacity: CAPACITY,
                    })
                })
                .collect();
            let changed = *servers != next;
            *servers = next;
            changed
        });
    }

    /// Start admitted runs, notice players who left and close idle worlds.
    /// Ends only if the store closes. Run it once, before the first request.
    /// Once it has ended or was dropped, the host takes no more edits.
    pub async fn serve(self: Arc<Self>) -> Result<(), Error> {
        let _serving = Serving(self.clone());
        let mut events = self
            .store
            .subscribe_from(self.store.read(|tx| tx.outbox_tail())?);
        let host = self.clone();
        let admitted = async move {
            while let Some(event) = events.recv().await? {
                if event.topic == RUN_TOPIC
                    && let Ok(RunRequest { run }) = serde_json::from_value(event.payload)
                {
                    host.start(run);
                }
            }
            Ok::<_, Error>(())
        };
        tokio::select! {
            result = admitted => result,
            () = self.tidy() => Ok(()),
        }
    }

    async fn tidy(&self) {
        let mut second = 0_u32;
        loop {
            sleep(Duration::from_secs(1)).await;
            self.dismiss();
            self.expire();
            second = second.wrapping_add(1);
            if second.is_multiple_of(5) {
                let now = Instant::now();
                self.save_due(now, self.timing.interval).await;
                self.send_visitors_home(now, GRACE);
                self.close_idle(Some(now)).await;
            }
        }
    }

    fn known(&self) -> Vec<(Key, Project)> {
        locked(&self.projects)
            .iter()
            .map(|(key, entry)| (key.clone(), entry.project.clone()))
            .collect()
    }

    /// Publish the worlds whose last save is older than the interval.
    pub(crate) async fn save_due(&self, now: Instant, interval: Duration) {
        for (key, project) in self.known() {
            let (map, branch) = (key.project.map, &key.project.branch);
            match project.save_if_due(now, interval).await {
                Ok(None) => {}
                Ok(Some(revision)) => {
                    tracing::info!(%map, branch, %revision, "saved an open build world");
                }
                Err(error) => {
                    tracing::error!(%map, branch, %error, "an open build world could not be saved");
                    let text = crowded(&error).unwrap_or_else(|| {
                        "This project could not be saved just now. It is tried again in five minutes, or with /build save".into()
                    });
                    for player in self.players_in(&key) {
                        self.players.tell(player, text.clone());
                    }
                }
            }
        }
    }

    /// Visitors do not keep a world open. When the last builder has been gone
    /// for the grace period, they read so once and go back to a lobby. The
    /// moves go on by themselves, because a lobby can take its time. Who could
    /// not be moved is tried again with the next call.
    pub(crate) fn send_visitors_home(&self, now: Instant, grace: Duration) {
        let mut attended: HashMap<Key, bool> = HashMap::new();
        for guest in locked(&self.guests).values() {
            *attended.entry(guest.key.clone()).or_default() |= guest.builds();
        }
        let mut left = Vec::new();
        for (key, entry) in locked(&self.projects).iter_mut() {
            if attended.get(key) != Some(&false) {
                entry.unattended = None;
            } else if now.saturating_duration_since(*entry.unattended.get_or_insert(now)) >= grace {
                left.push((key.clone(), entry.project.clone()));
            }
        }
        for guest in locked(&self.guests).values_mut() {
            guest.told &= attended.get(&guest.key) == Some(&false);
        }
        for (key, project) in left {
            self.empty(key, project, grace);
        }
    }

    /// Whether only visitors have been in a project for a while.
    fn is_unattended(&self, key: &Key) -> bool {
        locked(&self.projects)
            .get(key)
            .is_some_and(|entry| entry.unattended.is_some())
    }

    /// Save and close the worlds that nobody uses. When the host stops, there
    /// is no `now`, and none of them gets a grace period.
    async fn close_idle(&self, now: Option<Instant>) {
        for (key, project) in self.known() {
            let (map, branch) = (key.project.map, &key.project.branch);
            let closed = match now {
                Some(now) => project.evict_idle(now).await,
                None => project.close().await,
            };
            match closed {
                Ok(None) | Err(Error::Unavailable) => {}
                Ok(Some(revision)) => {
                    tracing::info!(%map, branch, %revision, "saved and closed a build world");
                }
                Err(error) => {
                    tracing::error!(%map, branch, %error, "a build world could not be saved");
                }
            }
            // Somebody may have opened it again since.
            if !project.is_open().await
                && let Some(entry) = locked(&self.projects).get_mut(&key)
            {
                entry.open = None;
                entry.planned = None;
            }
        }
        self.announce();
    }

    /// Take no more work: running edits are cancelled and taken back, and
    /// those that wait for their start are dropped. Happens by itself when
    /// [`Self::serve`] ends, because nothing starts an edit any more.
    fn refuse(&self) {
        self.stopping.store(true, Ordering::SeqCst);
        self.cancel_all();
        self.forget_waiting();
    }

    fn is_stopping(&self) -> bool {
        self.stopping.load(Ordering::SeqCst)
    }

    /// Save and close every world. Call it when no player can be connected
    /// any more and [`Self::serve`] has ended. Running edits are cancelled and
    /// taken back, and no new ones begin. A world that is still in use after
    /// half a minute is saved as it is.
    ///
    /// # Errors
    ///
    /// The projects whose last work could not be saved since this host started
    /// and that nobody has given up. All of them stay closed until
    /// [`MapStore::abandon_session`].
    pub async fn close(&self) -> Result<(), Vec<UnsavedProject>> {
        self.refuse();
        let end = Instant::now() + self.timing.patience;
        loop {
            self.dismiss_all();
            self.close_idle(None).await;
            if !self.any_open().await || Instant::now() >= end {
                break;
            }
            sleep(Duration::from_millis(500)).await;
        }
        let mut unnoted = HashSet::new();
        for (key, project) in self.known() {
            if let Err(error) = project.let_go(self.timing.patience).await {
                let (map, branch) = (key.project.map, &key.project.branch);
                tracing::error!(%map, branch, %error, "a build world could not be given up");
                unnoted.insert(key);
            }
        }
        let unsaved = self.unsaved(&unnoted).await;
        if unsaved.is_empty() {
            Ok(())
        } else {
            Err(unsaved)
        }
    }

    async fn any_open(&self) -> bool {
        for (_, project) in self.known() {
            if project.is_open().await {
                return true;
            }
        }
        false
    }

    /// The projects that failed here and wait for a decision. The store could
    /// not note this for the `unnoted` ones.
    async fn unsaved(&self, unnoted: &HashSet<Key>) -> Vec<UnsavedProject> {
        let mut unsaved = Vec::new();
        for (key, project) in self.known() {
            let Some(reason) = project.failure().await else {
                continue;
            };
            let note = project.unsaved().await;
            // Without a note, an operator has given the session up. If the
            // store cannot tell, the failure counts.
            if matches!(note, Ok(None)) && !unnoted.contains(&key) {
                continue;
            }
            let folder = match note {
                Ok(Some(note)) => self.settings.root.join(note.folder),
                _ => self.settings.root.clone(),
            };
            let (maps, scope, map) = (
                MapStore::new(self.store.clone()),
                key.scope,
                key.project.map,
            );
            let name = spawn_blocking(move || maps.get(&scope, map))
                .await
                .ok()
                .and_then(Result::ok)
                .map_or_else(|| map.to_string(), |map| map.name);
            unsaved.push(UnsavedProject {
                name,
                branch: key.project.branch,
                folder,
                reason,
            });
        }
        unsaved
    }
}

/// What a caller of an operation learns about a failure.
fn api_error(error: Error) -> ApiError {
    let code = match error {
        Error::World(error) => return error.into(),
        Error::Index(error) => return error.into(),
        Error::Forbidden | Error::Edit(EditError::Forbidden) => ErrorCode::Forbidden,
        Error::Edit(EditError::Stale) | Error::Busy | Error::Cancelled | Error::WorldFull => {
            ErrorCode::Conflict
        }
        Error::Edit(_) | Error::Block => ErrorCode::InvalidInput,
        Error::NoSuchEdit => ErrorCode::NotFound,
        Error::Full { .. }
        | Error::Unsaved
        | Error::Unavailable
        | Error::Recovery
        | Error::Audit
        | Error::Slow => ErrorCode::Unavailable,
        Error::RolledBack { .. } | Error::Unrecorded(_) => ErrorCode::Internal,
        _ => {
            tracing::error!(%error, "a build world failed");
            return ApiError::new(ErrorCode::Internal, "The build world failed");
        }
    };
    ApiError::new(code, sentence(&error.to_string()))
}

/// What builders read when one chunk keeps the whole project from being saved.
/// Trying again changes nothing there, so they need the place.
fn crowded(error: &Error) -> Option<String> {
    let Error::World(error) = error else {
        return None;
    };
    let [x, z] = error.chunk()?.map(|at| i64::from(at) * 16);
    Some(format!(
        "This project cannot be saved because of one chunk, between x {x} and {} and z {z} and {}. It holds too much, for example filled containers, or is damaged. Take some of it out and type /build save",
        x + 15,
        z + 15,
    ))
}

/// An error text as a sentence without its full stop.
fn sentence(text: &str) -> String {
    let mut letters = text.chars();
    match letters.next() {
        Some(first) => first.to_uppercase().chain(letters).collect(),
        None => String::new(),
    }
}
