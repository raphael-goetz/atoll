//! Automatic starts use the same timeline, admission checks and cleanup as
//! scene.play. A busy viewer misses an interval or a crossing. There is no
//! playback queue to replay old events on a new connection.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Weak},
};

use atoll_content::{AssetHash, MAX_AUTOMATIC_SCENES, SceneArrival, SceneInterval, SceneStarts};
use atoll_types::{ContentId, PlayerId, ReleaseId, players::SessionEpoch};
use pumpkin_core::{entity::player::Player, server::Server};
use tokio::sync::{mpsc, oneshot};
use uuid::Uuid;

use super::{RunningEngine, Runtime, State, connected};

/// An arrival that needs a network-wide first-visit decision. The tick
/// never waits for the authority. A lost answer does not start a scene.
pub struct SceneVisit {
    /// Viewer who has loaded the world and the release.
    pub player: PlayerId,
    /// Epoch on this socket's reservation, captured before the request is queued.
    pub arrival: Option<SessionEpoch>,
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
    /// Membership is constant within one block, using floored coordinates.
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
        self.scene_runtime(None)
            .state()
            .starts
            .visit_requests(Arc::clone(&self.visits))
    }
}

struct Connection {
    player: Weak<Player>,
    world: Uuid,
    arrived: bool,
    block: Option<[i32; 3]>,
    inside: [bool; MAX_AUTOMATIC_SCENES],
    pending: Option<(ContentId, oneshot::Receiver<SceneVisitDecision>)>,
}

impl Connection {
    fn new(player: &Arc<Player>) -> Self {
        Self {
            player: Arc::downgrade(player),
            world: player.world().uuid,
            arrived: false,
            block: None,
            inside: [false; MAX_AUTOMATIC_SCENES],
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
        self.block = None;
    }

    fn crossing(
        &mut self,
        site: &Site,
        regions: &[(ContentId, String)],
        dimension: &str,
        xyz: [f64; 3],
    ) -> Option<ContentId> {
        let block = xyz.map(|v| v.floor() as i32);
        let previous = self.block.replace(block);
        if previous == Some(block) {
            return None;
        }
        // The first sample after joining or an interruption establishes the
        // baseline. Later crossings are consumed even while the viewer is busy.
        let mut entering = None;
        for ((scene, name), inside) in regions.iter().zip(&mut self.inside) {
            let now = (site.contains)(name, dimension, xyz);
            if previous.is_some() && now && !*inside {
                entering.get_or_insert(*scene);
            }
            *inside = now;
        }
        entering
    }
}

#[derive(Default)]
pub(super) struct Scheduler {
    site: Option<Site>,
    // At most one region per automatic scene, in winning scene ID order.
    regions: Option<Vec<(ContentId, String)>>,
    visits: Option<VisitQueue>,
    connections: BTreeMap<Uuid, Connection>,
    // Directly embedded, unpublished scenes have no network authority.
    seen: BTreeSet<(Uuid, ContentId)>,
    timers: BTreeMap<ContentId, u64>,
    // All automatic scenes share this rest, even across a content reload.
    resting: BTreeMap<Uuid, u64>,
}

struct VisitQueue {
    origins: Arc<crate::transport::Visits>,
    send: mpsc::Sender<SceneVisit>,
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
        self.reloaded();
        self.site = Some(Site {
            revision,
            contains: Box::new(contains),
        });
    }

    pub(super) fn visit_requests(
        &mut self,
        origins: Arc<crate::transport::Visits>,
    ) -> mpsc::Receiver<SceneVisit> {
        let (send, receive) = mpsc::channel(512);
        self.visits = Some(VisitQueue { origins, send });
        receive
    }

    pub(super) fn reloaded(&mut self) {
        self.timers.clear();
        self.regions = None;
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

    // All crossings of the same region tie, so only its first matching
    // scene can win. Build this list once per catalog and bound map.
    fn regions(
        site: &Option<Site>,
        starts: &BTreeMap<ContentId, SceneStarts>,
    ) -> Vec<(ContentId, String)> {
        let mut seen = BTreeSet::new();
        let mut regions = Vec::new();
        for (&scene, start) in starts {
            if let Some(name) = &start.enter
                && Self::matches(site, start)
                && seen.insert(name)
            {
                regions.push((scene, name.clone()));
            }
        }
        regions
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
        let entering = self.site.as_ref().and_then(|site| {
            let regions = self
                .regions
                .get_or_insert_with(|| Self::regions(&self.site, starts));
            if regions.is_empty() {
                return None;
            }
            let pos = player.position();
            connection.crossing(
                site,
                regions,
                world.dimension.minecraft_name,
                [pos.x, pos.y, pos.z],
            )
        });
        // Only a confirmed previous visit reopens this arrival. A dropped
        // request or a stale connection must not trigger a different scene.
        if available && (!connection.arrived || after.is_some()) {
            for (&scene, start) in starts {
                let Some(mode) = start.arrival else { continue };
                if after.is_some_and(|id| scene <= id) || !Self::matches(&self.site, start) {
                    continue;
                }
                match (mode, release) {
                    (SceneArrival::Once, None) if !self.seen.insert((id, scene)) => continue,
                    (SceneArrival::Always, _) | (SceneArrival::Once, None) => arrival = Some(scene),
                    (SceneArrival::Once, Some(release)) => {
                        let (answer, response) = oneshot::channel();
                        if let Some(visits) = &self.visits
                            && visits
                                .send
                                .try_send(SceneVisit {
                                    player: PlayerId(id),
                                    arrival: visits.origins.arrival(player),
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
                break;
            }
        }
        connection.arrived = true;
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
