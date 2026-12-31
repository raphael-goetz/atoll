//! Managed Java and Bedrock connections use the same seat and arrival proof.

mod bedrock;

use std::{
    collections::BTreeMap,
    io,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    pin::Pin,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use atoll_types::{PlayerId, Timestamp, players::SessionEpoch};
use pumpkin_core::{
    entity::player::Player,
    net::{PacketRateLimiter, java::pending::PendingConnection},
    serve_java_connection,
    server::Server,
};
use pumpkin_util::GameMode;
use tokio::{
    io::{DuplexStream, duplex, split},
    net::{TcpListener, TcpStream},
    sync::Semaphore,
    time::{Instant, sleep, timeout},
};

use crate::{EngineError, RunningEngine};

/// Authenticated offer on one socket. The callback runs only after a matching
/// player login and a world-load acknowledgement on this connection.
pub struct ManagedArrival {
    /// Verified arena slot and its reset counter, if this offer names a match.
    pub slot: Option<(crate::MatchId, u64)>,
    /// Expected player identity.
    pub player: PlayerId,
    /// The epoch on the authenticated reservation, before the move.
    pub epoch: SessionEpoch,
    /// Whether this admission can consume only a spectator seat.
    pub spectator: bool,
    /// Exclusive deadline, including login and configuration.
    pub expires_at: Timestamp,
    /// Report arrival and await the authority's confirmation.
    pub confirm: Pin<Box<dyn Future<Output = io::Result<()>> + Send>>,
}

/// Authenticate the reservation preface with the runtime's forwarding key.
/// The gate must leave the following edition handshake on the same socket.
pub type AdmissionGate = dyn for<'a> Fn(
        &'a mut TcpStream,
        &'a [u8],
    ) -> Pin<Box<dyn Future<Output = io::Result<ManagedArrival>> + Send + 'a>>
    + Send
    + Sync;

/// One managed socket per entry. A player can revisit the same process
/// before its previous connection has finished disconnecting.
#[derive(Default)]
pub(super) struct Visits {
    epochs: Mutex<BTreeMap<u64, SessionEpoch>>,
    bedrock: bedrock::Entities,
}

fn connection_id(player: &Player) -> Option<u64> {
    player
        .client
        .java()
        .map(|java| java.id)
        .or_else(|| player.client.bedrock().map(|bedrock| bedrock.id))
}

impl Visits {
    fn enter(&self, id: u64, epoch: SessionEpoch) -> Visit<'_> {
        self.epochs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id, epoch);
        Visit { visits: self, id }
    }

    pub(super) fn arrival(&self, player: &Player) -> Option<SessionEpoch> {
        let id = connection_id(player)?;
        self.epochs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&id)
            .copied()
    }
}

struct Visit<'a> {
    visits: &'a Visits,
    id: u64,
}

impl Drop for Visit<'_> {
    fn drop(&mut self) {
        self.visits
            .epochs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.id);
    }
}

pub(super) async fn listen(
    server: Arc<Server>,
    listener: TcpListener,
    peers: Vec<IpAddr>,
    gate: Arc<AdmissionGate>,
    arena: Option<Arc<crate::arena::Arena>>,
    ids: Arc<AtomicU64>,
    visits: Arc<Visits>,
) {
    // Bound unauthenticated prefaces independently of established play.
    let prefaces = Arc::new(Semaphore::new(128));
    loop {
        let accepted = tokio::select! {
            () = server.stop_token.cancelled() => return,
            result = listener.accept() => result,
        };
        let Ok((mut stream, peer)) = accepted else {
            // A transient accept error must not terminate established play.
            tracing::warn!("Managed listener could not accept a connection");
            sleep(Duration::from_millis(100)).await;
            continue;
        };
        if !peers
            .iter()
            .any(|ip| ip.to_canonical() == peer.ip().to_canonical())
        {
            continue;
        }
        let Ok(permit) = prefaces.clone().try_acquire_owned() else {
            continue;
        };
        let engine = server.clone();
        let gate = gate.clone();
        let arena = arena.clone();
        let ids = ids.clone();
        let visits = visits.clone();
        drop(server.spawn_task(async move {
            let network = &engine.advanced_config.networking;
            let key = network.proxy.velocity.secret.as_bytes();
            let Ok(Ok(seat)) = timeout(Duration::from_secs(3), gate(&mut stream, key)).await else {
                return;
            };
            // Hold the preface permit until the private header is verified.
            // Only a successful seat offer can reach this discriminator.
            let Ok(Ok(incoming)) = timeout(
                Duration::from_secs(3),
                bedrock::Incoming::read(stream, key, bedrock::Expected::from(&seat)),
            )
            .await
            else {
                return;
            };
            drop(permit);
            let _entity = if let Some(entity) = incoming.entity() {
                let Ok(Some(guard)) = timeout(
                    Duration::from_secs(2),
                    visits.bedrock.reserve(entity, seat.player),
                )
                .await
                else {
                    return;
                };
                Some(guard)
            } else {
                None
            };
            let Some(limit) = seat.expires_at.duration_since(Timestamp::now()) else {
                return;
            };
            let placement = if let Some((slot, resets)) = seat.slot {
                let Some(guard) = arena
                    .as_ref()
                    .and_then(|arena| arena.place_managed(seat.player.0, slot, resets))
                else {
                    return;
                };
                Some(guard)
            } else {
                None
            };
            let id = ids.fetch_sub(1, Ordering::Release);
            let _visit = visits.enter(id, seat.epoch);
            let stream = match incoming {
                bedrock::Incoming::Java(stream) => stream,
                bedrock::Incoming::Bedrock(accepted) => {
                    accepted
                        .serve(&engine, seat, id, placement.as_ref(), limit)
                        .await;
                    return;
                }
            };
            let pending = PendingConnection::new(
                stream,
                peer,
                id,
                PacketRateLimiter::from_config(&network.java.packet_limiter),
                Arc::downgrade(&engine),
            );
            let close = pending.close_token.clone();
            let started = Instant::now();
            let player = seat.player;
            let connection = serve_named(engine.clone(), pending, player);
            tokio::pin!(connection);
            tokio::select! {
                () = &mut connection => return,
                result = timeout(limit, confirm(&engine, seat, id, placement.as_ref())) => {
                    let reason = match result {
                        Ok(Ok(())) => None,
                        Ok(Err(error)) => Some(error.kind()),
                        Err(_) => Some(io::ErrorKind::TimedOut),
                    };
                    if let Some(reason) = reason {
                        // An arrival that the proxy gave up ends here as well.
                        tracing::warn!(
                            %reason,
                            seconds = started.elapsed().as_secs(),
                            loaded = crate::arrival::loaded(&engine, player, Some(id)),
                            "The server gives up an arriving player"
                        );
                        close.cancel();
                    }
                }
            }
            // Never abort the Java task. Its disconnect path saves the player
            // and removes the live session, even on a failed confirmation.
            connection.await;
        }));
    }
}

// Drive Pumpkin's own login handlers through the verified Velocity response.
// Check the authenticated UUID before processing the login acknowledgement or
// entering configuration. The client-supplied LoginStart UUID is not proof.
async fn serve_named(server: Arc<Server>, mut pending: PendingConnection, player: PlayerId) {
    while !pending.login_success_sent {
        let Some(packet) = (tokio::select! {
            () = server.stop_token.cancelled() => return,
            packet = pending.get_packet() => packet,
        }) else {
            return;
        };
        if !pending.packet_limiter.check_packet()
            || !matches!(pending.handle_packet(&server, &packet).await, Ok(None))
        {
            return;
        }
    }
    if pending
        .gameprofile
        .as_ref()
        .is_some_and(|p| p.id == player.0)
    {
        serve_java_connection(server, pending).await;
    }
}

async fn confirm(
    server: &Server,
    seat: ManagedArrival,
    id: u64,
    placement: Option<&crate::arena::Placement>,
) -> io::Result<()> {
    loop {
        if let Some(player) = server.get_player_by_uuid(seat.player.0)
            && connection_id(&player) == Some(id)
            && !player.client.closed()
        {
            let observing = player.is_observing();
            if !observing && player.is_spectator() != seat.spectator {
                let mode = if seat.spectator {
                    GameMode::Spectator
                } else if seat.slot.is_some() {
                    crate::arena::PARTICIPANT_MODE
                } else {
                    server.basic_config.default_gamemode
                };
                player.set_gamemode(mode);
                if player.is_spectator() != seat.spectator {
                    return Err(io::ErrorKind::PermissionDenied.into());
                }
            }
            if crate::arrival::loaded(server, seat.player, Some(id)) {
                if placement.is_some_and(|p| !p.current()) {
                    return Err(io::ErrorKind::PermissionDenied.into());
                }
                if observing {
                    // A first visit has its own place only from here on.
                    player.keep_state();
                }
                return seat.confirm.await;
            }
        }
        sleep(Duration::from_millis(20)).await;
    }
}

/// Pumpkin joins server tasks after checking the listener's disconnect writes.
/// On an empty roster this checks the sticky player-save error without writing
/// anything. A late duplex disconnect failure must block checkpoint publication.
pub(super) fn verify_disconnects(server: &Server, next_id: &AtomicU64) -> Result<(), EngineError> {
    if next_id.load(Ordering::Acquire) == u64::MAX {
        return Ok(());
    }
    if !server.get_all_players().is_empty() {
        return Err(EngineError::Checkpoint(
            "a player is still attached after shutdown".into(),
        ));
    }
    server
        .player_data_storage
        .save_all_players(server)
        .map_err(|error| EngineError::Shutdown(Box::new(error)))
}

impl RunningEngine {
    /// Open a bounded in-memory Java byte stream. The caller implements the
    /// client handshake and login, with the same authentication as TCP.
    /// A forwarding-only backend requires an actual trusted transport peer.
    pub fn connect_java(&self) -> Result<DuplexStream, EngineError> {
        let network = &self.server.advanced_config.networking;
        if network.proxy.enabled {
            return Err(EngineError::InvalidConfig(
                "forwarding requires a trusted TCP peer",
            ));
        }
        if self.server.stop_token.is_cancelled() {
            return Err(io::Error::new(io::ErrorKind::NotConnected, "server stopped").into());
        }
        let (client, transport) = duplex(64 * 1024);
        let (read, write) = split(transport);
        // The listener assigns IDs from zero upward. Allocate embedded IDs
        // from the opposite end of the same instance-local range.
        let id = self.next_local_client.fetch_sub(1, Ordering::Release);
        let pending = PendingConnection::from_transport(
            Box::new(read),
            Box::new(write),
            SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
            id,
            PacketRateLimiter::from_config(&network.java.packet_limiter),
            Arc::downgrade(&self.server),
        );
        // The server retains the task and joins it before unloading worlds.
        drop(
            self.server
                .spawn_task(serve_java_connection(Arc::clone(&self.server), pending)),
        );
        Ok(client)
    }
}

#[cfg(test)]
mod tests {
    use std::error::Error;

    use pumpkin_core::net::java::JavaClient;

    use super::*;
    use crate::{Distro, Engine, EngineConfig, WorldKind};

    /// The client reports its world once. A death right after it, a respawn and
    /// the new world's load must not hide that the player has arrived.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_death_after_the_first_load_does_not_undo_the_arrival() -> Result<(), Box<dyn Error>>
    {
        let dir = tempfile::tempdir()?;
        let engine = Engine::start(EngineConfig {
            data_dir: dir.path().into(),
            online_mode: false,
            port: 0,
            view_distance: 2,
            simulation_distance: 2,
            world: WorldKind::Flat,
            ..Distro::Survival.settings()
        })
        .await?;
        let server = &engine.server;
        let (player, _peer) = crate::scenes::tests::viewer(server)?;
        let id = player.client.java().ok_or("no Java client")?.id;
        let arrive = || {
            let seat = ManagedArrival {
                epoch: SessionEpoch::generate(),
                slot: None,
                player: PlayerId(player.gameprofile.id),
                spectator: false,
                expires_at: Timestamp::now(),
                confirm: Box::pin(async { Ok(()) }),
            };
            timeout(Duration::from_secs(2), confirm(server, seat, id, None))
        };
        player.set_client_loaded(false);
        assert!(arrive().await.is_err(), "arrived without a loaded world");
        JavaClient::handle_player_loaded(&player);
        player.set_gamemode(GameMode::Survival);
        player.kill();
        assert!(!player.client_loaded.load(Ordering::Relaxed));
        arrive().await??;
        player.world().clone().respawn_player(&player, false).await;
        assert!(!player.client_loaded.load(Ordering::Relaxed));
        arrive().await??;
        drop(player);
        engine.shutdown().await?;
        Ok(())
    }
}
