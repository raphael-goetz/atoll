//! Connection-local pack visibility supplied by the forwarding proxy.

use std::{
    collections::BTreeMap,
    sync::{Arc, PoisonError, RwLock},
};

use atoll_types::{PlayerId, ReleaseId};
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

/// The Java build of every release this process went through in a live switch
/// that kept the build. The proxy confirms a new release a moment after the
/// switch. Until then a client that has the same build already must not lose
/// its models, sounds and glyphs. One small entry per switch.
static BUILDS: RwLock<BTreeMap<ReleaseId, u64>> = RwLock::new(BTreeMap::new());

/// Record at the content boundary whether `next` has the build of `previous`.
fn follow(previous: ReleaseId, next: ReleaseId, same_build: bool) {
    let mut builds = BUILDS.write().unwrap_or_else(PoisonError::into_inner);
    if same_build {
        let fresh = builds.values().max().map_or(0, |last| last + 1);
        let build = *builds.entry(previous).or_insert(fresh);
        builds.insert(next, build);
    } else {
        // Another build of a release this process has seen before.
        builds.remove(&next);
    }
}

/// Whether a client that applied one of the releases has the packs of the other.
pub(crate) fn same_build(applied: ReleaseId, release: ReleaseId) -> bool {
    if applied == release {
        return true;
    }
    let builds = BUILDS.read().unwrap_or_else(PoisonError::into_inner);
    builds
        .get(&applied)
        .is_some_and(|build| builds.get(&release) == Some(build))
}

/// Whether this client can show the models, glyphs and sounds of a release.
pub(crate) fn usable(gate: &PackGate, release: ReleaseId) -> bool {
    gate.base_usable(gate.release) && same_build(gate.release, release)
}

/// Login refresh runs before admission to the server's player list.
pub(super) fn on_connection(server: &Server, player: &Player) -> Option<Arc<PackGate>> {
    if let Some(client) = player.client.bedrock() {
        return (!server.stop_token.is_cancelled() && !player.client.closed())
            .then(|| crate::bedrock_resources::gate(client))
            .flatten();
    }
    let client = player.client.java()?;
    if server.stop_token.is_cancelled() || client.is_closed() {
        return None;
    }
    let state = client.pack_state.load();
    Arc::clone(state.as_deref()?).downcast().ok()
}

impl RunningEngine {
    /// Part of a live switch, before any runtime takes the next release.
    /// `same_build` says that both releases have the very same Java build.
    pub fn switch_packs(
        &self,
        previous: ReleaseId,
        next: ReleaseId,
        same_build: bool,
    ) -> impl FnOnce() + Send + 'static + use<> {
        move || follow(previous, next, same_build)
    }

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
    fn a_client_keeps_its_pack_while_live_switches_keep_the_build() {
        let [a, b, c, d] = std::array::from_fn(|_| ReleaseId::generate());
        let mut gate = PackGate {
            session: Uuid::from_u128(1),
            revision: 1,
            release: a,
            ready: true,
            layers: vec![Layer {
                name: "base".into(),
                uuid: Uuid::from_u128(2),
                required: true,
                usable: true,
            }],
        };
        assert!(usable(&gate, a) && !usable(&gate, b));
        follow(a, b, true);
        follow(b, c, true);
        assert!(usable(&gate, b) && usable(&gate, c));
        // The switch to another build needs the client to apply it first.
        follow(c, d, false);
        assert!(!usable(&gate, d));
        // Neither a hold nor a refused pack becomes visible through an old one.
        gate.ready = false;
        assert!(!usable(&gate, a) && !usable(&gate, c));
        gate.ready = true;
        gate.layers[0].usable = false;
        assert!(!usable(&gate, c));
        gate.layers[0].usable = true;
        // The first release came back with a build of its own.
        follow(d, a, false);
        assert!(!usable(&gate, c));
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
