use std::{
    collections::HashMap,
    fs,
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

use atoll_ops::Principal;
use atoll_pumpkin::{Distro, Engine, EngineConfig, RunningEngine, SaveOutcome, WorldKind};
use atoll_store::{BlobId, Storage, Store, edits::EditHistory};
use atoll_world::{Generator, MapAction, MapId, MapStore, Workspace};
use tokio::{sync::Mutex as AsyncMutex, task::spawn_blocking};
use uuid::Uuid;

use crate::{Access, Error, Physics, Result, Visit, bulk::Bulk, edit::Limits, journal};

pub(super) type Roster = Mutex<HashMap<Uuid, Arc<Access>>>;

pub(super) fn lock(roster: &Roster) -> MutexGuard<'_, HashMap<Uuid, Arc<Access>>> {
    roster.lock().unwrap_or_else(PoisonError::into_inner)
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
}

enum State {
    Cold,
    Live(Box<Loaded>),
    Failed,
}

struct Loaded {
    workspace: Workspace,
    root: PathBuf,
    engine: Arc<RunningEngine>,
    roster: Arc<Roster>,
    bulk: Arc<Bulk>,
    idle: Option<Instant>,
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
        Self {
            config: Arc::new(Config {
                store,
                root,
                scope,
                map,
                branch,
                physics,
                grace,
            }),
            state: Arc::new(AsyncMutex::new(State::Cold)),
        }
    }

    /// Issue a visit to an authenticated account and its verified Java UUID.
    /// A cancelled waiter cannot cancel a shared load. An unsuccessful load
    /// leaves an explicit failure for every subsequent waiter.
    pub async fn visit(&self, principal: Principal, id: Uuid) -> Result<Visit> {
        let project = self.clone();
        tokio::spawn(async move { project.join(principal, id).await }).await?
    }

    async fn join(self, principal: Principal, id: Uuid) -> Result<Visit> {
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
        let mut state = self.state.lock().await;
        if matches!(*state, State::Cold) {
            *state = State::Failed;
            *state = State::Live(Box::new(self.config.open().await?));
        }
        let State::Live(session) = &mut *state else {
            return Err(Error::Unavailable);
        };
        let workspace = session.workspace.clone();
        let config = self.config;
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
        })
    }

    /// Poll the host's monotonic clock. The grace period begins after the
    /// final player, pending login and outstanding edit have all gone away.
    /// Success returns the published branch revision only after the save.
    pub async fn evict_idle(&self, now: Instant) -> Result<Option<BlobId>> {
        let project = self.clone();
        tokio::spawn(async move {
            let mut state = project.state.lock().await;
            let State::Live(session) = &mut *state else {
                return match *state {
                    State::Cold => Ok(None),
                    _ => Err(Error::Unavailable),
                };
            };
            if Arc::strong_count(&session.engine) != 1
                || !session.engine.online_players().is_empty()
            {
                session.idle = None;
                return Ok(None);
            }
            if now.saturating_duration_since(*session.idle.get_or_insert(now))
                < project.config.grace
            {
                return Ok(None);
            }
            // An edit whose rollback failed gets another chance before the last
            // save. If that fails too, the session stays for the next poll.
            let (bulk, engine) = (session.bulk.clone(), session.engine.clone());
            spawn_blocking(move || bulk.repair(engine)).await??;
            let State::Live(session) = std::mem::replace(&mut *state, State::Failed) else {
                return Err(Error::Unavailable);
            };
            let revision = session
                .save(MapStore::new(project.config.store.clone()))
                .await?;
            *state = State::Cold;
            Ok(Some(revision))
        })
        .await?
    }
}

impl Config {
    async fn open(self: &Arc<Self>) -> Result<Loaded> {
        let maps = MapStore::new(self.store.clone());
        let config = self.clone();
        let claim = maps.clone();
        let workspace =
            spawn_blocking(move || claim.open_workspace(&config.scope, config.map, &config.branch))
                .await??;
        let result = self.start(&workspace).await;
        if result.is_err() {
            spawn_blocking(move || maps.close_workspace(&workspace)).await??;
        }
        result
    }

    async fn start(self: &Arc<Self>, workspace: &Workspace) -> Result<Loaded> {
        let config = self.clone();
        let generation = workspace.generation();
        let base = workspace.base();
        let (directory, settings) = spawn_blocking(move || {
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
            Ok::<_, Error>((directory, settings))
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
            idle: None,
        })
    }
}

impl Loaded {
    async fn save(self, maps: MapStore) -> Result<BlobId> {
        let engine = Arc::try_unwrap(self.engine).map_err(|_| Error::Busy)?;
        let SaveOutcome::Saved { generation, digest } = engine.drain(Duration::ZERO).await? else {
            return Err(Error::Recovery);
        };
        if generation != self.workspace.generation() {
            return Err(Error::Recovery);
        }
        // Keep the private checkpoint and lease on failure. Only an explicit
        // recovery may retire this generation or remove its files.
        spawn_blocking(move || {
            let world = self.root.join("instance/world");
            // The catalog drops files it does not know, the journal too. A
            // part of an edit must never get there. The directory and the
            // lease stay, but no host opens such a directory again yet.
            if journal::is_unfinished(&world)? {
                return Err(Error::Recovery);
            }
            let revision = maps.checkpoint_writable(
                &self.workspace,
                self.workspace.base(),
                &world,
                digest.parse().map_err(|_| Error::Recovery)?,
            )?;
            // The revision exists. If this fails, only the undo history of the
            // session is lost: the next one takes it for unpublished.
            if let Err(error) = self.bulk.published() {
                tracing::error!(%error, "the edits of a published session left the history");
            }
            maps.close_workspace(&self.workspace)?;
            fs::remove_dir_all(self.root)?;
            Ok(revision)
        })
        .await?
    }
}
