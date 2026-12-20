//! Atoll's dedicated Java Edition server process.

mod content;
mod runtime;

use std::{fs, path::PathBuf, time::Duration};

use anyhow::{Context, Result};
use atoll_pumpkin::{Engine, EngineConfig};
use clap::Parser;
use serde::Deserialize;
use tracing::info;
use tracing_subscriber::EnvFilter;

#[derive(Parser)]
#[command(version, about = "Run an embedded Atoll game server")]
struct Args {
    /// TOML file containing the `[server]` table.
    #[arg(long, default_value = "./atoll.toml")]
    config: PathBuf,
    /// Override the writable instance directory.
    #[arg(long)]
    data_dir: Option<PathBuf>,
    /// Override the Java listener port. Use zero for an ephemeral port.
    #[arg(long)]
    port: Option<u16>,
}

#[derive(Deserialize)]
struct Config {
    server: EngineConfig,
    content: Option<content::Content>,
}

impl Args {
    fn settings(self) -> Result<Config> {
        let text =
            fs::read_to_string(&self.config).context("could not read server configuration")?;
        // A TOML diagnostic can echo an invalid address or a misplaced credential.
        let mut settings: Config = toml::from_str(&text).map_err(|error| {
            anyhow::anyhow!(
                "invalid server configuration at byte range {:?}",
                error.span()
            )
        })?;
        if let Some(path) = self.data_dir {
            settings.server.data_dir = path;
        }
        if let Some(port) = self.port {
            settings.server.port = port;
        }
        Ok(settings)
    }
}

fn init_tracing() -> Result<()> {
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("warn,atoll_server=info"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .try_init()
        .map_err(anyhow::Error::from_boxed)
}

/// Run a dedicated server from this process's arguments and environment.
///
/// Both the standalone binary and the managed child of `atoll up` enter here
/// before initializing any other services, including process-wide logging.
pub async fn run() -> Result<()> {
    let args = Args::parse();
    init_tracing()?;
    #[cfg(unix)]
    let signal = {
        use tokio::signal::unix::{SignalKind, signal};
        let mut interrupt = signal(SignalKind::interrupt()).context("registering SIGINT")?;
        let mut terminate = signal(SignalKind::terminate()).context("registering SIGTERM")?;
        async move {
            tokio::select! {
                _ = interrupt.recv() => (),
                _ = terminate.recv() => (),
            }
            std::io::Result::Ok(())
        }
    };
    #[cfg(not(unix))]
    let signal = tokio::signal::ctrl_c();

    if let Some(link) = atoll_node::RuntimeLink::register(args.port.unwrap_or_default()).await? {
        return runtime::run(args, link, signal).await;
    }

    let config = args.settings()?.server;
    log_auth(&config);
    let grace = Duration::from_secs(u64::from(config.drain_grace_seconds));
    let mut engine = Engine::start(config).await.context("starting server")?;
    info!(port = engine.local_addr().port(), "Java listener ready");
    tokio::select! {
        result = engine.wait() => result.context("waiting for server shutdown")?,
        result = signal => {
            info!(grace_seconds = grace.as_secs(), "Draining server");
            let outcome = engine.drain(grace).await.context("draining server")?;
            info!(?outcome, "Server drain finished");
            result.context("listening for shutdown signal")?;
        }
    }
    info!("Server stopped");
    Ok(())
}

fn log_auth(config: &EngineConfig) {
    if let Some(forwarding) = &config.forwarding {
        info!(
            trusted_peer_count = forwarding.trusted_proxies.len(),
            "Requiring Velocity modern forwarding for all logins"
        );
    } else if !config.online_mode {
        tracing::warn!(
            "OFFLINE MODE accepts unauthenticated direct logins. Use only in isolated tests"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use atoll_pumpkin::{MissingChunkPolicy, StorageMode, WorldKind};

    #[test]
    fn cli_overrides_only_the_supplied_fields() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let file = directory.path().join("atoll.toml");
        fs::write(&file, include_str!("../atoll.example.toml"))?;
        let args = Args::try_parse_from([
            "atoll-server".as_ref(),
            "--config".as_ref(),
            file.as_os_str(),
            "--data-dir".as_ref(),
            directory.path().as_os_str(),
            "--port".as_ref(),
            "0".as_ref(),
        ])?;
        let settings = args.settings()?.server;
        assert_eq!(settings.data_dir, directory.path());
        assert_eq!(settings.port, 0);
        assert!(settings.bind_address.is_loopback());
        assert_eq!(settings.world, WorldKind::Void);
        assert_eq!(settings.motd, "Atoll | Void");
        assert_eq!(settings.drain_grace_seconds, 0);
        assert_eq!(settings.storage.mode, StorageMode::Writable);
        assert_eq!(
            settings.storage.missing_chunks,
            MissingChunkPolicy::Generate
        );
        assert!(!settings.storage.convert);
        assert!(settings.storage.source.is_none());
        assert!(settings.storage.directory.is_none());
        assert!(settings.storage.writer_generation.is_none());
        Ok(())
    }

    #[test]
    fn parses_snapshot_profiles_and_explicit_import() -> Result<()> {
        let config: Config = toml::from_str(
            r#"
            [server]
            drain_grace_seconds = 12
            [server.storage]
            mode = "copy-on-write"
            source = "published"
            directory = "overlay"
            writer_generation = 42
            missing_chunks = "empty"
            "#,
        )?;
        assert_eq!(config.server.drain_grace_seconds, 12);
        let storage = config.server.storage;
        assert_eq!(storage.mode, StorageMode::CopyOnWrite);
        assert_eq!(storage.source, Some("published".into()));
        assert_eq!(storage.directory, Some("overlay".into()));
        assert_eq!(storage.writer_generation, Some(42));
        assert_eq!(storage.missing_chunks, MissingChunkPolicy::Empty);
        assert!(!storage.convert);

        let readonly: Config = toml::from_str(
            "[server.storage]\nmode = 'read-only'\nsource = 'published'\nmissing_chunks = 'reject'",
        )?;
        assert_eq!(readonly.server.storage.mode, StorageMode::ReadOnly);
        assert_eq!(
            readonly.server.storage.missing_chunks,
            MissingChunkPolicy::Reject
        );

        let import: Config = toml::from_str("[server.storage]\nsource = 'legacy'\nconvert = true")?;
        assert_eq!(import.server.storage.mode, StorageMode::Writable);
        assert!(import.server.storage.convert);
        Ok(())
    }

    #[test]
    fn shared_proxy_example_uses_fixed_loopback_without_dns() -> Result<()> {
        let config: Config = toml::from_str(include_str!("../../atoll-proxy/atoll.example.toml"))?;
        let forwarding = config.server.forwarding.context("missing forwarding")?;
        assert_eq!(
            forwarding.trusted_proxies,
            [std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)]
        );
        Ok(())
    }

    #[test]
    fn requires_a_server_table_and_rejects_misspelled_settings() {
        for text in [
            "[other]",
            "[server]\nonline_mdoe = false",
            "[server]\nworld = 'sky'",
            "[server]\ndrain_grace_seconds = -1",
            "[server.storage]\nmode = 'copy'",
            "[server.storage]\nmissing_chunks = 'ignore'",
            "[server.storage]\nwriter_generaton = 2",
            "[server.forwarding]\nsecret_file = 'forwarding.secret'",
            "[server.forwarding]\ntrusted_proxies = []",
            "[server.forwarding]\nsecret_file = 'forwarding.secret'\ntrusted_proxies = ['*']",
        ] {
            assert!(toml::from_str::<Config>(text).is_err());
        }
    }
}
