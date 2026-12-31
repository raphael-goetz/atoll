use std::{
    collections::VecDeque,
    io,
    sync::{Arc, atomic::Ordering::Relaxed},
    time::Duration,
};

use atoll_routing::seats::{Claim, Role};
use atoll_wire::bedrock::{
    link::{Header, Link, TABLES, Tables},
    login, world,
};
use tokio::{
    net::TcpStream,
    time::{Instant, timeout},
};

use super::{Passport, dismiss, refusal};
use crate::{
    ProxyError,
    packs::bedrock::{Companion, Decision},
    transport::Peer,
};

const WRITE_TIMEOUT: Duration = Duration::from_secs(15);

// The compressed size says little about the cost of inflation. Keep even
// small compressed batches off the shared async workers.
static CODECS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);
const INLINE_BYTES: usize = 4096;

type Decoded = Result<Vec<Vec<u8>>, login::LoginError>;

enum Decoding {
    Waiting(axum::body::Bytes),
    Running(tokio::task::JoinHandle<Decoded>),
}

impl Decoding {
    // receive() races backend packets and control messages. Keep both the
    // consumed batch and any live job in the client across a lost select.
    async fn finish(
        &mut self,
        slots: &'static tokio::sync::Semaphore,
    ) -> Result<Vec<Vec<u8>>, ProxyError> {
        if let Self::Waiting(batch) = self {
            if batch.first() == Some(&0xff) && batch.len() <= INLINE_BYTES {
                return login::decode(batch).map_err(refusal);
            }
            let permit = slots.acquire().await.map_err(|_| ProxyError::Limit)?;
            let batch = std::mem::take(batch);
            *self = Self::Running(tokio::task::spawn_blocking(move || {
                let _permit = permit;
                login::decode(&batch)
            }));
        }
        let Self::Running(job) = self else {
            return Err(ProxyError::Denied);
        };
        job.await.map_err(|_| ProxyError::Limit)?.map_err(refusal)
    }
}

async fn encode(packet: &[u8]) -> Result<Vec<u8>, ProxyError> {
    if packet.len() <= INLINE_BYTES {
        return login::encode(packet).map_err(refusal);
    }
    let permit = CODECS.acquire().await.map_err(|_| ProxyError::Limit)?;
    let packet = packet.to_vec();
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        login::encode(&packet)
    })
    .await
    .map_err(|_| ProxyError::Limit)?
    .map_err(refusal)
}

// A signed frame can still be too large for the public batch or its fragment
// count. Never let a packet the client cannot receive change its cleanup state.
async fn frame_world(view: &mut world::World, packet: &[u8]) -> Result<Vec<u8>, ProxyError> {
    let batch = encode(packet).await.map_err(|_| ProxyError::Backend)?;
    view.observe(packet).map_err(|_| ProxyError::Backend)?;
    Ok(batch)
}

// Client acknowledgements keep their full configuration deadline. Once a
// move is acknowledged, reserve half the remaining time for recovery. Use an
// absolute deadline so unrelated traffic cannot keep a stalled world alive.
async fn destination_progress<T>(
    deadline: Option<Instant>,
    operation: impl Future<Output = Result<T, ProxyError>>,
) -> Result<T, ProxyError> {
    let Some(until) = deadline else {
        return operation.await;
    };
    tokio::select! {
        biased;
        () = tokio::time::sleep_until(until) => Err(ProxyError::Backend),
        result = operation => result,
    }
}

/// A reservation is still provisional here. Do not disturb the old world
/// until the new server has authenticated and supplied a matching StartGame.
pub(crate) struct Game {
    link: Link<TcpStream>,
    opening: VecDeque<Vec<u8>>,
    // A first visit with a pack stops before spawn until the public reply.
    pub(crate) pending: Option<Arc<Companion>>,
    spawn: Option<world::Spawn>,
    tables: Tables,
}

impl Game {
    // Both the first reply and the world opening can carry a signed
    // disconnect. A refusal must survive preparation and the pack exchange.
    async fn opening_frame(link: &mut Link<TcpStream>) -> Result<Vec<u8>, ProxyError> {
        let frame = link.receive().await.map_err(|_| ProxyError::Backend)?;
        if let Some(reason) = world::player_refusal(&frame) {
            return Err(ProxyError::Refused(reason.into()));
        }
        if world::disconnected(&frame) {
            return Err(ProxyError::Backend);
        }
        Ok(frame)
    }

    pub(crate) async fn prepare(
        socket: TcpStream,
        secret: &[u8],
        claim: &Claim,
        passport: &Passport,
        resources: Option<Arc<Companion>>,
    ) -> Result<Self, ProxyError> {
        socket.set_nodelay(true).map_err(|_| ProxyError::Backend)?;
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
            tables: passport.tables.get().copied().unwrap_or(TABLES),
            resources: resources.as_ref().map(|r| r.pin),
        };
        let mut link = Link::connect(socket, secret, &header)
            .await
            .map_err(|_| ProxyError::Backend)?;
        let first = Self::opening_frame(&mut link).await?;
        let tables = Tables::from_reply(&first).map_err(|_| ProxyError::Backend)?;
        let mut game = Self {
            link,
            opening: VecDeque::new(),
            spawn: None,
            tables,
            pending: None,
        };
        if header.compatible_with(tables)
            && (dimension < 0
                || resources
                    .as_ref()
                    .is_none_or(|r| r.reusable(passport.resources.get())))
        {
            game.pending = resources;
            if dimension >= 0 || game.pending.is_none() {
                game.open(passport).await?;
            }
        }
        Ok(game)
    }

    async fn open(&mut self, passport: &Passport) -> Result<(), ProxyError> {
        if let Some(pack) = self.pending.take() {
            pack.supply(&mut self.link, passport.resources.get())
                .await
                .map_err(|_| ProxyError::Backend)?;
        }
        let opening = &mut self.opening;
        let mut bytes = 0;
        loop {
            let packet = Self::opening_frame(&mut self.link).await?;
            bytes += packet.len();
            if opening.len() >= 64 || bytes > 8 << 20 {
                return Err(ProxyError::Backend);
            }
            let start = world::start(&packet).map_err(|_| ProxyError::Backend)?;
            opening.push_back(packet);
            if let Some(spawn) = start {
                if spawn.entity != passport.entity as u64 {
                    return Err(ProxyError::Backend);
                }
                self.spawn = Some(spawn);
                return Ok(());
            }
        }
    }

    pub(crate) fn needs_rejoin(&self) -> bool {
        self.spawn.is_none() && self.pending.is_none()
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
    admission: Option<super::Admission>,
    passport: Arc<Passport>,
    pending: VecDeque<Vec<u8>>,
    decoding: Option<Decoding>,
    world: world::World,
    radius: i32,
    resumed: bool,
    cancel_requested: bool,
    pub(crate) dismissed: bool,
    interval: Instant,
    packets: usize,
    bytes: usize,
}

impl Client {
    pub(super) fn new(
        socket: Arc<atoll_nethernet::Session>,
        passport: Arc<Passport>,
        admission: super::Admission,
    ) -> Self {
        Self {
            socket,
            admission: Some(admission),
            passport,
            pending: VecDeque::new(),
            decoding: None,
            world: world::World::default(),
            radius: 8,
            resumed: false,
            cancel_requested: false,
            dismissed: false,
            interval: Instant::now(),
            packets: 0,
            bytes: 0,
        }
    }

    /// The peer remains charged to the transport pool until it closes.
    pub(crate) fn retire_admission(&mut self) {
        drop(self.admission.take());
    }

    pub(crate) fn playing(&self) -> bool {
        self.world.spawn().is_some()
    }

    pub(crate) fn attempt(&self) -> &atoll_nethernet::Attempt {
        self.socket.attempt()
    }

    pub(crate) fn take_cancel(&mut self) -> bool {
        std::mem::take(&mut self.cancel_requested)
    }

    // Discard input intended for the previous world, except a cancellation
    // addressed to the queue that still owns this player's place.
    async fn transition_input(&mut self) -> Result<Vec<u8>, ProxyError> {
        let packet = self.receive().await?;
        if matches!(world::command(&packet)?, Some("/cancel" | "cancel")) {
            self.cancel_requested = true;
        }
        Ok(packet)
    }

    pub(crate) fn locale(&self) -> &str {
        &self.passport.identity.language
    }

    pub(crate) fn verified_xuid(&self) -> Option<u64> {
        let player = &self.passport.identity;
        player.verified.then_some(player.xuid)
    }

    pub(crate) fn install_pack(&self, decision: Decision) {
        self.passport.resources.get_or_init(|| decision);
    }

    pub(crate) fn player_id(&self) -> uuid::Uuid {
        self.passport.identity.player.0
    }

    pub(crate) async fn dismiss(&mut self, reason: &str) -> Result<(), ProxyError> {
        if !self.dismissed {
            self.dismissed = true;
            dismiss(&self.socket, reason, true).await?;
        }
        Ok(())
    }

    pub(crate) async fn rejoin(&mut self) -> Result<(), ProxyError> {
        let endpoint = self.socket.advertised_addr();
        let packet = world::transfer(&endpoint.ip().to_string(), endpoint.port())?;
        self.send(&packet).await?;
        self.dismissed = true;
        // A fast client may close the old channel as soon as it sees Transfer.
        // Session teardown keeps it alive briefly for a slower reader.
        Ok(())
    }

    pub(crate) async fn receive(&mut self) -> Result<Vec<u8>, ProxyError> {
        if self.pending.is_empty() {
            if self.decoding.is_none() {
                let batch = self
                    .socket
                    .recv()
                    .await
                    .ok_or(io::ErrorKind::UnexpectedEof)
                    .map_err(io::Error::from)?;
                self.decoding = Some(Decoding::Waiting(batch));
            }
            let decoding = self.decoding.as_mut().ok_or(ProxyError::Denied)?;
            let result = decoding.finish(&CODECS).await;
            self.decoding = None;
            self.pending = result?.into();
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
        if packet.len() > atoll_wire::bedrock::link::MAX_INPUT {
            return Err(ProxyError::Limit);
        }
        if world::disconnected(&packet) {
            return Err(io::Error::from(io::ErrorKind::UnexpectedEof).into());
        }
        if let Some(radius) = world::radius(&packet) {
            self.radius = radius;
        }
        Ok(packet)
    }

    pub(crate) async fn send(&self, packet: &[u8]) -> Result<(), ProxyError> {
        let batch = encode(packet).await?;
        self.send_batch(batch).await
    }

    async fn send_batch(&self, batch: Vec<u8>) -> Result<(), ProxyError> {
        timeout(WRITE_TIMEOUT, self.socket.send(batch.into()))
            .await
            .map_err(|_| ProxyError::Timeout)??;
        Ok(())
    }

    pub(crate) async fn packs(&mut self) -> Result<(), ProxyError> {
        for packet in world::login()? {
            self.send(&packet).await?;
        }
        self.attempt().mark(
            "pack_offer",
            "Minecraft did not accept the resource pack offer.",
        );
        let mut stacked = false;
        loop {
            match world::pack_response(&self.receive().await?)? {
                Some(false) if !stacked => {
                    self.send(&world::pack_stack()?).await?;
                    self.attempt().mark(
                        "pack_response",
                        "Minecraft did not confirm the resource pack stack.",
                    );
                    stacked = true;
                }
                Some(true) if stacked => {
                    self.attempt()
                        .mark("pack_confirmed", "The game server did not send the world.");
                    return Ok(());
                }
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
        // The proxy owns commands. The backend tree can advertise commands
        // that are never forwarded, or overwrite the player's network palette.
        if world::is_command_list(packet) {
            return Ok(());
        }
        if world::disconnected(packet) {
            if world::player_kick(packet) {
                // A phone can close as soon as it sees the packet. Even a
                // failed final flush must release the seat without grace.
                let _ = timeout(
                    Duration::from_secs(1),
                    self.dismiss("The game server ended your session."),
                )
                .await;
                return Err(ProxyError::Denied);
            }
            return Err(ProxyError::Backend);
        }
        if self.resumed && world::initial_only(packet).map_err(|_| ProxyError::Backend)? {
            return Ok(());
        }
        let batch = frame_world(&mut self.world, packet).await?;
        self.send_batch(batch).await?;
        self.remember_dimension();
        Ok(())
    }

    async fn switch(&mut self, destination: world::Spawn) -> Result<(), ProxyError> {
        for packet in self.world.leave(destination)? {
            self.send(&packet).await?;
        }
        while self.world.switching() {
            let reply = self.transition_input().await?;
            for packet in self.world.acknowledge(&reply)? {
                self.send(&packet).await?;
            }
        }
        self.remember_dimension();
        Ok(())
    }

    pub(crate) async fn configure(
        &mut self,
        backend: Option<&mut Peer>,
        limit: Duration,
    ) -> Result<(), ProxyError> {
        let end = Instant::now() + limit;
        self.resumed = self.playing();
        let entity = self.passport.entity as u64;
        let game = match backend {
            Some(Peer::Managed(game)) => game,
            Some(_) => return Err(ProxyError::Backend),
            None => return self.limbo(entity).await,
        };
        if game.pending.is_some() {
            game.open(&self.passport).await?;
        }
        let spawn = game.spawn.ok_or(ProxyError::Backend)?;
        let mut progress = None;
        if self.resumed {
            self.switch(spawn).await?;
            let now = Instant::now();
            progress = Some(now + end.saturating_duration_since(now) / 2);
            destination_progress(progress, game.send(&world::request_radius(self.radius)?)).await?;
        }
        // Only initialization may cross before the common arrival proof and
        // seat commit. The client's dimension ACK is its load signal on moves.
        let mut spawned = false;
        loop {
            tokio::select! {
                packet = destination_progress(progress, game.receive()) => {
                    let packet = packet?;
                    self.deliver(&packet).await?;
                    if !self.resumed && self.playing() && self.passport.tables.get().is_none() {
                        self.passport.tables.get_or_init(|| game.tables);
                        self.attempt().mark("world", "Minecraft did not request chunks for the world.");
                    }
                    if world::spawned(&packet) {
                        if self.resumed {
                            return destination_progress(progress, game.send(&world::initialize(entity)?)).await;
                        }
                        spawned = true;
                        self.attempt().mark("spawn", "Minecraft did not confirm it had loaded the world.");
                    }
                }
                packet = self.transition_input() => {
                    let packet = packet?;
                    if spawned && world::initialized(&packet, entity) {
                        self.attempt().mark("initialized", "The game server did not confirm arrival.");
                        return game.send(&packet).await;
                    }
                    if world::radius(&packet).is_some() && self.playing() {
                        if !spawned {
                            self.attempt().mark("radius", "The game server did not finish loading the spawn.");
                        }
                        destination_progress(progress, game.send(&packet)).await?;
                    }
                }
            }
        }
    }

    async fn limbo(&mut self, entity: u64) -> Result<(), ProxyError> {
        if self.resumed {
            self.switch(world::limbo_spawn(entity)).await?;
        } else {
            let registry = self.passport.resources.get().and_then(Decision::registry);
            for packet in world::limbo_with(entity, registry)? {
                self.deliver(&packet).await?;
            }
            self.passport.tables.get_or_init(|| {
                TABLES.with_resources(self.passport.resources.get().map(|d| d.pack.pin))
            });
            self.attempt().mark(
                "waiting_world",
                "Minecraft did not request chunks for the waiting room.",
            );
            while world::radius(&self.receive().await?).is_none() {}
            self.attempt()
                .mark("radius", "Could not send the waiting room.");
        }
        for packet in world::limbo_chunks()? {
            self.deliver(&packet).await?;
        }
        if !self.resumed {
            self.attempt().mark(
                "spawn",
                "Minecraft did not confirm it had loaded the waiting room.",
            );
            while !world::initialized(&self.receive().await?, entity) {}
            self.attempt()
                .mark("initialized", "The waiting room did not confirm arrival.");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::{net::Ipv4Addr, sync::atomic::AtomicI32};

    use atoll_routing::{
        Target,
        seats::{Member, ReservationId},
    };
    use atoll_types::{PlayerId, Timestamp, players::SessionEpoch};
    use tokio::net::TcpListener;
    use uuid::Uuid;

    use super::*;

    #[tokio::test]
    async fn unframeable_world_requests_fallback_without_committing_the_spawn() -> anyhow::Result<()>
    {
        let mut view = world::World::default();
        let start = world::limbo(1 << 30)?
            .into_iter()
            .find(|packet| matches!(world::start(packet), Ok(Some(_))))
            .ok_or(ProxyError::Backend)?;
        let mut oversized = start.clone();
        oversized.resize(8 << 20, 0);
        assert!(world::start(&oversized)?.is_some());
        assert!(matches!(
            frame_world(&mut view, &oversized).await,
            Err(ProxyError::Backend)
        ));
        assert!(view.spawn().is_none());
        frame_world(&mut view, &start).await?;
        assert_eq!(view.spawn(), world::start(&start)?);
        Ok(())
    }

    #[tokio::test]
    async fn compressed_input_survives_interrupted_worker_admission() -> anyhow::Result<()> {
        static SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);
        let busy = SLOTS.acquire().await?;
        let packet = vec![1; 64 * 1024];
        let batch = encode(&packet).await?;
        assert!(batch.len() < INLINE_BYTES);
        let mut decoding = Decoding::Waiting(batch.into());
        tokio::select! {
            biased;
            _ = decoding.finish(&SLOTS) => anyhow::bail!("inflated on a busy runtime"),
            () = std::future::ready(()) => {}
        }
        drop(busy);
        assert_eq!(decoding.finish(&SLOTS).await?, vec![packet]);
        Ok(())
    }

    #[tokio::test]
    async fn silent_destination_after_dimension_ack_requests_fallback() -> anyhow::Result<()> {
        let (send, receive) = tokio::sync::oneshot::channel();
        let mut game = prepare_destination(Some(0), 1, TABLES, Some(send)).await??;
        let mut backend = receive.await?;
        game.opening.clear();
        game.send(&world::request_radius(8)?).await?;
        assert_eq!(world::radius(&backend.receive().await?), Some(8));
        let end = Instant::now() + Duration::from_millis(10);
        let result = timeout(
            Duration::from_secs(2),
            destination_progress(Some(end), game.receive()),
        )
        .await?;
        assert!(matches!(result, Err(ProxyError::Backend)));
        Ok(())
    }

    async fn destination(
        offset: Option<u64>,
        dimension: i32,
        tables: Tables,
    ) -> io::Result<Result<Game, ProxyError>> {
        prepare_destination(offset, dimension, tables, None).await
    }

    async fn prepare_destination(
        offset: Option<u64>,
        dimension: i32,
        tables: Tables,
        keep: Option<tokio::sync::oneshot::Sender<Link<TcpStream>>>,
    ) -> io::Result<Result<Game, ProxyError>> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let socket = TcpStream::connect(listener.local_addr()?).await?;
        let (backend, _) = listener.accept().await?;
        let secret: [u8; 32] = rand::random();
        let player = PlayerId(Uuid::new_v4());
        let passport = Passport {
            identity: login::Identity {
                player,
                name: ".Walker".into(),
                verified: false,
                xuid: 0,
                device: 1,
                client_data: "{}".into(),
                server_address: "lobby.example".into(),
                language: "en_US".into(),
            },
            address: listener.local_addr()?,
            dimension: AtomicI32::new(dimension),
            entity: 1 << 30,
            tables: TABLES.into(),
            resources: Default::default(),
            returns: Arc::default(),
            receipt: Default::default(),
        };
        let claim = Claim {
            placement: None,
            reservation: ReservationId::generate(),
            target: Target {
                replica: "lobby".into(),
                generation: 1,
            },
            member: Member {
                player,
                epoch: SessionEpoch::generate(),
                reference: None,
            },
            role: Role::Participant,
            expires_at: Timestamp::now()
                .checked_add(Duration::from_secs(30))
                .ok_or(io::ErrorKind::InvalidInput)?,
        };
        let engine = async {
            let (mut link, header) = Link::accept(backend, &secret).await?;
            assert!(header.matches(player, claim.member.epoch, claim.expires_at, false));
            assert_eq!(header.dimension, (dimension >= 0).then_some(dimension));
            link.send_tables(tables).await?;
            if let Some(offset) = offset {
                for packet in world::limbo(header.entity as u64 + offset)? {
                    link.send(&packet).await?;
                    if world::start(&packet)?.is_some() {
                        break;
                    }
                }
            }
            if let Some(send) = keep {
                let _ = send.send(link);
            }
            io::Result::Ok(())
        };
        let edge = Game::prepare(socket, &secret, &claim, &passport, None);
        let (sent, prepared) = tokio::join!(engine, edge);
        sent?;
        Ok(prepared)
    }

    #[tokio::test]
    async fn acceptance_requires_a_world_with_the_players_existing_entity_number()
    -> anyhow::Result<()> {
        assert!(matches!(
            destination(None, 1, TABLES).await?,
            Err(ProxyError::Backend)
        ));
        assert!(matches!(
            destination(Some(1), 1, TABLES).await?,
            Err(ProxyError::Backend)
        ));
        let mut game = destination(Some(0), 1, TABLES).await??;
        assert_eq!(game.spawn.expect("compatible destination").entity, 1 << 30);
        let mut replayed = world::World::default();
        while !game.opening.is_empty() {
            replayed.observe(&game.receive().await?)?;
        }
        assert_eq!(replayed.spawn(), game.spawn);
        Ok(())
    }

    #[tokio::test]
    async fn only_an_existing_world_needs_a_rejoin_for_new_tables() -> anyhow::Result<()> {
        let next = Tables::new([1; 32], [2; 32]);
        assert!(destination(None, 0, next).await??.needs_rejoin());
        let fresh = destination(Some(0), -1, next).await??;
        assert!(!fresh.needs_rejoin());
        assert!(fresh.tables == next);
        Ok(())
    }
}
