//! Automatic starts use the same timeline, admission checks and cleanup as
//! scene.play. A busy viewer misses an interval or a crossing. There is no
//! playback queue to replay old events on a new connection.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Weak},
};

use atoll_content::{AssetHash, SceneArrival, SceneInterval, SceneStarts};
use atoll_types::{ContentId, PlayerId, ReleaseId};
use pumpkin_core::{entity::player::Player, server::Server};
use tokio::sync::{mpsc, oneshot};
use uuid::Uuid;

use super::{RunningEngine, Runtime, State, connected};

/// An arrival that needs a network-wide first-visit decision. The tick
/// never waits for the authority. A lost answer does not start a scene.
pub struct SceneVisit {
    /// Viewer who has loaded the world and the release.
    pub player: PlayerId,
    /// Permanent scene ID.
    pub scene: ContentId,
    /// Pinned release to check on the control plane.
    pub release: ReleaseId,
    /// Drop the sender if the authority could not decide.
    pub answer: oneshot::Sender<SceneVisitDecision>,
}

/// A decision for one verified player, release and arrival scene.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SceneVisitDecision {
    /// The authority recorded the first visit. Play this scene.
    First,
    /// The viewer has seen this scene. Try the next eligible arrival.
    Seen,
}

type Contains = dyn Fn(&str, &str, [f64; 3]) -> bool + Send + Sync;

struct Site {
    revision: AssetHash,
    contains: Box<Contains>,
}

impl RunningEngine {
    /// Bind the generation's immutable map. The callback tests a named region
    /// in a namespaced dimension at the player's feet, without file access.
    pub fn bind_scene_map(
        &self,
        revision: AssetHash,
        contains: impl Fn(&str, &str, [f64; 3]) -> bool + Send + Sync + 'static,
    ) {
        self.scene_runtime(None)
            .state()
            .starts
            .bind(revision, contains);
    }

    /// Take first-visit requests for managed scenes. Replacing or dropping
    /// this receiver suppresses unanswered requests.
    pub fn scene_visits(&self) -> mpsc::Receiver<SceneVisit> {
        self.scene_runtime(None).state().starts.visit_requests()
    }
}

struct Connection {
    player: Weak<Player>,
    world: Uuid,
    arrived: bool,
    sampled: bool,
    inside: BTreeSet<ContentId>,
    pending: Option<(ContentId, oneshot::Receiver<SceneVisitDecision>)>,
}

impl Connection {
    fn new(player: &Arc<Player>) -> Self {
        Self {
            player: Arc::downgrade(player),
            world: player.world().uuid,
            arrived: false,
            sampled: false,
            inside: BTreeSet::new(),
            pending: None,
        }
    }

    fn answer(&mut self) -> Option<(ContentId, SceneVisitDecision)> {
        let (id, mut receiver) = self.pending.take()?;
        match receiver.try_recv() {
            Ok(decision) => Some((id, decision)),
            Err(oneshot::error::TryRecvError::Empty) => {
                self.pending = Some((id, receiver));
                None
            }
            _ => None,
        }
    }

    fn interrupt(&mut self) {
        self.pending = None;
        self.sampled = false;
        self.inside.clear();
    }
}

#[derive(Default)]
pub(super) struct Scheduler {
    site: Option<Site>,
    visits: Option<mpsc::Sender<SceneVisit>>,
    connections: BTreeMap<Uuid, Connection>,
    // Directly embedded, unpublished scenes have no network authority.
    seen: BTreeSet<(Uuid, ContentId)>,
    timers: BTreeMap<ContentId, u64>,
    // All automatic scenes share this rest, even across a content reload.
    resting: BTreeMap<Uuid, u64>,
}

fn draw(now: u64, interval: SceneInterval) -> u64 {
    now.saturating_add(u64::from(rand::random_range(
        interval.min_ticks..=interval.max_ticks,
    )))
}

impl Scheduler {
    pub(super) fn rest(&mut self, player: Uuid, now: u64) {
        self.resting.insert(player, now.saturating_add(10 * 20));
    }

    pub(super) fn bind(
        &mut self,
        revision: AssetHash,
        contains: impl Fn(&str, &str, [f64; 3]) -> bool + Send + Sync + 'static,
    ) {
        self.site = Some(Site {
            revision,
            contains: Box::new(contains),
        });
    }

    pub(super) fn visit_requests(&mut self) -> mpsc::Receiver<SceneVisit> {
        let (send, receive) = mpsc::channel(512);
        self.visits = Some(send);
        receive
    }

    pub(super) fn reloaded(&mut self) {
        self.timers.clear();
        // Keep the arrival edge. Replacing content in place is not a join.
        for connection in self.connections.values_mut() {
            connection.interrupt();
        }
    }

    fn matches(site: &Option<Site>, starts: &SceneStarts) -> bool {
        starts
            .map_revision
            .as_ref()
            .is_none_or(|revision| site.as_ref().is_some_and(|site| site.revision == *revision))
    }

    fn intervals(
        &mut self,
        now: u64,
        starts: &BTreeMap<ContentId, SceneStarts>,
    ) -> BTreeSet<ContentId> {
        let mut due = BTreeSet::new();
        for (&scene, start) in starts {
            if let Some(interval) = start.interval
                && Self::matches(&self.site, start)
            {
                let next = self
                    .timers
                    .entry(scene)
                    .or_insert_with(|| draw(now, interval));
                if now >= *next {
                    due.insert(scene);
                    *next = draw(now, interval);
                }
            }
        }
        due
    }

    // Prioritize an arrival over a region crossing, then a shared timer.
    // Stable scene IDs break ties. Sample regions even for busy viewers.
    pub(super) fn sample(
        &mut self,
        player: &Arc<Player>,
        starts: &BTreeMap<ContentId, SceneStarts>,
        due: &BTreeSet<ContentId>,
        available: bool,
        release: Option<ReleaseId>,
    ) -> Option<ContentId> {
        let id = player.gameprofile.id;
        let world = player.world();
        let pos = player.position();
        let connection = self
            .connections
            .entry(id)
            .or_insert_with(|| Connection::new(player));
        if connection.world != world.uuid || !connection.player.ptr_eq(&Arc::downgrade(player)) {
            *connection = Connection::new(player);
        }
        // A later grant must not surprise a player who turned pictures off,
        // took another camera or started a manual scene while it was in flight.
        if !available {
            connection.pending = None;
        }
        let (mut arrival, after) = match connection.answer() {
            Some((scene, SceneVisitDecision::First)) => (Some(scene), None),
            Some((scene, SceneVisitDecision::Seen)) => (None, Some(scene)),
            None => (None, None),
        };
        // Only a confirmed previous visit reopens this arrival. A dropped
        // request or a stale connection must not trigger a different scene.
        let mut choosing = available && (!connection.arrived || after.is_some());
        let mut entering = None;
        for (&scene, start) in starts {
            if !Self::matches(&self.site, start) {
                continue;
            }
            if let Some(region) = &start.enter
                && let Some(site) = &self.site
            {
                if (site.contains)(
                    region,
                    world.dimension.minecraft_name,
                    [pos.x, pos.y, pos.z],
                ) {
                    if connection.sampled && !connection.inside.contains(&scene) {
                        entering.get_or_insert(scene);
                    }
                    connection.inside.insert(scene);
                } else {
                    connection.inside.remove(&scene);
                }
            }
            if choosing
                && after.is_none_or(|id| scene > id)
                && let Some(mode) = start.arrival
            {
                match (mode, release) {
                    (SceneArrival::Once, None) if !self.seen.insert((id, scene)) => continue,
                    (SceneArrival::Always, _) | (SceneArrival::Once, None) => arrival = Some(scene),
                    (SceneArrival::Once, Some(release)) => {
                        let (answer, response) = oneshot::channel();
                        if let Some(visits) = &self.visits
                            && visits
                                .try_send(SceneVisit {
                                    player: PlayerId(id),
                                    scene,
                                    release,
                                    answer,
                                })
                                .is_ok()
                        {
                            connection.pending = Some((scene, response));
                        }
                    }
                }
                choosing = false;
            }
        }
        connection.arrived = true;
        connection.sampled = true;
        let idle = available && connection.pending.is_none();
        if !idle {
            return None;
        }
        if arrival.is_some() || self.resting.contains_key(&id) {
            return arrival;
        }
        entering.or_else(|| due.first().copied())
    }
}

impl State {
    pub(super) fn start_due(&mut self, runtime: &Runtime, server: &Server) {
        self.starts.resting.retain(|_, until| self.tick < *until);
        self.starts
            .connections
            .retain(|_, connection| connection.player.upgrade().is_some_and(|p| connected(&p)));
        let Some(catalog) = self.catalog.clone().filter(|c| !c.starts.is_empty()) else {
            return;
        };
        let due = self.starts.intervals(self.tick, &catalog.starts);
        let arena = runtime.arena.as_ref().and_then(Weak::upgrade);
        server.for_each_player(|player| {
            let id = player.gameprofile.id;
            if !connected(player)
                || !player.has_client_loaded()
                || player.living_entity.is_dead_or_dying()
                // A game owns its match world, including the time before
                // the draw. Never claim a first visit for a player there.
                || arena.as_ref().is_some_and(|a| a.match_of(player.world().uuid).is_some())
                || !catalog.ready(server, player)
            {
                if let Some(connection) = self.starts.connections.get_mut(&id)
                    && connection.player.ptr_eq(&Arc::downgrade(player))
                {
                    // A respawn or a pack transition can reuse the same socket.
                    connection.interrupt();
                }
                return;
            }
            let available = !self.playing.contains_key(&id)
                && !player.is_observing()
                && player.camera_target_id.load().is_none()
                && runtime.services.pictures_enabled(player);
            if let Some(scene) = self.starts.sample(
                player,
                &catalog.starts,
                &due,
                available,
                catalog.content.release,
            ) && let Err(error) = self.begin(runtime, server, player.clone(), scene, true)
            {
                tracing::debug!(%error, "Automatic scene did not start");
            }
        });
    }
}
