// Own test program: a load probe that launches each compiled profile as a child process.
//! Launch each compiled profile in isolation and measure the listener before joining.

#![cfg(unix)]

#[cfg(all(feature = "lobby", feature = "build"))]
#[path = "support/lobby_load.rs"]
mod lobby_load;

use std::{
    fs,
    net::{Ipv4Addr, SocketAddr},
    path::Path,
    process::Stdio,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use atoll_testkit::{Bot, BotEvent, BotOptions};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, Signal, System};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::{ChildStdout, Command},
    time::{sleep, timeout},
};

async fn listener(stdout: &mut ChildStdout, distro: &str) -> Result<SocketAddr> {
    let mut lines = BufReader::new(stdout).lines();
    let mut verified = false;
    while let Some(line) = lines.next_line().await? {
        if let Some((_, settings)) = line.split_once("Applied server settings settings=") {
            let report: serde_json::Value = serde_json::from_str(settings)?;
            ensure!(report["distro"] == distro && report["profile_version"] == 1);
            ensure!(report["revision"] == 1 && report["applied_tick"] == 1);
            let compiled = report["compiled"]
                .as_array()
                .context("missing compiled capabilities")?;
            let enabled = report["enabled"]
                .as_array()
                .context("missing runtime capabilities")?;
            let full = cfg!(feature = "survival") || cfg!(feature = "dev");
            let construction = full || cfg!(feature = "build");
            let active = matches!(distro, "survival" | "dev");
            let persistent = active || distro == "build";
            for (capability, available, running) in [
                ("generation", construction, persistent),
                ("saving", construction, persistent),
                ("player_data", construction, persistent),
                (
                    "dynamic_light",
                    construction || cfg!(feature = "arena"),
                    persistent,
                ),
                ("block_ticks", construction, active),
                ("redstone", construction, active),
                ("fluids", construction, active),
                ("natural_spawning", full, active),
                ("mob_ai", full, active),
                ("daylight_cycle", true, active),
                ("weather_cycle", true, active),
                ("commands", true, persistent),
                ("native_plugins", false, false),
            ] {
                ensure!(
                    compiled.iter().any(|v| v == capability) == available,
                    "compiled {capability}"
                );
                ensure!(
                    enabled.iter().any(|v| v == capability) == running,
                    "runtime {capability}"
                );
            }
            verified = true;
        }
        if line.contains("Java listener ready") {
            ensure!(verified, "missing settings acknowledgement");
            let port = line
                .split_whitespace()
                .find_map(|field| field.strip_prefix("port="))
                .context("missing listener port")?
                .parse::<u16>()?;
            ensure!(port != 0, "missing assigned port");
            return Ok((Ipv4Addr::LOCALHOST, port).into());
        }
    }
    bail!("server stopped before readiness")
}

fn server(root: &Path, distro: &str, overrides: &str) -> Result<Command> {
    server_binary(
        root,
        distro,
        overrides,
        Path::new(env!("CARGO_BIN_EXE_atoll-server")),
    )
}

fn server_binary(root: &Path, distro: &str, overrides: &str, executable: &Path) -> Result<Command> {
    fs::write(
        root.join("atoll.toml"),
        format!("[server]\nport = 0\nonline_mode = false\n{overrides}\n"),
    )?;
    let mut command = Command::new(executable);
    command
        .env_clear()
        .env("NO_COLOR", "1")
        .env("RUST_LOG", "atoll_server=info")
        .current_dir(root)
        .args([
            "--distro",
            distro,
            "--config",
            "atoll.toml",
            "--data-dir",
            "instance",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .kill_on_drop(true);
    Ok(command)
}

async fn reload_lobby(
    root: &Path,
    process: &sysinfo::Process,
    stdout: &mut ChildStdout,
) -> Result<()> {
    let mut lines = BufReader::new(stdout).lines();
    for (revision, distance, event) in [
        (2, 2, "Applied server settings settings="),
        (3, 4, "Server settings require restart settings="),
    ] {
        let listener = if revision == 3 {
            "online_mode = true"
        } else {
            "online_mode = false"
        };
        fs::write(
            root.join("atoll.toml"),
            format!(
                "[server]\nport = 0\n{listener}\nrevision = {revision}\nsimulation_distance = {distance}\n"
            ),
        )?;
        ensure!(process.kill_with(Signal::Hangup) == Some(true));
        loop {
            let line = lines
                .next_line()
                .await?
                .context("server exited on reload")?;
            if let Some((_, settings)) = line.split_once(event) {
                let report: serde_json::Value = serde_json::from_str(settings)?;
                ensure!(report["revision"] == 2 && report["simulation_distance"] == 2);
                let reasons = &report["restart_required"];
                if revision == 3 {
                    ensure!(reasons == &serde_json::json!(["listener"]));
                } else {
                    ensure!(reasons == &serde_json::json!([]));
                }
                break;
            }
        }
    }
    Ok(())
}

async fn exercise(distro: &str, persistent: bool) -> Result<()> {
    let root = tempfile::tempdir()?;
    let mut command = server(root.path(), distro, "")?;
    if distro == "dev" {
        command.args(["--environment", "dev"]);
    }
    let start = Instant::now();
    let mut child = command.spawn()?;
    let pid = Pid::from_u32(child.id().context("missing server PID")?);
    let addr = listener(
        child.stdout.as_mut().context("missing server output")?,
        distro,
    )
    .await?;
    let status = atoll_wire::ping(addr).await?;
    let startup_ms = start.elapsed().as_millis();
    ensure!(status.protocol == atoll_wire::PROTOCOL_VERSION && status.online_players == 0);

    // Sample just the server. Login allocates additional terrain and client state.
    sleep(Duration::from_secs(1)).await;
    let mut system = System::new()?;
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[pid]),
        true,
        ProcessRefreshKind::nothing().without_tasks().with_memory(),
    );
    let process = system.process(pid).context("server exited unexpectedly")?;
    let rss = process.memory();
    ensure!(rss > 0, "server RSS unavailable");
    println!("{distro} startup_ms={startup_ms} idle_rss_bytes={rss}");

    let mut bot = Bot::connect(addr, BotOptions::default()).await?;
    bot.wait_for(
        |event| matches!(event, BotEvent::ChunkBatchFinished),
        Duration::from_secs(20),
    )
    .await?;
    if distro == "lobby" {
        let stdout = child.stdout.as_mut().context("missing server output")?;
        timeout(
            Duration::from_secs(10),
            reload_lobby(root.path(), process, stdout),
        )
        .await??;
    }
    ensure!(process.kill_with(Signal::Term) == Some(true));
    ensure!(child.wait().await?.success(), "server failed to drain");
    let world = root.path().join("instance/world");
    ensure!(
        world.join(".atoll/CURRENT").is_file() == persistent,
        "unexpected checkpoint policy"
    );
    ensure!(
        world
            .join(format!("players/data/{}.dat", bot.uuid()))
            .is_file()
            == persistent,
        "unexpected player persistence"
    );
    Ok(())
}

#[tokio::test]
async fn built_in_distros_accept_java_players() -> Result<()> {
    let samples =
        std::env::var("ATOLL_DISTRO_SAMPLES").map_or(Ok(1), |value| value.parse::<u8>())?;
    ensure!(samples > 0, "ATOLL_DISTRO_SAMPLES must be positive");
    let binary = fs::metadata(env!("CARGO_BIN_EXE_atoll-server"))?;
    println!("executable_bytes={}", binary.len());
    for (name, persistent) in [
        #[cfg(feature = "lobby")]
        ("lobby", false),
        #[cfg(feature = "arena")]
        ("arena", false),
        #[cfg(feature = "build")]
        ("build", true),
        #[cfg(feature = "survival")]
        ("survival", true),
        #[cfg(feature = "dev")]
        ("dev", true),
    ] {
        for _ in 0..samples {
            timeout(Duration::from_secs(90), exercise(name, persistent))
                .await
                .with_context(|| format!("{name} timed out"))?
                .with_context(|| format!("exercising {name}"))?;
        }
    }
    Ok(())
}

#[tokio::test]
#[cfg(feature = "dev")]
async fn dev_refuses_other_environments_before_opening_the_instance() -> Result<()> {
    for environment in ["staging", "production"] {
        let root = tempfile::tempdir()?;
        let mut command = server(root.path(), "dev", "")?;
        command.args(["--environment", environment]);
        let output = timeout(Duration::from_secs(15), command.output()).await??;
        ensure!(!output.status.success());
        ensure!(String::from_utf8_lossy(&output.stderr).contains("--environment dev"));
        ensure!(!root.path().join("instance").try_exists()?);
    }
    Ok(())
}

#[tokio::test]
async fn invalid_profiles_fail_before_opening_the_instance() -> Result<()> {
    for (name, overrides, diagnostic) in [
        ("unknown", "", "--distro"),
        #[cfg(feature = "dev")]
        ("dev", "", "--environment dev"),
        #[cfg(all(feature = "lobby", not(any(feature = "survival", feature = "dev"))))]
        ("lobby", "[server.capabilities]\nmob_ai = true", "mob_ai"),
        #[cfg(all(
            feature = "lobby",
            not(any(feature = "build", feature = "survival", feature = "dev"))
        ))]
        (
            "lobby",
            "capabilities.mob_ai = true\nstorage.source = 'published'\nstorage.missing_chunks = 'generate'\nworkers.generation = 1",
            "generation, mob_ai",
        ),
        #[cfg(not(feature = "survival"))]
        ("survival", "", "not compiled"),
        #[cfg(feature = "lobby")]
        (
            "lobby",
            "[server.capabilities]\nchunck_saving = 'hidden-value'",
            "chunck_saving",
        ),
        #[cfg(feature = "lobby")]
        (
            "lobby",
            "[server.capabilities]\nchunk_saving = true",
            "read-only",
        ),
    ] {
        let root = tempfile::tempdir()?;
        let mut command = server(root.path(), name, overrides)?;
        let output = timeout(Duration::from_secs(15), command.output()).await??;
        ensure!(!output.status.success());
        let error = String::from_utf8_lossy(&output.stderr);
        ensure!(
            error.contains(diagnostic),
            "missing diagnostic for {diagnostic}"
        );
        ensure!(!error.contains("hidden-value"));
        ensure!(!String::from_utf8_lossy(&output.stdout).contains("Java listener ready"));
        ensure!(!root.path().join("instance").try_exists()?);
    }
    Ok(())
}
