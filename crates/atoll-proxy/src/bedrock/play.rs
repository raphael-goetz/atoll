use std::{
    collections::VecDeque,
    io,
    sync::{Arc, atomic::Ordering::Relaxed},
    time::Duration,
};

use atoll_routing::seats::{Claim, Role};
use atoll_wire::bedrock::{
    link::{Header, Link, TABLES},
    login, world,
};
use tokio::{
    net::TcpStream,
    time::{Instant, timeout},
};

use super::{Passport, dismiss, refusal};
use crate::{ProxyError, transport::Peer};

const WRITE_TIMEOUT: Duration = Duration::from_secs(15);

/// A reservation is still provisional here. Do not disturb the old world
/// until the new server has authenticated and supplied a matching StartGame.
pub(crate) struct Game {
    link: Link<TcpStream>,
    opening: VecDeque<Vec<u8>>,
    spawn: world::Spawn,
}

impl Game {
    pub(crate) async fn prepare(
        socket: TcpStream,
        secret: &[u8],
        claim: &Claim,
        passport: &Passport,
    ) -> io::Result<Self> {
        socket.set_nodelay(true)?;
        let identity = &passport.identity;
        let dimension = passport.dimension.load(Relaxed);
        let header = Header {
            player: identity.player,
            name: identity.name.clone(),
            xuid: identity.xuid,
            verified: identity.verified,
            address: passport.address,
            client_data: identity.client_data.clone(),
            epoch: claim.member.epoch,
            expires_at: claim.expires_at,
            spectator: claim.role == Role::Spectator,
            entity: passport.entity,
            dimension: (dimension >= 0).then_some(dimension),
            tables: TABLES,
        };
        let mut link = Link::connect(socket, secret, &header).await?;
        let mut opening = VecDeque::new();
        let mut bytes = 0;
        loop {
            let packet = link.receive().await?;
            bytes += packet.len();
            if opening.len() >= 64 || bytes > 8 << 20 || world::disconnected(&packet) {
                return Err(io::ErrorKind::InvalidData.into());
            }
            let start = world::start(&packet)?;
            opening.push_back(packet);
            if let Some(spawn) = start {
                if spawn.entity != passport.entity as u64 {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                return Ok(Self {
                    link,
                    opening,
                    spawn,
                });
            }
        }
    }

    pub(crate) async fn receive(&mut self) -> Result<Vec<u8>, ProxyError> {
        match self.opening.pop_front() {
            Some(packet) => Ok(packet),
            None => self.link.receive().await.map_err(|_| ProxyError::Backend),
        }
    }

    pub(crate) async fn send(&mut self, packet: &[u8]) -> Result<(), ProxyError> {
        timeout(WRITE_TIMEOUT, self.link.send(packet))
            .await
            .map_err(|_| ProxyError::Backend)?
            .map_err(|_| ProxyError::Backend)
    }
}

/// Exactly one of these survives all backend changes. Never retain old chunks
/// or player input across the dimension acknowledgement boundary.
pub(crate) struct Client {
    socket: Arc<atoll_nethernet::Session>,
    passport: Arc<Passport>,
    pending: VecDeque<Vec<u8>>,
    world: world::World,
    radius: i32,
    resumed: bool,
    pub(crate) dismissed: bool,
    interval: Instant,
    packets: usize,
    bytes: usize,
}

impl Client {
    pub(super) fn new(socket: Arc<atoll_nethernet::Session>, passport: Arc<Passport>) -> Self {
        Self {
            socket,
            passport,
            pending: VecDeque::new(),
            world: world::World::default(),
            radius: 8,
            resumed: false,
            dismissed: false,
            interval: Instant::now(),
            packets: 0,
            bytes: 0,
        }
    }

    pub(crate) fn playing(&self) -> bool {
        self.world.spawn().is_some()
    }

    pub(crate) fn locale(&self) -> &str {
        &self.passport.identity.language
    }

    pub(crate) async fn dismiss(&mut self, reason: &str) -> Result<(), ProxyError> {
        if !self.dismissed {
            self.dismissed = true;
            dismiss(&self.socket, reason, true).await?;
        }
        Ok(())
    }

    pub(crate) async fn receive(&mut self) -> Result<Vec<u8>, ProxyError> {
        if self.pending.is_empty() {
            let batch = self
                .socket
                .recv()
                .await
                .ok_or(io::ErrorKind::UnexpectedEof)
                .map_err(io::Error::from)?;
            self.pending = login::decode(&batch).map_err(refusal)?.into();
            if self.interval.elapsed() >= Duration::from_secs(1) {
                self.interval = Instant::now();
                self.bytes = 0;
                self.packets = 0;
            }
            self.packets += self.pending.len();
            self.bytes += self.pending.iter().map(Vec::len).sum::<usize>();
            if self.packets > 2048 || self.bytes > 8 << 20 {
                return Err(ProxyError::Limit);
            }
        }
        let packet = self.pending.pop_front().ok_or(ProxyError::Denied)?;
        if world::disconnected(&packet) {
            return Err(io::Error::from(io::ErrorKind::UnexpectedEof).into());
        }
        if let Some(radius) = world::radius(&packet) {
            self.radius = radius;
        }
        Ok(packet)
    }

    pub(crate) async fn send(&self, packet: &[u8]) -> Result<(), ProxyError> {
        let batch = login::encode(packet).map_err(refusal)?;
        timeout(WRITE_TIMEOUT, self.socket.send(batch.into()))
            .await
            .map_err(|_| ProxyError::Timeout)??;
        Ok(())
    }

    pub(super) async fn packs(&mut self) -> Result<(), ProxyError> {
        for packet in world::login()? {
            self.send(&packet).await?;
        }
        let mut stacked = false;
        loop {
            match world::pack_response(&self.receive().await?)? {
                Some(false) if !stacked => {
                    self.send(&world::pack_stack()?).await?;
                    stacked = true;
                }
                Some(true) if stacked => return Ok(()),
                Some(_) => return Err(ProxyError::Denied),
                None => {}
            }
        }
    }

    fn remember_dimension(&self) {
        if let Some(spawn) = self.world.spawn() {
            self.passport.dimension.store(spawn.dimension, Relaxed);
        }
    }

    pub(crate) async fn deliver(&mut self, packet: &[u8]) -> Result<(), ProxyError> {
        if world::disconnected(packet) {
            return Err(ProxyError::Backend);
        }
        if self.resumed && world::initial_only(packet)? {
            return Ok(());
        }
        self.world
            .observe(packet)
            .map_err(|_| ProxyError::Backend)?;
        self.send(packet).await?;
        self.remember_dimension();
        Ok(())
    }

    async fn switch(&mut self, destination: world::Spawn) -> Result<(), ProxyError> {
        for packet in self.world.leave(destination)? {
            self.send(&packet).await?;
        }
        while self.world.switching() {
            let reply = self.receive().await?;
            for packet in self.world.acknowledge(&reply)? {
                self.send(&packet).await?;
            }
        }
        self.remember_dimension();
        Ok(())
    }

    pub(crate) async fn configure(&mut self, backend: Option<&mut Peer>) -> Result<(), ProxyError> {
        self.resumed = self.playing();
        let entity = self.passport.entity as u64;
        let game = match backend {
            Some(Peer::Managed(game)) => game,
            Some(_) => return Err(ProxyError::Backend),
            None => return self.limbo(entity).await,
        };
        if self.resumed {
            self.switch(game.spawn).await?;
            game.send(&world::request_radius(self.radius)?).await?;
        }
        // Only initialization may cross before the common arrival proof and
        // seat commit. The client's dimension ACK is its load signal on moves.
        let mut spawned = false;
        loop {
            tokio::select! {
                packet = game.receive() => {
                    let packet = packet?;
                    self.deliver(&packet).await?;
                    if world::spawned(&packet) {
                        if self.resumed {
                            return game.send(&world::initialize(entity)?).await;
                        }
                        spawned = true;
                    }
                }
                packet = self.receive() => {
                    let packet = packet?;
                    if spawned && world::initialized(&packet, entity) {
                        return game.send(&packet).await;
                    }
                    if world::radius(&packet).is_some() && self.playing() {
                        game.send(&packet).await?;
                    }
                }
            }
        }
    }

    async fn limbo(&mut self, entity: u64) -> Result<(), ProxyError> {
        if self.resumed {
            self.switch(world::limbo_spawn(entity)).await?;
        } else {
            for packet in world::limbo(entity)? {
                self.deliver(&packet).await?;
            }
            while world::radius(&self.receive().await?).is_none() {}
        }
        for packet in world::limbo_chunks()? {
            self.deliver(&packet).await?;
        }
        if !self.resumed {
            while !world::initialized(&self.receive().await?, entity) {}
        }
        Ok(())
    }
}
