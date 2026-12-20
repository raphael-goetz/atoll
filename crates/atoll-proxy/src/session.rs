//! One owner serializes all client writes. Destination preparation can run
//! alongside play, but only this owner commits a change of packet tables.

use std::{
    future::{Future, pending},
    net::IpAddr,
    time::Duration,
};

use atoll_routing::Purpose;
use atoll_wire::{
    WireError, limbo,
    switch::{self, BackendPacket, ClientPacket, ClientState},
};
use tokio::time::{Instant, sleep_until};
use uuid::Uuid;

use crate::{
    Profile, Proxy, ProxyError, SwitchError,
    configuration::Client,
    control::{Registration, Request},
    placement::{ATTEMPTS, Target},
    revoked,
    transport::Peer,
    waiting::Waiting,
};

pub(super) struct Session<'a> {
    profile: Profile,
    host: String,
    ip: IpAddr,
    registration: Registration,
    play: Play<'a>,
    // Fence a series of immediate failures, including "join then crash".
    recent: Vec<(String, u64)>,
    since: Instant,
}

struct Play<'a> {
    proxy: &'a Proxy,
    id: Uuid,
    client: Client,
    target: Target<'a>,
    waiting: Option<Waiting<'a>>,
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
        ip: IpAddr,
        registration: Registration,
        target: Target<'a>,
        host: String,
    ) -> Result<Self, ProxyError> {
        let client = Client {
            link,
            state: ClientState::default(),
            limit: proxy.deadline(),
            online_mode: proxy.config.online_mode,
        };
        let mut session = Self {
            play: Play {
                proxy,
                id: profile.id,
                client,
                target,
                waiting: None,
            },
            profile,
            host,
            ip,
            registration,
            recent: Vec::new(),
            since: Instant::now(),
        };
        match session.play.enter().await {
            Err(ProxyError::Backend) => session.recover(true).await?,
            Ok(()) => session.confirm(),
            Err(error) => return Err(error),
        }
        Ok(session)
    }

    pub(super) async fn run(mut self) -> Result<(), ProxyError> {
        loop {
            let retry = self.play.waiting.as_ref().map(|w| w.retry);
            let request = self
                .play
                .relay(async {
                    tokio::select! {
                        request = self.registration.requests.recv() => request,
                        () = alarm(retry) => None,
                    }
                })
                .await;
            match request {
                Err(ProxyError::Backend) => self.recover(false).await?,
                Err(error) => return Err(error),
                Ok(request) => self.move_to(request).await?,
            }
        }
    }

    async fn move_to(&mut self, request: Option<Request>) -> Result<(), ProxyError> {
        let proxy = self.play.proxy;
        let started = Instant::now();
        let mut route = proxy.route_request(self.profile.id, &self.host, Purpose::StaffMove);
        if let Some(ref directed) = request {
            if let Err(failure) = directed.check(&proxy.switches, None) {
                Self::report(request, Err(failure));
                return Ok(());
            }
            directed.apply(&mut route);
        } else {
            route = route.fallback();
            proxy.metrics.retries.increment(1);
            if let Some(waiting) = &mut self.play.waiting {
                waiting.later();
            }
        }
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
        let assignment = match proxy.assign(route, source, failed) {
            Ok(assignment) => assignment,
            Err(failure) => {
                if request.is_none() {
                    self.recent.clear();
                } else {
                    proxy.metrics.switch_failures.increment(1);
                }
                Self::report(request, Err(failure));
                return Ok(());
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
        let prepare = proxy.prepare(assignment, &self.profile, self.ip);
        let result = match self.play.relay(prepare).await {
            Ok(Ok((target, _))) => target.check().map(|()| target),
            Ok(Err(ProxyError::Refused(reason))) if request.is_none() => {
                return self
                    .play
                    .client
                    .kick(limbo::disconnect(&reason)?, false)
                    .await;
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
        let target = match result {
            Ok(target) => target,
            Err(error) => {
                self.confirm();
                if request.is_some() {
                    proxy.metrics.switch_failures.increment(1);
                    tracing::debug!("Destination preparation failed, preserving current session");
                }
                let failure = if matches!(error, ProxyError::Denied) {
                    SwitchError::Denied
                } else {
                    SwitchError::Unavailable
                };
                Self::report(request, Err(failure));
                return Ok(());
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
        // This is the point of no return. Never resume the old play stream
        // after requesting a change of packet tables.
        tokio::select! {
            biased;
            () = revoked(&mut self.play.target.admission) => return Err(ProxyError::Denied),
            result = self.play.client.leave_play(self.play.target.server.as_deref_mut()) => result?,
        }
        self.play.waiting = None;
        self.play.target = target;
        match self.play.enter().await {
            Ok(()) => {
                self.confirm();
                self.since = Instant::now();
                proxy.metrics.switches.increment(1);
                tracing::debug!(
                    elapsed_ms = started.elapsed().as_millis(),
                    "Backend switch completed"
                );
                Self::report(request, Ok(()));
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

    fn report(request: Option<Request>, result: Result<(), SwitchError>) {
        if let Some(request) = request {
            // A staff command submits without waiting on its own socket.
            let _ = request.reply.send(result);
        }
    }

    fn confirm(&mut self) {
        let destination = self.play.target.server.as_mut().map(|server| {
            server.assignment.confirm();
            &server.assignment.backend
        });
        self.registration.confirm(destination);
    }

    fn remember(&mut self, key: (String, u64)) {
        // Keep the entire failed prefix until a limbo retry exhausts the
        // directory. Otherwise a small set of dead endpoints can starve it.
        if self.recent.len() >= 4096 {
            self.recent.clear();
        }
        self.recent.push(key);
    }

    async fn recover(&mut self, mut failed_config: bool) -> Result<(), ProxyError> {
        let proxy = self.play.proxy;
        self.registration.moving();
        proxy.metrics.fallbacks.increment(1);
        tracing::debug!(failed_config, "Starting lobby fallback");
        if self.since.elapsed() >= Duration::from_secs(10) {
            self.recent.clear();
        }
        for attempt in 0..=ATTEMPTS {
            if let Some(old) = self.play.target.server.take() {
                let b = &old.assignment.backend;
                self.remember((b.replica.clone(), b.generation));
            }
            if failed_config {
                if self.play.client.link.playing() {
                    // Finish was acknowledged but Join Game never arrived.
                    // Establish a play listener before asking for another ACK.
                    self.play.client.spawn().await?;
                } else {
                    self.play.client.fence().await?;
                }
                failed_config = false;
            }
            let target = if attempt < ATTEMPTS
                && self.recent.len() <= ATTEMPTS
                && let Ok(assignment) = proxy.assign(
                    proxy.route_request(self.profile.id, &self.host, Purpose::Fallback),
                    None,
                    &self.recent,
                ) {
                let key = (
                    assignment.backend.replica.clone(),
                    assignment.backend.generation,
                );
                match proxy.prepare(assignment, &self.profile, self.ip).await {
                    Ok((target, _)) => target,
                    Err(ProxyError::Refused(reason)) => {
                        let kick = if self.play.client.link.playing() {
                            limbo::disconnect(&reason)?
                        } else {
                            limbo::config_disconnect(&reason)?
                        };
                        return self.play.client.kick(kick, false).await;
                    }
                    Err(_) => {
                        self.remember(key);
                        continue;
                    }
                }
            } else {
                proxy.waiting_room(&self.profile).await?
            };
            if self.play.client.link.playing() {
                self.play.client.leave_play(None).await?;
            }
            self.play.target = target;
            match self.play.enter().await {
                Err(ProxyError::Backend) => failed_config = true,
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

impl Play<'_> {
    async fn enter(&mut self) -> Result<(), ProxyError> {
        self.client.configure(&mut self.target).await?;
        if self.target.server.is_none() {
            let mut waiting = Waiting::new(self.proxy, self.id);
            waiting
                .tick(&mut self.client.link, self.client.state.locale())
                .await?;
            self.waiting = Some(waiting);
        }
        Ok(())
    }

    /// Keep processing both directions while a control request or a destination
    /// login is pending. A write is never cancelled in favor of a switch.
    async fn relay<T>(&mut self, until: impl Future<Output = T>) -> Result<T, ProxyError> {
        tokio::pin!(until);
        loop {
            let pulse = self.waiting.as_ref().map(|w| w.pulse);
            tokio::select! {
                () = revoked(&mut self.target.admission) => return Err(ProxyError::Denied),
                outcome = &mut until => return Ok(outcome),
                () = alarm(pulse) => {
                    if let Some(waiting) = &mut self.waiting {
                        waiting.tick(&mut self.client.link, self.client.state.locale()).await?;
                    }
                }
                packet = self.client.link.receive() => self.handle_player(packet?).await?,
                packet = async {
                    match &mut self.target.server {
                        Some(server) => server.link.receive().await,
                        None => pending().await,
                    }
                } => {
                    let packet = packet.map_err(|_| ProxyError::Backend)?;
                    match switch::backend(&packet, true).map_err(|_| ProxyError::Backend)? {
                        BackendPacket::Disconnect { recoverable } => self.client.kick(packet, recoverable).await?,
                        BackendPacket::Login => return Err(ProxyError::Backend),
                        _ => self.client.link.send(packet).await?,
                    }
                }
            }
        }
    }

    async fn handle_player(&mut self, packet: Vec<u8>) -> Result<(), ProxyError> {
        match self.client.state.observe(&packet, true)? {
            ClientPacket::Acknowledged => {
                return Err(WireError::Invalid("unexpected configuration acknowledgement").into());
            }
            ClientPacket::Command(command) => {
                if self.waiting.is_some() && command == "cancel" {
                    return self
                        .client
                        .kick(limbo::disconnect("Cancelled")?, false)
                        .await;
                }
                let staff = self.proxy.config.switch_staff.contains(&self.id);
                if let Some(message) = self.proxy.switches.command(self.id, staff, command) {
                    return self.client.link.send(limbo::status(message)?).await;
                }
            }
            ClientPacket::KeepAlive(id) if let Some(waiting) = &mut self.waiting => {
                return waiting.reply(id);
            }
            _ => {}
        }
        if let Some(server) = &mut self.target.server {
            server.send(packet).await?;
        }
        Ok(())
    }
}
