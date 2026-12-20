//! Client-owned configuration state. Keep replies and the registry tail
//! scoped to exactly one backend attempt.

use std::time::Duration;

use atoll_wire::{
    WireError, limbo,
    switch::{self, BackendPacket, ClientPacket, ClientState},
};
use tokio::time::{Instant, sleep_until, timeout, timeout_at};

use crate::{
    ProxyError,
    control::Registration,
    placement::{Server, Target},
    revoked,
    sanctions::Gate,
    transport::{Peer, Phase},
};

pub(super) struct Client {
    // Start Configuration is already on the wire when an in-flight chat
    // packet arrives. Defer feedback until play resumes, bounding the queue.
    pub(super) pending_notice: Option<String>,
    pub(super) link: Peer,
    pub(super) state: ClientState,
    pub(super) limit: Duration,
    pub(super) online_mode: bool,
}

impl Client {
    /// Start Configuration is the last clientbound play packet. Only the
    /// previous backend may consume chat and receipts still in flight, up to
    /// (but excluding) the client's final play acknowledgement.
    pub(super) async fn leave_play(
        &mut self,
        mut old: Option<&mut Server<'_>>,
        gate: &Gate,
    ) -> Result<(), ProxyError> {
        self.link.send(switch::start_configuration()?).await?;
        timeout(self.limit, async {
            loop {
                let frame = self.link.receive().await?;
                let kind = self.state.observe(&frame, true)?;
                match kind {
                    ClientPacket::Acknowledged => break,
                    ClientPacket::Chat
                    | ClientPacket::ChatCommand(_)
                    | ClientPacket::ChatAck
                    | ClientPacket::ChatSession => {
                        if let Some(reason) = gate.blocked(kind, self.state.locale()).await? {
                            self.pending_notice = Some(reason);
                            continue;
                        }
                        if let Some(server) = &mut old
                            && server.send(frame).await.is_err()
                        {
                            old = None;
                        }
                    }
                    _ => {}
                }
            }
            self.link.transition(Phase::Configuration)
        })
        .await
        .map_err(|_| ProxyError::Timeout)??;
        self.link.send(switch::reset_chat()?).await
    }

    /// The client may still owe KnownPacks or other replies from a failed
    /// negotiation. Fence that stream before exposing a new configuration.
    pub(super) async fn fence(&mut self) -> Result<(), ProxyError> {
        let nonce = rand::random();
        self.link.send(limbo::config_ping(nonce)?).await?;
        let deadline = Instant::now() + self.limit;
        loop {
            let frame = timeout_at(deadline, self.link.receive())
                .await
                .map_err(|_| ProxyError::Timeout)??;
            if limbo::config_pong(&frame)? == Some(nonce) {
                return Ok(());
            }
            if self.state.observe(&frame, false)? == ClientPacket::Finish {
                return Err(WireError::Invalid("unsolicited configuration acknowledgement").into());
            }
        }
    }

    pub(super) async fn configure(
        &mut self,
        target: &mut Target<'_>,
        registration: &mut Registration,
    ) -> Result<(), ProxyError> {
        target.check().await?;
        tokio::select! {
            biased;
            () = revoked(&mut target.admission) => Err(ProxyError::Denied),
            result = async {
                match &mut target.server {
                    Some(server) => self.configure_backend(server, &mut target.gate, registration).await,
                    None => self.configure_limbo(&mut target.gate, registration).await,
                }
            } => result,
        }
    }

    async fn configure_backend(
        &mut self,
        server: &mut Server<'_>,
        gate: &mut Gate,
        registration: &mut Registration,
    ) -> Result<(), ProxyError> {
        // Preserve time for a fresh negotiation inside the initial login
        // deadline if the server stops responding after its opener.
        let deadline = Instant::now() + self.limit / 2;
        for packet in self.state.configuration() {
            server.send(packet).await?;
        }
        let mut exchange = Exchange::default();
        loop {
            // The very first frame was read by prepare(), before attachment.
            let packet = if let Some(first) = server.first.take() {
                first
            } else {
                tokio::select! {
                    () = sleep_until(deadline) => return Err(ProxyError::Backend),
                    packet = server.link.receive() => packet.map_err(|_| ProxyError::Backend)?,
                    packet = self.link.receive() => {
                        let packet = packet?;
                        match self.state.observe(&packet, false)? {
                            ClientPacket::Finish => return Err(WireError::Invalid("early configuration acknowledgement").into()),
                            ClientPacket::KnownPacks if !exchange.asked => {
                                exchange.buffer_reply(packet)?;
                                continue;
                            }
                            ClientPacket::KnownPacks => exchange.answer()?,
                            _ => {}
                        }
                        server.send(packet).await?;
                        continue;
                    }
                }
            };
            let kind = switch::backend(&packet, false).map_err(|_| ProxyError::Backend)?;
            match kind {
                BackendPacket::Disconnect { recoverable } => {
                    return self.kick(packet, recoverable).await;
                }
                BackendPacket::KnownPacks => exchange.ask()?,
                BackendPacket::Finish => {
                    if !server.current() || exchange.outstanding || exchange.early.is_some() {
                        return Err(ProxyError::Backend);
                    }
                    for frame in exchange.staged {
                        self.link.send(frame).await?;
                    }
                    self.link.send(packet).await?;
                    break;
                }
                _ => {}
            }
            if kind == BackendPacket::Registry || !exchange.staged.is_empty() {
                exchange.stage(packet)?;
            } else {
                self.link.send(packet).await?;
                if kind == BackendPacket::KnownPacks
                    && let Some(reply) = exchange.early.take()
                {
                    exchange.answer()?;
                    server.send(reply).await?;
                }
            }
        }

        // Once Finish has been sent the client will be in play after its ACK,
        // even if the backend goes away before reading that ACK.
        let ack = self.finish(Some(server)).await?;
        if !server.current() {
            return Err(ProxyError::Backend);
        }
        gate.verify().await?;
        server.send(ack).await?;
        server.link.transition(Phase::Play)?;
        self.join(server, gate, registration).await
    }

    async fn join(
        &mut self,
        server: &mut Server<'_>,
        gate: &mut Gate,
        registration: &mut Registration,
    ) -> Result<(), ProxyError> {
        // Pumpkin admits the player before spawn_java_player queues Join Game.
        // A broadcast can win that race. Install the world first, then drain
        // those frames in order, within one deadline for the whole prelude.
        let deadline = Instant::now() + self.limit / 2;
        let mut early = Vec::new();
        let mut bytes = 0;
        let login = loop {
            let packet = timeout_at(deadline, server.link.receive())
                .await
                .map_err(|_| ProxyError::Backend)?
                .map_err(|_| ProxyError::Backend)?;
            match switch::backend(&packet, true).map_err(|_| ProxyError::Backend)? {
                BackendPacket::Disconnect { recoverable } => {
                    return self.kick(packet, recoverable).await;
                }
                BackendPacket::Login => break packet,
                _ => {
                    bytes += packet.capacity();
                    if bytes > 1 << 20 || early.len() >= 32 {
                        return Err(ProxyError::Backend);
                    }
                    early.push(packet);
                }
            }
        };
        if !server.current() {
            return Err(ProxyError::Backend);
        }
        if let Some(session) = self.state.chat_session() {
            server.send(session.to_vec()).await?;
        }
        if let Some(registration) = self.state.play_registration()? {
            server.send(registration).await?;
        }
        gate.arrive(registration, self.state.locale()).await?;
        self.link.send(login).await?;
        for packet in early {
            self.link.send(packet).await?;
        }
        Ok(())
    }

    async fn finish(&mut self, mut server: Option<&mut Server<'_>>) -> Result<Vec<u8>, ProxyError> {
        let deadline = Instant::now() + self.limit;
        let mut failed = false;
        loop {
            let packet = timeout_at(deadline, self.link.receive())
                .await
                .map_err(|_| ProxyError::Timeout)??;
            match self.state.observe(&packet, false)? {
                ClientPacket::Finish => {
                    self.link.transition(Phase::Play)?;
                    if failed {
                        return Err(ProxyError::Backend);
                    }
                    return Ok(packet);
                }
                ClientPacket::KnownPacks => {
                    return Err(WireError::Invalid("unexpected known packs").into());
                }
                _ => {}
            }
            if let Some(backend) = &mut server
                && backend.send(packet).await.is_err()
            {
                // Consume the already requested ACK even on backend failure.
                failed = true;
                server = None;
            }
        }
    }

    async fn configure_limbo(
        &mut self,
        gate: &mut Gate,
        registration: &mut Registration,
    ) -> Result<(), ProxyError> {
        for packet in limbo::configuration()? {
            self.link.send(packet.clone()).await?;
        }
        self.finish(None).await?;
        gate.arrive(registration, self.state.locale()).await?;
        self.spawn().await
    }

    pub(super) async fn spawn(&mut self) -> Result<(), ProxyError> {
        for packet in limbo::join(self.online_mode)? {
            self.link.send(packet).await?;
        }
        Ok(())
    }

    pub(super) async fn kick(
        &mut self,
        packet: Vec<u8>,
        recoverable: bool,
    ) -> Result<(), ProxyError> {
        if recoverable {
            Err(ProxyError::Backend)
        } else {
            self.link.send(packet).await?;
            Err(ProxyError::Denied)
        }
    }
}

/// Pumpkin emits registries, tags and Finish as one contiguous sequence.
/// Hold this tail until complete so a failed attempt cannot leave half a
/// registry in the client's accumulator for the next destination.
#[derive(Default)]
struct Exchange {
    asked: bool,
    outstanding: bool,
    early: Option<Vec<u8>>,
    staged: Vec<Vec<u8>>,
    bytes: usize,
}

impl Exchange {
    fn buffer_reply(&mut self, packet: Vec<u8>) -> Result<(), ProxyError> {
        if self.early.is_some() || packet.len() > 64 * 1024 {
            return Err(WireError::Invalid("excess early known packs").into());
        }
        self.early = Some(packet);
        Ok(())
    }

    fn ask(&mut self) -> Result<(), ProxyError> {
        if self.asked || !self.staged.is_empty() {
            return Err(ProxyError::Backend);
        }
        self.asked = true;
        self.outstanding = true;
        Ok(())
    }

    fn answer(&mut self) -> Result<(), ProxyError> {
        if !self.outstanding {
            return Err(WireError::Invalid("unsolicited known packs").into());
        }
        self.outstanding = false;
        Ok(())
    }

    fn stage(&mut self, packet: Vec<u8>) -> Result<(), ProxyError> {
        self.bytes += packet.capacity();
        if self.bytes > 4 << 20 || self.staged.len() >= 256 {
            return Err(ProxyError::Backend);
        }
        self.staged.push(packet);
        Ok(())
    }
}
