use std::{
    env,
    fs::File,
    io::Read,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    num::{NonZeroU8, NonZeroU16, NonZeroU64, NonZeroUsize},
    path::PathBuf,
};

use pumpkin_config::{AdvancedConfiguration, BasicConfiguration, MAX_VIEW_DISTANCE};
use serde::{Deserialize, Deserializer, Serialize, de::Error};

use crate::EngineError;

/// Terrain preset for a **new** overworld. Existing worlds retain their generator.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum WorldKind {
    /// An air layer in the void biome.
    Void,
    /// The vanilla superflat preset.
    Flat,
    /// The pinned engine's normal noise generator and spawn search.
    Normal,
}

/// Fixed worker counts shared by all worlds in one instance. The host supplies
/// its Tokio runtime separately. The ticker has its own dedicated thread.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct ExecutorBudget {
    /// World and entity simulation workers.
    pub simulation: NonZeroUsize,
    /// Background CPU workers, including chunk compression.
    pub compute: NonZeroUsize,
    /// Terrain generation workers. Zero when missing terrain cannot be generated.
    pub generation: usize,
    /// Region storage workers.
    pub chunk_io: NonZeroUsize,
}

impl Default for ExecutorBudget {
    fn default() -> Self {
        Self {
            simulation: NonZeroUsize::MIN,
            compute: NonZeroUsize::MIN,
            generation: usize::from(cfg!(feature = "worldgen")),
            chunk_io: NonZeroUsize::MIN,
        }
    }
}

impl ExecutorBudget {
    pub(crate) fn for_server(self) -> pumpkin_core::server::executors::ExecutorBudget {
        pumpkin_core::server::executors::ExecutorBudget {
            simulation: self.simulation,
            compute: self.compute,
            // Pumpkin takes a positive ceiling. No pool is created for non-generating worlds.
            generation: NonZeroUsize::new(self.generation).unwrap_or(NonZeroUsize::MIN),
            chunk_io: self.chunk_io,
        }
    }
}

/// Velocity modern forwarding from an explicit set of TCP peers.
#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ForwardingConfig {
    /// File containing the shared key. Relative paths resolve from the launching directory.
    pub secret_file: PathBuf,
    /// Exact peer addresses, checked before the forwarded client address is read.
    /// The TOML value `localhost` selects IPv4 loopback without DNS.
    #[serde(deserialize_with = "trusted_peers")]
    pub trusted_proxies: Vec<IpAddr>,
}

fn trusted_peers<'de, D: Deserializer<'de>>(input: D) -> Result<Vec<IpAddr>, D::Error> {
    Vec::<String>::deserialize(input)?
        .into_iter()
        .map(|peer| match peer.as_str() {
            "localhost" => Ok(Ipv4Addr::LOCALHOST.into()),
            _ => peer.parse().map_err(D::Error::custom),
        })
        .collect()
}

impl ForwardingConfig {
    pub(crate) fn load(self) -> Result<(String, Vec<IpAddr>), EngineError> {
        if self.trusted_proxies.is_empty()
            || self
                .trusted_proxies
                .iter()
                .any(|ip| ip.to_canonical().is_unspecified())
        {
            return Err(EngineError::InvalidConfig(
                "forwarding requires explicit trusted proxy addresses",
            ));
        }
        let mut secret = String::new();
        // Read one byte beyond the limit, allowing a terminal CRLF.
        File::open(self.secret_file)?
            .take(4096 + 3)
            .read_to_string(&mut secret)?;
        let key = secret.strip_suffix('\n').unwrap_or(&secret);
        let key = key.strip_suffix('\r').unwrap_or(key);
        if !(32..=4096).contains(&key.len()) || key.trim().is_empty() || key.contains(['\n', '\r'])
        {
            return Err(EngineError::InvalidConfig(
                "forwarding secret must be one line of 32 to 4096 bytes",
            ));
        }
        secret.truncate(key.len());
        Ok((secret, self.trusted_proxies))
    }
}

/// Java server settings, also accepted as the TOML `[server]` table.
#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct EngineConfig {
    /// Profile that supplied defaults, or none for legacy standalone settings.
    #[serde(skip)]
    pub distro: Option<crate::Distro>,
    /// Static overworld policy for the lobby profile.
    pub lobby: Option<crate::LobbyConfig>,
    /// Match slots for the arena profile. Isolates worlds and places each login.
    pub arena: Option<crate::ArenaConfig>,
    /// Monotonic configuration revision within this instance.
    pub revision: NonZeroU64,
    /// Required version of the compiled vanilla data registries.
    pub registry_version: i32,
    /// Persist player state and advancements.
    pub player_data: bool,
    /// Writable instance directory. Relative paths resolve from the launching directory.
    pub data_dir: PathBuf,
    /// Storage for this world's files, independent of the writable instance state.
    pub storage: crate::StorageConfig,
    /// Time allowed for existing sessions to leave on a process stop signal.
    pub drain_grace_seconds: u32,
    /// Per-instance worker counts. Defaults to one worker per pool.
    pub workers: ExecutorBudget,
    /// Runtime subsystem limits, fixed at construction.
    pub capabilities: crate::SubsystemCapabilities,
    /// Maximum number of pending commands. Full queues reject immediately.
    pub command_capacity: NonZeroU16,
    /// Java listener interface. Defaults to IPv4 loopback.
    pub bind_address: IpAddr,
    /// Java listener port. Zero asks the OS for a free port.
    pub port: u16,
    /// Player limit advertised by the server. Zero disables the limit.
    pub max_players: u32,
    /// Plain text shown in the server list.
    pub motd: String,
    /// Authenticate direct logins with Mojang. Forwarding delegates this to the proxy.
    pub online_mode: bool,
    /// Require Velocity modern forwarding for every login when configured.
    pub forwarding: Option<ForwardingConfig>,
    /// Direct Java public chat overrides. Forwarded servers use the proxy's policy.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chat: Option<crate::ChatConfig>,
    /// Allow Pumpkin's April 1 chat randomization. Disable for repeatable scenarios.
    pub april_fools: bool,
    /// Load the Nether as well. Not a setting: only tests have a second world.
    #[doc(hidden)]
    #[serde(skip)]
    pub nether: bool,
    /// Generator to use on first boot.
    pub world: WorldKind,
    /// Maximum chunk view radius.
    pub view_distance: u8,
    /// Maximum chunk simulation radius.
    pub simulation_distance: u8,
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            distro: None,
            lobby: None,
            arena: None,
            revision: NonZeroU64::MIN,
            registry_version: pumpkin_core::entity::player::DATA_VERSION,
            player_data: cfg!(feature = "world-write"),
            data_dir: env::home_dir()
                .map(|home| home.join(".atoll/server"))
                .unwrap_or_default(),
            workers: ExecutorBudget::default(),
            storage: crate::StorageConfig {
                mode: if cfg!(feature = "world-write") {
                    crate::StorageMode::Writable
                } else {
                    crate::StorageMode::ReadOnly
                },
                missing_chunks: if cfg!(feature = "worldgen") {
                    crate::MissingChunkPolicy::Generate
                } else {
                    crate::MissingChunkPolicy::Empty
                },
                ..Default::default()
            },
            drain_grace_seconds: 0,
            capabilities: crate::SubsystemCapabilities::default(),
            command_capacity: NonZeroU16::new(256).unwrap_or(NonZeroU16::MIN),
            bind_address: Ipv4Addr::LOCALHOST.into(),
            port: 25565,
            max_players: 20,
            motd: "Atoll".into(),
            online_mode: true,
            forwarding: None,
            chat: None,
            april_fools: true,
            nether: false,
            world: WorldKind::Void,
            view_distance: 6,
            simulation_distance: 4,
        }
    }
}

impl EngineConfig {
    pub(crate) fn default_game_mode(&self) -> pumpkin_util::GameMode {
        match self.distro {
            Some(crate::Distro::Build | crate::Distro::Dev) => pumpkin_util::GameMode::Creative,
            Some(crate::Distro::Lobby) => pumpkin_util::GameMode::Adventure,
            _ => pumpkin_util::GameMode::Survival,
        }
    }

    pub(crate) fn checked_distances(&self) -> Result<(NonZeroU8, NonZeroU8), EngineError> {
        let view = NonZeroU8::new(self.view_distance)
            .filter(|v| (2..=MAX_VIEW_DISTANCE).contains(&v.get()))
            .ok_or(EngineError::InvalidConfig(
                "view_distance must be between 2 and 64",
            ))?;
        // The active-chunk tracker uses the pin's Chebyshev square lookup,
        // which caps the radius at 48 even though Java view tickets reach 64.
        let simulation = NonZeroU8::new(self.simulation_distance)
            .filter(|v| v.get() <= 48)
            .ok_or(EngineError::InvalidConfig(
                "simulation_distance must be between 1 and 48",
            ))?;

        Ok((view, simulation))
    }

    pub(crate) fn settings(
        &self,
    ) -> Result<(BasicConfiguration, AdvancedConfiguration), EngineError> {
        let (view, simulation) = self.checked_distances()?;
        let basic = BasicConfiguration {
            default_gamemode: self.default_game_mode(),
            default_level_name: "world".into(),
            allow_nether: self.nether,
            allow_end: false,
            allow_chat_reports: false,
            use_favicon: false,
            scrub_ips: true,
            ..Default::default()
        };
        let mut advanced = AdvancedConfiguration::default();
        advanced.player_data.save_player_data = self.player_data;
        advanced.advancement.save_advancements = self.player_data;
        if self.lobby.is_some() {
            advanced.advancement.enabled = false;
            advanced.recipe.send_recipes = false;
            advanced.pvp.enabled = false;
        }
        if !self.capabilities.dynamic_light && self.lobby.is_none() {
            advanced.world.lighting = pumpkin_config::lighting::LightingEngineConfig::Full;
        }
        advanced.fun.april_fools = self.april_fools;
        let network = &mut advanced.networking;
        // The adapter supplies the Java socket, so skip Pumpkin's second bind.
        network.java.enabled = false;
        network.java.address = SocketAddr::new(self.bind_address, self.port);
        network.java.max_players = self.max_players;
        network.java.motd.clone_from(&self.motd);
        let direct_auth = self.online_mode && self.forwarding.is_none();
        network.java.online_mode = direct_auth;
        network.java.encryption = direct_auth;
        network.java.authentication.enabled = direct_auth;
        network.proxy.enabled = self.forwarding.is_some();
        network.proxy.velocity.enabled = self.forwarding.is_some();
        network.java.view_distance = view;
        network.java.simulation_distance = simulation;
        // Forwarded players use these limits even with no public listener.
        network.bedrock.max_players = self.max_players;
        network.bedrock.view_distance = view;
        network.bedrock.simulation_distance = simulation;
        network.bedrock.enabled = false;
        // The key fetch on startup checks online mode independently of the listener.
        network.bedrock.online_mode = false;
        network.lan_broadcast.enabled = false;
        network.query.enabled = false;
        network.management.enabled = false;
        advanced.plugins.enabled = false;
        advanced.update_checker.enabled = false;
        Ok((basic, advanced))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offline_mode_disables_remote_startup_services() -> Result<(), EngineError> {
        let config = EngineConfig {
            data_dir: "instance".into(),
            online_mode: false,
            april_fools: false,
            view_distance: 8,
            simulation_distance: 3,
            ..Default::default()
        };
        let (basic, advanced) = config.settings()?;
        let network = advanced.networking;
        assert!(!network.java.enabled);
        assert!(!network.java.online_mode);
        assert!(!network.java.authentication.enabled);
        assert!(!network.java.encryption);
        assert_eq!(network.java.view_distance.get(), 8);
        assert_eq!(network.java.simulation_distance.get(), 3);
        assert!(!basic.allow_chat_reports);
        assert!(!network.bedrock.enabled);
        assert!(!network.bedrock.online_mode);
        assert!(!advanced.update_checker.enabled);
        assert!(!advanced.fun.april_fools);
        assert!(!advanced.plugins.enabled);
        Ok(())
    }

    #[test]
    fn forwarded_bedrock_uses_game_limits_without_opening_a_listener() -> Result<(), EngineError> {
        let config = EngineConfig {
            max_players: 37,
            view_distance: 5,
            simulation_distance: 3,
            ..Default::default()
        };
        let (_, advanced) = config.settings()?;
        let network = advanced.networking;
        assert!(!network.bedrock.enabled);
        assert_eq!(network.bedrock.max_players, 37);
        assert_eq!(network.bedrock.view_distance.get(), 5);
        assert_eq!(network.bedrock.simulation_distance.get(), 3);
        Ok(())
    }

    #[test]
    fn rejects_invalid_chunk_distances() {
        for (view_distance, simulation_distance) in [(0, 4), (1, 4), (65, 4), (6, 0), (6, 49)] {
            let config = EngineConfig {
                data_dir: "instance".into(),
                view_distance,
                simulation_distance,
                ..Default::default()
            };
            assert!(matches!(
                config.settings(),
                Err(EngineError::InvalidConfig(_))
            ));
        }
    }
}
