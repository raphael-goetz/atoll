//! Connection-local pack visibility supplied by the forwarding proxy.

use std::sync::Arc;

use atoll_types::PlayerId;
use atoll_wire::pack_gate::CHANNEL;
use pumpkin_core::{
    entity::player::Player,
    net::java::{PackChannel, PackState},
    server::Server,
};

use crate::{EngineError, RunningEngine};

pub use atoll_wire::pack_gate::Snapshot as PackGate;

// Install only when every Java login requires both the transport allowlist
// and Velocity authentication. The proxy reserves CHANNEL on both tables.
pub(super) fn install(server: &Server) -> Result<(), EngineError> {
    server
        .pack_channel
        .set(PackChannel {
            name: CHANNEL,
            update,
        })
        .map_err(|_| EngineError::InvalidConfig("duplicate proxy pack channel"))
}

// The backend link is ordered. An old update cannot supersede a later hold,
// and the proxy session cannot change during the lifetime of this socket.
fn update(previous: Option<&PackState>, data: &[u8]) -> Option<PackState> {
    let next = PackGate::decode(data).ok()?;
    if let Some(state) = previous {
        let current = state.downcast_ref::<PackGate>()?;
        if current.session != next.session
            || (current.revision == next.revision && current != &next)
        {
            return None;
        }
        if next.revision <= current.revision {
            return Some(Arc::clone(state));
        }
    }
    Some(Arc::new(next))
}

pub(super) fn current(server: &Server, player: PlayerId) -> Option<Arc<PackGate>> {
    let player = server.get_player_by_uuid(player.0)?;
    on_connection(server, &player)
}

/// Login refresh runs before admission to the server's player list.
pub(super) fn on_connection(server: &Server, player: &Player) -> Option<Arc<PackGate>> {
    let client = player.client.java()?;
    if server.stop_token.is_cancelled() || client.is_closed() {
        return None;
    }
    let state = client.pack_state.load();
    Arc::clone(state.as_deref()?).downcast().ok()
}

impl RunningEngine {
    /// Latest proxy-confirmed presentation state for this connection.
    ///
    /// No snapshot exists for a direct login, a departed player or a destination
    /// without packs. During replacement a snapshot may have no active release.
    /// Check the release against the local registry at each rendering boundary.
    pub fn pack_gate(&self, player: PlayerId) -> Option<Arc<PackGate>> {
        current(&self.server, player)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Distro, Engine, EngineConfig};
    use atoll_types::ReleaseId;
    use atoll_wire::pack_gate::Layer;
    use uuid::Uuid;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn direct_lobby_has_no_proxy_pack_channel() -> Result<(), EngineError> {
        let data = tempfile::tempdir()?;
        let engine = Engine::start(EngineConfig {
            port: 0,
            online_mode: false,
            data_dir: data.path().to_owned(),
            ..Distro::Lobby.settings()
        })
        .await?;
        assert!(engine.server.pack_channel.get().is_none());
        engine.shutdown().await
    }

    #[test]
    fn late_success_cannot_overwrite_a_hold_or_change_session()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut gate = PackGate {
            session: Uuid::from_u128(1),
            revision: 1,
            release: ReleaseId::generate(),
            ready: true,
            layers: vec![Layer {
                name: "base".into(),
                uuid: Uuid::from_u128(2),
                required: true,
                usable: true,
            }],
        };
        let success = serde_json::to_vec(&gate)?;
        let first = update(None, &success).ok_or("missing initial gate")?;
        gate.revision += 1;
        gate.release = ReleaseId::generate();
        gate.ready = false;
        gate.layers[0].usable = false;
        let hold = serde_json::to_vec(&gate)?;
        let held = update(Some(&first), &hold).ok_or("missing hold")?;
        assert_eq!(held.downcast_ref::<PackGate>(), Some(&gate));
        for stale in [&success, &hold] {
            let unchanged = update(Some(&held), stale).ok_or("missing gate")?;
            assert!(Arc::ptr_eq(&held, &unchanged));
        }
        gate.release = ReleaseId::generate();
        assert!(update(Some(&held), &serde_json::to_vec(&gate)?).is_none());
        gate.session = Uuid::from_u128(3);
        gate.revision += 1;
        assert!(update(Some(&held), &serde_json::to_vec(&gate)?).is_none());
        assert!(update(Some(&first), b"malformed").is_none());
        Ok(())
    }
}
