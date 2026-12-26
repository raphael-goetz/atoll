use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use atoll_ops::Principal;
use atoll_pumpkin::{
    Distro, Engine, EngineConfig, ForwardingConfig, RunningEngine, SaveOutcome, WandListener,
    WorldKind,
};
use atoll_store::{BlobId, Storage, Store, edits::EditHistory};
use atoll_world::{
    Generator, MapAction, MapId, MapStore, UnsavedSession, Workspace, drop_old_checkpoints,
};
use tokio::{
    sync::{Mutex as AsyncMutex, OwnedSemaphorePermit, Semaphore},
    task::spawn_blocking,
    time::timeout,
};
use uuid::Uuid;

use crate::{
    Access, Edit, Error, Physics, Result, Visit,
    bulk::{Bulk, Pause},
    edit::Limits,
    furniture::Furniture,
    journal,
};

/// How long a running world may take to write a checkpoint. One of the largest
/// size takes a part of this.
const CHECKPOINT: Duration = Duration::from_secs(120);

/// Why this host closed a project without a revision of its last work.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UnsavedReason {
    /// Its last save was tried and failed.
    SaveFailed,
    /// Something still used the world when the host stopped, and a save with
    /// the world open failed too.
    StillInUse,
}

pub(super) type Roster = Mutex<HashMap<Uuid, Arc<Access>>>;

pub(super) fn lock(roster: &Roster) -> MutexGuard<'_, HashMap<Uuid, Arc<Access>>> {
    roster.lock().unwrap_or_else(PoisonError::into_inner)
}

/// How the players of a project reach it.
#[derive(Clone, Default)]
pub struct Hosting {
    /// Accept only logins that the proxy forwards. Without it, the engine
    /// authenticates players itself.
    pub forwarding: Option<ForwardingConfig>,
    /// Receives the clicks with the selection wand.
    pub wand: Option<Arc<WandListener>>,
    /// This process is the only host of the store. A world that is still
    /// claimed when it opens here was left by a host that was killed. The
    /// claim is taken over, and the project continues from its last saved
    /// revision. The files of the lost session stay in its folder. A session
    /// whose last save failed is not taken over: the project answers
    /// [`Error::Unsaved`] until an operator has given that session up.
    pub sole: bool,
    /// Worlds that may be open at the same time in this process, shared by its
    /// projects. Without it, nothing limits them.
    pub slots: Option<Slots>,
}

/// How many build worlds may be open at the same time.
#[derive(Clone)]
pub struct Slots {
    limit: usize,
    free: Arc<Semaphore>,
}

impl Slots {
    /// Allow this many open worlds.
    pub fn new(limit: usize) -> Self {
        Self {
            limit,
            free: Arc::new(Semaphore::new(limit)),
        }
    }

    fn take(&self) -> Result<OwnedSemaphorePermit> {
        self.free
            .clone()
            .try_acquire_owned()
            .map_err(|_| Error::Full { limit: self.limit })
    }
}

/// One project branch owned by this host. Share clones between visitors.
/// Other branches have separate engines and idle clocks.
#[derive(Clone)]
pub struct Project {
    config: Arc<Config>,
    state: Arc<AsyncMutex<State>>,
}

struct Config {
    store: Store,
    root: PathBuf,
    scope: String,
    map: MapId,
    branch: String,
    grace: Duration,
    physics: Physics,
    hosting: Hosting,
    failed_loads: AtomicU64,
}

enum State {
    Cold,
    Live(Box<Loaded>),
    Failed(UnsavedReason),
}

/// What keeps a world from closing: handles of visits, edits and prepared
/// runs, or players that the engine lists.
#[derive(Clone, Copy, Debug)]
struct Held {
    handles: usize,
    players: usize,
}

struct Loaded {
    workspace: Workspace,
    root: PathBuf,
    engine: Arc<RunningEngine>,
    roster: Arc<Roster>,
    bulk: Arc<Bulk>,
    furniture: Option<Arc<Furniture>>,
    idle: Option<Instant>,
    /// Revision that the last save of this session made, or its base.
    head: BlobId,
    /// When it was opened, saved or last tried to.
    saved: Instant,
    _slot: Option<OwnedSemaphorePermit>,
}

impl Project {
    /// Configure an existing branch. Only the trusted host chooses root.
    pub fn new(
        store: Store,
        root: PathBuf,
        scope: String,
        map: MapId,
        branch: String,
        physics: Physics,
        grace: Duration,
    ) -> Self {
        let hosting = Hosting::default();
        Self::hosted(store, root, scope, map, branch, physics, grace, hosting)
    }

    /// Configure an existing branch for players who come through a proxy.
    #[expect(clippy::too_many_arguments, reason = "one more than `new`")]
    pub fn hosted(
        store: Store,
        root: PathBuf,
        scope: String,
        map: MapId,
        branch: String,
        physics: Physics,
        grace: Duration,
        hosting: Hosting,
    ) -> Self {
        Self {
            config: Arc::new(Config {
                store,
                root,
                scope,
                map,
                branch,
                physics,
                grace,
                hosting,
                failed_loads: AtomicU64::default(),
            }),
            state: Arc::new(AsyncMutex::new(State::Cold)),
        }
    }

    /// Remember the attempt before waiting on the state lock, including
    /// when a plan first waits to find out whether the world is open.
    pub(crate) fn failed_loads(&self) -> u64 {
        self.config.failed_loads.load(Ordering::Acquire)
    }

    /// Issue a visit to an authenticated account and its verified Java UUID.
    /// Cancelling a waiter cannot cancel a shared load. If it fails, a sole
    /// host retries only for requests made after the failure.
    pub async fn visit(&self, principal: Principal, id: Uuid) -> Result<Visit> {
        let project = self.clone();
        let seen = self.failed_loads();
        tokio::spawn(async move { project.join(principal, id, seen).await }).await?
    }

    /// Edit without a visit, for a caller who is not in the world. The world
    /// stays open until the handle is dropped.
    pub async fn edit(&self, principal: Principal) -> Result<Edit> {
        self.edit_after(principal, self.failed_loads()).await
    }

    pub(crate) async fn edit_after(&self, principal: Principal, seen: u64) -> Result<Edit> {
        let project = self.clone();
        tokio::spawn(async move {
            let mut state = project.state.clone().lock_owned().await;
            let (session, access) = project.admit(&mut state, principal, seen).await?;
            access.edit()?;
            session.idle = None;
            Ok(Edit {
                engine: session.engine.clone(),
                access,
                bulk: session.bulk.clone(),
            })
        })
        .await?
    }

    async fn join(self, principal: Principal, id: Uuid, seen: u64) -> Result<Visit> {
        let mut state = self.state.lock().await;
        let (session, access) = self.admit(&mut state, principal, seen).await?;
        let mut roster = lock(&session.roster);
        if roster.contains_key(&id) || session.engine.online_players().iter().any(|p| p.uuid == id)
        {
            return Err(Error::Busy);
        }
        roster.insert(id, access.clone());
        session.idle = None;
        Ok(Visit {
            engine: session.engine.clone(),
            id,
            roster: session.roster.clone(),
            access,
            bulk: session.bulk.clone(),
            furniture: session.furniture.clone(),
        })
    }

    /// Check the actor's right to read the branch, open it if it is closed and
    /// resolve what they may do in it.
    async fn admit<'a>(
        &self,
        state: &'a mut State,
        principal: Principal,
        seen: u64,
    ) -> Result<(&'a mut Loaded, Arc<Access>)> {
        let config = self.config.clone();
        let principal = spawn_blocking(move || {
            if principal.scope != config.scope || !principal.allows("maps.read") {
                return Err(Error::Forbidden);
            }
            let maps = MapStore::new(config.store.clone());
            config
                .store
                .read(|tx| {
                    Ok(maps.authorize_branch(
                        tx,
                        &config.scope,
                        config.map,
                        &config.branch,
                        &principal.id,
                        MapAction::Read,
                    )?)
                })
                .map_err(|_| Error::Forbidden)?;
            Ok(principal)
        })
        .await??;
        // Who waited for a load that failed shares its failure, unless a later
        // request has opened the world meanwhile.
        if seen != self.failed_loads() && !matches!(*state, State::Live(_)) {
            return Err(Error::Unavailable);
        }
        if matches!(*state, State::Failed(_)) && self.config.hosting.sole {
            // An operator may have given the lost session up meanwhile.
            self.config.unsaved().await?;
            *state = State::Cold;
        }
        if matches!(*state, State::Cold) {
            *state = State::Failed(UnsavedReason::SaveFailed);
            match self.config.open().await {
                Ok(session) => *state = State::Live(Box::new(session)),
                Err(error) => {
                    // Nothing was changed yet, so a host that takes over
                    // claims can try again. So can every host after a
                    // refusal for want of room, which claimed nothing.
                    if self.config.hosting.sole || matches!(error, Error::Full { .. }) {
                        // Capacity and recovery refusals did not start a
                        // world. Keep their specific advice for every caller.
                        if !matches!(error, Error::Full { .. } | Error::Unsaved) {
                            self.config.failed_loads.fetch_add(1, Ordering::Release);
                        }
                        *state = State::Cold;
                    }
                    return Err(error);
                }
            }
        }
        let State::Live(session) = state else {
            return Err(Error::Unavailable);
        };
        let workspace = session.workspace.clone();
        let config = self.config.clone();
        let access = spawn_blocking(move || {
            let maps = MapStore::new(config.store.clone());
            let grant = maps.workspace_grant(&workspace, &principal.id)?;
            let access = Arc::new(Access {
                store: config.store.clone(),
                principal,
                grant,
                physics: config.physics,
            });
            access.role().ok_or(Error::Forbidden)?;
            Ok::<_, Error>(access)
        })
        .await??;
        Ok((&mut **session, access))
    }

    /// Whether the world is loaded. Waits for an opening or a save.
    pub async fn is_open(&self) -> bool {
        matches!(*self.state.lock().await, State::Live(_))
    }

    /// Poll the host's monotonic clock. The grace period begins after the
    /// final player, pending login and outstanding edit have all gone away.
    /// Success returns the published branch revision only after the save.
    pub async fn evict_idle(&self, now: Instant) -> Result<Option<BlobId>> {
        self.evict(Some(now)).await
    }

    /// Save and close the world of a host that stops. There is no grace period,
    /// and players whom only the engine still lists are disconnected.
    pub(crate) async fn close(&self) -> Result<Option<BlobId>> {
        self.evict(None).await
    }

    async fn evict(&self, now: Option<Instant>) -> Result<Option<BlobId>> {
        let project = self.clone();
        tokio::spawn(async move {
            let mut state = project.state.lock().await;
            let State::Live(session) = &mut *state else {
                return match *state {
                    State::Cold => Ok(None),
                    _ => Err(Error::Unavailable),
                };
            };
            let held = session.held();
            if held.handles > 0 || (held.players > 0 && now.is_some()) {
                session.idle = None;
                project.config.explain(held, now.is_none());
                return Ok(None);
            }
            if let Some(now) = now
                && now.saturating_duration_since(*session.idle.get_or_insert(now))
                    < project.config.grace
            {
                return Ok(None);
            }
            if held.players > 0 {
                project.config.explain(held, true);
            }
            // An edit whose rollback failed gets another chance before the last
            // save. If that fails too, the session stays for the next poll.
            let (bulk, engine) = (session.bulk.clone(), session.engine.clone());
            if let Err(error) = spawn_blocking(move || bulk.repair(engine)).await? {
                let (map, branch) = (project.config.map, &project.config.branch);
                tracing::warn!(
                    %map,
                    branch,
                    %error,
                    "a build world stays open, because an unfinished edit cannot be taken back"
                );
                return Err(error);
            }
            // Whatever stops the save from here on leaves this note behind.
            let maps = MapStore::new(project.config.store.clone());
            let (notes, workspace) = (maps.clone(), session.workspace.clone());
            let folder = session.folder();
            spawn_blocking(move || notes.begin_close(&workspace, &folder)).await??;
            let State::Live(session) =
                std::mem::replace(&mut *state, State::Failed(UnsavedReason::SaveFailed))
            else {
                return Err(Error::Unavailable);
            };
            let revision = session.save(maps).await?;
            *state = State::Cold;
            Ok(Some(revision))
        })
        .await?
    }

    /// Publish what the open world holds and keep it open. Waits for a running
    /// bulk edit. Returns nothing if the world is closed. After an error the
    /// session goes on, and a later save has everything.
    pub async fn save(&self) -> Result<Option<BlobId>> {
        let bulk = match &*self.state.lock().await {
            State::Live(session) => session.bulk.clone(),
            State::Cold => return Ok(None),
            State::Failed(_) => return Err(Error::Unavailable),
        };
        let pause = bulk.pause().await;
        self.publish(bulk, pause).await
    }

    /// [`Self::save`], if the last one is older than `interval` and no bulk
    /// edit runs. A failed one is tried again after the next interval.
    pub async fn save_if_due(&self, now: Instant, interval: Duration) -> Result<Option<BlobId>> {
        let bulk = match &*self.state.lock().await {
            State::Live(session) if now.saturating_duration_since(session.saved) >= interval => {
                session.bulk.clone()
            }
            _ => return Ok(None),
        };
        match bulk.try_pause() {
            Some(pause) => self.publish(bulk, pause).await,
            None => Ok(None),
        }
    }

    async fn publish(&self, bulk: Arc<Bulk>, pause: Pause) -> Result<Option<BlobId>> {
        let project = self.clone();
        tokio::spawn(async move {
            // No bulk edit may finish between the engine's save and the
            // revision, which marks the finished ones as published.
            let _pause = pause;
            let mut state = project.state.lock().await;
            let State::Live(session) = &mut *state else {
                return Ok(None);
            };
            if !Arc::ptr_eq(&session.bulk, &bulk) {
                return Ok(None);
            }
            session.saved = Instant::now();
            let engine = session.engine.clone();
            spawn_blocking(move || bulk.repair(engine)).await??;
            // After this limit the engine may still write, so nothing is
            // cleaned up behind it.
            let outcome = timeout(CHECKPOINT, session.engine.checkpoint())
                .await
                .map_err(|_| Error::Slow)?;
            let maps = MapStore::new(project.config.store.clone());
            let (workspace, head) = (session.workspace.clone(), session.head);
            let world = session.world();
            let furniture = session.furniture.clone();
            session.head = spawn_blocking(move || {
                let revision = outcome.map_err(Error::from).and_then(|saved| {
                    publish(&maps, &workspace, head, &world, saved, furniture.as_deref())
                });
                // Also after a failure, or each one would leave a whole copy.
                tidy_checkpoints(&world);
                revision
            })
            .await??;
            session.saved = Instant::now();
            Ok(Some(session.head))
        })
        .await?
    }

    /// Let go of a world that something still uses while the host stops. It is
    /// saved as it is, and its claim ends. If that fails, it waits for an
    /// operator like after a failed last save, and this returns the name of its
    /// folder. A bulk edit may take `limit` to end first.
    pub(crate) async fn let_go(&self, limit: Duration) -> Result<Option<String>> {
        let (bulk, held) = match &*self.state.lock().await {
            State::Live(session) => (session.bulk.clone(), session.held()),
            _ => return Ok(None),
        };
        self.config.explain(held, true);
        let saved = match timeout(limit, bulk.pause()).await {
            Ok(pause) => self.publish(bulk, pause).await,
            Err(_) => Err(Error::Busy),
        };
        let mut state = self.state.lock().await;
        let State::Live(session) = &*state else {
            return Ok(None);
        };
        let maps = MapStore::new(self.config.store.clone());
        let (workspace, folder) = (session.workspace.clone(), session.folder());
        // Whoever holds the engine keeps it from being joined.
        session.engine.request_stop();
        let (map, branch) = (self.config.map, &self.config.branch);
        match saved {
            Ok(_) => {
                *state = State::Cold;
                tracing::warn!(%map, branch, folder, "saved a build world that was still in use, its folder can be deleted");
                spawn_blocking(move || maps.close_workspace(&workspace)).await??;
                Ok(None)
            }
            Err(error) => {
                *state = State::Failed(UnsavedReason::StillInUse);
                tracing::error!(%map, branch, folder, %error, "a build world could neither be closed nor saved");
                let name = folder.clone();
                spawn_blocking(move || maps.begin_close(&workspace, &name)).await??;
                Ok(Some(folder))
            }
        }
    }

    /// Wait for a running save and return the session whose last save failed.
    pub(crate) async fn unsaved(&self) -> Result<Option<UnsavedSession>> {
        let state = self.state.lock().await;
        if matches!(*state, State::Live(_)) {
            return Ok(None);
        }
        self.config.unsaved_session().await
    }

    /// Whether this host failed to save the last work, and why.
    pub(crate) async fn failure(&self) -> Option<UnsavedReason> {
        match *self.state.lock().await {
            State::Failed(reason) => Some(reason),
            _ => None,
        }
    }
}

impl Config {
    /// Log what keeps a world open. While a host stops, that is worth knowing
    /// at once. Otherwise it is only if no visit and no edit is behind it.
    fn explain(&self, held: Held, closing: bool) {
        let (map, branch) = (self.map, &self.branch);
        let Held { handles, players } = held;
        if closing {
            tracing::warn!(%map, branch, handles, players, "a build world is still in use while the host stops");
        } else if handles == 0 {
            tracing::info!(%map, branch, handles, players, "a build world stays open, because its engine lists a player");
        } else {
            tracing::debug!(%map, branch, handles, players, "a build world stays open");
        }
    }

    fn find_unsaved(&self) -> Result<Option<UnsavedSession>> {
        let maps = MapStore::new(self.store.clone());
        Ok(self
            .store
            .read(|tx| Ok(maps.unsaved_session(tx, &self.scope, self.map, &self.branch)?))?)
    }

    fn check_unsaved(&self) -> Result<()> {
        match self.find_unsaved()? {
            Some(_) => Err(Error::Unsaved),
            None => Ok(()),
        }
    }

    async fn unsaved_session(self: &Arc<Self>) -> Result<Option<UnsavedSession>> {
        let config = self.clone();
        spawn_blocking(move || config.find_unsaved()).await?
    }

    /// Refuse a project whose last save failed.
    async fn unsaved(self: &Arc<Self>) -> Result<()> {
        let config = self.clone();
        spawn_blocking(move || config.check_unsaved()).await?
    }

    async fn open(self: &Arc<Self>) -> Result<Loaded> {
        let slot = match &self.hosting.slots {
            Some(slots) => Some(slots.take()?),
            None => None,
        };
        let maps = MapStore::new(self.store.clone());
        let config = self.clone();
        let claim = maps.clone();
        let workspace = spawn_blocking(move || {
            let (scope, map, branch) = (&config.scope, config.map, &config.branch);
            if config.hosting.sole
                && let Some(generation) = claim.writer_generation(scope, map, branch)?
            {
                config.check_unsaved()?;
                tracing::warn!(
                    %map,
                    branch,
                    generation,
                    "an earlier host did not save this build world, continuing from its last revision"
                );
                claim.recover_workspace(scope, map, branch, generation)?;
            }
            Ok::<_, Error>(claim.open_workspace(scope, map, branch)?)
        })
        .await??;
        let result = self.start(&workspace, slot).await;
        if result.is_err() {
            spawn_blocking(move || maps.close_workspace(&workspace)).await??;
        }
        result
    }

    async fn start(
        self: &Arc<Self>,
        workspace: &Workspace,
        slot: Option<OwnedSemaphorePermit>,
    ) -> Result<Loaded> {
        let config = self.clone();
        let generation = workspace.generation();
        let base = workspace.base();
        let (directory, settings, furniture) = spawn_blocking(move || {
            let maps = MapStore::new(config.store.clone());
            fs::create_dir_all(&config.root)?;
            let directory = tempfile::Builder::new()
                .prefix("build-")
                .tempdir_in(&config.root)?;
            let mut settings = EngineConfig {
                data_dir: directory.path().join("instance"),
                port: 0,
                // Only the local, isolated unit-test host uses offline UUIDs.
                online_mode: !cfg!(test),
                forwarding: config.hosting.forwarding.clone(),
                ..Distro::Build.settings()
            };
            let caps = &mut settings.capabilities;
            let physics = config.physics;
            caps.daylight_cycle = physics.environment;
            caps.weather_cycle = physics.environment;
            caps.natural_spawning = physics.spawning;
            caps.block_ticks = physics.block_ticks;
            caps.redstone = physics.redstone;
            caps.fluids = physics.fluids;
            caps.commands = false;
            settings.storage.writer_generation = Some(generation);
            match maps.manifest(base)?.generator {
                Some(Generator::Flat) => settings.world = WorldKind::Flat,
                Some(Generator::Void) => settings.world = WorldKind::Void,
                None => {
                    let source = directory.path().join("base");
                    maps.export(base, &source)?;
                    settings.storage.source = Some(source);
                    settings.storage.convert = true;
                }
            }
            let furniture = Furniture::load(&config.store, base)?.map(Arc::new);
            Ok::<_, Error>((directory, settings, furniture))
        })
        .await??;
        let roster = Arc::new(Roster::default());
        let members = roster.clone();
        let engine = Engine::start_build(
            settings,
            Arc::new(move |id| {
                let visitor = lock(&members).get(&id).cloned()?;
                visitor.role()
            }),
        )
        .await?;
        if let Err(error) = engine.load_build_spawn().await {
            engine.shutdown().await?;
            return Err(error.into());
        }
        if let Some(furniture) = &furniture
            && let Err(error) = furniture.install(&engine).await
        {
            engine.shutdown().await?;
            return Err(error);
        }
        if let Some(listener) = &self.hosting.wand
            && let Err(error) = engine.on_wand(listener.clone())
        {
            engine.shutdown().await?;
            return Err(error.into());
        }
        let engine = Arc::new(engine);
        let bulk = Arc::new(Bulk::new(
            journal::Journal::new(
                self.store.clone(),
                (
                    self.scope.clone(),
                    self.map.to_string(),
                    self.branch.clone(),
                ),
                base,
                generation,
                directory.path().join("instance/world"),
                directory.path().join("journal"),
                EditHistory::default(),
            ),
            Limits::default(),
        ));
        // Nobody can join yet, so nothing else changes the world meanwhile.
        let recovered = {
            let (bulk, engine) = (bulk.clone(), engine.clone());
            spawn_blocking(move || bulk.open(engine)).await?
        };
        match recovered {
            Ok(None) => {}
            // Only a revision that was published with a part of an edit in
            // it could bring one along, and `save` refuses that.
            Ok(Some(edit)) => tracing::warn!(edit = edit.number, "took back an unfinished edit"),
            Err(error) => {
                if let Ok(engine) = Arc::try_unwrap(engine) {
                    engine.shutdown().await?;
                }
                return Err(error);
            }
        }
        Ok(Loaded {
            workspace: workspace.clone(),
            root: directory.keep(),
            engine,
            roster,
            bulk,
            furniture,
            idle: None,
            head: base,
            saved: Instant::now(),
            _slot: slot,
        })
    }
}

/// Keep only the newest checkpoint, which `.atoll/CURRENT` names. The session's
/// folder is then complete at every moment, also for a backup.
fn tidy_checkpoints(world: &Path) {
    if let Err(error) = drop_old_checkpoints(world) {
        tracing::warn!(%error, "cannot remove the older checkpoints of a build world");
    }
}

/// Turn the world's checkpoint into the next revision of the branch.
fn publish(
    maps: &MapStore,
    workspace: &Workspace,
    head: BlobId,
    world: &Path,
    saved: SaveOutcome,
    furniture: Option<&Furniture>,
) -> Result<BlobId> {
    let SaveOutcome::Saved { generation, digest } = saved else {
        return Err(Error::Recovery);
    };
    if generation != workspace.generation() {
        return Err(Error::Recovery);
    }
    // The catalog drops files it does not know, the journal too. A part of an
    // edit must never get there.
    if journal::is_unfinished(world)? {
        return Err(Error::Recovery);
    }
    let receipt = digest.parse().map_err(|_| Error::Recovery)?;
    let checkpoint = world.join(".atoll/checkpoints").join(&digest);
    let placements = furniture
        .map(|furniture| furniture.placements(&checkpoint))
        .transpose()?;
    Ok(maps.checkpoint_writable(workspace, head, world, receipt, placements)?)
}

impl Loaded {
    fn held(&self) -> Held {
        Held {
            handles: Arc::strong_count(&self.engine) - 1,
            players: self.engine.online_players().len(),
        }
    }

    fn world(&self) -> PathBuf {
        self.root.join("instance/world")
    }

    /// Name of the session's folder below the host's root.
    fn folder(&self) -> String {
        self.root
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    async fn save(self, maps: MapStore) -> Result<BlobId> {
        let world = self.world();
        let engine = Arc::try_unwrap(self.engine).map_err(|_| Error::Busy)?;
        let saved = engine.drain(Duration::ZERO).await?;
        // Keep the private checkpoint and lease on failure. Only an explicit
        // recovery may retire this generation or remove its files.
        spawn_blocking(move || {
            let revision = publish(
                &maps,
                &self.workspace,
                self.head,
                &world,
                saved,
                self.furniture.as_deref(),
            );
            if revision.is_err() {
                tidy_checkpoints(&world);
            }
            let revision = revision?;
            maps.close_workspace(&self.workspace)?;
            fs::remove_dir_all(self.root)?;
            Ok(revision)
        })
        .await?
    }
}
