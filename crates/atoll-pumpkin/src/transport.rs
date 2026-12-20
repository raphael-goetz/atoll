//! In-process Java connections share the instance's admission and shutdown paths.

use std::{
    io,
    net::{Ipv4Addr, SocketAddr},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use pumpkin_core::{
    net::{PacketRateLimiter, java::pending::PendingConnection},
    serve_java_connection,
    server::Server,
};
use tokio::io::{DuplexStream, duplex, split};

use crate::{EngineError, RunningEngine};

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
