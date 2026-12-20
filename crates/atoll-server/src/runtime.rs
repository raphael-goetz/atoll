//! Dedicated managed-process lifecycle. Only the monitor owns the hard stop
//! deadline. Engine teardown always runs, including after a lost report.

use std::{collections::BTreeSet, io, time::Duration};

use anyhow::{Context, Result, bail, ensure};
use atoll_control::{RuntimeOutcome, RuntimePhase, RuntimeReport, RuntimeRequirements};
use atoll_node::RuntimeLink;
use atoll_pumpkin::{
    Engine, EngineConfig, MissingChunkPolicy, RunningEngine, SaveOutcome, StorageMode,
};
use tokio::time::{self, MissedTickBehavior};
use tracing::{info, warn};

use crate::{Args, Config, content, log_auth};

const REPORT_INTERVAL: Duration = Duration::from_millis(250);

pub(super) async fn run(
    args: Args,
    mut link: RuntimeLink,
    signal: impl Future<Output = io::Result<()>>,
) -> Result<()> {
    let mut report = RuntimeReport::default();
    let result = serve(args, &mut link, &mut report, signal).await;
    if result.is_err() && report.phase != RuntimePhase::Stopped {
        report.outcome = Some(match report.phase {
            RuntimePhase::Preparing => RuntimeOutcome::StartupFailed,
            RuntimePhase::Saving => RuntimeOutcome::SaveFailed,
            _ => RuntimeOutcome::EngineFailed,
        });
        report.phase = RuntimePhase::Failed;
        if link.report(&report).await.is_err() {
            warn!("Monitor did not acknowledge runtime failure");
        }
    }
    result
}

fn capabilities(config: &EngineConfig, required: &RuntimeRequirements) -> Result<BTreeSet<String>> {
    ensure!(
        config.bind_address.is_loopback(),
        "managed listener must use loopback"
    );
    ensure!(
        required.connection_limit == 0 || config.max_players == required.connection_limit,
        "runtime connection limit differs from assignment"
    );
    ensure!(
        !required.game && !required.pack,
        "game or pack activation is unavailable"
    );
    let saving = config.capabilities.chunk_saving && config.storage.mode != StorageMode::ReadOnly;
    ensure!(
        saving == required.writable,
        "world policy differs from assignment"
    );
    let mut names = BTreeSet::from([
        "java".to_owned(),
        "inventories".to_owned(),
        "interactions".to_owned(),
        "displays".to_owned(),
    ]);
    for (enabled, name) in [
        (saving, "saving"),
        (config.capabilities.daylight_cycle, "daylight_cycle"),
        (config.capabilities.weather_cycle, "weather_cycle"),
        (
            config.storage.missing_chunks == MissingChunkPolicy::Generate,
            "generation",
        ),
        (config.forwarding.is_some(), "velocity"),
    ] {
        if enabled {
            names.insert(name.into());
        }
    }
    ensure!(
        required.required_capabilities.is_subset(&names),
        "required engine capability unavailable"
    );
    Ok(names)
}

async fn serve(
    args: Args,
    link: &mut RuntimeLink,
    report: &mut RuntimeReport,
    signal: impl Future<Output = io::Result<()>>,
) -> Result<()> {
    if link.draining() {
        return Ok(());
    }
    let Config { server, content } = args.settings()?;
    log_auth(&server);
    let required = link.requirements();
    report.connection_limit = required.connection_limit;
    report.participant_limit = required.participant_limit;
    report.capabilities = capabilities(&server, required)?;
    let active = content::load(
        content,
        &server.data_dir,
        &report.capabilities,
        required.release,
    )
    .await?;
    report.release = active.as_ref().map(|(_, release)| *release);
    // Cache recovery can outlast the launch instruction. Recheck before
    // acquiring a writer or binding the Java endpoint.
    link.report(report).await?;
    if link.draining() {
        return Ok(());
    }
    let grace = Duration::from_secs(u64::from(server.drain_grace_seconds));
    let mut engine = Engine::start(server).await.context("starting server")?;
    info!(port = engine.local_addr().port(), "Java listener ready");

    // Engine::start waits for the first complete tick. Require a second
    // completed boundary so the rate sample has an actual interval.
    let serving = supervise(&mut engine, link, report, signal).await;
    engine.close_admission();
    if let Err(error) = serving {
        // A broken link leaves only the monitor's health timeout. Start the
        // final flush immediately and preserve the original engine diagnosis.
        if engine.shutdown().await.is_err() {
            warn!("Engine did not confirm shutdown after failure");
        }
        return Err(error);
    }

    report.phase = RuntimePhase::Draining;
    // Include the acknowledgement round trip in the grace budget. Even an
    // empty server must acknowledge the closed gate before it starts saving.
    let started = time::Instant::now();
    let mut connected = sample(&engine, link, report).await.is_ok();
    if connected {
        let leave = engine.wait_for_departures(grace.saturating_sub(started.elapsed()));
        tokio::pin!(leave);
        while connected {
            tokio::select! {
                () = &mut leave => break,
                () = time::sleep(REPORT_INTERVAL) => {
                    connected = sample(&engine, link, report).await.is_ok();
                }
            }
        }
    }
    report.phase = RuntimePhase::Saving;
    if connected {
        connected = link.report(report).await.is_ok();
    }
    let outcome = engine
        .drain(Duration::ZERO)
        .await
        .context("final checkpoint")?;
    report.phase = RuntimePhase::Stopped;
    report.outcome = Some(match outcome {
        SaveOutcome::Saved { generation, digest } => RuntimeOutcome::Saved { generation, digest },
        SaveOutcome::Discarded => RuntimeOutcome::Discarded,
    });
    report.metrics.players = 0;
    report.metrics.participants = 0;
    report.connections = Some(0);
    report.participants = Some(0);
    ensure!(connected, "lost monitor during shutdown");
    link.report(report)
        .await
        .context("acknowledging checkpoint")?;
    info!("Server stopped");
    Ok(())
}

async fn supervise(
    engine: &mut RunningEngine,
    link: &mut RuntimeLink,
    report: &mut RuntimeReport,
    signal: impl Future<Output = io::Result<()>>,
) -> Result<()> {
    tokio::pin!(signal);
    let mut interval = time::interval(REPORT_INTERVAL);
    interval.set_missed_tick_behavior(MissedTickBehavior::Skip);
    while !link.draining() {
        tokio::select! {
            result = engine.wait() => {
                result.context("engine shutdown")?;
                bail!("engine stopped without a drain request");
            }
            result = &mut signal => return result.context("listening for shutdown signal"),
            _ = interval.tick() => sample(engine, link, report).await?,
        }
    }
    Ok(())
}

async fn sample(
    engine: &RunningEngine,
    link: &mut RuntimeLink,
    report: &mut RuntimeReport,
) -> Result<()> {
    report.metrics = engine.sample_runtime_metrics().await?;
    report.connections = Some(report.metrics.players);
    report.participants = Some(report.metrics.participants);
    report.phase = match report.phase {
        RuntimePhase::Draining => RuntimePhase::Draining,
        RuntimePhase::Preparing if report.metrics.tick_count < 2 => RuntimePhase::Preparing,
        RuntimePhase::Preparing => RuntimePhase::Ready,
        _ if report.metrics.players > 0 => RuntimePhase::Serving,
        _ => RuntimePhase::Ready,
    };
    link.report(report).await.context("reporting runtime state")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn managed_start_refuses_incompatible_settings_and_unavailable_content() -> Result<()> {
        let config = EngineConfig::default();
        let mut required = RuntimeRequirements {
            writable: true,
            connection_limit: config.max_players,
            ..Default::default()
        };
        let available = capabilities(&config, &required)?;
        assert!(available.contains("saving"));
        required.connection_limit += 1;
        assert!(capabilities(&config, &required).is_err());
        required.connection_limit = config.max_players;
        required.game = true;
        assert!(capabilities(&config, &required).is_err());
        required.game = false;
        required.pack = true;
        assert!(capabilities(&config, &required).is_err());
        required.pack = false;
        required.required_capabilities.insert("missing".into());
        assert!(capabilities(&config, &required).is_err());
        Ok(())
    }
}
