//! Per-connection pack delivery. Only the socket owner runs the state machine,
//! including during backend preparation and changes of packet table.

pub(crate) mod bedrock;

use std::{
    collections::{HashSet, VecDeque},
    future::pending,
    net::IpAddr,
    pin::Pin,
    sync::{Arc, Mutex},
    time::Duration,
};

use atoll_pack::{
    compiler::Target as PackTarget,
    host::{Delivery, HostError, HostedRelease, PackHost, PublicBaseUrl},
    offer::{Action, Gate, Offer, PackSession, Phase, Response},
};
use atoll_types::{GroupId, ReleaseId};
use atoll_wire::{
    pack_gate::{Layer, Snapshot},
    packs::{self, Status},
};
use tokio::{
    sync::{OnceCell, watch},
    time::{Instant, sleep_until},
};
use uuid::Uuid;

use crate::{
    Proxy, ProxyError,
    configuration::Client,
    placement::{Server, Target},
    sanctions,
    transport::Peer,
};

// The connection can time out while a disk read is still in progress. Acquire
// before spawning and return capacity only when the worker actually exits.
static CATALOG_READS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);

async fn read_pack<T: Send + 'static>(
    slots: &'static tokio::sync::Semaphore,
    read: impl FnOnce() -> Result<T, ProxyError> + Send + 'static,
) -> Result<T, ProxyError> {
    let permit = slots
        .acquire()
        .await
        .map_err(|_| ProxyError::PackUnavailable)?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        read()
    })
    .await
    .map_err(|_| ProxyError::PackUnavailable)?
}

/// Trusted network pack catalog. Install with [Proxy::with_packs].
pub struct PackConfig {
    host: PackHost,
    scope: String,
    base: Option<PublicBaseUrl>,
    recent: Mutex<VecDeque<Arc<CatalogEntry>>>,
    /// Port of a pack listener on this machine that other computers reach. Each
    /// player then downloads from the host name they typed to join instead of
    /// from the shared public URL.
    pub player_port: Option<u16>,
    /// Pack that one trusted lobby group offers instead of the pack of the
    /// release its servers advertise. Changes neither routing nor content.
    pub lobby_pack: Option<(GroupId, ReleaseId)>,
    /// Plain text shown by the vanilla client with each offer.
    pub prompt: Option<String>,
    /// Whether a release without a published pack has nothing to offer, so
    /// players join it as they are. Without this, such a pin fails closed.
    pub packless: Option<Arc<dyn Fn(ReleaseId) -> bool + Send + Sync>>,
    /// Exclusive deadline shared by all layers. Defaults to twenty seconds.
    pub timeout: Duration,
    /// Optional synchronous observer. Never block the connection owner here.
    pub observe: Option<Arc<dyn Fn(PackEvent) + Send + Sync>>,
}

// Coalesce concurrent lobby lookups. Publication is immutable for a given
// scope, target and release. Never cache session state, errors or ZIP bytes.
struct CatalogEntry {
    release: ReleaseId,
    published: OnceCell<Option<HostedRelease>>,
    companion: bedrock::Live<bedrock::Companion>,
}

impl PackConfig {
    /// Use the same published catalog, authenticated scope and public URL as
    /// the embedded HTTP route. Only the pinned Java target is eligible.
    pub fn new(host: PackHost, scope: impl Into<String>, base: PublicBaseUrl) -> Self {
        Self {
            host,
            scope: scope.into(),
            base: Some(base),
            recent: Mutex::default(),
            player_port: None,
            lobby_pack: None,
            prompt: None,
            packless: None,
            timeout: Duration::from_secs(20),
            observe: None,
        }
    }

    /// Serve the Bedrock companion on the game connection only. Without a
    /// reachable web address no Java pack URL can be advertised.
    pub fn game_port(host: PackHost, scope: impl Into<String>) -> Self {
        let mut config = Self::new(host, scope, PublicBaseUrl::default());
        config.base = None;
        config
    }

    /// The download address of one connection. The name comes from a stranger,
    /// so the result stays with that connection and is never cached here.
    pub(crate) fn base_for(
        &self,
        typed: &str,
        player: IpAddr,
        arrived: IpAddr,
    ) -> Option<PublicBaseUrl> {
        self.player_port
            .map(|port| PublicBaseUrl::for_player(typed, player, arrived, port))
            .or_else(|| self.base.clone())
    }

    fn pin(&self, backend: &crate::Backend) -> Result<Option<ReleaseId>, ProxyError> {
        if let Some((group, release)) = self.lobby_pack
            && backend.group == Some(group)
            && backend.lobby
        {
            return Ok(Some(release));
        }
        backend
            .release
            .as_deref()
            .map(str::parse)
            .transpose()
            .map_err(|_| ProxyError::PackUnavailable)
    }

    fn entry(&self, release: ReleaseId) -> Arc<CatalogEntry> {
        let mut recent = self
            .recent
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(entry) = recent.iter().find(|entry| entry.release == release) {
            entry.clone()
        } else {
            let entry = Arc::new(CatalogEntry {
                release,
                published: OnceCell::new(),
                companion: bedrock::Live::new(),
            });
            if recent.len() >= 16 {
                recent.pop_front();
            }
            recent.push_back(entry.clone());
            entry
        }
    }

    // Both editions check the same publication, each on its own worker
    // budget. Neither waits for the other edition's in-flight lookup.
    fn publication(&self, release: ReleaseId) -> Result<Option<HostedRelease>, ProxyError> {
        match self.host.get(&self.scope, release, PackTarget::Java26_4_1) {
            Err(HostError::NotFound)
                if self.packless.as_ref().is_some_and(|none| none(release)) =>
            {
                Ok(None)
            }
            result => result.map(Some).map_err(|_| ProxyError::PackUnavailable),
        }
    }

    async fn lookup(
        self: &Arc<Self>,
        release: ReleaseId,
        base: &PublicBaseUrl,
    ) -> Result<Option<Delivery>, ProxyError> {
        let entry = self.entry(release);
        let published = entry
            .published
            .get_or_try_init(|| async {
                let config = self.clone();
                read_pack(&CATALOG_READS, move || config.publication(release)).await
            })
            .await?;
        Ok(published.as_ref().map(|pack| pack.delivery(base)))
    }
}

/// A connection-local observation. Treat this as session data and keep it out of logs.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PackEvent {
    /// Account on this authenticated socket.
    pub player: Uuid,
    /// Includes the connection identity, target release and original push phase.
    pub offer: Offer,
    /// Packet table at the time of this event.
    pub phase: Phase,
    /// Input or effect, in execution order.
    pub change: Change,
}

/// Activation is emitted at most once per connection and immutable release.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Change {
    /// Client report or deadline, before it is passed to the gate.
    Response(Uuid, Response),
    /// Action taken on the connection.
    Action(Action),
    /// A previously activated release was confirmed again after a rollback.
    /// Refresh the presentation without repeating one-time initialization.
    Resume,
}

impl Proxy {
    /// Coordinate pack delivery for destinations with a release pin. An
    /// unpublished or invalid pin fails closed. Unpinned destinations use vanilla.
    pub fn with_packs(mut self, config: PackConfig) -> Result<Self, ProxyError> {
        // Leave headroom under Pumpkin's pending-connection idle timeout.
        if config.scope.trim().is_empty()
            || config.timeout.is_zero()
            || config.timeout > atoll_control::admission::MAX_PACK_BUDGET
            || config.prompt.as_ref().is_some_and(|text| text.len() > 4096)
        {
            return Err(ProxyError::Config("invalid pack scope, deadline or prompt"));
        }
        self.packs = Some(Arc::new(config));
        Ok(self)
    }
}

pub(super) struct Viewer {
    config: Arc<PackConfig>,
    base: PublicBaseUrl,
    player: Uuid,
    start: Instant,
    session: PackSession,
    deadline: Option<Instant>,
    activated: HashSet<ReleaseId>,
    revision: u64,
    // A reply can race Start Configuration or Finish. Never send a pop on
    // the old packet table after either transition has already been requested.
    deferred: Vec<Uuid>,
    updates: Option<watch::Receiver<Arc<crate::Snapshot>>>,
    lookup: Option<LiveLookup>,
}

type Resolved = Result<Option<Delivery>, ProxyError>;

// Keep this future across packet arrivals. Dropping it on a destination
// change also cancels this connection's wait for the shared catalog.
struct LiveLookup {
    destination: crate::Backend,
    result: Pin<Box<dyn Future<Output = Resolved> + Send + Sync>>,
}

fn same_server(old: &crate::Backend, next: &crate::Backend) -> bool {
    next.replica == old.replica
        && next.generation == old.generation
        && next.endpoint == old.endpoint
        && next.group == old.group
        && next.instance == old.instance
        && next.routing_group == old.routing_group
        && next.lobby == old.lobby
}

pub(super) enum Wake {
    Expired,
    Changed,
    Resolved(Resolved),
}

impl Viewer {
    pub(super) fn new(
        proxy: &Proxy,
        player: Uuid,
        base: Option<PublicBaseUrl>,
    ) -> Option<Box<Self>> {
        let config = proxy.packs.clone()?;
        Some(Box::new(Self {
            base: base.or_else(|| config.base.clone())?,
            config,
            player,
            start: Instant::now(),
            session: PackSession::new(Uuid::new_v4()),
            deadline: None,
            activated: HashSet::new(),
            revision: 0,
            deferred: Vec::new(),
            updates: proxy.directory.pack_updates(),
            lookup: None,
        }))
    }

    pub(super) fn waiting(&self) -> bool {
        self.session.gate() == Gate::Waiting
    }

    fn held(&self) -> bool {
        matches!(self.session.gate(), Gate::Held { .. })
    }

    pub(super) fn deadline(&self) -> Option<Instant> {
        self.deadline
    }

    pub(super) fn changed(&self) -> bool {
        self.updates
            .as_ref()
            .is_some_and(|updates| matches!(updates.has_changed(), Ok(true)))
    }

    fn emit(&self, phase: Phase, change: Change) {
        if let (Some(observe), Some(offer)) = (&self.config.observe, self.session.offer()) {
            observe(PackEvent {
                player: self.player,
                offer,
                phase,
                change,
            });
        }
    }

    fn expire(&mut self, phase: Phase) -> Vec<Action> {
        let now = self.start.elapsed();
        if self
            .session
            .offer()
            .is_some_and(|offer| now >= offer.deadline)
        {
            for state in self.session.packs().iter().filter(|state| state.pending()) {
                self.emit(phase, Change::Response(state.pack.uuid, Response::Timeout));
            }
        }
        self.session.expire(now)
    }

    fn response(&mut self, uuid: Uuid, status: Status, phase: Phase) -> Vec<Action> {
        let Some(offer) = self.session.offer() else {
            return Vec::new();
        };
        let response = match status {
            Status::Loaded => Response::Loaded,
            Status::Accepted => Response::Accepted,
            Status::Downloaded => Response::Downloaded,
            Status::Declined => Response::Declined,
            Status::InvalidUrl => Response::InvalidUrl,
            Status::FailedDownload => Response::FailedDownload,
            Status::FailedReload => Response::FailedReload,
            Status::Discarded => Response::Discarded,
            Status::Unknown(code) => Response::Unknown(code),
        };
        let now = self.start.elapsed();
        if now >= offer.deadline {
            return self.expire(phase);
        }
        self.emit(phase, Change::Response(uuid, response));
        self.session
            .respond(offer.session, offer.release, uuid, response, now)
    }

    fn snapshot(&self, ready: bool) -> Option<Snapshot> {
        let offer = self.session.offer()?;
        if self.session.packs().is_empty() {
            return None;
        }
        let ready = ready && self.session.active() == Some(offer.release);
        Some(Snapshot {
            session: offer.session,
            release: offer.release,
            ready,
            revision: self.revision,
            layers: self
                .session
                .packs()
                .iter()
                .map(|state| Layer {
                    name: state.pack.name.clone(),
                    uuid: state.pack.uuid,
                    required: state.pack.required,
                    usable: ready && state.usable,
                })
                .collect(),
        })
    }

    pub(super) async fn sync(
        &self,
        server: &mut Server<'_>,
        ready: bool,
    ) -> Result<(), ProxyError> {
        if let Some(snapshot) = self.snapshot(ready) {
            // A live Hold can precede both pops and pushes. The ledger has
            // already advanced, so never recover an interrupted action list
            // as if every packet had reached its destination.
            let play = server.link.playing();
            server.send(snapshot.packet(play)?).await.map_err(|error| {
                if play {
                    ProxyError::PackUnavailable
                } else {
                    error
                }
            })?;
        }
        Ok(())
    }

    async fn register(
        &mut self,
        delivery: Option<Delivery>,
        client: &mut Peer,
        mut server: Option<&mut Server<'_>>,
    ) -> Result<(), ProxyError> {
        let phase = if client.playing() {
            Phase::Play
        } else {
            Phase::Configuration
        };
        let now = self.start.elapsed();
        let Some(mut delivery) = delivery else {
            if self.session.packs().is_empty() {
                return Ok(());
            }
            // Retire the old stack through the same UUID ledger. The empty
            // stack is internal and never published as a content release.
            self.revision += 1;
            if let Some(backend) = &mut server {
                self.sync(backend, false).await?;
            }
            let retired = self.session.offer();
            let actions = self
                .session
                .register(
                    ReleaseId::generate(),
                    &[],
                    phase,
                    now,
                    now + self.config.timeout,
                )
                .map_err(|_| ProxyError::PackUnavailable)?;
            self.deadline = None;
            for action in actions {
                if let Action::Pop(id) = action {
                    client.send(packs::pop(id, client.playing())?).await?;
                    if let (Some(observe), Some(offer)) = (&self.config.observe, retired) {
                        observe(PackEvent {
                            player: self.player,
                            offer,
                            phase,
                            change: Change::Action(action),
                        });
                    }
                }
            }
            return Ok(());
        };
        self.session.renew(&mut delivery.packs);
        let actions = self
            .session
            .register(
                delivery.release,
                &delivery.packs,
                phase,
                now,
                now + self.config.timeout,
            )
            .map_err(|_| ProxyError::PackUnavailable)?;
        self.apply(actions, phase, Some(client), server).await
    }

    async fn apply(
        &mut self,
        actions: Vec<Action>,
        phase: Phase,
        mut client: Option<&mut Peer>,
        mut server: Option<&mut Server<'_>>,
    ) -> Result<(), ProxyError> {
        // The relay polls the deadline on every frame. Recompute it only
        // when the state machine has processed a registration or response.
        self.deadline = self
            .session
            .offer()
            .filter(|_| self.session.packs().iter().any(|pack| pack.pending()))
            .map(|offer| self.start + offer.deadline);
        let play = phase == Phase::Play;
        for action in actions {
            match action {
                Action::Hold => {
                    self.revision += 1;
                    if let Some(backend) = &mut server {
                        self.sync(backend, false).await?;
                    }
                }
                Action::Pop(uuid) => {
                    if let Some(link) = &mut client {
                        link.send(packs::pop(uuid, play)?).await?;
                    } else {
                        self.deferred.push(uuid);
                    }
                }
                Action::Push(uuid) => {
                    let state = self
                        .session
                        .packs()
                        .iter()
                        .find(|state| state.pack.uuid == uuid)
                        .ok_or(ProxyError::PackUnavailable)?;
                    let pack = &state.pack;
                    let packet = packs::push(
                        uuid,
                        &pack.url,
                        &pack.sha1,
                        pack.required,
                        self.config.prompt.as_deref(),
                        play,
                    )?;
                    client
                        .as_mut()
                        .ok_or(ProxyError::PackUnavailable)?
                        .send(packet)
                        .await?;
                }
                Action::Activate(_) | Action::Refresh(_) | Action::Fallback(_) => {
                    self.revision += 1;
                    if let Some(backend) = &mut server {
                        self.sync(backend, true).await?;
                    }
                }
            }
            let change = match action {
                Action::Activate(release) if !self.activated.insert(release) => Change::Resume,
                _ => Change::Action(action),
            };
            self.emit(phase, change);
        }
        if let Gate::Held { uuid } = self.session.gate()
            && let Some(link) = client
        {
            if play {
                return Err(ProxyError::PackHeld);
            }
            let declined = self
                .session
                .packs()
                .iter()
                .any(|p| p.pack.uuid == uuid && p.response == Some(Response::Declined));
            link.dismiss(packs::disconnect(declined, false)?).await?;
            return Err(ProxyError::Denied);
        }
        Ok(())
    }
}

impl Client {
    // Start/Finish is already on the wire. Optional offers still have their
    // original deadline, but any resulting pop must wait for the next table.
    pub(super) async fn transition_packet(&mut self) -> Result<Vec<u8>, ProxyError> {
        while let Some(viewer) = &mut self.packs
            && let Some(at) = viewer.deadline()
        {
            tokio::select! {
                packet = self.link.receive() => return packet,
                () = sleep_until(at) => {
                    let phase = if self.link.playing() { Phase::Play } else { Phase::Configuration };
                    let actions = viewer.expire(phase);
                    viewer.apply(actions, phase, None, None).await?;
                }
            }
        }
        self.link.receive().await
    }

    pub(super) async fn retire_incomplete(&mut self) -> Result<(), ProxyError> {
        if let Some(viewer) = &mut self.packs
            && viewer.waiting()
        {
            viewer.register(None, &mut self.link, None).await?;
        }
        Ok(())
    }

    // Limbo has no pack policy of its own. Leave a confirmed stack for
    // the next backend to compare, but fence every unfinished offer now.
    pub(super) async fn prepare_limbo_packs(&mut self) -> Result<(), ProxyError> {
        let Some(viewer) = &mut self.packs else {
            return Ok(());
        };
        viewer.lookup = None;
        if !viewer.session.fully_applied() {
            viewer.register(None, &mut self.link, None).await?;
        }
        Ok(())
    }

    pub(super) async fn offer_packs(
        &mut self,
        server: &Server<'_>,
        gate: &sanctions::Gate,
    ) -> Result<(), ProxyError> {
        let Some(viewer) = &mut self.packs else {
            return Ok(());
        };
        viewer.lookup = None;
        let delivery = match viewer.config.pin(&server.assignment.backend)? {
            Some(pin) => {
                let delivery = viewer.config.lookup(pin, &viewer.base).await?;
                // The client has left its old world, so bridge a short pause.
                if !server.settled().await {
                    return Err(ProxyError::Backend);
                }
                gate.verify().await?;
                delivery
            }
            None => None,
        };
        viewer.register(delivery, &mut self.link, None).await
    }

    pub(super) async fn pack_response(
        &mut self,
        uuid: Uuid,
        status: Status,
        server: Option<&mut Server<'_>>,
        transitioning: bool,
    ) -> Result<(), ProxyError> {
        let Some(viewer) = &mut self.packs else {
            return Ok(());
        };
        if viewer.lookup.is_some() || viewer.held() || viewer.session.packs().is_empty() {
            return Ok(());
        }
        let phase = if self.link.playing() {
            Phase::Play
        } else {
            Phase::Configuration
        };
        let actions = viewer.response(uuid, status, phase);
        viewer
            .apply(
                actions,
                phase,
                (!transitioning).then_some(&mut self.link),
                server,
            )
            .await
    }

    pub(super) async fn flush_pops(&mut self) -> Result<(), ProxyError> {
        if let Some(viewer) = &mut self.packs {
            for id in viewer.deferred.drain(..) {
                self.link.send(packs::pop(id, self.link.playing())?).await?;
            }
        }
        Ok(())
    }

    pub(super) async fn expire_packs(
        &mut self,
        server: Option<&mut Server<'_>>,
    ) -> Result<(), ProxyError> {
        if let Some(viewer) = &mut self.packs {
            let phase = if self.link.playing() {
                Phase::Play
            } else {
                Phase::Configuration
            };
            let actions = viewer.expire(phase);
            viewer
                .apply(actions, phase, Some(&mut self.link), server)
                .await?;
        }
        Ok(())
    }

    pub(super) fn update_packs(&mut self, target: &Target<'_>) -> Result<(), ProxyError> {
        let (Some(viewer), Some(server)) = (&mut self.packs, &target.server) else {
            return Ok(());
        };
        let Some(updates) = &mut viewer.updates else {
            return Ok(());
        };
        let view = updates.borrow_and_update().clone();
        let old = &server.assignment.backend;
        let Some(next) = view.backends().iter().find(|b| same_server(old, b)) else {
            viewer.lookup = None;
            return Ok(());
        };
        // A phase change can publish the new pin just before a matching
        // heartbeat restores readiness. Keep the existing session and retry
        // with that heartbeat, just as we do while configuring a connection.
        // The backend gates the new registry until we confirm its pack.
        if next.release == old.release
            || (!next.ready && !next.failed && !next.blocked && !next.draining)
        {
            viewer.lookup = None;
            return Ok(());
        }
        if viewer.lookup.as_ref().is_some_and(|job| {
            same_server(&job.destination, next) && job.destination.release == next.release
        }) {
            return Ok(());
        }
        let config = viewer.config.clone();
        let pin = config.pin(next).map_err(|_| ProxyError::PackHeld)?;
        let base = viewer.base.clone();
        let deadline = Instant::now() + config.timeout;
        viewer.lookup = Some(LiveLookup {
            destination: next.clone(),
            result: Box::pin(async move {
                let Some(pin) = pin else { return Ok(None) };
                tokio::time::timeout_at(deadline, config.lookup(pin, &base))
                    .await
                    .map_err(|_| ProxyError::PackUnavailable)?
            }),
        });
        Ok(())
    }

    pub(super) async fn finish_packs(
        &mut self,
        target: &mut Target<'_>,
        delivery: Resolved,
    ) -> Result<(), ProxyError> {
        let Some(viewer) = &mut self.packs else {
            return Ok(());
        };
        let Some(job) = viewer.lookup.take() else {
            return Ok(());
        };
        let next = job.destination;
        let (Some(updates), Some(server)) = (&viewer.updates, &mut target.server) else {
            return Ok(());
        };
        if !same_server(&server.assignment.backend, &next) || !self.link.playing() {
            return Ok(());
        }
        target.gate.verify().await?;
        if target
            .admission
            .as_ref()
            .is_some_and(|rx| !*rx.borrow() || rx.has_changed().is_err())
        {
            return Err(ProxyError::Denied);
        }
        if updates.has_changed().is_err()
            || !updates.borrow().backends().iter().any(|b| {
                same_server(&next, b)
                    && b.release == next.release
                    && (b.ready || b.failed || b.blocked || b.draining)
            })
        {
            return Ok(());
        }
        server.assignment.backend.release.clone_from(&next.release);
        // Re-evaluate the selected host, permissions and release constraints
        // against the changed pin before exposing an offer.
        if !server.current() {
            return Err(ProxyError::PackHeld);
        }
        let delivery = delivery.map_err(|_| ProxyError::PackHeld)?;
        viewer
            .register(delivery, &mut self.link, Some(server))
            .await
    }
}

/// Await a pack timer or a new release on the attached backend. A closed
/// directory leaves established play on its last confirmed pin.
pub(super) async fn wake(viewer: &mut Option<Box<Viewer>>, attached: bool) -> Wake {
    let Some(viewer) = viewer else {
        return pending().await;
    };
    let deadline = viewer.deadline().filter(|_| viewer.lookup.is_none());
    tokio::select! {
        () = async {
            match deadline {
                Some(at) => sleep_until(at).await,
                None => pending().await,
            }
        } => Wake::Expired,
        result = async {
            match &mut viewer.lookup {
                Some(job) if attached => job.result.as_mut().await,
                _ => pending().await,
            }
        } => Wake::Resolved(result),
        () = async {
            if attached && let Some(updates) = &mut viewer.updates {
                if updates.changed().await.is_ok() {
                    return;
                }
                viewer.updates = None;
            }
            pending().await
        } => Wake::Changed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use atoll_store::Store;

    #[tokio::test]
    async fn only_active_visits_keep_a_companion_alive() -> anyhow::Result<()> {
        let cache = bedrock::Live::new();
        let first = cache
            .get_or_try_init(|| async { Ok(Some(Arc::new(1))) })
            .await?;
        let first = first.ok_or(ProxyError::PackUnavailable)?;
        let observed = Arc::downgrade(&first);
        let second = cache
            .get_or_try_init(|| async { Err(ProxyError::PackUnavailable) })
            .await?;
        drop(first);
        assert!(observed.upgrade().is_some());
        drop(second);
        assert!(observed.upgrade().is_none());
        let next = cache
            .get_or_try_init(|| async { Ok(Some(Arc::new(2))) })
            .await?;
        assert_eq!(next.as_deref(), Some(&2));
        Ok(())
    }

    #[tokio::test]
    async fn stalled_bedrock_publication_does_not_hold_a_java_login() -> anyhow::Result<()> {
        let data = tempfile::tempdir()?;
        let host = PackHost::new(Store::open(data.path())?);
        let base = PublicBaseUrl::default();
        let mut settings = PackConfig::new(host, "test", base.clone());
        let release = ReleaseId::generate();
        let (entered, started) = tokio::sync::oneshot::channel();
        let (finish, resume) = tokio::sync::oneshot::channel();
        let first = Mutex::new(Some((entered, resume)));
        settings.packless = Some(Arc::new(move |_| {
            let barrier = first
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take();
            if let Some((entered, resume)) = barrier {
                let _ = entered.send(());
                let _ = resume.blocking_recv();
            }
            true
        }));
        let config = Arc::new(settings);
        let phone = config.clone();
        let waiting = tokio::spawn(async move { phone.companion(release).await });
        tokio::time::timeout(Duration::from_secs(5), started).await??;
        // Even a Java request for the very same release must finish first.
        let java =
            tokio::time::timeout(Duration::from_secs(5), config.lookup(release, &base)).await;
        let _ = finish.send(());
        assert!(waiting.await??.is_none());
        assert!(java??.is_none());
        Ok(())
    }

    #[tokio::test]
    async fn cancelled_pack_read_holds_capacity_until_the_worker_exits() -> anyhow::Result<()> {
        static SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);
        let (started, running) = tokio::sync::oneshot::channel();
        let (finish, release) = tokio::sync::oneshot::channel();
        let request = tokio::spawn(read_pack(&SLOTS, move || {
            let _ = started.send(());
            release
                .blocking_recv()
                .map_err(|_| ProxyError::PackUnavailable)
        }));
        running.await?;
        request.abort();
        assert!(request.await.is_err());
        assert!(SLOTS.try_acquire().is_err());
        assert!(finish.send(()).is_ok());
        tokio::time::timeout(Duration::from_secs(5), read_pack(&SLOTS, || Ok(()))).await??;
        Ok(())
    }

    #[test]
    fn lobby_pack_overrides_the_offer_of_its_own_group_only() -> anyhow::Result<()> {
        let data = tempfile::tempdir()?;
        let host = PackHost::new(Store::open(data.path())?);
        let mut settings = PackConfig::new(host, "test", PublicBaseUrl::default());
        let mut backend = crate::Backend::ready("lobby", 1, "127.0.0.1:25566".parse()?, 5);
        let group = GroupId::generate();
        backend.group = Some(group);
        assert_eq!(settings.pin(&backend)?, None);
        let lobby = ReleaseId::generate();
        settings.lobby_pack = Some((group, lobby));
        assert_eq!(settings.pin(&backend)?, Some(lobby));
        assert!(backend.release.is_none());
        let managed = ReleaseId::generate();
        backend.release = Some(managed.to_string());
        assert_eq!(settings.pin(&backend)?, Some(lobby));
        assert_eq!(backend.release, Some(managed.to_string()));
        backend.lobby = false;
        assert_eq!(settings.pin(&backend)?, Some(managed));
        backend.lobby = true;
        backend.group = Some(GroupId::generate());
        assert_eq!(settings.pin(&backend)?, Some(managed));
        backend.release = None;
        assert_eq!(settings.pin(&backend)?, None);
        Ok(())
    }
}
