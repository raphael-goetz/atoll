//! Per-connection pack delivery. Only the socket owner runs the state machine,
//! including during backend preparation and changes of packet table.

use std::{
    collections::{HashSet, VecDeque},
    future::pending,
    sync::{Arc, Mutex},
    time::Duration,
};

use atoll_pack::{
    compiler::Target as PackTarget,
    host::{Delivery, HostedRelease, PackHost, PublicBaseUrl},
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

/// Trusted network pack catalog. Install with [Proxy::with_packs].
pub struct PackConfig {
    host: PackHost,
    scope: String,
    base: PublicBaseUrl,
    recent: Mutex<VecDeque<CatalogEntry>>,
    /// Optional pack for one trusted, otherwise vanilla lobby group. Never
    /// override a different release advertised by a managed server.
    pub lobby_pack: Option<(GroupId, ReleaseId)>,
    /// Live pack of the environment that one lobby group follows, for
    /// servers that advertise no release of their own. An explicit
    /// [`Self::lobby_pack`] takes precedence. A change reaches players in play.
    pub follow: Option<(GroupId, watch::Receiver<Option<ReleaseId>>)>,
    /// Plain text shown by the vanilla client with each offer.
    pub prompt: Option<String>,
    /// Exclusive deadline shared by all layers. Defaults to twenty seconds.
    pub timeout: Duration,
    /// Optional synchronous observer. Never block the connection owner here.
    pub observe: Option<Arc<dyn Fn(PackEvent) + Send + Sync>>,
}

// Coalesce concurrent lobby lookups. Publication is immutable for a given
// scope, target and release. Never cache UUIDs, errors, or archive bytes.
struct CatalogEntry {
    release: ReleaseId,
    published: Arc<OnceCell<HostedRelease>>,
}

impl PackConfig {
    /// Use the same published catalog, authenticated scope and public URL as
    /// the embedded HTTP route. Only the pinned Java target is eligible.
    pub fn new(host: PackHost, scope: impl Into<String>, base: PublicBaseUrl) -> Self {
        Self {
            host,
            scope: scope.into(),
            base,
            recent: Mutex::default(),
            lobby_pack: None,
            follow: None,
            prompt: None,
            timeout: Duration::from_secs(20),
            observe: None,
        }
    }

    fn pin(&self, backend: &crate::Backend) -> Result<Option<ReleaseId>, ProxyError> {
        let advertised = backend
            .release
            .as_deref()
            .map(str::parse)
            .transpose()
            .map_err(|_| ProxyError::PackUnavailable)?;
        if let Some((group, release)) = self.lobby_pack
            && backend.group == Some(group)
            && backend.lobby
        {
            if advertised.is_some_and(|id| id != release) {
                return Err(ProxyError::PackUnavailable);
            }
            return Ok(Some(release));
        }
        if advertised.is_none()
            && let Some((group, current)) = &self.follow
            && backend.group == Some(*group)
            && backend.lobby
        {
            return Ok(*current.borrow());
        }
        Ok(advertised)
    }

    async fn lookup(self: &Arc<Self>, release: ReleaseId) -> Result<Delivery, ProxyError> {
        let entry = {
            let mut recent = self
                .recent
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(entry) = recent.iter().find(|entry| entry.release == release) {
                entry.published.clone()
            } else {
                let published = Arc::new(OnceCell::new());
                if recent.len() >= 16 {
                    recent.pop_front();
                }
                recent.push_back(CatalogEntry {
                    release,
                    published: published.clone(),
                });
                published
            }
        };
        let published = entry
            .get_or_try_init(|| async {
                let config = self.clone();
                tokio::task::spawn_blocking(move || {
                    config
                        .host
                        .get(&config.scope, release, PackTarget::Java26_4_1)
                })
                .await
                .map_err(|_| ProxyError::PackUnavailable)?
                .map_err(|_| ProxyError::PackUnavailable)
            })
            .await?;
        Ok(published.delivery(&self.base))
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
    follow: Option<watch::Receiver<Option<ReleaseId>>>,
    // Release of the registered stack, absent for a vanilla destination.
    pinned: Option<ReleaseId>,
}

fn pending_change<T>(updates: &Option<watch::Receiver<T>>) -> bool {
    updates
        .as_ref()
        .is_some_and(|updates| matches!(updates.has_changed(), Ok(true)))
}

// A closed channel leaves established play on its last confirmed pin.
async fn next_change<T>(updates: &mut Option<watch::Receiver<T>>) {
    if let Some(receiver) = updates {
        if receiver.changed().await.is_ok() {
            return;
        }
        *updates = None;
    }
    pending().await
}

impl Viewer {
    pub(super) fn new(proxy: &Proxy, player: Uuid) -> Option<Box<Self>> {
        let config = proxy.packs.clone()?;
        Some(Box::new(Self {
            follow: config.follow.as_ref().map(|(_, live)| live.clone()),
            pinned: None,
            config,
            player,
            start: Instant::now(),
            session: PackSession::new(Uuid::new_v4()),
            deadline: None,
            activated: HashSet::new(),
            revision: 0,
            deferred: Vec::new(),
            updates: proxy.directory.pack_updates(),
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
        pending_change(&self.updates) || pending_change(&self.follow)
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
        self.pinned = delivery.as_ref().map(|delivery| delivery.release);
        let Some(delivery) = delivery else {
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
            link.send(packs::disconnect(declined, false)?).await?;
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

    pub(super) async fn offer_packs(
        &mut self,
        server: Option<&Server<'_>>,
        gate: &sanctions::Gate,
    ) -> Result<(), ProxyError> {
        let Some(viewer) = &mut self.packs else {
            return Ok(());
        };
        // Mark the current value as seen. A later one wakes the relay.
        if let Some(follow) = &mut viewer.follow {
            follow.borrow_and_update();
        }
        let pin = server
            .map(|s| viewer.config.pin(&s.assignment.backend))
            .transpose()?
            .flatten();
        let delivery = match pin {
            Some(pin) => {
                let delivery = viewer.config.lookup(pin).await?;
                if server.is_none_or(|s| !s.current()) {
                    return Err(ProxyError::Backend);
                }
                gate.verify().await?;
                Some(delivery)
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
        if viewer.held() || viewer.session.packs().is_empty() {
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

    pub(super) async fn update_packs(&mut self, target: &mut Target<'_>) -> Result<(), ProxyError> {
        let (Some(viewer), Some(server)) = (&mut self.packs, &mut target.server) else {
            return Ok(());
        };
        let Some(updates) = &mut viewer.updates else {
            return Ok(());
        };
        let view = updates.borrow_and_update().clone();
        if let Some(follow) = &mut viewer.follow {
            follow.borrow_and_update();
        }
        let old = &server.assignment.backend;
        let Some(next) = view.backends().iter().find(|b| {
            b.replica == old.replica
                && b.generation == old.generation
                && b.endpoint == old.endpoint
                && b.group == old.group
                && b.instance == old.instance
                && b.routing_group == old.routing_group
                && b.lobby == old.lobby
        }) else {
            return Ok(());
        };
        let pin = viewer.config.pin(next).map_err(|_| ProxyError::PackHeld)?;
        if next.release == old.release && pin == viewer.pinned {
            return Ok(());
        }
        let delivery = match pin {
            Some(pin) => viewer.config.lookup(pin).await.map(Some),
            None => Ok(None),
        };
        target.gate.verify().await?;
        if target
            .admission
            .as_ref()
            .is_some_and(|rx| !*rx.borrow() || rx.has_changed().is_err())
        {
            return Err(ProxyError::Denied);
        }
        if !matches!(updates.has_changed(), Ok(false)) {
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
pub(super) async fn wake(viewer: &mut Option<Box<Viewer>>, attached: bool) -> bool {
    let Some(viewer) = viewer else {
        return pending().await;
    };
    let deadline = viewer.deadline();
    tokio::select! {
        () = async {
            match deadline {
                Some(at) => sleep_until(at).await,
                None => pending().await,
            }
        } => false,
        () = async {
            if !attached {
                return pending().await;
            }
            tokio::select! {
                () = next_change(&mut viewer.updates) => {}
                () = next_change(&mut viewer.follow) => {}
            }
        } => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use atoll_store::Store;

    #[test]
    fn lobby_pack_is_scoped_and_never_replaces_managed_content() -> anyhow::Result<()> {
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
        assert!(matches!(
            settings.pin(&backend),
            Err(ProxyError::PackUnavailable)
        ));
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
