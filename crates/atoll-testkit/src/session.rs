use std::{
    collections::{BTreeMap, HashMap, HashSet},
    net::SocketAddr,
    sync::{
        Arc, LazyLock, Mutex, PoisonError,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
    time::Duration,
};

use atoll_wire::{
    ConfigPacket, FrameReader, FrameWriter, LoginPacket, PlayPacket, WireError, decode_config,
    decode_login, decode_play, edge, exchange,
    figures::FigurePacket,
    packs,
    serverbound::{self, ChatMode, ClientSettings},
    switch,
};
use tokio::{
    io::{AsyncRead, AsyncWrite, BufReader, DuplexStream, split},
    net::TcpStream,
    sync::{broadcast, mpsc, oneshot, watch},
    time::{Instant, sleep_until, timeout},
};
use uuid::Uuid;

use crate::{
    Bot, BotError, BotEvent, BotOptions, InteractionChange, PROTOCOL_VERSION, PackStore, Reception,
};

type Input = Box<dyn AsyncRead + Send + Sync + Unpin>;
type Output = Box<dyn AsyncWrite + Send + Sync + Unpin>;
type Reader = FrameReader<BufReader<Input>>;
type Writer = FrameWriter<Output>;

/// Shared with the bot handle, which reads it while the socket task counts.
#[derive(Default)]
pub(super) struct Received {
    packets: AtomicU64,
    undecoded: AtomicU64,
    undecoded_positions: AtomicU64,
    /// Undecoded packets by name, since the last [`Received::take_undecoded`].
    kinds: Mutex<BTreeMap<&'static str, u64>>,
}

/// Names of the play packets that a server sends, from the pinned packet table.
static NAMES: LazyLock<HashMap<i32, &'static str>> = LazyLock::new(|| {
    #[derive(serde::Deserialize)]
    struct Table<'a> {
        #[serde(borrow)]
        clientbound: HashMap<&'a str, HashMap<&'a str, i32>>,
    }
    let table = include_str!("../../../vendor/pumpkin/assets/packets.json");
    serde_json::from_str::<Table<'static>>(table)
        .ok()
        .and_then(|mut table| table.clientbound.remove("play"))
        .into_iter()
        .flatten()
        .map(|(name, id)| (id, name))
        .collect()
});

/// The name of a play packet, or `unknown` for an ID outside the table.
fn packet_name(mut packet: &[u8]) -> &'static str {
    atoll_wire::read_varint(&mut packet)
        .ok()
        .and_then(|id| NAMES.get(&id).copied())
        .unwrap_or("unknown")
}

impl Received {
    pub(super) fn read(&self) -> Reception {
        Reception {
            packets: self.packets.load(Relaxed),
            undecoded: self.undecoded.load(Relaxed),
            undecoded_positions: self.undecoded_positions.load(Relaxed),
        }
    }

    pub(super) fn take_undecoded(&self) -> BTreeMap<&'static str, u64> {
        std::mem::take(&mut *self.kinds.lock().unwrap_or_else(PoisonError::into_inner))
    }

    fn refuse(&self, packet: &[u8]) {
        // The name comes first, so that nobody sees a count without it.
        let mut kinds = self.kinds.lock().unwrap_or_else(PoisonError::into_inner);
        *kinds.entry(packet_name(packet)).or_default() += 1;
        drop(kinds);
        self.undecoded.fetch_add(1, Relaxed);
        if atoll_wire::is_position_sync(packet) {
            self.undecoded_positions.fetch_add(1, Relaxed);
        }
    }
}

async fn encrypt(
    reader: &mut Reader,
    writer: &mut Writer,
    username: &str,
    join: impl FnOnce(&str),
) -> Result<(), BotError> {
    let request = reader.read().await?;
    if let LoginPacket::Disconnect(reason) = decode_login(&request)? {
        return Err(BotError::Disconnected(reason));
    }
    let (salt, server_key) = edge::decode_encryption_request(&request)?;
    let response = exchange::client_response(username, salt, server_key)?;
    let keys = response.keys;
    join(&keys.server_hash);
    writer
        .write(edge::encryption_response(
            &response.public_key,
            response.signature,
        )?)
        .await?;

    let options = reader.read().await?;
    if options != edge::apply_encryption()? {
        return Err(match decode_login(&options)? {
            LoginPacket::Disconnect(reason) => BotError::Disconnected(reason),
            _ => WireError::Invalid("expected encryption options").into(),
        });
    }
    // Both peers change stream ciphers after the plaintext acknowledgement.
    writer.write(edge::options_applied()?).await?;
    reader.set_encryption(&keys.inbound_key, &keys.inbound_iv)?;
    writer.set_encryption(&keys.outbound_key, &keys.outbound_iv)?;
    Ok(())
}

pub(super) struct Transfer<'a> {
    pub host: &'a str,
    pub cookie: Option<atoll_wire::migration::Cookie>,
}

async fn login(
    addr: SocketAddr,
    options: &BotOptions,
    reader: &mut Reader,
    writer: &mut Writer,
    join: Option<impl FnOnce(&str)>,
    transfer: Option<Transfer<'_>>,
) -> Result<(Uuid, Option<usize>), BotError> {
    let handshake = match &transfer {
        Some(transfer) => {
            serverbound::transfer_handshake(transfer.host, addr.port(), options.protocol)?
        }
        None => {
            let address = addr.ip().to_string();
            let host = options.host.as_deref().unwrap_or(&address);
            serverbound::login_handshake(host, addr.port(), options.protocol)?
        }
    };
    writer.write(handshake).await?;
    writer
        .write(serverbound::login_start(&options.name, Uuid::nil())?)
        .await?;
    if let Some(join) = join {
        encrypt(reader, writer, &options.name, join).await?;
    }

    if let Some(transfer) = transfer {
        if reader.read().await? != atoll_wire::migration::request()? {
            return Err(WireError::Invalid("missing handoff cookie request").into());
        }
        writer
            .write(atoll_wire::migration::response(transfer.cookie)?)
            .await?;
    }

    // On protocol 779 the threshold is announced in advance. Even the login
    // acknowledgement is framed without compression.
    let mut threshold = None;
    loop {
        match decode_login(&reader.read().await?)? {
            LoginPacket::SetCompression(size) => {
                if threshold.replace(size).is_some() {
                    return Err(WireError::Invalid("duplicate compression announcement").into());
                }
            }
            LoginPacket::EncryptionRequest => return Err(BotError::EncryptionRequired),
            LoginPacket::Disconnect(reason) => return Err(BotError::Disconnected(reason)),
            LoginPacket::Success { uuid, compression } => {
                if options.protocol != PROTOCOL_VERSION {
                    return Err(
                        WireError::Invalid("server accepted an unsupported protocol").into(),
                    );
                }
                if compression != threshold.is_some() {
                    return Err(WireError::Invalid("inconsistent compression negotiation").into());
                }
                writer.write(serverbound::login_acknowledged()?).await?;
                if let Some(size) = threshold {
                    reader.set_compression(size);
                    writer.set_compression(size);
                }
                return Ok((uuid, threshold));
            }
        }
    }
}

pub(super) async fn connect(
    addr: SocketAddr,
    options: BotOptions,
    join: Option<impl FnOnce(&str)>,
    embedded: Option<DuplexStream>,
    transfer: Option<Transfer<'_>>,
) -> Result<Bot, BotError> {
    let (read, stream): (Input, Output) = if let Some(transport) = embedded {
        let (reader, writer) = split(transport);
        (Box::new(reader), Box::new(writer))
    } else {
        let stream = TcpStream::connect(addr).await.map_err(WireError::from)?;
        stream.set_nodelay(true).map_err(WireError::from)?;
        let (reader, writer) = stream.into_split();
        (Box::new(reader), Box::new(writer))
    };
    let mut reader = Reader::new(BufReader::new(read));
    let mut writer = Writer::new(stream);
    let (uuid, compression) =
        login(addr, &options, &mut reader, &mut writer, join, transfer).await?;
    let (updates, events) = broadcast::channel(512);
    let (location, position) = watch::channel([0.0; 3]);
    let mut play = Play::new(writer, updates, location);
    play.observe_effects = options.observe_effects;
    play.observe_chunks = options.observe_chunks;
    play.observe_blocks = options.observe_blocks;
    play.observe_sounds = options.observe_sounds;
    play.pack_responses = options.pack_responses.into_iter();
    play.pack_delay = options.pack_delay;
    play.load_delay = options.load_delay;
    play.pack_store = options.pack_store;
    play.lenient = options.lenient;
    play.auto_respawn = options.auto_respawn;
    play.locale = options.locale;
    play.settings = ClientSettings {
        view_distance: options.view_distance,
        chat_mode: options.chat_mode,
        text_filtering: options.text_filtering,
    };
    let first_batch = play.first_batch.subscribe();
    let received = play.received.clone();
    let (identity, entity_id) = watch::channel(play.join_world(&mut reader).await?);

    let (actions, requests) = mpsc::channel(16);
    let deadline = options.connect_timeout;
    let task = tokio::spawn(async move {
        let result = play.run(reader, requests, identity, deadline).await;
        if let Err(error) = &result {
            let reason = match error {
                BotError::Disconnected(reason) => reason.clone(),
                error => error.to_string(),
            };
            play.emit(BotEvent::Disconnect { reason });
        }
        result
    });
    Ok(Bot {
        uuid,
        compression,
        entity_id,
        position,
        first_batch,
        sneaking: false.into(),
        actions,
        events,
        received,
        task,
    })
}

pub(super) enum Change {
    None,
    Move {
        from: [f64; 3],
        to: [f64; 3],
    },
    Look(f32, f32),
    /// The packet is empty: the task builds it from all current settings.
    ChatMode(ChatMode),
    Respawn,
    Step {
        from: [f64; 3],
        to: [f64; 3],
        yaw: f32,
        pitch: f32,
    },
}

pub(super) struct Action {
    pub(super) packet: Vec<u8>,
    pub(super) change: Change,
    pub(super) sent: oneshot::Sender<Result<(), BotError>>,
}

/// An answer that a Minecraft client gives only after some work.
enum Late {
    Pack(Uuid, Vec<packs::Status>),
    World,
}

async fn until(at: Option<Instant>) {
    match at {
        Some(at) => sleep_until(at).await,
        None => std::future::pending().await,
    }
}

struct Play {
    writer: Writer,
    updates: broadcast::Sender<BotEvent>,
    location: watch::Sender<[f64; 3]>,
    yaw: f32,
    pitch: f32,
    loaded: bool,
    observe_chunks: bool,
    observe_blocks: bool,
    received: Arc<Received>,
    observe_sounds: bool,
    pack_responses: std::vec::IntoIter<Vec<packs::Status>>,
    pack_delay: Duration,
    load_delay: Duration,
    pack_store: Option<PackStore>,
    late: Vec<(Instant, Late)>,
    /// Which packet table the server reads.
    in_play: bool,
    lenient: bool,
    auto_respawn: bool,
    settings: ClientSettings,
    first_batch: watch::Sender<Option<std::time::Instant>>,
    players: HashMap<i32, (Uuid, [f64; 3])>,
    observe_effects: bool,
    interactions: HashSet<i32>,
    figures: HashSet<i32>,
    locale: String,
}

impl Play {
    fn new(
        writer: Writer,
        updates: broadcast::Sender<BotEvent>,
        location: watch::Sender<[f64; 3]>,
    ) -> Self {
        Self {
            writer,
            updates,
            location,
            yaw: 0.0,
            pitch: 0.0,
            loaded: false,
            observe_chunks: false,
            observe_blocks: false,
            received: Arc::default(),
            observe_sounds: false,
            pack_responses: Default::default(),
            pack_delay: Duration::ZERO,
            load_delay: Duration::ZERO,
            pack_store: None,
            late: Vec::new(),
            in_play: false,
            lenient: false,
            auto_respawn: true,
            settings: ClientSettings::default(),
            first_batch: watch::Sender::new(None),
            players: HashMap::new(),
            observe_effects: false,
            interactions: HashSet::new(),
            figures: HashSet::new(),
            locale: "en_us".into(),
        }
    }

    // Names of other entities look the same on the wire.
    fn figure(&mut self, packet: FigurePacket) {
        match &packet {
            FigurePacket::Spawned { entity, .. } => {
                self.figures.insert(*entity);
            }
            FigurePacket::Data { entity, .. } if !self.figures.contains(entity) => return,
            _ => {}
        }
        self.emit(BotEvent::Figure(packet));
    }

    fn emit(&self, event: BotEvent) {
        // A dropped bot has no observers. Never stall control traffic on a slow reader.
        let _ = self.updates.send(event);
    }

    async fn pack_push(&mut self, pack: packs::Push, in_play: bool) -> Result<(), BotError> {
        let uuid = pack.uuid;
        let hash = pack.sha1.clone();
        self.emit(BotEvent::PackPush {
            in_play,
            pack: pack.into(),
        });
        let Some(mut replies) = self.pack_responses.next() else {
            return Ok(());
        };
        if replies.contains(&packs::Status::Loaded)
            && let Some(store) = &self.pack_store
            && store.fetch(uuid, &hash)
        {
            self.emit(BotEvent::PackDownload { uuid, hash });
        }
        if !self.pack_delay.is_zero() && replies.len() > 1 {
            let rest = replies.split_off(1);
            self.late
                .push((Instant::now() + self.pack_delay, Late::Pack(uuid, rest)));
        }
        self.pack_replies(uuid, replies, in_play).await
    }

    async fn pack_replies(
        &mut self,
        uuid: Uuid,
        replies: Vec<packs::Status>,
        in_play: bool,
    ) -> Result<(), BotError> {
        for status in replies {
            self.writer
                .write(packs::response(uuid, status, in_play)?)
                .await?;
        }
        Ok(())
    }

    /// A client stops working on a pack that the server withdraws.
    fn pack_pop(&mut self, uuid: Option<Uuid>, in_play: bool) {
        self.late.retain(|(_, late)| match late {
            Late::Pack(id, _) => uuid.is_some_and(|uuid| uuid != *id),
            Late::World => true,
        });
        self.emit(BotEvent::PackPop { in_play, uuid });
    }

    fn due(&self) -> Option<Instant> {
        self.late.iter().map(|(at, _)| *at).min()
    }

    /// Give every late answer whose time has come, in the current phase.
    async fn answer_late(&mut self) -> Result<(), BotError> {
        let now = Instant::now();
        while let Some(index) = self.late.iter().position(|(at, _)| *at <= now) {
            match self.late.remove(index).1 {
                Late::Pack(uuid, replies) => {
                    self.pack_replies(uuid, replies, self.in_play).await?;
                }
                Late::World => self.writer.write(serverbound::player_loaded()?).await?,
            }
        }
        Ok(())
    }

    /// The next frame, giving late answers while waiting for it. Frame reads
    /// are not cancellation-safe, so one read lasts until its frame is whole.
    async fn next(&mut self, reader: &mut Reader) -> Result<Vec<u8>, BotError> {
        let frame = reader.read();
        tokio::pin!(frame);
        loop {
            let due = self.due();
            tokio::select! {
                packet = &mut frame => return Ok(packet?),
                () = until(due) => self.answer_late().await?,
            }
        }
    }

    async fn configure(&mut self, reader: &mut Reader) -> Result<(), BotError> {
        self.writer
            .write(serverbound::client_information_with(
                &self.locale,
                self.settings,
                false,
            )?)
            .await?;
        loop {
            let frame = self.next(reader).await?;
            let response = match decode_config(&frame)? {
                ConfigPacket::KnownPacks => serverbound::known_packs()?,
                ConfigPacket::KeepAlive(id) => serverbound::config_keep_alive(id)?,
                ConfigPacket::Ping(id) => serverbound::config_pong(id)?,
                ConfigPacket::PackPush(pack) => {
                    self.pack_push(pack, false).await?;
                    continue;
                }
                ConfigPacket::PackPop(uuid) => {
                    self.pack_pop(uuid, false);
                    continue;
                }
                ConfigPacket::RegistryData | ConfigPacket::Other => continue,
                ConfigPacket::Finish => {
                    self.writer
                        .write(serverbound::finish_configuration()?)
                        .await?;
                    self.in_play = true;
                    return Ok(());
                }
                ConfigPacket::Disconnect(reason) => return Err(BotError::Disconnected(reason)),
            };
            self.writer.write(response).await?;
        }
    }

    // The writer is exclusively owned here until the new play login and first
    // teleport. Queued actions must never use configuration packet IDs.
    async fn join_world(&mut self, reader: &mut Reader) -> Result<i32, BotError> {
        loop {
            self.loaded = false;
            self.in_play = false;
            // The world is gone, a pack still loads.
            self.late.retain(|(_, late)| !matches!(late, Late::World));
            self.players.clear();
            self.interactions.clear();
            (self.yaw, self.pitch) = (0.0, 0.0);
            self.configure(reader).await?;
            let mut login_id = None;
            loop {
                let frame = self.next(reader).await?;
                match self.decode(&frame)? {
                    PlayPacket::Login { entity_id } if login_id.is_none() => {
                        login_id = Some(entity_id);
                    }
                    // A destination can fail before sending the first position.
                    PlayPacket::StartConfiguration => {
                        self.writer
                            .write(switch::configuration_acknowledged()?)
                            .await?;
                        break;
                    }
                    packet @ PlayPacket::PositionSync(_) => {
                        let id =
                            login_id.ok_or(WireError::Invalid("position before play login"))?;
                        self.receive(packet).await?;
                        return Ok(id);
                    }
                    packet => self.receive(packet).await?,
                }
            }
        }
    }

    async fn run(
        &mut self,
        mut reader: Reader,
        mut requests: mpsc::Receiver<Action>,
        identity: watch::Sender<i32>,
        deadline: Duration,
    ) -> Result<(), BotError> {
        loop {
            let bytes = {
                // Frame reads are not cancellation-safe. Keep the same future alive
                // across writes, even when only part of its length prefix has arrived.
                let frame = reader.read();
                tokio::pin!(frame);
                loop {
                    let due = self.due();
                    tokio::select! {
                        packet = &mut frame => break packet?,
                        () = until(due) => self.answer_late().await?,
                        request = requests.recv() => {
                            let Some(action) = request else {
                                self.writer.shutdown().await?;
                                return Ok(());
                            };
                            self.act(action).await?;
                        }
                    }
                }
            };
            match self.decode(&bytes)? {
                PlayPacket::StartConfiguration => {
                    self.writer
                        .write(switch::configuration_acknowledged()?)
                        .await?;
                    let entity_id = timeout(deadline, self.join_world(&mut reader))
                        .await
                        .map_err(|_| BotError::Timeout(deadline))??;
                    identity.send_replace(entity_id);
                    self.emit(BotEvent::Reconfigured { entity_id });
                }
                packet => self.receive(packet).await?,
            }
        }
    }

    async fn act(&mut self, action: Action) -> Result<(), WireError> {
        // Check the start of the step on the socket task, in sequence with
        // teleport confirmations, so an old walk cannot undo a server correction.
        if let Change::Move { from, .. } | Change::Step { from, .. } = action.change
            && *self.location.borrow() != from
        {
            let _ = action.sent.send(Err(BotError::MovementInterrupted));
            return Ok(());
        }
        let packet = match action.change {
            Change::ChatMode(mode) => {
                // A later configuration repeats the new setting.
                self.settings.chat_mode = mode;
                serverbound::client_information_with(&self.locale, self.settings, true)?
            }
            _ => action.packet,
        };
        self.writer.write(packet).await?;
        match action.change {
            Change::None | Change::ChatMode(_) => (),
            Change::Move { to, .. } => {
                self.location.send_replace(to);
            }
            // The respawn teleport sends a fresh "loaded".
            Change::Respawn => self.loaded = false,
            Change::Look(yaw, pitch) => (self.yaw, self.pitch) = (yaw, pitch),
            Change::Step { to, yaw, pitch, .. } => {
                self.location.send_replace(to);
                (self.yaw, self.pitch) = (yaw, pitch);
            }
        }
        // A cancelled caller may no longer be waiting for this write.
        let _ = action.sent.send(Ok(()));
        Ok(())
    }

    fn decode(&mut self, bytes: &[u8]) -> Result<PlayPacket, WireError> {
        self.received.packets.fetch_add(1, Relaxed);
        match self.interpret(bytes) {
            Err(_) if self.lenient => {
                self.received.refuse(bytes);
                Ok(PlayPacket::Other)
            }
            result => result,
        }
    }

    fn interpret(&mut self, bytes: &[u8]) -> Result<PlayPacket, WireError> {
        use atoll_wire::migration::{Notice, observe};
        if let Some(notice) = observe(bytes)? {
            self.emit(match notice {
                Notice::Store(cookie) => BotEvent::Handoff(cookie),
                Notice::Transfer(host, port) => BotEvent::Transfer {
                    host: host.to_owned(),
                    port,
                },
            });
            return Ok(PlayPacket::Other);
        }
        if let Some(hud) = atoll_wire::hud::decode(bytes)? {
            self.emit(BotEvent::Hud(hud));
        }
        if self.observe_sounds
            && let Some(sound) = atoll_wire::sounds::decode(bytes)?
        {
            self.emit(BotEvent::Heard(sound));
        }
        if let Some(player) = atoll_wire::player::decode(bytes)? {
            self.emit(BotEvent::Player(player));
        }
        if let Some(packet) = atoll_wire::figures::decode(bytes)? {
            self.figure(packet);
        }
        if let Some(window) = atoll_wire::menus::decode(bytes)? {
            self.emit(BotEvent::Window(window));
        }
        let packet = decode_play(bytes)?;
        let blocks = self.observe_chunks || self.observe_blocks;
        if matches!(packet, PlayPacket::Other)
            && let Some(event) = super::terrain::observe(bytes, self.observe_chunks, blocks)?
        {
            self.emit(event);
        }
        if self.observe_effects
            && let Some(effect) = atoll_wire::effects::decode(bytes)?
        {
            if let atoll_wire::effects::Effect::Flags { entity_id, .. } = &effect {
                // Preserve the generic metadata observation for existing probes.
                self.emit(BotEvent::Effect(atoll_wire::effects::Effect::Data {
                    entity_id: *entity_id,
                }));
            }
            self.emit(BotEvent::Effect(effect));
        }
        Ok(packet)
    }

    async fn receive(&mut self, packet: PlayPacket) -> Result<(), BotError> {
        match packet {
            PlayPacket::PackPush(pack) => self.pack_push(pack, true).await?,
            PlayPacket::PackPop(uuid) => self.pack_pop(uuid, true),
            PlayPacket::KeepAlive(id) => {
                self.writer.write(serverbound::keep_alive(id)?).await?;
                self.emit(BotEvent::KeepAlive);
            }
            PlayPacket::Ping(id) => self.writer.write(serverbound::pong(id)?).await?,
            PlayPacket::ChunkBatchFinished => {
                if self.first_batch.borrow().is_none() {
                    self.first_batch
                        .send_replace(Some(std::time::Instant::now()));
                }
                self.writer
                    .write(serverbound::chunk_batch_received()?)
                    .await?;
                self.emit(BotEvent::ChunkBatchFinished);
            }
            PlayPacket::PositionSync(sync) => {
                let origin = if self.loaded {
                    *self.location.borrow()
                } else {
                    [0.0; 3]
                };
                let (position, yaw, pitch) = sync.resolve(origin, self.yaw, self.pitch);
                self.writer
                    .write(serverbound::confirm_teleport(
                        sync.teleport_id,
                        position,
                        yaw,
                        pitch,
                    )?)
                    .await?;
                if !self.loaded {
                    if self.load_delay.is_zero() {
                        self.writer.write(serverbound::player_loaded()?).await?;
                    } else {
                        self.late
                            .push((Instant::now() + self.load_delay, Late::World));
                    }
                    self.loaded = true;
                }
                self.location.send_replace(position);
                (self.yaw, self.pitch) = (yaw, pitch);
                self.emit(BotEvent::PositionSync {
                    position,
                    yaw,
                    pitch,
                });
            }
            PlayPacket::Chat { sender, text } => self.emit(BotEvent::Chat { sender, text }),
            PlayPacket::BossbarAdded(id) => self.emit(BotEvent::BossbarAdded(id)),
            PlayPacket::BossbarRemoved(id) => self.emit(BotEvent::BossbarRemoved(id)),
            PlayPacket::SystemMessage(text) => self.emit(BotEvent::SystemMessage(text)),
            PlayPacket::Commands(tree) => self.emit(BotEvent::Commands(tree)),
            PlayPacket::Completions(offers) => self.emit(BotEvent::Completions(offers)),
            PlayPacket::Disconnect(reason) => return Err(BotError::Disconnected(reason)),
            PlayPacket::Health(health) if health <= 0.0 && self.auto_respawn => {
                // Respawn at once. The respawn teleport sends a fresh "loaded".
                self.emit(BotEvent::Died);
                self.writer.write(serverbound::respawn()?).await?;
                self.loaded = false;
            }
            PlayPacket::Health(_) => (),
            PlayPacket::EntitySpawned {
                entity_id,
                uuid,
                position,
            } => {
                self.players.insert(entity_id, (uuid, position));
                self.emit(BotEvent::EntitySpawned {
                    entity_id,
                    uuid,
                    position,
                });
            }
            PlayPacket::EntityDelta { entity_id, delta } => {
                self.track(entity_id, |old| std::array::from_fn(|i| old[i] + delta[i]));
            }
            PlayPacket::EntityPosition {
                entity_id,
                position,
            } => {
                if self.observe_effects {
                    self.emit(BotEvent::EntityPosition {
                        entity_id,
                        position,
                    });
                }
                if self.interactions.contains(&entity_id) {
                    self.emit(BotEvent::Interaction(InteractionChange::Moved(
                        entity_id, position,
                    )));
                }
                self.track(entity_id, |_| position);
            }
            PlayPacket::EntitiesRemoved(ids) => {
                for id in &ids {
                    self.players.remove(id);
                    self.interactions.remove(id);
                    self.figures.remove(id);
                }
                self.emit(BotEvent::EntitiesRemoved(ids));
            }
            PlayPacket::OtherSpawned { entity_id, kind } => {
                self.emit(BotEvent::OtherSpawned { entity_id, kind });
            }
            PlayPacket::DisplaySpawned {
                entity_id,
                uuid,
                position,
            } => self.emit(BotEvent::DisplaySpawned {
                entity_id,
                uuid,
                position,
            }),
            PlayPacket::DisplayData { entity_id, data } => {
                self.emit(BotEvent::DisplayData { entity_id, data });
            }
            PlayPacket::InteractionSpawned {
                entity_id,
                position,
            } => {
                self.interactions.insert(entity_id);
                self.emit(BotEvent::Interaction(InteractionChange::Spawned(
                    entity_id, position,
                )));
            }
            PlayPacket::InteractionData {
                entity_id,
                width,
                height,
            } => self.emit(BotEvent::Interaction(InteractionChange::Sized(
                entity_id, width, height,
            ))),
            PlayPacket::Login { .. } | PlayPacket::StartConfiguration => {
                return Err(WireError::Invalid("unexpected play transition").into());
            }
            PlayPacket::Other => (),
        }
        Ok(())
    }

    fn track(&mut self, entity_id: i32, update: impl FnOnce([f64; 3]) -> [f64; 3]) {
        if let Some((uuid, previous)) = self.players.get_mut(&entity_id) {
            let uuid = *uuid;
            let position = update(*previous);
            *previous = position;
            self.emit(BotEvent::EntityMoved {
                entity_id,
                uuid,
                position,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{net::Ipv4Addr, time::Duration};

    use atoll_wire::{packs::Status, read_frame, write_frame};
    use tokio::{net::TcpListener, time::timeout};

    use super::*;

    #[tokio::test]
    async fn absolute_targets_are_visible_even_for_a_non_player_camera() -> Result<(), BotError> {
        let (client, _peer) = tokio::io::duplex(128);
        let (_, write) = split(client);
        let (updates, mut events) = broadcast::channel(8);
        let mut play = Play::new(
            Writer::new(Box::new(write)),
            updates,
            watch::Sender::new([0.0; 3]),
        );
        let position = [17.5, 65.0, 0.5];
        let packet = PlayPacket::EntityPosition {
            entity_id: 7,
            position,
        };
        play.receive(packet.clone()).await?;
        assert!(events.is_empty());
        play.observe_effects = true;
        play.receive(packet).await?;
        assert_eq!(
            events.recv().await?,
            BotEvent::EntityPosition {
                entity_id: 7,
                position
            }
        );
        Ok(())
    }

    #[tokio::test]
    async fn pack_script_spans_configuration_and_play_in_push_order()
    -> Result<(), Box<dyn std::error::Error>> {
        let (client, mut peer) = tokio::io::duplex(4096);
        let (read, write) = split(client);
        let mut reader = Reader::new(BufReader::new(Box::new(read)));
        let (updates, mut events) = broadcast::channel(8);
        let mut play = Play::new(
            Writer::new(Box::new(write)),
            updates,
            watch::Sender::new([0.0; 3]),
        );
        let settings = ClientSettings {
            chat_mode: ChatMode::Commands,
            text_filtering: true,
            ..ClientSettings::default()
        };
        play.settings = settings;
        play.pack_responses = vec![
            vec![Status::Accepted, Status::Downloaded, Status::Loaded],
            vec![],
            vec![Status::Declined],
        ]
        .into_iter();
        let offer = |uuid, in_play| {
            packs::push(
                uuid,
                "https://example.invalid/pack.zip",
                "0123456789abcdef0123456789abcdef01234567",
                false,
                Some("Apply pack"),
                in_play,
            )
        };
        let [base, silent, declined, extra] = [1, 2, 3, 4].map(Uuid::from_u128);
        for packet in [
            offer(base, false)?,
            packs::pop(base, false)?,
            offer(silent, false)?,
            edge::finish_configuration()?,
        ] {
            write_frame(&mut peer, packet, None).await?;
        }
        play.configure(&mut reader).await?;
        for packet in [
            offer(declined, true)?,
            packs::pop(declined, true)?,
            offer(extra, true)?,
        ] {
            play.receive(decode_play(&packet)?).await?;
        }
        play.receive(PlayPacket::KeepAlive(7)).await?;
        drop(play);
        drop(reader);
        for expected in [
            serverbound::client_information_with("en_us", settings, false)?,
            packs::response(base, Status::Accepted, false)?,
            packs::response(base, Status::Downloaded, false)?,
            packs::response(base, Status::Loaded, false)?,
            serverbound::finish_configuration()?,
            packs::response(declined, Status::Declined, true)?,
            serverbound::keep_alive(7)?,
        ] {
            assert_eq!(read_frame(&mut peer, None).await?, expected);
        }
        for (in_play, uuid, popped) in [
            (false, base, true),
            (false, silent, false),
            (true, declined, true),
            (true, extra, false),
        ] {
            assert!(matches!(
                events.try_recv()?,
                BotEvent::PackPush { in_play: phase, pack }
                    if phase == in_play && pack.uuid == uuid
            ));
            if popped {
                assert_eq!(
                    events.try_recv()?,
                    BotEvent::PackPop {
                        in_play,
                        uuid: Some(uuid)
                    }
                );
            }
        }
        assert_eq!(events.try_recv()?, BotEvent::KeepAlive);
        Ok(())
    }

    #[tokio::test]
    async fn a_lenient_bot_counts_what_it_cannot_decode() -> Result<(), Box<dyn std::error::Error>>
    {
        let (client, _peer) = tokio::io::duplex(4096);
        let (updates, _events) = broadcast::channel(8);
        let mut play = Play::new(
            Writer::new(Box::new(client)),
            updates,
            watch::Sender::new([0.0; 3]),
        );
        // An acknowledgement (5) without its sequence number.
        assert!(play.decode(&[5]).is_err());
        play.lenient = true;
        assert!(matches!(play.decode(&[5])?, PlayPacket::Other));
        assert!(matches!(play.decode(&[5, 1])?, PlayPacket::Other));
        let seen = play.received.read();
        assert_eq!((seen.packets, seen.undecoded), (3, 1));
        assert_eq!(seen.undecoded_positions, 0);
        // A teleport whose body is cut off after its ID.
        let id = (0..=127).find(|id| atoll_wire::is_position_sync(&[*id]));
        let id = id.ok_or("no position packet")?;
        assert!(matches!(play.decode(&[id])?, PlayPacket::Other));
        let seen = play.received.read();
        assert_eq!((seen.undecoded, seen.undecoded_positions), (2, 1));
        // A movement in several steps: entity 9, one step, not on the ground.
        let id = (0..=127).find(|id| packet_name(&[*id]) == "move_entity_pos");
        let id = id.ok_or("no movement packet")?;
        let stepped = [id, 9, 2, 0, 1, 0, 2, 0, 3];
        assert!(matches!(play.decode(&stepped)?, PlayPacket::Other));
        assert_eq!(
            play.received.take_undecoded(),
            BTreeMap::from([
                ("block_changed_ack", 1),
                ("move_entity_pos", 1),
                ("player_position", 1)
            ])
        );
        assert_eq!(play.received.take_undecoded(), BTreeMap::new());
        assert_eq!(packet_name(&[0xff, 0x7f]), "unknown");
        Ok(())
    }

    #[tokio::test]
    async fn a_slow_client_accepts_at_once_and_reports_the_pack_and_world_later()
    -> Result<(), Box<dyn std::error::Error>> {
        let (client, mut peer) = tokio::io::duplex(4096);
        let (read, write) = split(client);
        let mut reader = Reader::new(BufReader::new(Box::new(read)));
        let (updates, mut events) = broadcast::channel(16);
        let mut play = Play::new(
            Writer::new(Box::new(write)),
            updates,
            watch::Sender::new([0.0; 3]),
        );
        let store = PackStore::default();
        play.pack_responses =
            vec![vec![Status::Accepted, Status::Downloaded, Status::Loaded]; 2].into_iter();
        play.pack_delay = Duration::from_millis(200);
        play.pack_store = Some(store.clone());
        let hash = "0123456789abcdef0123456789abcdef01234567";
        let id = Uuid::from_u128(1);
        let offer = || {
            packs::push(
                id,
                "https://example.invalid/pack.zip",
                hash,
                true,
                None,
                false,
            )
        };
        let server = async {
            write_frame(&mut peer, offer()?, None).await?;
            assert_eq!(
                read_frame(&mut peer, None).await?,
                serverbound::client_information()?
            );
            let accepted = packs::response(id, Status::Accepted, false)?;
            assert_eq!(read_frame(&mut peer, None).await?, accepted);
            let started = Instant::now();
            let downloaded = packs::response(id, Status::Downloaded, false)?;
            assert_eq!(read_frame(&mut peer, None).await?, downloaded);
            assert!(started.elapsed() >= Duration::from_millis(150));
            let loaded = packs::response(id, Status::Loaded, false)?;
            assert_eq!(read_frame(&mut peer, None).await?, loaded);
            // A withdrawn pack is never reported.
            write_frame(&mut peer, offer()?, None).await?;
            assert_eq!(read_frame(&mut peer, None).await?, accepted);
            write_frame(&mut peer, packs::pop(id, false)?, None).await?;
            tokio::time::sleep(Duration::from_millis(400)).await;
            write_frame(&mut peer, edge::finish_configuration()?, None).await?;
            assert_eq!(
                read_frame(&mut peer, None).await?,
                serverbound::finish_configuration()?
            );
            Ok::<_, Box<dyn std::error::Error>>(())
        };
        let (configured, served) = tokio::join!(play.configure(&mut reader), server);
        configured?;
        served?;
        play.late.push((Instant::now(), Late::World));
        play.answer_late().await?;
        assert_eq!(
            read_frame(&mut peer, None).await?,
            serverbound::player_loaded()?
        );
        let mut downloads = 0;
        while let Ok(event) = events.try_recv() {
            downloads += usize::from(matches!(event, BotEvent::PackDownload { .. }));
        }
        assert_eq!(downloads, 1);
        assert!(!store.fetch(id, hash));
        Ok(())
    }

    #[tokio::test]
    async fn stale_walk_is_discarded_and_keep_alive_is_echoed()
    -> Result<(), Box<dyn std::error::Error>> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let mut peer = TcpStream::connect(listener.local_addr()?).await?;
        let (client, _) = listener.accept().await?;
        let mut writer = Writer::new(Box::new(client.into_split().1));
        writer.set_compression(256);
        let (updates, _events) = broadcast::channel(1);
        let (location, _) = watch::channel([4.0, 64.0, 0.0]);
        let mut play = Play::new(writer, updates, location);
        let (sent, result) = oneshot::channel();
        let to = [0.25, 64.0, 0.0];
        play.act(Action {
            packet: serverbound::move_player(to, true)?,
            change: Change::Move {
                from: [0.0, 64.0, 0.0],
                to,
            },
            sent,
        })
        .await?;
        assert!(matches!(result.await?, Err(BotError::MovementInterrupted)));

        // The rejected step must not be sent ahead of the keep-alive reply.
        let token = i64::MIN + 23;
        play.receive(PlayPacket::KeepAlive(token)).await?;
        let frame = timeout(Duration::from_secs(1), read_frame(&mut peer, Some(256))).await??;
        assert_eq!(frame, serverbound::keep_alive(token)?);
        Ok(())
    }
}
