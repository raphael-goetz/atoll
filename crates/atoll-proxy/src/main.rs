//! Standalone launcher for the Java proxy.

use std::{
    collections::BTreeMap,
    io::{Read, Write},
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use atoll_api::packs::{PackLimits, router};
use atoll_pack::host::PackHost;
use atoll_proxy::{
    Backend, MojangVerifier, Proxy, ProxyConfig, StaticDirectory, packs::PackConfig,
    sanctions::EdgeConfig,
};
use atoll_store::Store;
use atoll_types::NetworkId;
use clap::Parser;
use serde::Deserialize;
use tokio::net::TcpListener;

#[derive(Parser)]
#[command(version, about = "Run the Atoll Java proxy")]
struct Args {
    /// TOML containing [proxy], [[backends]] and optional [packs] and [sanctions].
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
    packs: Option<Packs>,
    sanctions: Option<Sanctions>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Packs {
    catalog: PathBuf,
    scope: String,
    public_base: String,
    listen: String,
    prompt: Option<String>,
    timeout_ms: Option<u64>,
}

impl Packs {
    async fn install(self, proxy: Proxy) -> Result<(Proxy, TcpListener, axum::Router)> {
        let host = PackHost::new(
            tokio::task::spawn_blocking(move || Store::open(self.catalog))
                .await?
                .context("opening pack catalog")?,
        );
        let mut config = PackConfig::new(host.clone(), self.scope, self.public_base.parse()?);
        config.prompt = self.prompt;
        if let Some(ms) = self.timeout_ms {
            config.timeout = Duration::from_millis(ms);
        }
        let proxy = proxy.with_packs(config)?;
        let listener = TcpListener::bind(self.listen)
            .await
            .context("binding pack listener")?;
        Ok((proxy, listener, router(host, PackLimits::default())))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Sanctions {
    #[serde(default)]
    cluster: bool,
    network: NetworkId,
    endpoint: String,
    data_dir: PathBuf,
    freshness_ms: u64,
    token_file: PathBuf,
    address_key_file: PathBuf,
    #[serde(default)]
    channels: BTreeMap<String, String>,
}

impl Sanctions {
    fn load(self, backends: &[Backend], forwarding: &str) -> Result<EdgeConfig> {
        ensure!(
            backends
                .iter()
                .all(|backend| backend.group.is_some() && backend.instance.is_some()),
            "sanctions require group and instance IDs on every backend"
        );
        let token = credential(&self.token_file).context("reading sanctions server credential")?;
        let key = credential(&self.address_key_file).context("reading sanctions address key")?;
        ensure!(
            token != key && token != forwarding.trim_end() && key != forwarding.trim_end(),
            "use separate forwarding, sanctions and address credentials"
        );
        let mut address_key = [0; 32];
        hex::decode_to_slice(key, &mut address_key)
            .map_err(|_| anyhow::anyhow!("sanctions address key must contain 64 hex digits"))?;
        Ok(EdgeConfig {
            network: self.network,
            endpoint: self.endpoint,
            token,
            data_dir: self.data_dir,
            freshness: Duration::from_millis(self.freshness_ms),
            address_key,
            channels: self.channels,
        })
    }
}

fn credential(path: &Path) -> Result<String> {
    let mut value = String::new();
    std::fs::File::open(path)?
        .take(4099)
        .read_to_string(&mut value)?;
    if value.ends_with('\n') {
        value.pop();
        if value.ends_with('\r') {
            value.pop();
        }
    }
    ensure!(
        (1..=4096).contains(&value.len()) && value.bytes().all(|b| b.is_ascii_graphic()),
        "expected one nonempty credential line"
    );
    Ok(value)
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

/// The time of writing, for the end of the stats file. A reader divides by the
/// time between two files, not between two reads.
fn written() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    format!(
        "# TYPE atoll_stats_written_seconds gauge\natoll_stats_written_seconds {:.3}\n",
        now.as_secs_f64()
    )
}

/// Benchmark hook, off unless `ATOLL_STATS_FILE` is set: replace the file with
/// the current counters twice a second. It only reads metrics.
async fn export_stats(path: PathBuf, render: impl Fn() -> String) {
    let staging = path.with_extension("tmp");
    let mut every = tokio::time::interval(Duration::from_millis(500));
    loop {
        every.tick().await;
        let written = std::fs::write(&staging, render() + &written())
            .and_then(|()| std::fs::rename(&staging, &path));
        if written.is_err() {
            tracing::warn!("Could not write the stats file");
        }
    }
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
    let cluster = config.sanctions.as_ref().is_some_and(|s| s.cluster);
    let sanctions = config
        .sanctions
        .map(|settings| settings.load(&config.backends, &secret))
        .transpose()?;
    let directory = StaticDirectory::new(config.backends)?;
    let address = config.proxy.listen;
    let mut proxy = Proxy::new(
        config.proxy,
        secret,
        Arc::new(directory),
        Arc::new(MojangVerifier::new()?),
    )
    .await?;
    if let Some(settings) = sanctions {
        let network = settings.network;
        proxy = proxy
            .with_sanctions(settings)
            .await
            .context("starting sanctions enforcement")?
            .with_chat(network, Default::default())
            .context("starting chat dispatch")?;
        if cluster {
            proxy = proxy
                .with_cluster()
                .await
                .context("opening shared admission directory")?;
        }
        if let Some(progress) = proxy.sanctions() {
            tracing::info!(
                status = ?progress.status(),
                cursor = progress.cursor(),
                "Opened sanctions cache"
            );
        }
    }
    let (proxy, downloads) = match config.packs {
        Some(settings) => {
            let (proxy, listener, router) = settings.install(proxy).await?;
            (proxy, Some((listener, router)))
        }
        None => (proxy, None),
    };
    if let Some(path) = std::env::var_os("ATOLL_STATS_FILE") {
        let registry = proxy.metrics();
        tokio::spawn(export_stats(path.into(), move || {
            let wire = atoll_wire::stats::snapshot().render_prometheus();
            format!("{}{wire}", registry.render_prometheus())
        }));
    }
    let listener = TcpListener::bind(address)
        .await
        .context("binding proxy listener")?;
    tracing::info!(port = listener.local_addr()?.port(), "Java proxy ready");
    tokio::select! {
        result = async move {
            let Some((listener, router)) = downloads else { return std::future::pending().await };
            axum::serve(listener, router.into_make_service_with_connect_info::<SocketAddr>()).await
        } => result.context("serving pack downloads"),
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
        assert!(config.sanctions.is_none());
        assert!(config.packs.is_none());
        assert!(config.proxy.online_mode);
        assert!(config.proxy.listen.ip().is_loopback());
        assert_ne!(config.proxy.listen, config.backends[0].endpoint);
        StaticDirectory::new(config.backends)?;
        Ok(())
    }

    #[tokio::test]
    async fn standalone_pack_host_binds_only_when_configured() -> Result<()> {
        let root = tempfile::tempdir()?;
        let config: FileConfig = toml::from_str(concat!(
            include_str!("../atoll.example.toml"),
            r#"
                [packs]
                catalog = "catalog"
                scope = "local"
                public_base = "https://packs.example"
                listen = "localhost:0"
                prompt = "Load resources?"
                timeout_ms = 10000
            "#
        ))?;
        let mut settings = config.packs.context("missing pack host")?;
        settings.catalog = root.path().join(&settings.catalog);
        let proxy = Proxy::new(
            config.proxy,
            hex::encode(rand::random::<[u8; 32]>()),
            Arc::new(StaticDirectory::new(config.backends)?),
            Arc::new(MojangVerifier::new()?),
        )
        .await?;
        let (_proxy, listener, _downloads) = settings.install(proxy).await?;
        assert!(listener.local_addr()?.ip().is_loopback());
        Ok(())
    }

    #[test]
    fn sanctions_require_a_verified_destination_and_distinct_file_credentials() -> Result<()> {
        let root = tempfile::tempdir()?;
        let token = root.path().join("token");
        let key = root.path().join("key");
        let network = NetworkId::generate();
        let load = |backends: &[Backend], forwarding: &str| -> Result<EdgeConfig> {
            let mut settings: Sanctions = toml::from_str(&format!(
                r#"
                network = "{network}"
                endpoint = "https://control.example"
                data_dir = "data/proxy"
                freshness_ms = 30000
                token_file = "token"
                address_key_file = "key"
                [channels]
                auction = "market"
            "#
            ))?;
            settings.token_file.clone_from(&token);
            settings.address_key_file.clone_from(&key);
            settings.load(backends, forwarding)
        };
        let mut config: FileConfig = toml::from_str(include_str!("../atoll.example.toml"))?;
        let forwarding = hex::encode(rand::random::<[u8; 32]>());
        let bytes = rand::random::<[u8; 32]>();
        std::fs::write(&key, hex::encode(bytes))?;
        std::fs::write(
            &token,
            format!("{}\r\n", atoll_types::OperationId::generate()),
        )?;
        assert!(load(&config.backends, &forwarding).is_err());
        config.backends[0].group = Some(atoll_types::GroupId::generate());
        config.backends[0].instance = Some(atoll_types::InstanceId::generate());
        let edge = load(&config.backends, &forwarding)?;
        assert_eq!(edge.network, network);
        assert_eq!(edge.freshness, Duration::from_secs(30));
        assert_eq!(edge.channels["auction"], "market");
        assert!(!edge.token.contains(['\n', '\r']));
        assert!(edge.address_key == bytes);
        assert!(load(&config.backends, &hex::encode(bytes)).is_err());
        std::fs::write(&key, "invalid")?;
        assert!(load(&config.backends, &forwarding).is_err());
        for invalid in ["", "one\ntwo", "unexpected space", &"x".repeat(4097)] {
            std::fs::write(&token, invalid)?;
            assert!(credential(&token).is_err());
        }
        Ok(())
    }
}
