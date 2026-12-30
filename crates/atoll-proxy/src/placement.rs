//! Reserve capacity before dialing. A prepared connection owns its
//! assignment until it fails, gets superseded, or disconnects.

use std::{net::IpAddr, time::Duration};

use atoll_control::handoff::{self, Proof};
use atoll_routing::{Purpose, RouteRequest, seats::RequestId};
use atoll_types::moderation::Check;
use atoll_wire::{
    ConfigPacket, LoginPacket, PROTOCOL_VERSION, decode_config, decode_login, edge, limbo,
    serverbound,
    switch::{self, BackendPacket},
};
use tokio::{
    net::TcpStream,
    sync::watch,
    time::{Instant, sleep, timeout},
};

use crate::{
    Assignment, Profile, Proxy, ProxyError,
    control::Registration,
    forwarding, revoked,
    routing::{Attempt, Standing, now},
    sanctions::{Gate, Identity},
    transport::{Link, Peer, Phase, Side},
};

pub(super) const ATTEMPTS: usize = 3;
/// How long a destination may lack a matching report before it counts as gone.
pub(super) const PAUSE: Duration = Duration::from_secs(1);
pub(super) const RECHECK: Duration = Duration::from_millis(50);

pub(super) struct Server<'a> {
    // Close both streams before the seat guard reconciles a failed arrival.
    pub(super) link: Peer,
    pub(super) proof: Option<Proof>,
    pub(super) assignment: Assignment<'a>,
    pub(super) first: Option<Vec<u8>>,
}

impl Server<'_> {
    pub(super) fn current(&self) -> bool {
        self.assignment.current()
    }

    /// Whether the destination still takes this player. Bridge a short pause
    /// between two of its reports: giving up here costs the player a second
    /// move or the connection.
    pub(super) async fn settled(&self) -> bool {
        let deadline = Instant::now() + PAUSE;
        loop {
            match self.assignment.standing() {
                Standing::Current => return true,
                Standing::Paused if Instant::now() < deadline => sleep(RECHECK).await,
                Standing::Paused | Standing::Gone => return false,
            }
        }
    }

    pub(super) async fn send(&mut self, packet: Vec<u8>) -> Result<(), ProxyError> {
        self.link
            .send(packet)
            .await
            .map_err(|_| ProxyError::Backend)
    }
}

pub(super) struct Target<'a> {
    pub(super) gate: Gate,
    pub(super) server: Option<Box<Server<'a>>>,
    pub(super) admission: Option<watch::Receiver<bool>>,
}

impl Target<'_> {
    pub(super) async fn check(&self) -> Result<(), ProxyError> {
        if self
            .admission
            .as_ref()
            .is_some_and(|rx| !*rx.borrow() || rx.has_changed().is_err())
        {
            return Err(ProxyError::Denied);
        }
        if let Some(server) = &self.server
            && !server.settled().await
        {
            return Err(ProxyError::Backend);
        }
        self.gate.settled().await
    }
}

impl Proxy {
    pub(super) fn deadline(&self) -> Duration {
        Duration::from_millis(self.config.login_timeout_ms)
    }

    /// The part of the login budget that one step may use.
    pub(super) fn patience(&self) -> Duration {
        (self.deadline() / 4).min(Duration::from_secs(3))
    }

    pub(super) async fn waiting_room(
        &self,
        profile: &Profile,
        identity: Option<&Identity>,
        action: Check,
    ) -> Result<Target<'_>, ProxyError> {
        let gate = Gate::new(identity, None, action);
        gate.verify().await?;
        let admission = match &self.policy {
            None => None,
            Some(policy) => {
                let decision = policy
                    .subscribe_limbo(profile.id)
                    .ok_or(ProxyError::Backend)?;
                Some(
                    timeout(self.deadline(), decision)
                        .await
                        .map_err(|_| ProxyError::Timeout)?,
                )
            }
        };
        let target = Target {
            gate,
            server: None,
            admission,
        };
        target.check().await?;
        Ok(target)
    }

    pub(super) async fn initial(
        &self,
        profile: &Profile,
        ip: IpAddr,
        registration: &Registration,
        mut route: RouteRequest,
        mut grant: Option<atoll_routing::Target>,
    ) -> Result<(Target<'_>, Vec<u8>), ProxyError> {
        let mut failed = Vec::new();
        let identity = registration.identity.as_ref();
        let mut action = identity.map_or(Check::Login, Identity::initial);
        // Someone who left from a lobby and comes back to an address that leads
        // elsewhere starts a new visit. A lost match leads to a lobby instead.
        // The authority knows the waiting rooms and refuses the lobby for them.
        let view = self.directory.snapshot();
        let lobby = grant.as_ref().and_then(|kept| {
            view.backends()
                .iter()
                .find(|b| b.lobby && b.replica == kept.replica && b.generation == kept.generation)
        });
        if let Some(lobby) = lobby {
            let visit = RouteRequest {
                purpose: Purpose::Join,
                ..route.clone()
            };
            if !view.policy.allows_held(&visit, &lobby.candidate(), now()) {
                route = visit;
                grant = None;
            }
        }
        if grant.is_some() && action == Check::Login {
            action = Check::Reconnect;
        }
        for _ in 0..ATTEMPTS {
            let attempt = Attempt {
                id: RequestId::generate(),
                registration,
                action: action.clone(),
                source: None,
                failed: &failed,
                grant: grant.as_ref(),
                evacuates: false,
            };
            let assignment = match self.assign(route.clone(), attempt).await {
                Ok(assignment) => assignment,
                Err(_) if grant.take().is_some() => {
                    if lobby.is_some() {
                        route.purpose = Purpose::Join;
                        action = identity.map_or(Check::Login, Identity::initial);
                        continue;
                    }
                    // A stale or inaccessible match gives no rights to a
                    // replacement generation. Look for an eligible lobby.
                    route = route.fallback();
                    action = Check::Fallback;
                    continue;
                }
                Err(ProxyError::Denied) => return Err(ProxyError::Denied),
                Err(_) => break,
            };
            grant = None;
            failed.push((
                assignment.backend.replica.clone(),
                assignment.backend.generation,
            ));
            route = route.fallback();
            action = Check::Fallback;
            match self
                .prepare(assignment, profile, ip, registration.bedrock.as_deref())
                .await
            {
                Err(ProxyError::Backend) => continue,
                result => return result,
            }
        }
        self.check_authority().await?;
        let target = self.waiting_room(profile, identity, action).await?;
        if registration.bedrock.is_some() {
            return Ok((target, Vec::new()));
        }
        let properties: Vec<_> = profile
            .properties
            .iter()
            .map(|p| (p.name.as_str(), p.value.as_str(), p.signature.as_deref()))
            .collect();
        let login = limbo::login_success(
            profile.id,
            &profile.name,
            self.config.compression_threshold >= 0,
            &properties,
        )?;
        Ok((target, login))
    }

    pub(super) async fn prepare<'a>(
        &'a self,
        mut assignment: Assignment<'a>,
        profile: &Profile,
        ip: IpAddr,
        passport: Option<&crate::bedrock::Passport>,
    ) -> Result<(Target<'a>, Vec<u8>), ProxyError> {
        // Leave time in the initial login budget for another lobby or limbo.
        let budget = self.patience();
        timeout(budget, async {
            let mut admission = assignment.admission.take();
            let (link, success, first, proof) = tokio::select! {
                biased;
                () = revoked(&mut admission) => return Err(ProxyError::Denied),
                result = self.forward(&assignment, profile, ip, passport) => result?,
            };
            let gate = std::mem::take(&mut assignment.gate);
            let server = Server {
                link,
                proof,
                assignment,
                first,
            };
            let target = Target {
                gate,
                server: Some(Box::new(server)),
                admission,
            };
            target.check().await?;
            Ok((target, success))
        })
        .await
        .map_err(|_| ProxyError::Backend)?
    }

    async fn forward(
        &self,
        assignment: &Assignment<'_>,
        profile: &Profile,
        ip: IpAddr,
        passport: Option<&crate::bedrock::Passport>,
    ) -> Result<(Peer, Vec<u8>, Option<Vec<u8>>, Option<Proof>), ProxyError> {
        if !assignment.current() || assignment.seat.claim.member.player.0 != profile.id {
            return Err(ProxyError::Backend);
        }
        let endpoint = assignment.backend.endpoint;
        let mut socket = TcpStream::connect(endpoint)
            .await
            .map_err(|_| ProxyError::Backend)?;
        let proof = if assignment.seat.managed() || passport.is_some() {
            if !assignment.backend.includes_local {
                return Err(ProxyError::Backend);
            }
            Some(
                handoff::offer(&mut socket, self.secret.as_bytes(), &assignment.seat.claim)
                    .await
                    .map_err(|_| ProxyError::Backend)?,
            )
        } else {
            None
        };
        // A managed runtime has now authenticated this precise offer on
        // the backend socket. Redeem before sending any player login packets.
        if !assignment.current() {
            return Err(ProxyError::Backend);
        }
        assignment.gate.verify().await?;
        assignment.seat.redeem().await?;
        if let Some(passport) = passport {
            let game = crate::bedrock::Game::prepare(
                socket,
                self.secret.as_bytes(),
                &assignment.seat.claim,
                passport,
                self.companion(Some(&assignment.backend)).await?,
            )
            .await
            .map_err(|_| ProxyError::Backend)?;
            return Ok((Peer::Managed(Box::new(game)), Vec::new(), None, proof));
        }
        let mut backend = Link::new(socket, Side::Backend, &self.metrics.backend)?;
        backend
            .send(serverbound::login_handshake(
                &endpoint.ip().to_string(),
                endpoint.port(),
                PROTOCOL_VERSION,
            )?)
            .await?;
        backend.transition(Phase::Login)?;
        backend
            .send(serverbound::login_start(&profile.name, profile.id)?)
            .await?;
        let query = backend.receive().await?;
        check_refusal(&query)?;
        if !assignment.current() {
            return Err(ProxyError::Backend);
        }
        // A missing or malformed forwarding query fails closed. Transport
        // failure after a valid query is a recoverable placement failure.
        assignment.gate.verify().await?;
        let compression = u32::try_from(self.config.compression_threshold)
            .ok()
            .filter(|_| self.config.backend_compression);
        let answer = forwarding::answer(&query, profile, ip, self.secret.as_bytes(), compression)?;
        backend
            .send(answer)
            .await
            .map_err(|_| ProxyError::Backend)?;
        let mut success = backend.receive().await.map_err(|_| ProxyError::Backend)?;
        let compression = if let LoginPacket::SetCompression(size) = decode_login(&success)? {
            success = backend.receive().await.map_err(|_| ProxyError::Backend)?;
            Some(size)
        } else {
            None
        };
        check_refusal(&success)?;
        edge::adapt_login_success(
            &mut success,
            profile.id,
            &profile.name,
            compression.is_some(),
            self.config.compression_threshold >= 0,
        )?;
        let mut link = backend
            .acknowledge(compression, Some(self.chunks.clone()))
            .await
            .map_err(|_| ProxyError::Backend)?;
        if compression.is_some() {
            self.metrics.compressed_backends.increment(1);
        }
        // Never trigger client reconfiguration on LoginSuccess alone. Hold
        // exactly one validated opener. Subsequent frames get TCP backpressure.
        let first = link.receive().await.map_err(|_| ProxyError::Backend)?;
        if first.len() > 1 << 20 {
            return Err(ProxyError::Backend);
        }
        let opener = switch::backend(&first, false).map_err(|_| ProxyError::Backend)?;
        if let BackendPacket::Disconnect { recoverable } = opener {
            if !recoverable {
                let reason = match decode_config(&first) {
                    Ok(ConfigPacket::Disconnect(reason)) => reason,
                    _ => "Access denied".into(),
                };
                return Err(ProxyError::Refused(reason));
            }
            return Err(ProxyError::Backend);
        }
        switch::valid_start(&first).map_err(|_| ProxyError::Backend)?;
        Ok((link, success, Some(first), proof))
    }
}

fn check_refusal(packet: &[u8]) -> Result<(), ProxyError> {
    if let Ok(LoginPacket::Disconnect(reason)) = decode_login(packet) {
        return Err(if switch::recoverable_login(packet)? {
            ProxyError::Backend
        } else {
            ProxyError::Refused(reason)
        });
    }
    Ok(())
}
