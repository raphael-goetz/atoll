//! Joins the build worlds in this process to the proxy, the accounts and the
//! operations.

use std::{
    net::Ipv4Addr,
    path::Path,
    sync::{Arc, Mutex, OnceLock, PoisonError},
    time::Duration,
};

use atoll_auth::Authenticator;
use atoll_build::{
    BuildNetwork, ForwardingConfig, GameEvent, HostedServer, Pending, Players, Settings,
    UnsavedProject, UnsavedReason,
};
use atoll_ops::Principal;
use atoll_proxy::{Backend, LocalCommands, SwitchError, SwitchHandle};
use atoll_store::Store;
use atoll_types::{ApiError, ErrorCode, InstanceId, NetworkId};
use serde_json::json;
use tokio::time::sleep;
use uuid::Uuid;

use super::Seed;

/// Command word of the build worlds.
const COMMAND: &str = "build";
/// Tries for a move, a quarter of a second apart. A new world is in the
/// directory a moment after it opened.
const TRIES: usize = 40;

/// Host the build worlds of this network. Nothing opens before the first
/// visit or edit. What a killed process left open is free again afterwards.
pub(super) fn host(
    data_dir: &Path,
    store: &Store,
    seed: &Seed,
    players: Arc<Guests>,
) -> Result<Arc<BuildNetwork>, ApiError> {
    let settings = Settings {
        root: data_dir.join("build"),
        scope: format!("network:{}", seed.network_id),
        forwarding: Some(ForwardingConfig {
            secret_file: seed.node_dir.join("forwarding.secret"),
            trusted_proxies: vec![Ipv4Addr::LOCALHOST.into()],
        }),
    };
    BuildNetwork::new(store.clone(), settings, players).map_err(|error| {
        tracing::error!(%error, "cannot free the build worlds of an earlier process");
        ApiError::new(ErrorCode::Unavailable, "Cannot host the build worlds")
    })
}

pub(super) fn backend(server: &HostedServer) -> Backend {
    Backend::hosted(
        server.group,
        server.instance,
        server.generation,
        server.address,
        server.capacity,
    )
}

/// What `atoll up` ends with if work in a build world could not be saved.
pub(super) fn unsaved(projects: &[UnsavedProject]) -> ApiError {
    let list: Vec<_> = projects
        .iter()
        .map(|project| {
            format!(
                "\"{}\" (branch {}, {}), files in {}",
                project.name,
                project.branch,
                match project.reason {
                    UnsavedReason::SaveFailed => "its last save failed",
                    UnsavedReason::StillInUse => "still in use, and a save failed",
                },
                project.folder.display()
            )
        })
        .collect();
    ApiError::new(
        ErrorCode::Unavailable,
        format!(
            "The last work in these build projects could not be saved: {}. They stay closed until build.abandon gives that work up",
            list.join("; ")
        ),
    )
}

/// The players on this process's listener.
pub(super) struct Guests {
    auth: Authenticator,
    network: NetworkId,
    switches: OnceLock<SwitchHandle>,
    lobbies: Mutex<Vec<String>>,
}

impl Guests {
    pub(super) fn new(auth: Authenticator, network: NetworkId) -> Self {
        Self {
            auth,
            network,
            switches: OnceLock::new(),
            lobbies: Mutex::default(),
        }
    }

    /// Name the listener. Before that nobody can be moved.
    pub(super) fn attach(&self, switches: SwitchHandle) {
        // Only the first call counts, and there is one listener.
        let _ = self.switches.set(switches);
    }

    /// Note the lobbies that take players at the moment.
    pub(super) fn lobbies(&self, backends: &[Backend]) {
        *self.lobbies.lock().unwrap_or_else(PoisonError::into_inner) = backends
            .iter()
            .filter(|b| b.lobby && b.online && b.ready && !b.blocked && !b.draining && !b.failed)
            .map(|b| b.replica.clone())
            .collect();
    }

    async fn move_to(&self, player: Uuid, replica: &str) -> Result<(), SwitchError> {
        let switches = self.switches.get().ok_or(SwitchError::Unavailable)?;
        let mut tries = 0;
        loop {
            match switches.switch(player, replica).await {
                Err(SwitchError::Unavailable | SwitchError::Busy | SwitchError::Stale)
                    if tries < TRIES =>
                {
                    tries += 1;
                    sleep(Duration::from_millis(250)).await;
                }
                result => return result,
            }
        }
    }
}

impl Players for Guests {
    fn builder(&self, player: Uuid) -> Result<Principal, ApiError> {
        self.auth.linked_staff(self.network, player)
    }

    fn send(&self, player: Uuid, server: InstanceId) -> Pending<'_, bool> {
        Box::pin(async move {
            let result = self.move_to(player, &server.to_string()).await;
            if let Err(error) = &result {
                tracing::warn!(%server, %error, "a builder could not enter a build world");
            }
            result.is_ok()
        })
    }

    fn home(&self, player: Uuid) -> Pending<'_, bool> {
        Box::pin(async move {
            let lobbies = self
                .lobbies
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone();
            for lobby in lobbies {
                if self.move_to(player, &lobby).await.is_ok() {
                    return true;
                }
            }
            false
        })
    }

    fn record(&self, builder: &Principal, event: GameEvent) -> Result<(), ApiError> {
        let mut details = event.details;
        details["map"] = json!(event.project.map);
        details["branch"] = json!(event.project.branch);
        let target = event.project.map.to_string();
        self.auth
            .record_in_game(builder, event.operation, target, details, event.error)
    }

    fn tell(&self, player: Uuid, text: String) {
        if let Some(switches) = self.switches.get() {
            switches.tell(player, text);
        }
    }
}

/// `/build`, answered before any game server sees it.
pub(super) struct Commands(pub(super) Arc<BuildNetwork>);

impl LocalCommands for Commands {
    fn run<'a>(&'a self, player: Uuid, command: &'a str) -> Pending<'a, Option<String>> {
        Box::pin(async move {
            let rest = command.strip_prefix(COMMAND)?;
            if !(rest.is_empty() || rest.starts_with(' ')) {
                return None;
            }
            Some(self.0.command(player, rest).await)
        })
    }
}
