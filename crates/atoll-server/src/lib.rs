//! Atoll's dedicated Java Edition server process.

mod actors;
mod blocks;
mod checkpoints;
mod console;
mod content;
mod dev;
mod furniture;
pub mod games;
mod hud;
mod items;
mod menus;
mod mobs;
mod network;
mod observe;
pub mod packs;
mod reload;
mod runtime;
mod scenes;
mod sounds;

use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use atoll_pumpkin::{Distro, Engine, EngineConfig, RunningEngine, SettingsReport};
use clap::Parser;
use serde::Deserialize;
use tracing::info;
use tracing_subscriber::{EnvFilter, filter::filter_fn, prelude::*};

#[derive(Parser)]
#[command(version, about = "Run an embedded Atoll game server")]
struct Args {
    /// TOML file containing the [server] table (defaults to ./atoll.toml).
    #[arg(long)]
    config: Option<PathBuf>,
    /// Built-in defaults: lobby, arena, build, survival or dev.
    #[arg(long)]
    distro: Option<Distro>,
    /// Standalone deployment environment. The dev profile requires --environment dev.
    #[arg(long)]
    environment: Option<String>,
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
    items: Option<items::Settings>,
}

impl Args {
    fn settings(&self) -> Result<Config> {
        let file = self.config.as_deref().unwrap_or(Path::new("atoll.toml"));
        let text = match fs::read_to_string(file) {
            Ok(text) => text,
            Err(error)
                if self.config.is_none()
                    && self.distro.is_some()
                    && error.kind() == std::io::ErrorKind::NotFound =>
            {
                "[server]".into()
            }
            Err(error) => return Err(error).context("could not read server configuration"),
        };
        self.resolve(&text)
    }

    fn resolve(&self, text: &str) -> Result<Config> {
        // A TOML diagnostic can echo an invalid address or a misplaced credential.
        let mut document: toml::Table = toml::from_str(text).map_err(|error| {
            anyhow::anyhow!(
                "invalid server configuration at byte range {:?}",
                error.span()
            )
        })?;
        let server = document
            .get_mut("server")
            .and_then(toml::Value::as_table_mut)
            .context("missing [server] table")?;
        let selected = server
            .remove("distro")
            .map(|value| {
                value.try_into::<Distro>().map_err(|_| {
                    anyhow::anyhow!(
                        "invalid server.distro, expected lobby, arena, build, survival or dev"
                    )
                })
            })
            .transpose()?;
        let distro = self.distro.or(selected);
        if let Some(version) = server.remove("profile_version") {
            ensure!(
                distro.is_some() && version.as_integer() == Some(i64::from(Distro::VERSION)),
                "server.profile_version requires a named distro at version {}",
                Distro::VERSION
            );
        }
        if let Some(profile) = distro {
            let available = match profile {
                Distro::Lobby => cfg!(feature = "lobby"),
                Distro::Arena => cfg!(feature = "arena"),
                Distro::Build => cfg!(feature = "build"),
                Distro::Survival => cfg!(feature = "survival"),
                Distro::Dev => cfg!(feature = "dev"),
            };
            ensure!(
                available,
                "distro {profile:?} is not compiled into this binary"
            );
        }
        let defaults = distro.map(Distro::settings).unwrap_or_default();
        fill_defaults(
            server,
            toml::Table::try_from(defaults).context("reading distro defaults")?,
        );
        let mut settings: Config = serde_path_to_error::deserialize(document).map_err(|error| {
            // Report the key, never the source line or offending value.
            let path = error.path().to_string();
            if path.len() <= 100
                && path
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"._-[]".contains(&c))
            {
                anyhow::anyhow!("unknown or invalid server setting at {path}")
            } else {
                anyhow::anyhow!("unknown or invalid server setting")
            }
        })?;
        settings.server.distro = distro;
        settings.server.normalize_legacy();
        if let Some(path) = &self.data_dir {
            settings.server.data_dir.clone_from(path);
        }
        if let Some(port) = self.port {
            settings.server.port = port;
        }
        Ok(settings)
    }
}

// A partial workers or capabilities table overrides individual fields.
fn fill_defaults(target: &mut toml::Table, defaults: toml::Table) {
    for (key, value) in defaults {
        match (target.get_mut(&key), value) {
            (None, value) => {
                target.insert(key, value);
            }
            (Some(toml::Value::Table(table)), toml::Value::Table(nested)) => {
                fill_defaults(table, nested)
            }
            _ => {}
        }
    }
}

fn log_settings(report: &SettingsReport) -> Result<()> {
    let settings = serde_json::to_string(report)?;
    if report.restart_required.is_empty() {
        info!(%settings, "Applied server settings");
    } else {
        tracing::warn!(%settings, "Server settings require restart");
    }
    Ok(())
}

fn ready(engine: &RunningEngine) -> Result<()> {
    log_settings(&engine.effective_settings())?;
    info!(port = engine.local_addr().port(), "Java listener ready");
    Ok(())
}

#[cfg(unix)]
async fn reload(args: &Args, engine: &RunningEngine) -> Result<()> {
    let desired = args.settings()?.server;
    let report = engine.apply_settings(desired).await?;
    log_settings(&report)
}

/// `say` answers through a log event of its command, not through the console
/// output like other commands. Without it an operator sees no result. The mobs
/// log why a spawn rule places nothing, which an operator cannot see elsewhere.
const DEFAULT_LOG: &str =
    "warn,atoll_server=info,atoll_pumpkin::mobs=info,pumpkin_core::command::commands::say=info";

// tracing-subscriber writes one complete formatted event at a time. The
// standalone server must protect stdout even when there is no node monitor.
struct Diagnostics;

impl Write for Diagnostics {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let (safe, _) = atoll_ops::instances::redact(&String::from_utf8_lossy(bytes));
        io::stdout().lock().write_all(safe.as_bytes())?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        io::stdout().flush()
    }
}

// Engine messages from these modules can interpolate player names, command
// arguments and profile data without a structured field or a chat prefix.
// Enabling verbose tracing must not turn them into a second chat history.
fn diagnostic_target(target: &str) -> bool {
    !target.starts_with("pumpkin_core::net::")
        && !matches!(
            target,
            "pumpkin_core::data::op"
                | "pumpkin_core::data::usercache"
                | "pumpkin_core::data::whitelist"
                | "pumpkin_core::data::banned_player"
                | "pumpkin_core::data::banned_ip"
        )
}

fn init_tracing() -> Result<()> {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(DEFAULT_LOG));
    tracing_subscriber::registry()
        .with(filter)
        .with(filter_fn(|metadata| diagnostic_target(metadata.target())))
        .with(
            tracing_subscriber::fmt::layer()
                .with_ansi(false)
                .with_writer(|| Diagnostics),
        )
        .try_init()?;
    Ok(())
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

    let Config {
        server: config,
        items,
        ..
    } = args.settings()?;
    ensure!(
        config.distro != Some(Distro::Dev) || args.environment.as_deref() == Some("dev"),
        "the dev distro requires --environment dev"
    );
    let prepared = items::load(items, &config.data_dir, items::Source::Standalone).await?;
    #[cfg(unix)]
    let mut hangup = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::hangup())?;
    log_auth(&config);
    let grace = Duration::from_secs(u64::from(config.drain_grace_seconds));
    let engine = Engine::start(config).await.context("starting server")?;
    let mut engine = items::install(engine, prepared, None).await?;
    ready(&engine)?;
    tokio::pin!(signal);
    // Benchmark hook, off unless the variable is set. It only reads metrics.
    let stats = std::env::var_os("ATOLL_STATS_FILE").map(PathBuf::from);
    let mut every = tokio::time::interval(Duration::from_millis(500));
    let mut checkpoints = checkpoints::Checkpoints::new(&engine);
    loop {
        let reconfigure = async {
            #[cfg(unix)]
            hangup.recv().await;
            #[cfg(not(unix))]
            std::future::pending::<()>().await;
        };
        tokio::select! {
            result = engine.wait() => {
                result.context("waiting for server shutdown")?;
                break;
            }
            () = reconfigure => {
                #[cfg(unix)]
                if let Err(error) = reload(&args, &engine).await {
                    tracing::warn!(%error, "Rejected server settings");
                }
            }
            _ = every.tick() => {
                checkpoints.poll(&engine).await;
                if let Some(path) = &stats {
                    write_stats(path, &engine.tick_registry().render_prometheus());
                }
            }
            result = &mut signal => {
                info!(grace_seconds = grace.as_secs(), "Draining server");
                let outcome = engine.drain(grace).await.context("draining server")?;
                info!(?outcome, "Server drain finished");
                result.context("listening for shutdown signal")?;
                break;
            }
        }
    }
    info!("Server stopped");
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

fn write_stats(path: &Path, text: &str) {
    let staging = path.with_extension("tmp");
    if fs::write(&staging, format!("{text}{}", written()))
        .and_then(|()| fs::rename(&staging, path))
        .is_err()
    {
        tracing::warn!("Could not write the stats file");
    }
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
    fn engine_diagnostics_exclude_commands_and_profile_records() {
        for target in [
            "pumpkin_core::net::authentication",
            "pumpkin_core::net::java::play::chat_command",
            "pumpkin_core::net::java::play::chat_message",
            "pumpkin_core::data::op",
            "pumpkin_core::data::banned_player",
        ] {
            assert!(!diagnostic_target(target));
        }
        assert!(diagnostic_target("pumpkin_core::command::commands::say"));
        assert!(diagnostic_target("atoll_server::console"));
    }

    #[test]
    fn standalone_chat_toml_inherits_default_limits() -> Result<()> {
        let args = Args::try_parse_from(["atoll-server"])?;
        let settings = args.resolve(
            r#"
            [server.chat]
            rules = [{ matcher = { pattern = "spoiler" }, action = "mask" }]
            "#,
        )?;
        let chat = settings.server.chat.context("missing standalone chat")?;
        assert_eq!(chat.rules.len(), 1);
        assert_eq!(
            chat.limits,
            atoll_types::chat::limits::RateLimits::default()
        );
        assert!(args.resolve("[server.chat]\nunknown = 1").is_err());
        Ok(())
    }

    #[cfg(feature = "lobby")]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn partial_tables_retain_profile_defaults_and_report_applied_values() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let args = Args::try_parse_from(["atoll-server", "--distro", "lobby", "--port", "0"])?;
        let mut settings = args
            .resolve(
                r#"
            [server]
            distro = "dev"
            revision = 17
            online_mode = false
            simulation_distance = 2
            [server.workers]
            compute = 2
            [server.lobby]
            spawn = [-17, 83, 9]
            time = 17000
        "#,
            )?
            .server;
        settings.data_dir = directory.path().into();
        let engine = Engine::start(settings).await?;
        let applied = engine.effective_settings();
        assert_eq!(applied.distro, Some(Distro::Lobby));
        assert_eq!(applied.profile_version, Some(1));
        assert_eq!((applied.revision.get(), applied.applied_tick), (17, 1));
        assert_eq!((applied.view_distance, applied.simulation_distance), (6, 2));
        assert_eq!(applied.workers.compute.get(), 2);
        assert_eq!(applied.workers.generation, 0);
        assert_eq!(applied.storage, StorageMode::ReadOnly);
        assert_eq!(applied.missing_chunks, MissingChunkPolicy::Empty);
        assert_eq!(applied.capabilities, engine.capabilities());
        assert!(!applied.capabilities.weather_cycle);
        let lobby = applied.lobby.context("missing lobby policy")?;
        assert_eq!(lobby.spawn, [-17, 83, 9]);
        assert_eq!((lobby.time, lobby.border_diameter), (17_000, 512));
        assert!(!applied.capabilities.daylight_cycle);
        assert!(!applied.capabilities.mob_ai);
        assert!(!applied.player_data);
        assert_eq!(
            applied.compiled.contains("generation"),
            cfg!(feature = "build") || cfg!(feature = "survival") || cfg!(feature = "dev")
        );
        assert!(applied.restart_required.is_empty());
        engine.shutdown().await?;
        Ok(())
    }

    #[cfg(feature = "lobby")]
    #[test]
    fn invalid_overrides_are_rejected_before_binding() -> Result<()> {
        let args = Args::try_parse_from(["atoll-server"])?;
        for invalid in [
            "distro = 'unknown'",
            "revision = 0",
            "profile_version = 99",
            "view_distance = 1",
            "simulation_distance = 0",
            "player_data = true",
            "storage.mode = 'copy-on-write'",
            "storage.missing_chunks = 'generate'",
            "workers.generation = 1",
            "workers.compute = 0",
            "capabilities.redstone = true",
            "capabilities.weather_cycle = true",
            "capabilities.mob_ai = true",
            "capabilities.commands = true",
            "capabilities.dynamic_light = true",
            "lobby.spawn = [1, 319, 1]",
            "lobby.border_diameter = 1",
            "lobby.time = 24000",
            "capabilities.native_plugins = true",
            "workers.unknown = true",
        ] {
            let source = if invalid.starts_with("distro") {
                format!("[server]\n{invalid}")
            } else {
                format!("[server]\ndistro = 'lobby'\n{invalid}")
            };
            assert!(
                args.resolve(&source)
                    .and_then(|cfg| Ok(cfg.server.validate()?))
                    .is_err(),
                "{invalid}"
            );
        }
        Ok(())
    }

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
        assert_eq!(settings.storage, EngineConfig::default().storage);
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
