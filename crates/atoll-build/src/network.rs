//! The build projects of a host as players and the build operations use them:
//! opens worlds on demand, lets builders in and out, runs their edits and
//! closes a world some time after the last visit.

mod runs;
mod visits;

use std::{
    collections::HashMap,
    net::SocketAddr,
    path::PathBuf,
    pin::Pin,
    sync::{Arc, Mutex, MutexGuard, PoisonError, Weak},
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
use crate::{Error, Hosting, Physics, Project, Slots, edit::EditError};

/// A world without visitors, edits and prepared runs is saved and closed
/// after this time.
const GRACE: Duration = Duration::from_secs(60);
/// Worlds that may be open at the same time. Each is a whole engine in the
/// process that also runs the proxy and the API.
const MAX_OPEN: usize = 8;
/// A world is published this often while somebody uses it.
const INTERVAL: Duration = Duration::from_secs(300);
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
    /// Whether its last save failed.
    unsaved: bool,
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
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl BuildNetwork {
    /// Build worlds open on the first visit or edit.
    pub fn new(store: Store, settings: Settings, players: Arc<dyn Players>) -> Arc<Self> {
        Arc::new_cyclic(|own| Self {
            store,
            settings,
            players,
            own: own.clone(),
            projects: Mutex::default(),
            guests: Mutex::default(),
            runs: Mutex::default(),
            servers: watch::Sender::default(),
            slots: Slots::new(MAX_OPEN),
        })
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
                unsaved: false,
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
    pub async fn serve(self: Arc<Self>) -> Result<(), Error> {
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
                self.save_due(now, INTERVAL).await;
                self.send_visitors_home(now, GRACE).await;
                self.close_idle(now).await;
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
                    for player in self.players_in(&key) {
                        self.players.tell(
                            player,
                            "This project could not be saved just now. It is tried again in five minutes, or with /build save".into(),
                        );
                    }
                }
            }
        }
    }

    /// Visitors do not keep a world open. When the last builder has been gone
    /// for the grace period, they go back to a lobby.
    pub(crate) async fn send_visitors_home(&self, now: Instant, grace: Duration) {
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
        for (key, project) in left {
            for player in self.players_in(&key) {
                self.players.tell(
                    player,
                    "The last builder has left, so this project closes".into(),
                );
                self.send_home(player).await;
            }
            // The grace period is over already, so close it with the next poll.
            if let Err(error) = project
                .evict_idle(now.checked_sub(grace).unwrap_or(now))
                .await
            {
                tracing::debug!(%error, "a project without builders is not closed yet");
            }
        }
    }

    /// Note a project whose last save failed.
    fn lost(&self, key: &Key) {
        if let Some(entry) = locked(&self.projects).get_mut(key) {
            entry.unsaved = true;
        }
    }

    async fn close_idle(&self, now: Instant) {
        for (key, project) in self.known() {
            let (map, branch) = (key.project.map, &key.project.branch);
            match project.evict_idle(now).await {
                Ok(None) => continue,
                Ok(Some(revision)) => {
                    tracing::info!(%map, branch, %revision, "saved and closed a build world");
                }
                Err(Error::Unavailable) => {}
                Err(error) => {
                    tracing::error!(%map, branch, %error, "a build world could not be saved");
                    if !project.is_open().await {
                        self.lost(&key);
                    }
                }
            }
            // Somebody may have opened it again since.
            if !project.is_open().await
                && let Some(entry) = locked(&self.projects).get_mut(&key)
            {
                entry.open = None;
            }
        }
        self.announce();
    }

    /// Save and close every world. Call it when no player can be connected
    /// any more and [`Self::serve`] has ended. Running edits are cancelled and
    /// taken back.
    ///
    /// # Errors
    ///
    /// The projects whose last save failed since this host started and that
    /// nobody has given up, and those that could not be closed in time. All of
    /// them stay closed until [`MapStore::abandon_session`].
    pub async fn close(&self) -> Result<(), Vec<UnsavedProject>> {
        self.cancel_all();
        for _ in 0..60 {
            locked(&self.guests).clear();
            self.forget_waiting();
            let now = Instant::now();
            self.close_idle(now).await;
            self.close_idle(now + GRACE).await;
            if self.servers.borrow().is_empty() && !self.any_open().await {
                break;
            }
            sleep(Duration::from_millis(500)).await;
        }
        for (key, project) in self.known() {
            let (map, branch) = (key.project.map, &key.project.branch);
            match project.give_up().await {
                Ok(None) => {}
                Ok(Some(folder)) => {
                    tracing::error!(%map, branch, folder, "a build world could not be closed in time");
                    self.lost(&key);
                }
                Err(error) => {
                    tracing::error!(%map, branch, %error, "a build world could not be given up");
                    self.lost(&key);
                }
            }
        }
        let unsaved = self.unsaved().await;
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

    async fn unsaved(&self) -> Vec<UnsavedProject> {
        let mut unsaved = Vec::new();
        for (key, project) in self.known() {
            let failed = locked(&self.projects)
                .get(&key)
                .is_some_and(|entry| entry.unsaved);
            let note = project.unsaved().await;
            // Without a note, an operator has given the session up. If the
            // store cannot tell, the failure counts.
            let lost = failed && !matches!(note, Ok(None));
            if !lost && !project.is_open().await {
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
        Error::Full { .. } | Error::Unsaved | Error::Unavailable | Error::Recovery => {
            ErrorCode::Unavailable
        }
        Error::RolledBack { .. } | Error::Unrecorded(_) => ErrorCode::Internal,
        _ => {
            tracing::error!(%error, "a build world failed");
            return ApiError::new(ErrorCode::Internal, "The build world failed");
        }
    };
    ApiError::new(code, sentence(&error.to_string()))
}

/// An error text as a sentence without its full stop.
fn sentence(text: &str) -> String {
    let mut letters = text.chars();
    match letters.next() {
        Some(first) => first.to_uppercase().chain(letters).collect(),
        None => String::new(),
    }
}
