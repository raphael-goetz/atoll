//! A signed seat and profile on the same socket replace public Bedrock login.
//! Pumpkin still owns the player, world spawn, tick queue and final save.

use std::{
    collections::BTreeMap,
    io,
    sync::{Arc, Mutex, PoisonError, atomic::Ordering},
    time::Duration,
};

use atoll_types::{PlayerId, Timestamp, players::SessionEpoch};
use atoll_wire::bedrock::{
    link::{Header, Link, MARKER, TABLES},
    login::{PROTOCOL, xbox_id},
    world,
};
use bytes::Bytes;
use pumpkin_core::{
    entity::player::Player,
    net::{
        ClientPlatform, GameProfile, PacketRateLimiter, PlayerConfig,
        bedrock::{BedrockClient, BedrockLink},
    },
    server::Server,
};
use pumpkin_protocol::bedrock::server::login::ClientData;
use pumpkin_util::version::BedrockMinecraftVersion;
use tokio::{
    net::TcpStream,
    sync::mpsc,
    time::{Instant, timeout_at},
};

use super::{ManagedArrival, confirm};

/// Keep a player's number reserved through the engine's final save. A fast
/// return can overlap that save, including after a lost arrival proof.
#[derive(Default)]
pub(super) struct Entities {
    active: Mutex<BTreeMap<i32, PlayerId>>,
    released: tokio::sync::Notify,
}

pub(super) struct Entity<'a>(&'a Entities, i32);

impl Entities {
    pub(super) async fn reserve(&self, id: i32, player: PlayerId) -> Option<Entity<'_>> {
        loop {
            let released = self.released.notified();
            {
                let mut active = self.active.lock().unwrap_or_else(PoisonError::into_inner);
                if active.get(&id).is_some_and(|owner| *owner != player) {
                    return None;
                }
                if !active.values().any(|owner| *owner == player) {
                    active.insert(id, player);
                    return Some(Entity(self, id));
                }
            }
            released.await;
        }
    }
}

impl Drop for Entity<'_> {
    fn drop(&mut self) {
        self.0
            .active
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.1);
        self.0.released.notify_waiters();
    }
}

pub(super) enum Incoming {
    Java(TcpStream),
    Bedrock(Box<Accepted>),
}

pub(super) struct Accepted {
    link: Link<TcpStream>,
    header: Header,
    data: Arc<ClientData>,
}

// Only these claims cross the handshake awaits. The one-use confirmation
// future remains exclusively owned by the managed connection.
pub(super) struct Expected {
    player: PlayerId,
    epoch: SessionEpoch,
    expires_at: Timestamp,
    spectator: bool,
}

impl From<&ManagedArrival> for Expected {
    fn from(seat: &ManagedArrival) -> Self {
        Self {
            player: seat.player,
            epoch: seat.epoch,
            expires_at: seat.expires_at,
            spectator: seat.spectator,
        }
    }
}

impl Incoming {
    pub(super) async fn read(socket: TcpStream, secret: &[u8], seat: Expected) -> io::Result<Self> {
        let mut first = [0];
        if socket.peek(&mut first).await? == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        if first[0] != MARKER {
            return Ok(Self::Java(socket));
        }
        socket.set_nodelay(true)?;
        let (link, header) = Link::accept(socket, secret).await?;
        if !header.matches(seat.player, seat.epoch, seat.expires_at, seat.spectator)
            || (header.verified && header.player != xbox_id(header.xuid))
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let data =
            serde_json::from_str(&header.client_data).map_err(|_| io::ErrorKind::InvalidData)?;
        Ok(Self::Bedrock(Box::new(Accepted {
            link,
            header,
            data: Arc::new(data),
        })))
    }

    pub(super) fn entity(&self) -> Option<i32> {
        match self {
            Self::Java(_) => None,
            Self::Bedrock(accepted) => Some(accepted.header.entity),
        }
    }
}

static PLAYER_LOADS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);

async fn load_slot<'a>(
    link: &mut Link<TcpStream>,
    workers: &'a tokio::sync::Semaphore,
) -> Option<tokio::sync::SemaphorePermit<'a>> {
    // The pack exchange is complete. There can be no more input until
    // StartGame. The engine's output channel alone cannot detect proxy EOF.
    tokio::select! {
        biased;
        _ = link.receive() => None,
        permit = workers.acquire() => permit.ok(),
    }
}

// add_player reads the world, player file and advancements synchronously. Once
// registration starts, always collect its result and run the disconnect path
// even if shutdown or the seat deadline wins during the read.
async fn load_on_worker<T: Send + 'static>(
    permit: tokio::sync::SemaphorePermit<'static>,
    load: impl FnOnce() -> Option<T> + Send + 'static,
) -> Option<T> {
    match tokio::task::spawn_blocking(move || {
        let _permit = permit;
        load()
    })
    .await
    {
        Ok(player) => player,
        Err(_) => {
            tracing::error!("Bedrock player loading task failed");
            None
        }
    }
}

impl Accepted {
    pub(super) async fn serve(
        self,
        server: &Arc<Server>,
        seat: ManagedArrival,
        id: u64,
        placement: Option<&crate::arena::Placement>,
        limit: Duration,
    ) {
        let Self {
            mut link,
            header,
            data,
        } = self;
        let deadline = Instant::now() + limit;
        let tables = TABLES.with_resources(header.resources);
        let compatible = header.compatible_with(tables);
        let (packets, outgoing) = mpsc::channel(8);
        let client = Arc::new(BedrockClient::new(
            id,
            BedrockLink::Forwarded {
                packets,
                entity_id: header.entity,
            },
            header.address,
            Arc::default(),
            PacketRateLimiter::from_config(
                &server.advanced_config.networking.bedrock.packet_limiter,
            ),
            Arc::downgrade(server),
        ));
        client
            .protocol_version
            .store(PROTOCOL as u32, Ordering::Relaxed);
        client
            .version
            .store(BedrockMinecraftVersion::from_protocol(PROTOCOL as u32));
        let config = PlayerConfig {
            locale: data.language_code.clone(),
            ..Default::default()
        };
        client.client_data.store(Arc::new(Some(data)));
        let profile = GameProfile {
            id: header.player.0,
            name: header.name,
            properties: Default::default(),
            profile_actions: None,
        };
        client.start_outgoing_packet_task();
        let admit = async {
            // Even a signed table change must not send a player back to a
            // destination that already knows it would refuse this account.
            if !client.can_complete_login(&profile, server).await {
                // The normal relay does not start for a rejected login.
                // This is still the first authenticated reply, before tables.
                if let Some(packet) = client.forwarded_disconnect() {
                    let _ = write_game(&mut link, packet).await;
                }
                return None;
            }
            if link.send_tables(tables).await.is_err()
                || !compatible
                || crate::bedrock_resources::install(&mut link, header.resources, &client)
                    .await
                    .is_err()
            {
                return None;
            }
            load_slot(&mut link, &PLAYER_LOADS).await
        };
        let slot = tokio::select! {
            () = server.stop_token.cancelled() => None,
            result = timeout_at(deadline, admit) => result.ok().flatten(),
        };
        let admitted = if let Some(slot) = slot {
            let engine = server.clone();
            let connection = client.clone();
            let loaded = load_on_worker(slot, move || {
                if engine.stop_token.is_cancelled()
                    || Instant::now() >= deadline
                    || connection.is_closed()
                {
                    return None;
                }
                engine.add_player(
                    Arc::new(ClientPlatform::Bedrock(connection)),
                    profile,
                    Some(config),
                )
            })
            .await;
            // add_player can still refuse the player, for example when
            // access changed during the pack exchange. Only append a frame
            // here, after the last resource write completed successfully.
            if loaded.is_none()
                && let Some(packet) = client.forwarded_disconnect()
            {
                let _ = timeout_at(deadline, write_game(&mut link, packet)).await;
            }
            loaded
        } else {
            None
        };
        let Some((player, world)) = admitted else {
            client.close().await;
            client.await_tasks().await;
            return;
        };

        // Poll spawn concurrently with output. Pumpkin waits for the writer
        // inside spawn, and waiting on it first could fill the bounded channel.
        {
            let play = async {
                let spawn =
                    world.spawn_bedrock_player(&server.basic_config, player.clone(), server);
                tokio::pin!(spawn);
                let mut spawning = true;
                let proof = timeout_at(deadline, confirm(server, seat, id, placement));
                tokio::pin!(proof);
                let mut pending = true;
                let pump = relay(link, &client, &player, outgoing, header.entity as u64);
                tokio::pin!(pump);
                loop {
                    tokio::select! {
                        biased;
                        () = server.stop_token.cancelled() => return,
                        result = &mut proof, if pending => {
                            if !matches!(result, Ok(Ok(()))) {
                                return;
                            }
                            pending = false;
                        }
                        () = &mut spawn, if spawning => spawning = false,
                        _ = &mut pump => return,
                    }
                }
            };
            play.await;
        }
        // Never cancel the disconnect path. The visit and arena placement
        // remain charged through the last save, also on an interrupted move.
        client.finish_forwarded(server, &player).await;
    }
}

// Never interrupt a signed frame and append another to a partial write.
// Check for a retained kick only at frame boundaries.
async fn write_game(link: &mut Link<TcpStream>, data: &[u8]) -> io::Result<()> {
    tokio::time::timeout(Duration::from_secs(15), link.send(data))
        .await
        .map_err(|_| io::ErrorKind::TimedOut)?
}

async fn relay(
    mut link: Link<TcpStream>,
    client: &BedrockClient,
    player: &Player,
    mut outgoing: mpsc::Receiver<Bytes>,
    entity: u64,
) -> io::Result<()> {
    let mut spawned = false;
    let mut initialized = false;
    loop {
        if client.is_closed() {
            if let Some(packet) = client.forwarded_disconnect() {
                write_game(&mut link, packet).await?;
            }
            return Ok(());
        }
        tokio::select! {
            () = client.await_close_interrupt() => continue,
            outbound = outgoing.recv() => {
                let data = outbound.ok_or(io::ErrorKind::BrokenPipe)?;
                write_game(&mut link, &data).await?;
                spawned |= world::spawned(&data);
            }
            inbound = link.receive() => {
                let data = inbound?;
                if !initialized && spawned && world::initialized(&data, entity) {
                    initialized = true;
                } else if !(world::radius(&data).is_some()
                    || initialized && (world::play_input(&data) || world::edge_command(&data)))
                {
                    client.try_kick(pumpkin_core::net::DisconnectReason::BadPacket, String::new());
                    continue;
                }
                if client.receive_forwarded(player, data.into()).is_err() {
                    client.try_kick(pumpkin_core::net::DisconnectReason::BadPacket, String::new());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::net::Ipv4Addr;

    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

    use super::*;

    #[tokio::test]
    async fn persistent_reads_do_not_run_on_the_connection_thread() -> io::Result<()> {
        static SLOT: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);
        let runtime = std::thread::current().id();
        let slot = SLOT.acquire().await.map_err(io::Error::other)?;
        let result = load_on_worker(slot, || {
            assert_eq!(SLOT.available_permits(), 0);
            Some(std::thread::current().id())
        })
        .await;
        assert!(result.is_some_and(|thread| thread != runtime));
        assert_eq!(SLOT.available_permits(), 1);
        Ok(())
    }

    fn seat() -> io::Result<ManagedArrival> {
        Ok(ManagedArrival {
            slot: None,
            player: PlayerId(uuid::Uuid::new_v4()),
            epoch: SessionEpoch::generate(),
            spectator: false,
            expires_at: Timestamp::now()
                .checked_add(Duration::from_secs(30))
                .ok_or(io::ErrorKind::InvalidInput)?,
            confirm: Box::pin(async { Ok(()) }),
        })
    }

    async fn pair() -> io::Result<(TcpStream, TcpStream)> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let client = TcpStream::connect(listener.local_addr()?).await?;
        Ok((client, listener.accept().await?.0))
    }

    #[tokio::test]
    async fn a_vanished_proxy_does_not_wait_for_a_player_load() -> io::Result<()> {
        let seat = seat()?;
        let (client, socket) = pair().await?;
        let key: [u8; 32] = rand::random();
        let header = Header {
            player: seat.player,
            name: ".Visitor".into(),
            verified: false,
            xuid: 0,
            address: client.local_addr()?,
            client_data: "{}".into(),
            entity: 1 << 30,
            epoch: seat.epoch,
            expires_at: seat.expires_at,
            spectator: false,
            dimension: None,
            tables: TABLES,
            resources: None,
        };
        let (proxy, (mut link, _)) = tokio::try_join!(
            Link::connect(client, &key, &header),
            Link::accept(socket, &key)
        )?;
        let workers = tokio::sync::Semaphore::new(1);
        assert!(load_slot(&mut link, &workers).await.is_some());
        let busy = workers.acquire().await.map_err(io::Error::other)?;
        drop(proxy);
        let slot = tokio::time::timeout(Duration::from_secs(5), load_slot(&mut link, &workers))
            .await
            .map_err(io::Error::other)?;
        assert!(slot.is_none());
        drop(busy);
        assert!(load_slot(&mut link, &workers).await.is_none());
        Ok(())
    }

    #[tokio::test]
    async fn java_handshake_is_not_consumed_by_the_edition_check() -> io::Result<()> {
        let (mut client, socket) = pair().await?;
        let data = [4, 0, 1, 2, 3];
        client.write_all(&data).await?;
        let Incoming::Java(mut stream) =
            Incoming::read(socket, &[0; 32], Expected::from(&seat()?)).await?
        else {
            return Err(io::Error::other("expected Java"));
        };
        let mut bytes = [0; 5];
        stream.read_exact(&mut bytes).await?;
        assert_eq!(bytes, data);
        Ok(())
    }

    #[tokio::test]
    async fn signed_profile_cannot_change_the_reserved_role() -> io::Result<()> {
        let seat = seat()?;
        let (client, socket) = pair().await?;
        let key: [u8; 32] = rand::random();
        let data = Header {
            player: seat.player,
            name: ".Visitor".into(),
            verified: false,
            xuid: 0,
            address: client.local_addr()?,
            client_data: "{}".into(),
            entity: 1 << 30,
            epoch: seat.epoch,
            expires_at: seat.expires_at,
            spectator: true,
            dimension: None,
            tables: TABLES,
            resources: None,
        };
        let (sender, receiver) = tokio::join!(
            Link::connect(client, &key, &data),
            Incoming::read(socket, &key, Expected::from(&seat))
        );
        let _link = sender?;
        assert!(matches!(receiver, Err(error) if error.kind() == io::ErrorKind::PermissionDenied));
        Ok(())
    }

    #[tokio::test]
    async fn concurrent_visits_cannot_share_a_local_entity_number() {
        let visits = Entities::default();
        let player = PlayerId(uuid::Uuid::new_v4());
        let entity = 1 << 30;
        let first = visits.reserve(entity, player).await;
        assert!(first.is_some());
        let other = PlayerId(uuid::Uuid::new_v4());
        assert!(visits.reserve(entity, other).await.is_none());
        let next = visits.reserve(entity, player);
        tokio::pin!(next);
        tokio::select! {
            biased;
            _ = &mut next => panic!("previous visit still active"),
            () = std::future::ready(()) => {}
        }
        drop(first);
        assert!(next.await.is_some());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_server_refusal_takes_priority_over_a_table_reload()
    -> Result<(), Box<dyn std::error::Error>> {
        let directory = tempfile::tempdir()?;
        let engine = crate::Engine::start(crate::EngineConfig {
            data_dir: directory.path().into(),
            online_mode: false,
            port: 0,
            ..crate::Distro::Lobby.settings()
        })
        .await?;
        let key: [u8; 32] = rand::random();
        let checked = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let access = checked.clone();
        crate::build::install(
            &engine.server,
            Some(Arc::new(move |_| {
                access.store(true, Ordering::Relaxed);
                None
            })),
        )?;
        for (restricted, compatible) in [(true, false), (false, false), (false, true)] {
            engine
                .server
                .white_list
                .store(restricted, Ordering::Relaxed);
            let seat = seat()?;
            let (client, socket) = pair().await?;
            let header = Header {
                player: seat.player,
                name: ".Visitor".into(),
                verified: false,
                xuid: 0,
                address: client.local_addr()?,
                client_data: serde_json::json!({
                    "ClientRandomId": 1, "DeviceOS": 7, "DeviceId": "local",
                    "GameVersion": "1.26.70", "LanguageCode": "en_US",
                    "CurrentInputMode": 1, "DefaultInputMode": 1, "UIProfile": 0,
                    "ServerAddress": "lobby.example", "MaxViewDistance": 4
                })
                .to_string(),
                entity: 1 << 30,
                epoch: seat.epoch,
                expires_at: seat.expires_at,
                spectator: false,
                dimension: Some(0),
                tables: if compatible {
                    TABLES
                } else {
                    atoll_wire::bedrock::link::Tables::new([1; 32], [2; 32])
                },
                resources: None,
            };
            let (mut proxy, incoming) = tokio::try_join!(
                Link::connect(client, &key, &header),
                Incoming::read(socket, &key, Expected::from(&seat))
            )?;
            let Incoming::Bedrock(accepted) = incoming else {
                return Err("expected Bedrock".into());
            };
            accepted
                .serve(&engine.server, seat, 1, None, Duration::from_secs(5))
                .await;
            if restricted {
                let packet = proxy.receive().await?;
                assert_eq!(
                    world::player_refusal(&packet),
                    Some("This game server does not allow you to join.")
                );
            } else {
                assert!(proxy.receive_tables().await? == TABLES);
                if compatible {
                    // This denial is inside add_player, after loading data.
                    assert_eq!(
                        world::player_refusal(&proxy.receive().await?),
                        Some("The game server refused your connection.")
                    );
                }
            }
            assert_eq!(checked.load(Ordering::Relaxed), compatible);
            assert!(engine.online_players().is_empty());
        }
        engine.shutdown().await?;
        Ok(())
    }
}
