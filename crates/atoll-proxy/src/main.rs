//! Standalone launcher for the Java proxy.

use std::{
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::{Context, Result};
use atoll_proxy::{Backend, MojangVerifier, Proxy, ProxyConfig, StaticDirectory};
use clap::Parser;
use serde::Deserialize;
use tokio::net::TcpListener;

#[derive(Parser)]
#[command(version, about = "Run the Atoll Java proxy")]
struct Args {
    /// TOML containing [proxy] and [[backends]].
    #[arg(long, default_value = "./atoll.toml")]
    config: PathBuf,
    /// Create a new random forwarding key at the configured path and exit.
    #[arg(long)]
    generate_secret: bool,
}

#[derive(Deserialize)]
struct FileConfig {
    proxy: ProxyConfig,
    #[serde(default)]
    backends: Vec<Backend>,
}

fn generate(path: &Path) -> Result<()> {
    if let Some(directory) = path.parent() {
        std::fs::create_dir_all(directory).context("creating forwarding key directory")?;
    }
    let mut options = std::fs::OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let bytes: [u8; 32] = rand::random();
    let mut file = options
        .open(path)
        .context("creating a new forwarding key without overwriting existing files")?;
    for byte in bytes {
        write!(file, "{byte:02x}")?;
    }
    file.sync_all()?;
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = Args::parse();
    let _logs = atoll_observe::try_init(Default::default())?;
    let text = std::fs::read_to_string(args.config).context("reading proxy configuration")?;
    let config: FileConfig = toml::from_str(&text)
        .map_err(|error| anyhow::anyhow!("invalid proxy configuration at {:?}", error.span()))?;
    let key_path = &config.proxy.secret_file;
    if args.generate_secret {
        generate(key_path)?;
        tracing::info!("Created forwarding key");
        return Ok(());
    }

    let mut secret = String::new();
    std::fs::File::open(key_path)
        .context("opening forwarding key")?
        .take(4099)
        .read_to_string(&mut secret)
        .context("reading forwarding key")?;
    let directory = StaticDirectory::new(config.backends)?;
    let address = config.proxy.listen;
    let proxy = Proxy::new(
        config.proxy,
        secret,
        Arc::new(directory),
        Arc::new(MojangVerifier::new()?),
    )
    .await?;
    let listener = TcpListener::bind(address)
        .await
        .context("binding proxy listener")?;
    tracing::info!(port = listener.local_addr()?.port(), "Java proxy ready");
    tokio::select! {
        result = proxy.serve(listener) => result.context("serving proxy connections"),
        signal = tokio::signal::ctrl_c() => signal.context("waiting for shutdown"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sample_loads_as_an_online_loopback_pair() -> Result<()> {
        let config: FileConfig = toml::from_str(include_str!("../atoll.example.toml"))?;
        assert!(config.proxy.online_mode);
        assert!(config.proxy.listen.ip().is_loopback());
        assert_ne!(config.proxy.listen, config.backends[0].endpoint);
        StaticDirectory::new(config.backends)?;
        Ok(())
    }
}
