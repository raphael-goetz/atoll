//! Atoll's dedicated Java Edition server process.

use std::{fs, path::PathBuf};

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
}

impl Args {
    fn settings(self) -> Result<EngineConfig> {
        let text =
            fs::read_to_string(&self.config).context("could not read server configuration")?;
        let Config { mut server } = toml::from_str(&text).map_err(|error| {
            anyhow::anyhow!("invalid server configuration: {}", error.message())
        })?;
        if let Some(path) = self.data_dir {
            server.data_dir = path;
        }
        if let Some(port) = self.port {
            server.port = port;
        }
        Ok(server)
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

#[tokio::main]
async fn main() -> Result<()> {
    let args = Args::parse();
    init_tracing()?;
    let config = args.settings()?;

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

    let mut engine = Engine::start(config).await.context("starting server")?;
    info!(port = engine.local_addr().port(), "Java listener ready");
    tokio::select! {
        result = engine.wait() => result.context("waiting for server shutdown")?,
        result = signal => {
            info!("Stopping server");
            engine.shutdown().await.context("stopping server")?;
            result.context("listening for shutdown signal")?;
        }
    }
    info!("Server stopped");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use atoll_pumpkin::WorldKind;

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
        let settings = args.settings()?;
        assert_eq!(settings.data_dir, directory.path());
        assert_eq!(settings.port, 0);
        assert!(settings.bind_address.is_loopback());
        assert_eq!(settings.world, WorldKind::Void);
        assert_eq!(settings.motd, "Atoll | Void");
        Ok(())
    }

    #[test]
    fn requires_a_server_table_and_rejects_misspelled_settings() {
        for text in [
            "[other]",
            "[server]\nonline_mdoe = false",
            "[server]\nworld = 'sky'",
        ] {
            assert!(toml::from_str::<Config>(text).is_err());
        }
    }
}
