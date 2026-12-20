use std::{collections::HashMap, net::SocketAddr};

use atoll_wire::{
    ConfigPacket, LoginPacket, PlayPacket, WireError, decode_config, decode_login, decode_play,
    read_frame, serverbound, write_frame,
};
use tokio::{
    io::{AsyncWriteExt, BufReader},
    net::{
        TcpStream,
        tcp::{OwnedReadHalf, OwnedWriteHalf},
    },
    sync::{broadcast, mpsc, oneshot, watch},
};
use uuid::Uuid;

use crate::{Bot, BotError, BotEvent, BotOptions, PROTOCOL_VERSION};

type Reader = BufReader<OwnedReadHalf>;

struct Writer {
    stream: OwnedWriteHalf,
    compression: Option<usize>,
}

impl Writer {
    async fn send(&mut self, packet: Vec<u8>) -> Result<(), WireError> {
        write_frame(&mut self.stream, packet, self.compression).await
    }
}

async fn login(
    addr: SocketAddr,
    options: &BotOptions,
    reader: &mut Reader,
    writer: &mut Writer,
) -> Result<Uuid, BotError> {
    let host = addr.ip().to_string();
    writer
        .send(serverbound::login_handshake(
            &host,
            addr.port(),
            options.protocol,
        )?)
        .await?;
    writer
        .send(serverbound::login_start(&options.name, Uuid::nil())?)
        .await?;

    // On protocol 779 the threshold is announced in advance. Even the login
    // acknowledgement is framed without compression.
    let mut threshold = None;
    loop {
        match decode_login(&read_frame(reader, None).await?)? {
            LoginPacket::SetCompression(size) => threshold = Some(size),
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
                writer.send(serverbound::login_acknowledged()?).await?;
                writer.compression = threshold;
                return Ok(uuid);
            }
        }
    }
}

async fn configure(reader: &mut Reader, writer: &mut Writer) -> Result<(), BotError> {
    writer.send(serverbound::client_information()?).await?;
    loop {
        let frame = read_frame(reader, writer.compression).await?;
        let response = match decode_config(&frame)? {
            ConfigPacket::KnownPacks => serverbound::known_packs()?,
            ConfigPacket::KeepAlive(id) => serverbound::config_keep_alive(id)?,
            ConfigPacket::Ping(id) => serverbound::config_pong(id)?,
            ConfigPacket::RegistryData | ConfigPacket::Other => continue,
            ConfigPacket::Finish => {
                writer.send(serverbound::finish_configuration()?).await?;
                return Ok(());
            }
            ConfigPacket::Disconnect(reason) => return Err(BotError::Disconnected(reason)),
        };
        writer.send(response).await?;
    }
}

pub(super) async fn connect(addr: SocketAddr, options: &BotOptions) -> Result<Bot, BotError> {
    let stream = TcpStream::connect(addr).await.map_err(WireError::from)?;
    stream.set_nodelay(true).map_err(WireError::from)?;
    let (read, stream) = stream.into_split();
    let mut reader = BufReader::new(read);
    let mut writer = Writer {
        stream,
        compression: None,
    };
    let uuid = login(addr, options, &mut reader, &mut writer).await?;
    configure(&mut reader, &mut writer).await?;

    let (updates, events) = broadcast::channel(512);
    let (location, position) = watch::channel([0.0; 3]);
    let mut play = Play::new(writer, updates, location);
    let mut login_id = None;
    let entity_id = loop {
        let frame = read_frame(&mut reader, play.writer.compression).await?;
        match decode_play(&frame)? {
            PlayPacket::Login { entity_id } => login_id = Some(entity_id),
            packet => play.receive(packet).await?,
        }
        if let Some(id) = login_id
            && play.loaded
        {
            break id;
        }
    };

    let (actions, requests) = mpsc::channel(16);
    let task = tokio::spawn(async move {
        let result = play.run(reader, requests).await;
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
        entity_id,
        position,
        actions,
        events,
        task,
    })
}

pub(super) enum Change {
    None,
    Move { from: [f64; 3], to: [f64; 3] },
    Look(f32, f32),
}

pub(super) struct Action {
    pub(super) packet: Vec<u8>,
    pub(super) change: Change,
    pub(super) sent: oneshot::Sender<Result<(), BotError>>,
}

struct Play {
    writer: Writer,
    updates: broadcast::Sender<BotEvent>,
    location: watch::Sender<[f64; 3]>,
    yaw: f32,
    pitch: f32,
    loaded: bool,
    players: HashMap<i32, (Uuid, [f64; 3])>,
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
            players: HashMap::new(),
        }
    }

    fn emit(&self, event: BotEvent) {
        // A dropped bot has no observers. Never stall control traffic on a slow reader.
        let _ = self.updates.send(event);
    }

    async fn run(
        &mut self,
        mut reader: Reader,
        mut requests: mpsc::Receiver<Action>,
    ) -> Result<(), BotError> {
        loop {
            // read_frame is not cancellation-safe. Keep the same future alive
            // across writes, even when only part of its length prefix has arrived.
            let frame = read_frame(&mut reader, self.writer.compression);
            tokio::pin!(frame);
            let bytes = loop {
                tokio::select! {
                    packet = &mut frame => break packet?,
                    request = requests.recv() => {
                        let Some(action) = request else {
                            self.writer.stream.shutdown().await.map_err(WireError::from)?;
                            return Ok(());
                        };
                        self.act(action).await?;
                    }
                }
            };
            self.receive(decode_play(&bytes)?).await?;
        }
    }

    async fn act(&mut self, action: Action) -> Result<(), WireError> {
        // Check the start of the step on the socket task, in sequence with
        // teleport confirmations, so an old walk cannot undo a server correction.
        if let Change::Move { from, .. } = action.change
            && *self.location.borrow() != from
        {
            let _ = action.sent.send(Err(BotError::MovementInterrupted));
            return Ok(());
        }
        self.writer.send(action.packet).await?;
        match action.change {
            Change::None => (),
            Change::Move { to, .. } => {
                self.location.send_replace(to);
            }
            Change::Look(yaw, pitch) => (self.yaw, self.pitch) = (yaw, pitch),
        }
        // A cancelled caller may no longer be waiting for this write.
        let _ = action.sent.send(Ok(()));
        Ok(())
    }

    async fn receive(&mut self, packet: PlayPacket) -> Result<(), BotError> {
        match packet {
            PlayPacket::KeepAlive(id) => self.writer.send(serverbound::keep_alive(id)?).await?,
            PlayPacket::Ping(id) => self.writer.send(serverbound::pong(id)?).await?,
            PlayPacket::ChunkBatchFinished => {
                self.writer
                    .send(serverbound::chunk_batch_received()?)
                    .await?;
                self.emit(BotEvent::ChunkBatchFinished);
            }
            PlayPacket::PositionSync(sync) => {
                let (position, yaw, pitch) =
                    sync.resolve(*self.location.borrow(), self.yaw, self.pitch);
                self.writer
                    .send(serverbound::confirm_teleport(
                        sync.teleport_id,
                        position,
                        yaw,
                        pitch,
                    )?)
                    .await?;
                if !self.loaded {
                    self.writer.send(serverbound::player_loaded()?).await?;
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
            PlayPacket::SystemMessage(text) => self.emit(BotEvent::SystemMessage(text)),
            PlayPacket::Disconnect(reason) => return Err(BotError::Disconnected(reason)),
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
                self.track(entity_id, |_| position);
            }
            PlayPacket::EntitiesRemoved(ids) => {
                for id in ids {
                    self.players.remove(&id);
                }
            }
            PlayPacket::Login { .. } | PlayPacket::Other => (),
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

    use tokio::{net::TcpListener, time::timeout};

    use super::*;

    #[tokio::test]
    async fn stale_walk_is_discarded_and_keep_alive_is_echoed()
    -> Result<(), Box<dyn std::error::Error>> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let mut peer = TcpStream::connect(listener.local_addr()?).await?;
        let (client, _) = listener.accept().await?;
        let writer = Writer {
            stream: client.into_split().1,
            compression: Some(256),
        };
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
