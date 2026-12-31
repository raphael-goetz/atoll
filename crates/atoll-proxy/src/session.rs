//! One owner serializes all client writes. Destination preparation can run
//! alongside play, but only this owner commits a change of packet tables.

mod chat;
mod games;
mod lobby;
mod rooms;
mod social;

use std::{
    future::{Future, pending},
    net::IpAddr,
    pin::Pin,
    time::Duration,
};

use atoll_control::queues::Entrance;
use atoll_pack::host::PublicBaseUrl;
use atoll_routing::{
    Purpose,
    seats::{Member, RequestId, SeatError},
};
use atoll_types::{Timestamp, moderation::Check};
use atoll_wire::{
    WireError,
    bedrock::world,
    limbo, serverbound,
    switch::{self, BackendPacket, ClientPacket, ClientState},
};
use tokio::{
    sync::{mpsc, watch},
    time::{Instant, sleep, sleep_until, timeout, timeout_at},
};
use uuid::Uuid;

use crate::{
    Profile, Proxy, ProxyError, SwitchError,
    configuration::Client,
    control::{Registration, Request},
    held::Held,
    packs::{self, Viewer},
    placement::{ATTEMPTS, PAUSE, RECHECK, Target},
    revoked,
    routing::{Attempt, Standing},
    sanctions::{Refusal, UNVERIFIED, worded},
    transport::Peer,
    waiting::{Pulse, QueueEnd, Waiting, enqueue},
};

/// How long a player without a server waits until the authority confirms that
/// they may go on. A client gives up after 30 seconds without a keep-alive, and
/// nobody sends one before the waiting room.
pub(super) const VERIFY_PATIENCE: Duration = Duration::from_secs(20);

/// How long a player in the waiting room waits for a place in the queue while
/// the authority does not answer.
const AUTHORITY_PATIENCE: Duration = Duration::from_secs(60);

/// How a connection reached this proxy.
pub(super) struct Arrival {
    /// Where the client connects from.
    pub ip: IpAddr,
    /// Virtual host for routing.
    pub host: String,
    /// Where this client downloads packs, if not at the shared address.
    pub packs: Option<PublicBaseUrl>,
}

pub(super) struct Session<'a> {
    migrating: bool,
    profile: Profile,
    host: String,
    ip: IpAddr,
    // Queue seat retirement before unregistering the player. A new login
    // may start on a different worker as soon as the registration drops.
    play: Play<'a>,
    registration: Registration,
    // It goes on from the first join to the end. A kick or a warning is claimed
    // once, so a second watch could not repeat what the first one had taken.
    watch: Option<Watch>,
    // Fence a series of immediate failures, including "join then crash".
    recent: Vec<(String, u64)>,
    since: Instant,
}

struct Play<'a> {
    // What the client sent after its world loaded.
    held: Held,
    chat: Option<crate::chat::Seat>,
    notices: social::Notices,
    warnings: Option<mpsc::Receiver<String>>,
    messages: Option<mpsc::Receiver<crate::control::Mail>>,
    support: crate::sanctions::support::Desk,
    games: games::Desk,
    proxy: &'a Proxy,
    id: Uuid,
    client: Client,
    target: Target<'a>,
    entered: bool,
    // Set for good with the first world. The login limit ends there.
    arrived: watch::Sender<bool>,
    waiting: Option<Waiting<'a>>,
    // What the proxy does for this player, for the log.
    step: Step,
    since: Instant,
    started: Instant,
}

/// Ends with the text of a sanction and the time of the decision.
type Watch = Pin<Box<dyn Future<Output = Result<(Refusal, Option<Timestamp>), ProxyError>> + Send>>;

/// The part of a session that runs beside the watch on its player.
#[derive(Clone, Copy)]
enum Work {
    Join,
    Play,
}

/// Where a session stands. The log names it when the proxy ends a connection.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Step {
    /// The client loads the resources and the registries of a world.
    Configuring,
    /// The player stands in the world and the server has not reported it yet.
    AwaitingServer,
    /// The server has the player and the control plane writes down the seat.
    ConfirmingSeat,
    /// The player plays, or waits in the waiting room.
    Playing,
    /// The client leaves one world for another.
    Leaving,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Relay {
    Playing,
    Loading,
    AwaitingProof,
}

impl Relay {
    fn allow(&mut self, packet: ClientPacket<'_>) -> bool {
        match self {
            Self::Playing => true,
            Self::Loading => match packet {
                ClientPacket::PlayerLoaded => {
                    *self = Self::AwaitingProof;
                    true
                }
                ClientPacket::LoadReply
                | ClientPacket::PackResponse { .. }
                | ClientPacket::KeepAlive(_)
                | ClientPacket::ChatAck
                | ClientPacket::ChatSession
                | ClientPacket::Respawn => true,
                _ => false,
            },
            // These act on nobody else. A second "loaded" and a keep-alive
            // only report the client's state. The server grants a respawn to a
            // dead player alone, at the place and in the role it chose itself.
            // Held back, the player would wait for the server and the server
            // for the player.
            Self::AwaitingProof => matches!(
                packet,
                ClientPacket::PlayerLoaded | ClientPacket::KeepAlive(_) | ClientPacket::Respawn
            ),
        }
    }
}

async fn alarm(at: Option<Instant>) {
    match at {
        Some(at) => sleep_until(at).await,
        None => pending().await,
    }
}

impl<'a> Session<'a> {
    pub(super) async fn start(
        proxy: &'a Proxy,
        link: Peer,
        profile: Profile,
        arrival: Arrival,
        mut registration: Registration,
        target: Target<'a>,
    ) -> Result<Self, ProxyError> {
        let Arrival { ip, host, packs } = arrival;
        let client = Client {
            kicked: None,
            packs: if registration.bedrock.is_some() {
                None
            } else {
                Viewer::new(proxy, profile.id, packs)
            },
            pending_notice: None,
            link,
            state: ClientState::default(),
            limit: proxy.deadline(),
            online_mode: proxy.config.online_mode,
            owned_chat: false,
        };
        let mut session = Self {
            migrating: false,
            play: Play {
                held: Held::default(),
                chat: None,
                notices: social::Notices::new(registration.notifications.take()),
                warnings: None,
                messages: registration.messages.take(),
                support: crate::sanctions::support::Desk::default(),
                games: games::Desk::default(),
                proxy,
                id: profile.id,
                client,
                target,
                entered: false,
                arrived: watch::Sender::new(false),
                waiting: None,
                step: Step::Configuring,
                since: Instant::now(),
                started: Instant::now(),
            },
            profile,
            host,
            ip,
            registration,
            watch: None,
            recent: Vec::new(),
            since: Instant::now(),
        };
        session
            .play
            .join_chat(&session.registration, &session.profile)?;
        Ok(session)
    }

    /// Bring the player into the first world, or into a fallback. The deadline
    /// is for a client that does not finish its login. Once the player stands
    /// in a world, the server's proof and the seat take the time they need:
    /// the claim's own expiry ends them, and then the player moves elsewhere.
    pub(super) async fn begin(&mut self, deadline: Instant) -> Result<(), ProxyError> {
        let arrived = self.play.arrived.subscribe();
        let entered = {
            let entering = self.monitored(Work::Join);
            tokio::pin!(entering);
            match timeout_at(deadline, &mut entering).await {
                Ok(result) => result,
                Err(_) if *arrived.borrow() => entering.await,
                Err(_) => Err(ProxyError::Timeout),
            }
        };
        if let Err(error) = &entered {
            self.play.farewell(error).await;
        }
        entered
    }

    pub(super) async fn run(mut self) -> Result<(), ProxyError> {
        let result = self.monitored(Work::Play).await;
        if let Err(error) = &result
            && !self.migrating
        {
            self.play.farewell(error).await;
        }
        if self.migrating {
            // Closing both TCP halves immediately can reset a client still
            // acknowledging chunks before it reads Transfer or Disconnect.
            // Retire the backend first. Discard bounded client input until
            // the peer closes, without relaying or accepting any more play.
            self.play.target.server = None;
            self.play.waiting = None;
            // The old socket can no longer act on behalf of this player.
            // Release ownership now so the new login need not wait for EOF.
            drop(self.registration);
            if let Peer::Bedrock(client) = &mut self.play.client.link {
                client.retire_admission();
            }
            let _ = timeout(Duration::from_secs(2), async {
                while let Ok(batch) = self.play.client.link.receive_batch().await {
                    if batch.iter().any(Result::is_err) {
                        break;
                    }
                }
            })
            .await;
        } else if !matches!(
            result,
            Err(ProxyError::Wire(WireError::Io(_)) | ProxyError::Io(_) | ProxyError::Timeout)
        ) {
            self.play.departing();
            if let Some(waiting) = &mut self.play.waiting {
                waiting.denied();
            }
        }
        result
    }

    async fn join(&mut self) -> Result<(), ProxyError> {
        match self
            .play
            .enter(&mut self.registration, Entrance::Address(self.host.clone()))
            .await
        {
            Err(ProxyError::Backend) => self.recover(true).await,
            Ok(()) => {
                self.confirm();
                Ok(())
            }
            Err(error) => Err(error),
        }
    }

    async fn work(&mut self, work: Work) -> Result<(), ProxyError> {
        match work {
            Work::Join => self.join().await,
            Work::Play => self.process().await,
        }
    }

    /// A ban or a lost ownership ends the session at once, also while the
    /// player is still loading.
    async fn monitored(&mut self, work: Work) -> Result<(), ProxyError> {
        let Some(identity) = &self.registration.identity else {
            return self.work(work).await;
        };
        let mut watch: Watch = match self.watch.take() {
            Some(watch) => watch,
            None => {
                let (sender, receiver) = mpsc::channel(32);
                self.play.warnings = Some(receiver);
                Box::pin(identity.monitor(sender))
            }
        };
        let mut stale = self.registration.stale.clone();
        let (reason, issued) = tokio::select! {
            biased;
            result = &mut watch => result?,
            _=stale.wait_for(|fenced|*fenced)=>("Session ownership changed".into(),None),
            result = self.work(work) => {
                self.watch = Some(watch);
                return result;
            }
        };
        if let Some(waiting) = &mut self.play.waiting {
            waiting.denied();
        }
        // The entire relay has stopped. A slow peer cannot stretch a live
        // ban to the normal transport timeout or keep playing on the backend.
        self.registration.moving();
        self.play.departing();
        self.play.target.server = None;
        let result = timeout(Duration::from_millis(250), async {
            self.play.client.link.before_disconnect().await?;
            self.play.refuse(&reason).await
        })
        .await;
        if let Some(elapsed) = issued.and_then(|at| Timestamp::now().duration_since(at))
            && self
                .play
                .proxy
                .metrics
                .sanctions
                .latency
                .observe(elapsed.as_secs_f64())
                .is_err()
        {
            tracing::warn!("Sanction latency observation rejected");
        }
        // A stalled client may read on. Farewell then tries once more and must
        // give this reason, not a general one.
        result.unwrap_or(Err(ProxyError::Restricted(reason)))
    }

    async fn process(&mut self) -> Result<(), ProxyError> {
        while !self.migrating {
            let retry = self.play.waiting.as_ref().and_then(|w| w.retry);
            let request = self
                .play
                .relay(async {
                    tokio::select! {
                        request = self.registration.requests.recv() => request,
                        () = alarm(retry) => None,
                    }
                })
                .await;
            let result = match request {
                Err(ProxyError::Backend) => self.recover(false).await,
                Err(error) => Err(error),
                Ok(request) => {
                    if let Some(migration) = request.as_ref().and_then(|req| req.migration) {
                        let reply = request.ok_or(ProxyError::Denied)?.reply;
                        match self.prepare_migration(migration).await {
                            Ok(packets) => {
                                // Only this writer can send Transfer. Once sent, the old
                                // backend closes and the existing grant clock starts.
                                self.registration.moving();
                                // Do not let a slow reader hold a moving registration
                                // past the handoff lifetime or owner lease.
                                timeout(Duration::from_secs(2), async {
                                    if let Peer::Bedrock(client) = &mut self.play.client.link {
                                        client
                                            .dismiss("Server restarting. Please reconnect.")
                                            .await?;
                                    } else {
                                        for packet in packets {
                                            self.play.client.link.send(packet).await?;
                                        }
                                    }
                                    Ok::<_, ProxyError>(())
                                })
                                .await
                                .map_err(|_| ProxyError::Timeout)??;
                                self.migrating = true;
                                let _ = reply.send(Ok(()));
                                return Ok(());
                            }
                            Err(Halt::Refused(error)) => {
                                let _ = reply.send(Err(error));
                                continue;
                            }
                            Err(Halt::Ended(error)) => {
                                let _ = reply.send(Err(SwitchError::Unavailable));
                                let recovered = match error {
                                    ProxyError::Backend => self.recover(false).await,
                                    error => Err(error),
                                };
                                match recovered {
                                    Err(ProxyError::PackHeld) => self.hold_for_packs().await?,
                                    recovered => recovered?,
                                }
                                continue;
                            }
                        }
                    }
                    if request.is_none()
                        && let Some(waiting) = &mut self.play.waiting
                    {
                        let client = &mut self.play.client;
                        match waiting
                            .update(&mut client.link, client.state.locale())
                            .await?
                        {
                            Pulse::Try => {}
                            Pulse::Wait => continue,
                            Pulse::Return(reason) => {
                                self.play
                                    .return_to_lobby(&self.registration, reason)
                                    .await?;
                                continue;
                            }
                            Pulse::Lost => {
                                self.play.requeue(&self.registration, &self.host).await?;
                                continue;
                            }
                        }
                    }
                    self.move_to(request).await
                }
            };
            match result {
                Err(ProxyError::PackHeld) => self.hold_for_packs().await?,
                result => result?,
            }
        }
        Ok(())
    }

    async fn prepare_migration(
        &mut self,
        migration: crate::control::Migration,
    ) -> Result<Vec<Vec<u8>>, Halt> {
        use crate::sanctions::{Gate, Offer, Operation};
        use atoll_wire::migration::{Cookie, store, transfer};
        let proxy = self.play.proxy;
        let network = proxy.seats.network.as_ref().ok_or(SwitchError::Denied)?;
        let identity = self
            .registration
            .identity
            .as_ref()
            .ok_or(SwitchError::Denied)?;
        let member = identity.member().map_err(|_| SwitchError::Stale)?;
        if member.epoch != migration.epoch {
            return Err(SwitchError::Stale.into());
        }
        if !proxy.config.online_mode {
            return Err(SwitchError::Denied.into());
        }
        let gate = Gate::new(Some(identity), None, Check::Transfer);
        identity
            .checkpoint()
            .await
            .map_err(|_| SwitchError::Denied)?;
        gate.verify().await.map_err(|_| SwitchError::Denied)?;
        let offer: Offer = network
            .call(Operation::Issue {
                member,
                destination: migration.destination,
                host: self.host.clone(),
                waiting: self.play.waiting.as_ref().and_then(Waiting::attachment),
            })
            .await
            .map_err(|_| SwitchError::Unavailable)?;
        self.play.settled().await.map_err(Halt::Ended)?;
        self.play
            .target
            .check()
            .await
            .map_err(|_| SwitchError::Denied)?;
        gate.verify().await.map_err(|_| SwitchError::Denied)?;
        if self.registration.bedrock.is_some() {
            // The advertised endpoint and transfer cookie belong to Java.
            // Preserve the grant and request a normal Bedrock reconnect.
            return Ok(Vec::new());
        }
        if !migration.capable {
            return Ok(vec![
                limbo::disconnect("Server restarting. Please reconnect.")
                    .map_err(|_| SwitchError::Unavailable)?,
            ]);
        }
        let endpoint = offer.endpoint;
        Ok(vec![
            store(Cookie(offer.cookie)).map_err(|_| SwitchError::Unavailable)?,
            transfer(&endpoint.host, endpoint.port).map_err(|_| SwitchError::Unavailable)?,
        ])
    }

    // Never leave an unsuccessfully updated viewer in a gameplay world.
    // Do not automatically retry the failed release on the limbo backoff.
    async fn hold_for_packs(&mut self) -> Result<(), ProxyError> {
        self.registration.moving();
        self.play.departing();
        self.play.target.server = None;
        self.play.target.admission = None;
        let target = match self.shelter(Instant::now() + VERIFY_PATIENCE).await {
            Ok(target) => target,
            Err(ProxyError::Restricted(reason)) => return self.play.refuse(&reason).await,
            Err(_) => {
                return self
                    .play
                    .client
                    .kick(atoll_wire::packs::disconnect(false, true)?, false)
                    .await;
            }
        };
        self.play.abandon_held().await?;
        self.play
            .client
            .leave_play(None, &self.play.target.gate, None)
            .await?;
        self.play.target = target;
        self.play.configure(&mut self.registration).await?;
        self.play.wait(None, &self.registration).await?;
        self.confirm();
        let message = if self.play.client.state.locale().starts_with("de_") {
            "Das Ressourcenpaket konnte nicht geladen werden. Bitte verbinde dich erneut."
        } else {
            "The resource pack could not be applied. Reconnect to try again."
        };
        self.play.client.link.status(message).await
    }

    async fn move_to(&mut self, request: Option<Request>) -> Result<(), ProxyError> {
        let proxy = self.play.proxy;
        let started = Instant::now();
        if request.is_none() {
            proxy.metrics.retries.increment(1);
            if let Some(waiting) = &mut self.play.waiting {
                waiting.later();
            }
        }
        // Keep the original play stream usable while proving that the
        // authority can still transfer this exact epoch. Never cut over on
        // cached policy alone, even within the disconnection grace period.
        if let Some(identity) = &self.registration.identity {
            match self.play.relay(identity.checkpoint()).await {
                Err(ProxyError::Backend) => {
                    Self::report(request, Err(SwitchError::Unavailable));
                    return self.recover(false).await;
                }
                Err(error) => return Err(error),
                Ok(Err(error)) => {
                    if request.is_some() {
                        proxy.metrics.switch_failures.increment(1);
                        if let Some(reason) = refusal(&error)
                            && !request.as_ref().is_some_and(Request::evacuates)
                        {
                            self.play
                                .client
                                .link
                                .status(worded(reason, self.play.german()))
                                .await?;
                        }
                    }
                    Self::report(request, Err(SwitchError::Denied));
                    return Ok(());
                }
                Ok(Ok(())) => {}
            }
        }
        // The end of a round can have taken the player to a lobby already.
        if request.as_ref().is_some_and(Request::seeks_lobby) && self.play.in_lobby() {
            Self::report(request, Ok(()));
            return Ok(());
        }
        let mut request = match request {
            Some(request) if request.room().is_some() => {
                return self.join_room(request, started).await;
            }
            other => other,
        };
        let follow = request.as_ref().and_then(|r| r.follow);
        let assignment = loop {
            let mut route = proxy.route_request(self.profile.id, &self.host, Purpose::StaffMove);
            let action = if let Some(ref directed) = request {
                if let Err(failure) = directed.check(&proxy.switches, None) {
                    Self::report(request, Err(failure));
                    return Ok(());
                }
                directed.apply(&mut route)
            } else if let Some(waiting) = &self.play.waiting {
                waiting.apply(&mut route)
            } else {
                route = route.fallback();
                Check::Fallback
            };
            let source = self
                .play
                .target
                .server
                .as_ref()
                .map(|s| s.assignment.backend.endpoint);
            let failed = if request.is_none() {
                self.recent.as_slice()
            } else {
                &[]
            };
            let attempt = Attempt {
                id: request
                    .as_ref()
                    .map(|r| r.id)
                    .or_else(|| self.play.waiting.as_ref().and_then(Waiting::offer))
                    .unwrap_or_else(RequestId::generate),
                registration: &self.registration,
                action,
                source,
                failed,
                grant: None,
                evacuates: request.as_ref().is_some_and(Request::evacuates),
            };
            if let Some(offer) = follow
                && !self
                    .play
                    .allowed_follow(offer, route.instance.as_deref())
                    .await
            {
                Self::report(request, Err(SwitchError::Stale));
                return Ok(());
            }
            match self.play.relay(proxy.assign(route, attempt)).await {
                Ok(Ok(assignment)) => break assignment,
                Ok(Err(error)) => {
                    if request.as_mut().is_some_and(|r| r.widen(&error)) {
                        continue;
                    }
                    if request.is_none() {
                        self.recent.clear();
                    }
                    return self.reject_move(request, error).await;
                }
                Err(error) => {
                    Self::report(request, Err(SwitchError::Unavailable));
                    if matches!(error, ProxyError::Backend) {
                        return self.recover(false).await;
                    }
                    return Err(error);
                }
            }
        };
        if let Some(ref directed) = request
            && let Err(failure) = directed.check(&proxy.switches, Some(&assignment.backend))
        {
            Self::report(request, Err(failure));
            return Ok(());
        }
        self.registration.moving();
        let key = (
            assignment.backend.replica.clone(),
            assignment.backend.generation,
        );
        // The check can wait for a report. Keep the old world running.
        let prepare = async {
            let (target, _) = proxy
                .prepare(
                    assignment,
                    &self.profile,
                    self.ip,
                    self.registration.bedrock.as_deref(),
                )
                .await?;
            let checked = target.check().await;
            Ok::<_, ProxyError>((target, checked))
        };
        let result = match self.play.relay(prepare).await {
            Ok(Ok((target, checked))) => checked.map(|()| target),
            // Only a player who picked a game from a menu has somewhere to
            // return to. Everybody else reads why the server refused them.
            Ok(Err(ProxyError::Refused(reason)))
                if request.is_none() && !self.play.waiting.as_ref().is_some_and(Waiting::menu) =>
            {
                return self.play.disconnect(&reason).await;
            }
            Ok(Err(error)) => {
                if request.is_none() {
                    self.remember(key);
                }
                Err(error)
            }
            Err(error) => {
                Self::report(request, Err(SwitchError::Unavailable));
                if matches!(error, ProxyError::Backend) {
                    return self.recover(false).await;
                }
                return Err(error);
            }
        };
        let mut target = match result {
            Ok(target) => target,
            Err(error) => {
                self.confirm();
                return self.reject_move(request, error).await;
            }
        };

        if let Some(ref directed) = request
            && let Err(failure) = directed.check(
                &proxy.switches,
                target.server.as_ref().map(|s| &s.assignment.backend),
            )
        {
            self.confirm();
            Self::report(request, Err(failure));
            return Ok(());
        }
        if let Some(offer) = follow {
            let replica = target
                .server
                .as_ref()
                .map(|s| s.assignment.backend.replica.as_str());
            if !self.play.allowed_follow(offer, replica).await || !target.gate.bind_follow(offer) {
                self.confirm();
                Self::report(request, Err(SwitchError::Stale));
                return Ok(());
            }
        }
        self.cut_over(target, request, started).await
    }

    async fn cut_over(
        &mut self,
        target: Target<'a>,
        request: Option<Request>,
        started: Instant,
    ) -> Result<(), ProxyError> {
        // A cancellation can arrive while a backend is being prepared. Drop
        // that hold before withdrawing the ticket, without leaving limbo.
        if self.play.waiting.as_ref().is_some_and(Waiting::cancelled) {
            self.confirm();
            Self::report(request, Err(SwitchError::Stale));
            return Ok(());
        }
        let proxy = self.play.proxy;
        if target.needs_rejoin() {
            if !self.rejoin(target, request).await? {
                self.confirm();
            }
            return Ok(());
        }
        self.play.abandon_held().await?;
        // This is the point of no return. Never resume the old play stream
        // after requesting a change of packet tables.
        self.play.at(Step::Leaving);
        tokio::select! {
            biased;
            () = revoked(&mut self.play.target.admission) => return Err(ProxyError::Denied),
            result = self.play.client.leave_play(
                self.play.target.server.as_deref_mut(),
                &self.play.target.gate,
                self.play.waiting.as_mut(),
            ) => result?,
        }
        // A final command can precede the acknowledgement on the wire.
        // Retire the prepared seat before withdrawing its roster.
        if self.play.waiting.as_ref().is_some_and(Waiting::cancelled) {
            drop(target);
            Self::report(request, Err(SwitchError::Stale));
            return self.recover(false).await;
        }
        self.play.departing();
        self.play.target = target;
        let entrance = match request.as_ref().and_then(Request::room) {
            Some(group) => Entrance::Menu { group },
            None => Entrance::Fallback {
                host: self.host.clone(),
            },
        };
        match self.play.enter(&mut self.registration, entrance).await {
            Ok(()) => {
                self.confirm();
                self.since = Instant::now();
                proxy.metrics.switches.increment(1);
                tracing::debug!(
                    elapsed_ms = started.elapsed().as_millis(),
                    "Backend switch completed"
                );
                let result = self
                    .play
                    .waiting
                    .as_ref()
                    .map_or(Ok(()), Waiting::enrollment);
                Self::report(request, result);
                Ok(())
            }
            Err(error) => {
                proxy.metrics.switch_failures.increment(1);
                Self::report(request, Err(SwitchError::Unavailable));
                if matches!(error, ProxyError::Backend) {
                    self.recover(true).await
                } else {
                    Err(error)
                }
            }
        }
    }

    async fn reload_fallback(&mut self, target: Target<'a>) -> Result<bool, ProxyError> {
        let server = target.server.as_ref().ok_or(ProxyError::Backend)?;
        let backend = &server.assignment.backend;
        let key = (backend.replica.clone(), backend.generation);
        if self.rejoin(target, None).await? {
            return Ok(true);
        }
        // The listener may be draining, closed or out of return tickets.
        // Let another compatible lobby have the next attempt.
        self.remember(key);
        Ok(false)
    }

    async fn rejoin(
        &mut self,
        target: Target<'a>,
        request: Option<Request>,
    ) -> Result<bool, ProxyError> {
        let proxy = self.play.proxy;
        // A follow authorization belongs to the old epoch. A draining
        // listener cannot promise that a new connection will be accepted.
        if proxy.switches.draining() || request.as_ref().is_some_and(|r| r.follow.is_some()) {
            Self::report(request, Err(SwitchError::Unavailable));
            return Ok(false);
        }
        let passport = self
            .registration
            .bedrock
            .as_ref()
            .ok_or(ProxyError::Backend)?;
        let Some(pending) = passport.returning(
            &target,
            request.map(|r| r.reply),
            proxy.config.max_connections,
        ) else {
            return Ok(false);
        };
        let Peer::Bedrock(client) = &mut self.play.client.link else {
            return Err(ProxyError::Backend);
        };
        timeout(Duration::from_secs(2), client.rejoin())
            .await
            .map_err(|_| ProxyError::Timeout)??;
        pending.sent();
        self.play.departing();
        self.migrating = true;
        Ok(true)
    }

    async fn reject_move(
        &mut self,
        request: Option<Request>,
        error: ProxyError,
    ) -> Result<(), ProxyError> {
        if request.is_none() {
            if self.play.waiting.as_ref().is_some_and(Waiting::menu)
                && matches!(
                    error,
                    ProxyError::Denied | ProxyError::Restricted(_) | ProxyError::Refused(_)
                )
            {
                return self
                    .play
                    .return_to_lobby(&self.registration, QueueEnd::Unavailable)
                    .await;
            }
            return Ok(());
        }
        self.play.proxy.metrics.switch_failures.increment(1);
        tracing::debug!("Destination preparation failed, preserving current session");
        let failure = match error {
            ProxyError::Restricted(_) | ProxyError::Unverified => {
                // A drain repeats every second, and the player asked for nothing.
                if !request.as_ref().is_some_and(Request::evacuates)
                    && let Some(reason) = refusal(&error)
                {
                    self.play
                        .client
                        .link
                        .status(worded(reason, self.play.german()))
                        .await?;
                }
                SwitchError::Denied
            }
            // Nobody has told the player why yet.
            ProxyError::Denied if !request.as_ref().is_some_and(Request::asked) => {
                SwitchError::Denied
            }
            ProxyError::Full => SwitchError::Full,
            _ => SwitchError::Unavailable,
        };
        Self::report(request, Err(failure));
        Ok(())
    }

    fn report(request: Option<Request>, result: Result<(), SwitchError>) {
        if let Some(request) = request {
            // A staff command submits without waiting on its own socket.
            let _ = request.reply.send(result);
        }
    }

    fn confirm(&mut self) {
        let server = self.play.target.server.as_ref();
        let destination = server.map(|server| &server.assignment.seat.claim);
        self.registration
            .located_in(server.is_some_and(|server| server.assignment.backend.hosted));
        self.registration.confirm(destination);
        if let Peer::Bedrock(client) = &self.play.client.link {
            client
                .attempt()
                .mark("confirmed", "The network could not confirm the player.");
            client.attempt().finish(None);
        }
        if let Some(passport) = &self.registration.bedrock
            && passport.arrived(destination)
        {
            self.play.proxy.metrics.switches.increment(1);
        }
        self.play.located();
        self.play.greet();
    }

    fn remember(&mut self, key: (String, u64)) {
        // Keep the entire failed prefix until a limbo retry exhausts the
        // directory. Otherwise a small set of dead endpoints can starve it.
        if self.recent.len() >= 4096 {
            self.recent.clear();
        }
        self.recent.push(key);
    }

    /// Wait until the authority confirms that this session still owns the
    /// player and that the proxy knows every decision about them. A player
    /// without a server goes nowhere before that.
    async fn verified(&mut self, deadline: Instant) -> Result<(), ProxyError> {
        let Some(identity) = &mut self.registration.identity else {
            return Ok(());
        };
        let mut told = false;
        loop {
            match self.play.apart(identity.settle()).await? {
                Err(ProxyError::Unverified) if Instant::now() < deadline => {
                    if !told {
                        tracing::warn!("The authority does not answer, a player waits for it");
                        told = true;
                    }
                    self.play.apart(sleep(PAUSE)).await?;
                }
                result => return result,
            }
        }
    }

    /// The waiting room, as soon as the player may enter it.
    async fn shelter(&mut self, deadline: Instant) -> Result<Target<'a>, ProxyError> {
        loop {
            self.verified(deadline).await?;
            let room = self
                .play
                .proxy
                .waiting_room(
                    &self.profile,
                    self.registration.identity.as_ref(),
                    Check::Fallback,
                )
                .await;
            match room {
                Err(ProxyError::Unverified) if Instant::now() < deadline => {
                    self.play.apart(sleep(PAUSE)).await?;
                }
                result => return result,
            }
        }
    }

    /// Drop the server that failed and leave the client where it can wait.
    async fn abandon(&mut self, failed_config: bool) -> Result<(), ProxyError> {
        self.play.abandon_held().await?;
        self.play.departing();
        self.play.target.admission = None;
        if let Some(old) = self.play.target.server.take() {
            let b = &old.assignment.backend;
            self.remember((b.replica.clone(), b.generation));
        }
        if failed_config && !self.play.entered && self.registration.bedrock.is_none() {
            if self.play.client.link.playing() {
                // Finish was acknowledged but Join Game never arrived.
                // Establish a play listener before asking for another ACK.
                self.play.client.spawn().await?;
                // The player stands in a world, if only in an empty one.
                self.play.arrived.send_replace(true);
            } else {
                self.play.client.fence().await?;
            }
        }
        Ok(())
    }

    async fn recover(&mut self, failed_config: bool) -> Result<(), ProxyError> {
        // Recovery can run inside an already nested move and configuration.
        // Keep a second admission and relay off the worker's call stack.
        Box::pin(self.recover_lobby(failed_config)).await
    }

    async fn recover_lobby(&mut self, failed_config: bool) -> Result<(), ProxyError> {
        let proxy = self.play.proxy;
        self.registration.moving();
        proxy.metrics.fallbacks.increment(1);
        if matches!(self.play.step, Step::AwaitingServer | Step::ConfirmingSeat) {
            let server = self.play.target.server.as_ref();
            tracing::warn!(
                step = ?self.play.step,
                server = server.map(|server| server.assignment.backend.replica.as_str()),
                step_ms = self.play.since.elapsed().as_millis(),
                connected_ms = self.play.started.elapsed().as_millis(),
                "A server did not take an arriving player, who moves to a lobby"
            );
        } else {
            tracing::debug!(failed_config, "Starting lobby fallback");
        }
        if self.since.elapsed() >= Duration::from_secs(10) {
            self.recent.clear();
        }
        self.abandon(failed_config).await?;
        let deadline = Instant::now() + VERIFY_PATIENCE;
        match self.verified(deadline).await {
            Err(ProxyError::Restricted(reason)) => return self.play.refuse(&reason).await,
            result => result?,
        }
        for attempt in 0..=ATTEMPTS {
            let target = if self.play.waiting.is_none()
                && attempt < ATTEMPTS
                && self.recent.len() <= ATTEMPTS
                && let Ok(assignment) = self
                    .play
                    .apart(proxy.assign(
                        proxy.route_request(self.profile.id, &self.host, Purpose::Fallback),
                        Attempt {
                            id: RequestId::generate(),
                            registration: &self.registration,
                            action: Check::Fallback,
                            source: None,
                            failed: &self.recent,
                            grant: None,
                            evacuates: false,
                        },
                    ))
                    .await?
            {
                let key = (
                    assignment.backend.replica.clone(),
                    assignment.backend.generation,
                );
                let prepare = proxy.prepare(
                    assignment,
                    &self.profile,
                    self.ip,
                    self.registration.bedrock.as_deref(),
                );
                match self.play.apart(Box::pin(prepare)).await? {
                    Ok((target, _)) => target,
                    Err(ProxyError::Refused(reason)) => {
                        return self.play.disconnect(&reason).await;
                    }
                    Err(_) => {
                        self.remember(key);
                        continue;
                    }
                }
            } else {
                match self.shelter(deadline).await {
                    Ok(target) => target,
                    Err(ProxyError::Restricted(reason)) => {
                        return self.play.refuse(&reason).await;
                    }
                    Err(error) => return Err(error),
                }
            };
            if target.needs_rejoin() {
                if self.reload_fallback(target).await? {
                    return Ok(());
                }
                continue;
            }
            if self.play.client.link.playing() {
                self.play.at(Step::Leaving);
                self.play
                    .client
                    .leave_play(None, &self.play.target.gate, self.play.waiting.as_mut())
                    .await?;
            }
            self.play.target = target;
            match self
                .play
                .enter(
                    &mut self.registration,
                    Entrance::Fallback {
                        host: self.host.clone(),
                    },
                )
                .await
            {
                Err(ProxyError::Backend) => self.abandon(true).await?,
                Ok(()) => {
                    self.confirm();
                    self.since = Instant::now();
                    return Ok(());
                }
                Err(error) => return Err(error),
            }
        }
        Err(ProxyError::Backend)
    }
}

/// What the player reads about a move that the network's rules stopped.
fn refusal(error: &ProxyError) -> Option<&str> {
    match error {
        ProxyError::Restricted(reason) => Some(reason.message()),
        ProxyError::Unverified => Some(UNVERIFIED),
        _ => None,
    }
}

/// Why a migration to another proxy did not start.
enum Halt {
    Refused(SwitchError),
    /// The session itself failed while its world kept running.
    Ended(ProxyError),
}

impl From<SwitchError> for Halt {
    fn from(error: SwitchError) -> Self {
        Self::Refused(error)
    }
}

impl Play<'_> {
    fn at(&mut self, step: Step) {
        self.step = step;
        self.since = Instant::now();
    }

    /// Wait for the current server's next report while its world keeps
    /// running. Another check then decides.
    async fn settled(&mut self) -> Result<(), ProxyError> {
        let deadline = Instant::now() + PAUSE;
        while Instant::now() < deadline
            && self
                .target
                .server
                .as_ref()
                .is_some_and(|server| server.assignment.standing() == Standing::Paused)
        {
            self.relay(sleep(RECHECK)).await?;
        }
        Ok(())
    }

    /// Say why the proxy ends this connection, so that a player never sees it
    /// just close and the log has a reason. Best effort: the client may be gone.
    async fn farewell(&mut self, error: &ProxyError) {
        // The client left.
        if matches!(
            error,
            ProxyError::Io(_) | ProxyError::Wire(WireError::Io(_))
        ) {
            return;
        }
        let server = self
            .target
            .server
            .as_ref()
            .map(|server| server.assignment.backend.replica.as_str());
        // A kick has already told the player why.
        if self.client.link.dismissed() {
            tracing::warn!(
                reason = self.client.kicked,
                step = ?self.step,
                server,
                waiting = self.waiting.is_some(),
                step_ms = self.since.elapsed().as_millis(),
                connected_ms = self.started.elapsed().as_millis(),
                "A player was kicked"
            );
            return;
        }
        // Keep static protocol reasons. Codec and I/O sources can include
        // packet fields and peer details.
        let cause = match error {
            ProxyError::Wire(WireError::Invalid(reason)) => Some(*reason),
            _ => None,
        };
        tracing::warn!(
            %error,
            cause,
            step = ?self.step,
            server,
            waiting = self.waiting.is_some(),
            step_ms = self.since.elapsed().as_millis(),
            connected_ms = self.started.elapsed().as_millis(),
            "Proxy ends a player's connection"
        );
        // A revoked admission has no text for the player. Only the log has it.
        if matches!(error, ProxyError::Denied) {
            return;
        }
        let german = self.german();
        let _ = timeout(Duration::from_millis(250), async {
            self.client.link.before_disconnect().await?;
            let reason = match error {
                ProxyError::Restricted(reason) => return self.refuse(reason).await,
                ProxyError::Unverified => UNVERIFIED,
                _ if german => {
                    "Die Verbindung zum Server ist abgebrochen. Bitte verbinde dich erneut."
                }
                _ => "The connection to the server was interrupted. Reconnect to continue.",
            };
            self.disconnect(reason).await
        })
        .await;
    }

    /// The server that these packets were for never took the player. Call this
    /// before the client's next packet is read, so that newer settings win.
    async fn abandon_held(&mut self) -> Result<(), ProxyError> {
        let unsent = self.held.abandon(&mut self.client.state)?;
        for (uuid, status) in unsent.packs {
            self.client.pack_response(uuid, status, None, true).await?;
        }
        if unsent.message {
            self.client.pending_notice = Some("Message not delivered. Send it again.".into());
        }
        Ok(())
    }

    fn departing(&mut self) {
        if let Some(server) = self.target.server.as_mut() {
            server.assignment.seat.departing();
        }
    }

    async fn refuse(&mut self, reason: &Refusal) -> Result<(), ProxyError> {
        // Enforcement has priority over the optional instructions. Leave
        // time for delivery even when the control store is busy.
        let render = reason.disconnect_text(self.proxy.web_appeals.as_ref());
        let text = timeout(Duration::from_millis(100), render)
            .await
            .unwrap_or_else(|_| reason.message().into());
        self.disconnect(&text).await
    }

    async fn disconnect(&mut self, reason: &str) -> Result<(), ProxyError> {
        let reason = worded(reason, self.german());
        if let Peer::Bedrock(client) = &mut self.client.link {
            client.dismiss(reason).await?;
            return Err(ProxyError::Denied);
        }
        let packet = if self.client.link.playing() {
            limbo::disconnect(reason)?
        } else {
            limbo::config_disconnect(reason)?
        };
        self.client.kick(packet, false).await
    }

    async fn enter(
        &mut self,
        registration: &mut Registration,
        entrance: Entrance,
    ) -> Result<(), ProxyError> {
        if self.target.server.is_none()
            && let Some(waiting) = &mut self.waiting
            && waiting.cancelled()
        {
            let menu = waiting.menu();
            waiting.reentered();
            self.leave_game(QueueEnd::Cancelled).await?;
            if !menu {
                return self.disconnect("Cancelled").await;
            }
            self.configure(registration).await?;
            self.enqueue(registration.member()?, Entrance::Address(String::new()))
                .await?;
            let reason = QueueEnd::Cancelled.message(self.german());
            self.client.link.status(reason).await?;
            return self.begin_wait().await;
        }
        self.configure(registration).await?;
        if self.target.server.is_none() {
            return self.wait(Some(entrance), registration).await;
        }
        if let Some(mut waiting) = self.waiting.take() {
            waiting.confirmed();
        }
        self.command_palette().await
    }

    async fn wait(
        &mut self,
        entrance: Option<Entrance>,
        registration: &Registration,
    ) -> Result<(), ProxyError> {
        let menu = matches!(entrance, Some(Entrance::Menu { .. }));
        self.waiting = Some(Waiting::new(self.proxy, menu));
        if let Some(entrance) = entrance {
            self.enqueue(registration.member()?, entrance).await?;
        }
        self.begin_wait().await
    }

    async fn begin_wait(&mut self) -> Result<(), ProxyError> {
        self.command_palette().await?;
        if let Some(waiting) = &mut self.waiting {
            waiting
                .begin(&mut self.client.link, self.client.state.locale())
                .await?;
        }
        Ok(())
    }

    /// Ask for the same place during grace. After that, a menu visitor
    /// goes back to a lobby and an address arrival joins at the end.
    async fn requeue(&mut self, registration: &Registration, host: &str) -> Result<(), ProxyError> {
        tracing::warn!(
            connected_ms = self.started.elapsed().as_millis(),
            "A waiting player's queue lease expired, checking for a retained place"
        );
        if let Some(waiting) = &self.waiting
            && waiting.menu()
            && let Some(ticket) = waiting.attachment()
        {
            return self
                .enqueue(registration.member()?, Entrance::Resume { ticket })
                .await;
        }
        if let Some(waiting) = &mut self.waiting {
            waiting.lost();
        }
        let lobby = self.waiting.as_ref().is_some_and(Waiting::admission);
        let address = if lobby { "" } else { host };
        self.enqueue(registration.member()?, Entrance::Address(address.into()))
            .await
    }

    /// Get a place in the queue. The player already stands in the waiting
    /// room, so an authority that is away for a moment is no reason to end
    /// that. Keep-alives go on in the meantime, and a client that leaves is
    /// noticed.
    async fn enqueue(&mut self, member: Member, mut entrance: Entrance) -> Result<(), ProxyError> {
        let (proxy, id) = (self.proxy, self.id);
        let patience = Instant::now() + AUTHORITY_PATIENCE;
        let mut notice = None;
        let mut told = false;
        loop {
            match self.relay(enqueue(proxy, id, member, &entrance)).await? {
                Ok(place) => {
                    if let Some(waiting) = &mut self.waiting {
                        waiting.attach(place)?;
                    }
                    if let Some(line) = notice {
                        self.client.link.status(line).await?;
                    }
                    return Ok(());
                }
                Err(SeatError::Expired | SeatError::Stale)
                    if matches!(entrance, Entrance::Resume { .. }) =>
                {
                    let reason = self.leave_game(QueueEnd::Expired).await?;
                    notice = Some(reason.message(self.german()));
                    entrance = Entrance::Address(String::new());
                }
                // A mode may be full or still have the player in a match.
                // Try lobby admission once. An explicit return already asks
                // for that line, and a network-wide limit applies to both.
                Err(error @ (SeatError::Ineligible | SeatError::Full)) if !matches!(&entrance, Entrance::Address(host) if host.is_empty()) =>
                {
                    tracing::warn!("A queue refused a player, trying the lobby");
                    entrance = Entrance::Address(String::new());
                    if self.waiting.as_ref().is_some_and(Waiting::menu) {
                        let reason = if error == SeatError::Full {
                            QueueEnd::Full
                        } else {
                            QueueEnd::Unavailable
                        };
                        let reason = self.leave_game(reason).await?;
                        notice = Some(reason.message(self.german()));
                    } else if error == SeatError::Full {
                        notice = Some(if self.german() {
                            "Dieser Modus ist voll oder startet gerade. Du wartest auf eine Lobby."
                        } else {
                            "This mode is full or about to start. You are waiting for a lobby."
                        });
                    }
                }
                Err(SeatError::Full | SeatError::GlobalFull) => {
                    let reason = if self.german() {
                        "Die Warteschlange ist voll oder geschlossen."
                    } else {
                        "Queue full or locked"
                    };
                    return self.disconnect(reason).await;
                }
                Err(SeatError::Ineligible) => {
                    let reason = if self.german() {
                        "Du kannst hier gerade nicht warten. Bitte verbinde dich erneut."
                    } else {
                        "You cannot wait here at the moment. Reconnect to try again."
                    };
                    return self.disconnect(reason).await;
                }
                Err(_) if Instant::now() < patience => {
                    if !told {
                        told = true;
                        let line = if self.german() {
                            "Das Netzwerk antwortet gerade nicht. Du bleibst verbunden."
                        } else {
                            "The network does not answer at the moment. You stay connected."
                        };
                        self.client.link.status(line).await?;
                    }
                    self.relay(sleep(PAUSE)).await?;
                }
                Err(_) => return Err(ProxyError::Backend),
            }
        }
    }

    async fn configure(&mut self, registration: &mut Registration) -> Result<(), ProxyError> {
        self.entered = false;
        self.at(Step::Configuring);
        if let Some(server) = self.target.server.as_mut() {
            server.assignment.seat.entering();
        }
        let configured = self.client.configure(&mut self.target, registration).await;
        if let Peer::Bedrock(client) = &mut self.client.link
            && client.take_cancel()
            && let Some(waiting) = &mut self.waiting
            && waiting.cancel_during_move()
            && configured.is_ok()
        {
            return Err(ProxyError::Backend);
        }
        match configured {
            // A first Bedrock visit with a pack finishes opening only after
            // Minecraft accepts the resources. The server may refuse it then.
            Err(ProxyError::Refused(reason)) => return self.disconnect(&reason).await,
            Err(ProxyError::Restricted(reason)) => return self.refuse(&reason).await,
            Err(ProxyError::PackUnavailable) => {
                return self
                    .client
                    .kick(atoll_wire::packs::disconnect(false, false)?, false)
                    .await;
            }
            // The new server waits for nobody. The waiting room does.
            Err(ProxyError::Unverified) if self.target.server.is_some() => {
                return Err(ProxyError::Backend);
            }
            result => result?,
        }
        self.entered = true;
        self.arrived.send_replace(true);
        if let Some(reason) = self.client.pending_notice.take() {
            self.client.link.status(&reason).await?;
        }
        if let Some(server) = self.target.server.as_mut() {
            // Require both the load acknowledgement on this connection
            // and the runtime's authenticated proof for the same arrival.
            let mut proof = server.proof.take();
            if let Some(pending) = &mut proof {
                self.at(Step::AwaitingServer);
                // Bedrock waits for initialization inside configure().
                let mode = if registration.bedrock.is_some() {
                    Relay::AwaitingProof
                } else {
                    Relay::Loading
                };
                self.relay_until(pending.arrived(), mode)
                    .await?
                    .map_err(|_| ProxyError::Backend)?;
                if let Peer::Bedrock(client) = &self.client.link {
                    client
                        .attempt()
                        .mark("proof", "The network did not confirm the player’s place.");
                }
            }
            self.at(Step::ConfirmingSeat);
            let epoch = registration.member()?.epoch;
            let deadline = Instant::now() + PAUSE;
            loop {
                let checked = self.target.check().await;
                let server = self.target.server.as_ref().ok_or(ProxyError::Backend)?;
                match checked {
                    // The player keeps the world as long as the server keeps
                    // the seat, and does nothing there before the answer.
                    Err(ProxyError::Unverified) => {
                        if server.assignment.seat.claim.expires_at <= Timestamp::now() {
                            return Err(ProxyError::Backend);
                        }
                        self.relay_until(sleep(PAUSE), Relay::AwaitingProof).await?;
                        continue;
                    }
                    checked => checked?,
                }
                // The authority reads the same directory, in its own
                // transaction. Repeating a confirmation has no effect.
                // The world keeps running for the player in the meantime.
                let seat = &server.assignment.seat;
                let left = seat.claim.expires_at.duration_since(Timestamp::now());
                let confirm = timeout(left.unwrap_or_default(), seat.confirm(epoch));
                let result = self
                    .relay_until(confirm, Relay::AwaitingProof)
                    .await?
                    .unwrap_or(Err(SeatError::Expired));
                let server = self.target.server.as_ref().ok_or(ProxyError::Backend)?;
                match result {
                    Err(SeatError::Ineligible) if Instant::now() < deadline => {
                        sleep(RECHECK).await;
                    }
                    result => {
                        break result.map_err(|reason| {
                            tracing::warn!(
                                ?reason,
                                server = server.assignment.backend.replica,
                                "A player's seat could not be confirmed"
                            );
                            ProxyError::Backend
                        })?;
                    }
                }
            }
            let server = self.target.server.as_mut().ok_or(ProxyError::Backend)?;
            if let Some(proof) = proof {
                proof.commit().await.map_err(|_| ProxyError::Backend)?;
            }
            server.assignment.seat.established();
        }
        self.at(Step::Playing);
        Ok(())
    }

    /// Keep processing both directions while a control request or a destination
    /// login is pending. A write is never cancelled in favor of a switch.
    async fn relay<T>(&mut self, until: impl Future<Output = T>) -> Result<T, ProxyError> {
        self.relay_until(until, Relay::Playing).await
    }

    /// Do the same for a player who has no server at the moment. During
    /// configuration the next step reads the client.
    async fn apart<T>(&mut self, work: impl Future<Output = T>) -> Result<T, ProxyError> {
        if self.client.link.playing() {
            self.relay(work).await
        } else {
            Ok(work.await)
        }
    }

    async fn relay_until<T>(
        &mut self,
        until: impl Future<Output = T>,
        mut mode: Relay,
    ) -> Result<T, ProxyError> {
        tokio::pin!(until);
        loop {
            let pulse = self
                .waiting
                .as_ref()
                .filter(|_| self.target.server.is_none())
                .map(|w| w.pulse);
            tokio::select! {
                Some(notice)=self.notices.recv(), if mode==Relay::Playing => self.notify(notice).await?,
                Some(line) = crate::chat::Seat::recv(&mut self.chat), if mode != Relay::AwaitingProof => self.deliver_chat(line).await?,
                Some(message) = async {
                    match &mut self.warnings {
                        Some(inbox) => inbox.recv().await,
                        None => pending().await,
                    }
                } => self.client.link.status(&message).await?,
                Some(mail) = async {
                    match &mut self.messages {
                        Some(inbox) => inbox.recv().await,
                        None => pending().await,
                    }
                }, if mode == Relay::Playing => self.mail(mail).await?,
                () = revoked(&mut self.target.admission) => return Err(ProxyError::Denied),
                outcome = &mut until => {
                    if mode == Relay::Loading {
                        return Err(ProxyError::Backend);
                    }
                    return Ok(outcome);
                }
                event = packs::wake(&mut self.client.packs, self.target.server.is_some() && mode == Relay::Playing) => {
                    match event {
                        packs::Wake::Changed => self.client.update_packs(&self.target)?,
                        packs::Wake::Resolved(result) => self.client.finish_packs(&mut self.target, result).await?,
                        packs::Wake::Expired => self.client.expire_packs(self.target.server.as_deref_mut()).await?,
                    }
                }
                () = alarm(pulse) => {
                    if let Some(waiting) = &mut self.waiting {
                        waiting.tick(&mut self.client.link, self.client.state.locale()).await?;
                    }
                }
                // After PlayerLoaded, hold subsequent actions until the runtime
                // verifies the role and the seat commits.
                packet = async {
                    if mode != Relay::AwaitingProof && let Some(packet) = self.held.next() {
                        return Ok(packet);
                    }
                    self.client.link.receive().await
                }, if mode != Relay::AwaitingProof || self.held.has_room() => {
                    let packet = packet?;
                    if matches!(self.client.link, Peer::Bedrock(_)) && mode != Relay::Playing {
                        if let Some(waiting) = &mut self.waiting
                            && matches!(world::command(&packet)?, Some("/cancel" | "cancel"))
                            && waiting.cancel_during_move()
                        {
                            return Err(ProxyError::Backend);
                        }
                        continue;
                    }
                    // This command belongs to the queue until confirmation,
                    // including the time spent waiting for the server proof.
                    // Peek without changing the order of held client state.
                    if mode != Relay::Playing
                        && let Some(waiting) = &mut self.waiting
                        && matches!(
                            ClientState::default().observe(&packet, true),
                            Ok(ClientPacket::Command("cancel") | ClientPacket::ChatCommand("cancel"))
                        )
                        && waiting.cancel_during_move()
                    {
                        return Err(ProxyError::Backend);
                    }
                    let packet = if mode == Relay::AwaitingProof {
                        self.held.hold(packet)
                    } else {
                        Some(packet)
                    };
                    if let Some(packet) = packet {
                        self.handle_player(packet, &mut mode).await?;
                    }
                }
                packet = async {
                    match &mut self.target.server {
                        Some(server) => server.link.receive_batch().await,
                        None => pending().await,
                    }
                } => {
                    self.relay_backend(packet.map_err(|_| ProxyError::Backend)?).await?;
                }
            }
        }
    }

    // Inspect every packet under the current table. Flush the valid prefix
    // of a batch before handling a disconnect, transport error or kick.
    async fn relay_backend(&mut self, batch: crate::transport::Batch) -> Result<(), ProxyError> {
        if let Peer::Bedrock(client) = &mut self.client.link {
            for packet in batch {
                client
                    .deliver(packet.map_err(|_| ProxyError::Backend)?.packet())
                    .await?;
            }
            return Ok(());
        }
        let mut ready = Vec::with_capacity(batch.len());
        for packet in batch {
            let frame = match packet {
                Ok(frame) => frame,
                Err(_) => {
                    self.client.link.send_batch(ready).await?;
                    return Err(ProxyError::Backend);
                }
            };
            match switch::backend(frame.packet(), true) {
                Ok(BackendPacket::Disconnect { recoverable }) => {
                    self.client.link.send_batch(ready).await?;
                    return self.client.kick(frame.into_packet(), recoverable).await;
                }
                Ok(BackendPacket::Login | BackendPacket::ResourcePack) | Err(_) => {
                    self.client.link.send_batch(ready).await?;
                    return Err(ProxyError::Backend);
                }
                Ok(_) => ready.push(match self.with_commands(frame.packet()) {
                    Some(tree) => tree.into(),
                    None => frame,
                }),
            }
        }
        self.client.link.send_batch(ready).await
    }

    /// Ask the process around this listener. A signed command counts only
    /// where the listener owns the chat history and has passed on its
    /// acknowledgement. Otherwise the backend must see the packet.
    async fn local_command(
        &self,
        kind: ClientPacket<'_>,
        owned: bool,
        mode: Relay,
    ) -> Option<String> {
        let command = match kind {
            ClientPacket::Command(command) => command,
            ClientPacket::ChatCommand(command) if owned => command,
            _ => return None,
        };
        if mode != Relay::Playing || self.target.server.is_none() {
            return None;
        }
        let work = self.proxy.commands.as_ref()?.run(self.id, command);
        match timeout(self.proxy.patience(), work).await {
            Ok(reply) => reply,
            Err(_) => Some("Command timed out. Its outcome is unknown.".into()),
        }
    }

    fn german(&self) -> bool {
        self.client
            .link
            .locale(self.client.state.locale())
            .starts_with("de_")
    }

    async fn mail(&mut self, mail: crate::control::Mail) -> Result<(), ProxyError> {
        use crate::{control::Mail, sanctions::support};
        let german = self.german();
        let (ticket, message, shown) = match mail {
            Mail::Text(words) => {
                let locale = self.client.link.locale(self.client.state.locale());
                let text = words.read(locale).to_owned();
                return self.client.link.status(&text).await;
            }
            Mail::Unread => {
                return self.client.link.status(support::unread(german)).await;
            }
            Mail::Games(open) => return self.name_games(open).await,
            Mail::Reply {
                ticket,
                message,
                shown,
            } => (ticket, message, shown),
        };
        // The delivery gave up on this line and will offer it again.
        if shown.is_closed() {
            return Ok(());
        }
        // `/support` can have shown it while it was on its way here.
        if !self.support.has_shown(ticket, message.seq) {
            let (label, action) = support::frame(german);
            let text = format!("{label}{} ", message.body);
            if matches!(self.client.link, Peer::Bedrock(_)) {
                self.client
                    .link
                    .status(&format!("{text}{action} /support"))
                    .await?;
            } else {
                let line = limbo::suggestion(&text, action, "/support ")?;
                self.client.link.send(line).await?;
            }
        }
        let _ = shown.send(());
        Ok(())
    }

    async fn handle_player(&mut self, packet: Vec<u8>, mode: &mut Relay) -> Result<(), ProxyError> {
        let preferences = self.client.state.full_chat();
        let native = matches!(self.client.link, Peer::Bedrock(_));
        let mut native_chat = None;
        let kind = if native {
            if let Some(command) = world::command(&packet)? {
                ClientPacket::Command(command.strip_prefix('/').unwrap_or(command))
            } else if self.chat.is_some()
                && let Some(body) = world::incoming_chat(&packet)?
            {
                native_chat = Some(body);
                ClientPacket::Chat
            } else {
                if let Some(server) = &mut self.target.server {
                    if world::play_input(&packet) {
                        server.send(packet).await?;
                    }
                } else if let Some(waiting) = &mut self.waiting
                    && let Some((timestamp, from_server)) = world::latency(&packet)
                    && waiting.echo_probe(timestamp, from_server)?
                    && let Peer::Bedrock(client) = &self.client.link
                {
                    client.send(&packet).await?;
                }
                return Ok(());
            }
        } else {
            self.client.state.observe(&packet, true)?
        };
        if preferences != self.client.state.full_chat()
            && let Some(seat) = &self.chat
        {
            seat.settings(self.client.state.full_chat());
        }
        if kind == ClientPacket::Acknowledged {
            return Err(WireError::Invalid("unexpected configuration acknowledgement").into());
        }
        if !mode.allow(kind) {
            return Ok(());
        }
        let locale = self.client.link.locale(self.client.state.locale());
        self.target.gate.set_locale(locale);
        // Consume the acknowledgement exactly once, even when a sanction
        // or a local command handler suppresses the rest of the packet.
        let input = if native {
            None
        } else {
            self.client.owned_input(kind, &packet)?
        };
        if let Some(chat) = input
            && chat.offset > 0
            && let Some(server) = &mut self.target.server
        {
            server.send(serverbound::chat_ack(chat.offset)?).await?;
        }
        // Owned chat applies the canonical sanction inside dispatch. This
        // keeps a rejection in the same history as every other outcome.
        if self
            .chat_input(kind, native_chat.or_else(|| input.map(|chat| chat.body)))
            .await?
        {
            return Ok(());
        }
        if let Some(reply) = self.target.gate.appeal(kind).await {
            return self.client.link.status(&reply).await;
        }
        let german = self.german();
        if let Some((reply, shown)) = self
            .target
            .gate
            .support(kind, german, &mut self.support)
            .await
        {
            self.client.link.status(&reply).await?;
            if let Some(shown) = shown {
                self.support.shown = Some(shown);
                self.target.gate.support_shown(shown);
            }
            return Ok(());
        }
        if let Some(reason) = self
            .target
            .gate
            .blocked(kind, self.client.link.locale(self.client.state.locale()))
            .await?
        {
            return self.client.link.status(&reason).await;
        }
        if self
            .player_command(kind, input.is_some(), *mode, &packet)
            .await?
        {
            return Ok(());
        }
        if let Some(reply) = self.local_command(kind, input.is_some(), *mode).await {
            if !reply.is_empty() {
                self.client.link.status(&reply).await?;
            }
            return Ok(());
        }
        match kind {
            ClientPacket::PackResponse { uuid, status } => {
                // A reply and a directory update may reach select! together.
                // Retire the superseded UUIDs before considering the reply.
                if *mode == Relay::Playing
                    && self.client.packs.as_deref().is_some_and(Viewer::changed)
                {
                    self.client.update_packs(&self.target)?;
                }
                return self
                    .client
                    .pack_response(uuid, status, self.target.server.as_deref_mut(), false)
                    .await;
            }
            ClientPacket::Command("cancel") | ClientPacket::ChatCommand("cancel")
                if self.target.server.is_none()
                    && let Some(waiting) = &mut self.waiting =>
            {
                if waiting.request_return() {
                    return Ok(());
                }
                waiting.cancel().await.map_err(|_| ProxyError::Denied)?;
                return self.disconnect("Cancelled").await;
            }
            ClientPacket::Command(command) => {
                if let Some(message) = self.social_command(command).await {
                    return self.client.link.status(&message).await;
                }
                let staff = self.proxy.config.switch_staff.contains(&self.id);
                if let Some(message) = self.proxy.switches.command(self.id, staff, command) {
                    return self.client.link.status(message).await;
                }
            }
            ClientPacket::KeepAlive(id)
                if self.target.server.is_none()
                    && let Some(waiting) = &mut self.waiting =>
            {
                return waiting.reply(id);
            }
            _ => {}
        }
        if native {
            // Do not forward unhandled commands with a client-chosen origin.
            // The server answers those of installed parts, by name alone.
            if let ClientPacket::Command(command) = kind
                && let Some(name) = command.split_whitespace().next()
                && self.proxy.switches().commands().contains(name)
                && let Some(server) = &mut self.target.server
            {
                server.send(world::run_command(name)?).await?;
            }
            return Ok(());
        }
        if let Some(server) = &mut self.target.server {
            // Pumpkin executes these as ordinary commands. A signature from
            // the client stream cannot attest to the backend's chat chain.
            let packet = match kind {
                ClientPacket::ChatCommand(command) if input.is_some() => {
                    serverbound::command_verbatim(command)?
                }
                _ => packet,
            };
            server.send(packet).await?;
        } else if self.waiting.is_none()
            && matches!(kind, ClientPacket::Chat | ClientPacket::ChatCommand(_))
        {
            // Between two servers. The next world shows the answer.
            self.client.pending_notice = Some("Message not delivered. Send it again.".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn cancellation_during_cutover_releases_the_seat_and_returns_to_lobby()
    -> anyhow::Result<()> {
        use crate::{
            Backend, MojangVerifier, ProxyConfig, StaticDirectory,
            placement::Server,
            transport::{Link, Phase, Side},
        };
        use atoll_control::{
            admission::Authority,
            queues::{QueuePolicy, RoomPolicy},
        };
        use atoll_types::GroupId;
        use atoll_wire::FrameWriter;
        use std::{net::Ipv4Addr, sync::Arc};
        use tokio::net::{TcpListener, TcpStream};

        for stage in [Step::Leaving, Step::AwaitingServer, Step::ConfirmingSeat] {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
            let addr = listener.local_addr()?;
            let group = GroupId::generate();
            let authority = Authority::standalone();
            authority.configure_queues(QueuePolicy {
                rooms: vec![RoomPolicy {
                    host: "game.example".into(),
                    group,
                    minimum: 1,
                    shorten_at: 1,
                    capacity: 1,
                    countdown_seconds: 0,
                    short_seconds: 0,
                    matchmaking: None,
                }],
                ..Default::default()
            })?;
            let backend = Backend {
                lobby: false,
                routing_group: group.to_string(),
                ..Backend::ready("arena", 1, addr, 1)
            };
            let proxy = Proxy::new(
                ProxyConfig::default(),
                format!("{:032x}", rand::random::<u128>()),
                Arc::new(StaticDirectory::new(vec![backend])?),
                Arc::new(MojangVerifier::new()?),
            )
            .await?
            .with_authority(authority.clone());
            let (mut reader, writer) = TcpStream::connect(addr).await?.into_split();
            let mut writer = FrameWriter::new(writer);
            let drain =
                tokio::spawn(
                    async move { tokio::io::copy(&mut reader, &mut tokio::io::sink()).await },
                );
            let mut link = Link::new(
                listener.accept().await?.0,
                Side::Client,
                &proxy.metrics.client,
            )?;
            link.transition(Phase::Login)?;
            writer.write(serverbound::login_acknowledged()?).await?;
            let mut peer = link.acknowledge(None, None).await?;
            peer.transition(Phase::Play)?;
            let profile = Profile::offline("Visitor");
            let registration = proxy.switches.register(&profile)?;
            let member = registration.member()?;
            let limbo = proxy.waiting_room(&profile, None, Check::Login).await?;
            let mut session = Session::start(
                &proxy,
                peer,
                profile,
                Arrival {
                    ip: addr.ip(),
                    host: String::new(),
                    packs: None,
                },
                registration,
                limbo,
            )
            .await?;
            session.play.waiting = Some(Waiting::new(&proxy, true));
            session
                .play
                .enqueue(member, Entrance::Menu { group })
                .await?;
            let key = session.play.waiting.as_ref().unwrap().attachment().unwrap();
            assert!(authority.queue_position(key, true)?.may_try);
            let mut route =
                proxy.route_request(session.profile.id, "game.example", Purpose::QuickJoin);
            route.group = Some(group.to_string());
            let mut assignment = proxy
                .assign(
                    route,
                    Attempt {
                        id: RequestId::generate(),
                        registration: &session.registration,
                        action: Check::QuickJoin,
                        source: None,
                        failed: &[],
                        grant: None,
                        evacuates: false,
                    },
                )
                .await?;
            assignment.seat.redeem().await?;
            assert_eq!(authority.inspect()?.held, 1);
            let _server = TcpStream::connect(addr).await?;
            let mut link = Link::new(
                listener.accept().await?.0,
                Side::Backend,
                &proxy.metrics.backend,
            )?;
            link.transition(Phase::Login)?;
            let target = Target {
                gate: std::mem::take(&mut assignment.gate),
                admission: assignment.admission.take(),
                server: Some(Box::new(Server {
                    link: link.acknowledge(None, None).await?,
                    proof: None,
                    assignment,
                    first: None,
                })),
            };
            writer.write(serverbound::command("cancel")?).await?;
            writer.write(switch::configuration_acknowledged()?).await?;
            writer.write(serverbound::finish_configuration()?).await?;
            timeout(Duration::from_secs(10), async {
                if stage == Step::Leaving {
                    return session.cut_over(target, None, Instant::now()).await;
                }
                session.play.target = target;
                session.play.entered = true;
                session
                    .play
                    .target
                    .server
                    .as_mut()
                    .unwrap()
                    .assignment
                    .seat
                    .entering();
                let mode = if stage == Step::AwaitingServer {
                    Relay::Loading
                } else {
                    Relay::AwaitingProof
                };
                let interrupted = session.play.relay_until(pending::<()>(), mode).await;
                assert!(matches!(interrupted, Err(ProxyError::Backend)));
                session.recover(true).await
            })
            .await??;
            assert!(session.play.client.link.playing());
            assert!(session.play.waiting.as_ref().unwrap().returning());
            let tickets = authority.inspect_queues()?.tickets;
            assert_eq!(tickets.len(), 1);
            assert_eq!(tickets[0].room, None);
            assert_eq!(authority.inspect()?.held, 0);
            assert_eq!(authority.inspect()?.occupied, 0);
            drop(session);
            drain.await??;
        }
        Ok(())
    }

    // Poll the real relay until it blocks on input or proof. A cooperative
    // scheduling yield must not be mistaken for a full queue.
    async fn relay_ready(play: &mut Play<'_>) -> Result<(), ProxyError> {
        tokio::select! {
            biased;
            result = tokio::task::unconstrained(
                play.relay_until(pending::<()>(), Relay::AwaitingProof)
            ) => result,
            () = std::future::ready(()) => Ok(()),
        }
    }

    async fn queue_proxy() -> anyhow::Result<Proxy> {
        use crate::{MojangVerifier, ProxyConfig, StaticDirectory};
        use std::sync::Arc;

        Ok(Proxy::new(
            ProxyConfig::default(),
            format!("{:032x}", rand::random::<u128>()),
            Arc::new(StaticDirectory::new(Vec::new())?),
            Arc::new(MojangVerifier::new()?),
        )
        .await?)
    }

    async fn queue_session(
        proxy: &Proxy,
    ) -> anyhow::Result<(Session<'_>, atoll_wire::FrameWriter<tokio::net::TcpStream>)> {
        use crate::transport::{Link, Phase, Side};
        use atoll_wire::FrameWriter;
        use std::net::Ipv4Addr;
        use tokio::net::{TcpListener, TcpStream};

        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let mut writer = FrameWriter::new(TcpStream::connect(listener.local_addr()?).await?);
        let (socket, addr) = listener.accept().await?;
        let mut link = Link::new(socket, Side::Client, &proxy.metrics.client)?;
        link.transition(Phase::Login)?;
        writer.write(serverbound::login_acknowledged()?).await?;
        let mut peer = link.acknowledge(None, None).await?;
        peer.transition(Phase::Play)?;
        let profile = Profile::offline("Flood");
        let registration = proxy.switches.register(&profile)?;
        let target = proxy.waiting_room(&profile, None, Check::Login).await?;
        let session = Session::start(
            proxy,
            peer,
            profile,
            Arrival {
                ip: addr.ip(),
                host: String::new(),
                packs: None,
            },
            registration,
            target,
        )
        .await?;
        Ok((session, writer))
    }

    #[tokio::test]
    async fn unavailable_reload_excludes_only_that_lobby_generation() -> anyhow::Result<()> {
        use crate::{
            Backend, StaticDirectory,
            placement::Server,
            transport::{Link, Phase, Side},
        };
        use std::{net::Ipv4Addr, sync::Arc};
        use tokio::net::{TcpListener, TcpStream};

        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let addr = listener.local_addr()?;
        let mut proxy = queue_proxy().await?;
        proxy.directory = Arc::new(StaticDirectory::new(vec![Backend::ready(
            "lobby", 9, addr, 4,
        )])?);
        let (mut session, _writer) = queue_session(&proxy).await?;
        let mut assignment = proxy
            .assign(
                proxy.route_request(session.profile.id, "", Purpose::Fallback),
                Attempt {
                    id: RequestId::generate(),
                    registration: &session.registration,
                    action: Check::Fallback,
                    source: None,
                    failed: &[],
                    grant: None,
                    evacuates: false,
                },
            )
            .await?;
        let _server = TcpStream::connect(addr).await?;
        let mut link = Link::new(
            listener.accept().await?.0,
            Side::Backend,
            &proxy.metrics.backend,
        )?;
        link.transition(Phase::Login)?;
        let target = Target {
            gate: std::mem::take(&mut assignment.gate),
            admission: assignment.admission.take(),
            server: Some(Box::new(Server {
                link: link.acknowledge(None, None).await?,
                proof: None,
                assignment,
                first: None,
            })),
        };
        proxy.switches.start_drain();
        assert!(!session.reload_fallback(target).await?);
        assert_eq!(session.recent, vec![("lobby".to_owned(), 9)]);
        Ok(())
    }

    /// Trying again would show the same refusal every eight seconds, and the
    /// player in limbo would never read it.
    #[tokio::test]
    async fn a_lobby_that_refuses_a_returning_player_ends_the_visit() -> anyhow::Result<()> {
        use crate::{Backend, StaticDirectory};
        use atoll_wire::{FrameWriter, edge};
        use std::{net::Ipv4Addr, sync::Arc};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let lobby = Backend::ready("lobby", 1, listener.local_addr()?, 4);
        let mut proxy = queue_proxy().await?;
        proxy.directory = Arc::new(StaticDirectory::new(vec![lobby])?);
        let (mut session, _writer) = queue_session(&proxy).await?;
        let mut waiting = Waiting::new(&proxy, true);
        waiting.leave_game(QueueEnd::Cancelled).await?;
        assert!(waiting.returning());
        session.play.waiting = Some(waiting);
        let refuse = async {
            let mut server = FrameWriter::new(listener.accept().await?.0);
            server
                .write(edge::login_disconnect("Staff only today")?)
                .await?;
            // Keep the connection until the proxy has read the reason.
            anyhow::Ok(server)
        };
        let (moved, server) = timeout(Duration::from_secs(10), async {
            tokio::join!(session.move_to(None), refuse)
        })
        .await?;
        server?;
        assert!(matches!(moved, Err(ProxyError::Denied)), "{moved:?}");
        Ok(())
    }

    #[tokio::test]
    async fn a_failed_fallback_clears_its_own_actions() -> anyhow::Result<()> {
        let proxy = queue_proxy().await?;
        let (mut session, _writer) = queue_session(&proxy).await?;
        session.play.entered = true;
        session.abandon(false).await?;
        session.play.held.hold(serverbound::attack(7)?);
        session.play.held.hold(serverbound::chat("lost")?);
        session.abandon(true).await?;
        assert!(session.play.held.next().is_none());
        assert!(session.play.client.pending_notice.is_some());
        Ok(())
    }

    #[tokio::test]
    async fn a_flood_fills_the_queue_and_no_more() -> anyhow::Result<()> {
        let proxy = queue_proxy().await?;
        let (mut session, mut writer) = queue_session(&proxy).await?;
        let play = &mut session.play;
        timeout(Duration::from_secs(10), async {
            for id in 0..400 {
                writer.write(serverbound::attack(id)?).await?;
            }
            while play.held.has_room() {
                play.client.link.fill_pending().await?;
                relay_ready(play).await?;
            }
            // Even a control reply stays unread at capacity. Make it ready
            // before polling the guard so a slow reader cannot mask a leak.
            let reply = serverbound::keep_alive(7)?;
            writer.write(reply.clone()).await?;
            writer.write(serverbound::attack(400)?).await?;
            play.client.link.fill_pending().await?;
            relay_ready(play).await?;
            assert_eq!(play.client.link.receive().await?, reply);
            assert_eq!(play.client.link.receive().await?, serverbound::attack(400)?);
            for id in 0..400 {
                assert_eq!(play.held.next(), Some(serverbound::attack(id)?));
            }
            assert!(play.held.next().is_none());
            Ok::<_, ProxyError>(())
        })
        .await??;
        Ok(())
    }

    #[test]
    fn only_the_proxys_own_reason_is_translated() {
        assert_eq!(worded(UNVERIFIED, false), UNVERIFIED);
        assert_ne!(worded(UNVERIFIED, true), UNVERIFIED);
        assert_eq!(worded("Access suspended", true), "Access suspended");
    }

    #[test]
    fn managed_loading_never_relays_actions_before_confirmation() {
        let mut mode = Relay::Loading;
        for reply in [
            ClientPacket::LoadReply,
            ClientPacket::KeepAlive(1),
            ClientPacket::ChatAck,
            ClientPacket::ChatSession,
            ClientPacket::Respawn,
        ] {
            assert!(mode.allow(reply));
            assert!(mode == Relay::Loading);
        }
        let actions = [
            ClientPacket::Command("server lobby"),
            ClientPacket::ChatCommand("msg"),
            ClientPacket::Chat,
            ClientPacket::Other,
        ];
        for action in actions {
            assert!(!mode.allow(action));
        }
        assert!(mode.allow(ClientPacket::PlayerLoaded));
        assert!(mode == Relay::AwaitingProof);
        for once in [
            ClientPacket::PlayerLoaded,
            ClientPacket::KeepAlive(1),
            ClientPacket::Respawn,
        ] {
            assert!(mode.allow(once));
            assert!(mode == Relay::AwaitingProof);
        }
        for action in actions {
            assert!(!mode.allow(action));
            assert!(Relay::Playing.allow(action));
        }
    }
}
