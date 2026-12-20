//! Reserve local capacity before dialing. A prepared connection owns its
//! assignment until it fails, gets superseded, or disconnects.

use std::{net::IpAddr, time::Duration};

use atoll_routing::RouteRequest;
use atoll_types::moderation::Check;
use atoll_wire::{
    ConfigPacket, LoginPacket, PROTOCOL_VERSION, decode_config, decode_login, edge, limbo,
    serverbound,
    switch::{self, BackendPacket},
};
use tokio::{net::TcpStream, sync::watch, time::timeout};

use crate::{
    Assignment, Profile, Proxy, ProxyError, forwarding, revoked,
    sanctions::{Gate, Identity},
    transport::{Link, Peer, Phase, Side},
};

pub(super) const ATTEMPTS: usize = 3;

pub(super) struct Server<'a> {
    pub(super) assignment: Assignment<'a>,
    pub(super) link: Peer,
    pub(super) first: Option<Vec<u8>>,
}

impl Server<'_> {
    pub(super) fn current(&self) -> bool {
        self.assignment.current()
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
        if self.server.as_ref().is_some_and(|server| !server.current()) {
            return Err(ProxyError::Backend);
        }
        self.gate.verify().await
    }
}

impl Proxy {
    pub(super) fn deadline(&self) -> Duration {
        Duration::from_millis(self.config.login_timeout_ms)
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
        identity: Option<&Identity>,
        mut route: RouteRequest,
    ) -> Result<(Target<'_>, Vec<u8>), ProxyError> {
        let mut failed = Vec::new();
        let action = identity.map_or(Check::Login, Identity::initial);
        for _ in 0..ATTEMPTS {
            let Ok(assignment) = self
                .assign(route.clone(), None, &failed, identity, action.clone())
                .await
            else {
                break;
            };
            failed.push((
                assignment.backend.replica.clone(),
                assignment.backend.generation,
            ));
            route = route.fallback();
            match self.prepare(assignment, profile, ip).await {
                Err(ProxyError::Backend) => continue,
                result => return result,
            }
        }
        let target = self.waiting_room(profile, identity, action).await?;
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
    ) -> Result<(Target<'a>, Vec<u8>), ProxyError> {
        // Leave time in the initial login budget for another lobby or limbo.
        let budget = (self.deadline() / 4).min(Duration::from_secs(3));
        timeout(budget, async {
            let selected = &assignment.backend;
            let mut admission = match &self.policy {
                None => None,
                Some(policy) => {
                    let allowed = policy.subscribe(profile.id, selected).await;
                    if !*allowed.borrow() || allowed.has_changed().is_err() {
                        return Err(ProxyError::Denied);
                    }
                    Some(allowed)
                }
            };
            let (link, success, first) = tokio::select! {
                biased;
                () = revoked(&mut admission) => return Err(ProxyError::Denied),
                result = self.forward(&assignment, profile, ip) => result?,
            };
            let gate = std::mem::take(&mut assignment.gate);
            let server = Server {
                link,
                assignment,
                first: Some(first),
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
    ) -> Result<(Peer, Vec<u8>, Vec<u8>), ProxyError> {
        if !assignment.current() {
            return Err(ProxyError::Backend);
        }
        let endpoint = assignment.backend.endpoint;
        let socket = TcpStream::connect(endpoint)
            .await
            .map_err(|_| ProxyError::Backend)?;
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
        let answer = forwarding::answer(&query, profile, ip, self.secret.as_bytes())?;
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
            .acknowledge(compression)
            .await
            .map_err(|_| ProxyError::Backend)?;
        // Never trigger client reconfiguration on LoginSuccess alone. Hold
        // exactly one validated opener. Subsequent frames get TCP backpressure.
        let first = link.receive().await.map_err(|_| ProxyError::Backend)?;
        if first.len() > 1 << 20 {
            return Err(ProxyError::Backend);
        }
        if let BackendPacket::Disconnect { recoverable } = switch::backend(&first, false)? {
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
        Ok((link, success, first))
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
