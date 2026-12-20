use std::{
    env,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    num::{NonZeroU8, NonZeroU16, NonZeroUsize},
    path::PathBuf,
};

use pumpkin_config::{AdvancedConfiguration, BasicConfiguration, MAX_VIEW_DISTANCE};
use serde::Deserialize;

use crate::EngineError;

/// Terrain preset for a **new** overworld. Existing worlds retain their generator.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum WorldKind {
    /// An air layer in the void biome.
    Void,
    /// The vanilla superflat preset.
    Flat,
}

/// Fixed worker counts shared by all worlds in one instance. The host supplies
/// its Tokio runtime separately. The ticker has its own dedicated thread.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct ExecutorBudget {
    /// World and entity simulation workers.
    pub simulation: NonZeroUsize,
    /// Background CPU workers, including chunk compression.
    pub compute: NonZeroUsize,
    /// Terrain generation workers.
    pub generation: NonZeroUsize,
    /// Region storage workers.
    pub chunk_io: NonZeroUsize,
}

impl Default for ExecutorBudget {
    fn default() -> Self {
        Self {
            simulation: NonZeroUsize::MIN,
            compute: NonZeroUsize::MIN,
            generation: NonZeroUsize::MIN,
            chunk_io: NonZeroUsize::MIN,
        }
    }
}

impl ExecutorBudget {
    pub(crate) fn for_server(self) -> pumpkin_core::server::executors::ExecutorBudget {
        pumpkin_core::server::executors::ExecutorBudget {
            simulation: self.simulation,
            compute: self.compute,
            generation: self.generation,
            chunk_io: self.chunk_io,
        }
    }
}

/// Java server settings, also accepted as the TOML `[server]` table.
#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct EngineConfig {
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
    /// Authenticate logins with Mojang. Leave enabled outside trusted local tests.
    pub online_mode: bool,
    /// Allow Pumpkin's April 1 chat randomization. Disable for repeatable scenarios.
    pub april_fools: bool,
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
            data_dir: env::home_dir()
                .map(|home| home.join(".atoll/server"))
                .unwrap_or_default(),
            workers: ExecutorBudget::default(),
            storage: crate::StorageConfig::default(),
            drain_grace_seconds: 0,
            capabilities: crate::SubsystemCapabilities::default(),
            command_capacity: NonZeroU16::new(256).unwrap_or(NonZeroU16::MIN),
            bind_address: Ipv4Addr::LOCALHOST.into(),
            port: 25565,
            max_players: 20,
            motd: "Atoll".into(),
            online_mode: true,
            april_fools: true,
            world: WorldKind::Void,
            view_distance: 6,
            simulation_distance: 4,
        }
    }
}

impl EngineConfig {
    pub(crate) fn settings(
        &self,
    ) -> Result<(BasicConfiguration, AdvancedConfiguration), EngineError> {
        if self.data_dir.as_os_str().is_empty() {
            return Err(EngineError::InvalidConfig(
                "specify a writable data directory",
            ));
        }
        let view = NonZeroU8::new(self.view_distance)
            .filter(|v| (2..=MAX_VIEW_DISTANCE).contains(&v.get()))
            .ok_or(EngineError::InvalidConfig(
                "view_distance must be between 2 and 64",
            ))?;
        let simulation = NonZeroU8::new(self.simulation_distance)
            .filter(|v| v.get() <= MAX_VIEW_DISTANCE)
            .ok_or(EngineError::InvalidConfig(
                "simulation_distance must be between 1 and 64",
            ))?;

        let basic = BasicConfiguration {
            default_level_name: "world".into(),
            allow_nether: false,
            allow_end: false,
            allow_chat_reports: false,
            use_favicon: false,
            scrub_ips: true,
            ..Default::default()
        };
        let mut advanced = AdvancedConfiguration::default();
        advanced.fun.april_fools = self.april_fools;
        let network = &mut advanced.networking;
        // The adapter supplies the Java socket, so skip Pumpkin's second bind.
        network.java.enabled = false;
        network.java.address = SocketAddr::new(self.bind_address, self.port);
        network.java.max_players = self.max_players;
        network.java.motd.clone_from(&self.motd);
        network.java.online_mode = self.online_mode;
        network.java.encryption = self.online_mode;
        network.java.authentication.enabled = self.online_mode;
        network.java.view_distance = view;
        network.java.simulation_distance = simulation;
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
    fn rejects_invalid_chunk_distances() {
        for (view_distance, simulation_distance) in [(0, 4), (1, 4), (65, 4), (6, 0), (6, 65)] {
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
