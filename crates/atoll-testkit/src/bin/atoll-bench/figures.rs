//! The server of the `figures` scenario: a lobby with animated figures.
//!
//! A release server places figures only from published content. This one is
//! the driver's own program, started again as a separate process: the engine
//! with the lobby profile, and figures from code. Nothing else differs, so the
//! run without figures is the one to compare with.

use std::{
    fmt::Write as _,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, bail};
use atoll_model::{
    AnimationClip, BoneAnimator, Interpolation, Keyframe, LoopMode, RigNode, RuntimeDisplay,
    RuntimeRig, rig::Rig,
};
use atoll_pumpkin::{Distro, Engine, EngineConfig, TickMetrics, actors::ActorSpec};

/// First argument of the driver's program when it runs as this server.
pub(crate) const COMMAND: &str = "figure-server";
/// Figures of the scenario.
pub(crate) const FIGURES: usize = 100;
/// Visible bones of each, one display for every bot that sees it.
pub(crate) const BONES: usize = 12;
/// Blocks between two figures. The square of all of them is 18 blocks wide, so
/// every bot stands well inside the range of 64 blocks.
const SPACING: f64 = 2.0;

const CLIP: &str = "sway";

/// Arguments that start the server.
pub(crate) fn arguments(data: &Path, port: u16, figures: usize, floor: &Path) -> Vec<String> {
    vec![
        COMMAND.into(),
        data.display().to_string(),
        port.to_string(),
        figures.to_string(),
        floor.display().to_string(),
    ]
}

/// Twelve bones in three chains. Every one moves in every tick.
fn figure() -> Result<(Arc<Rig>, AnimationClip)> {
    let mut nodes = Vec::with_capacity(BONES);
    let mut animators = std::collections::BTreeMap::new();
    for index in 0..BONES {
        let name = format!("part{index}");
        nodes.push(RigNode {
            id: format!("bone:{name}"),
            parent: (index % 4 > 0).then(|| index - 1),
            pivot: [0.0, 4.0, 0.0],
            rotation: [0.0; 3],
            display: Some(RuntimeDisplay {
                item_model: format!("bench:figure/{name}")
                    .parse()
                    .context("the name of a bone's model")?,
                scale: 1.0,
                compensation: 1.0,
            }),
        });
        let key = |time, angle| Keyframe {
            time,
            interpolation: Interpolation::Linear,
            data_points: vec![[angle, 0.0, angle]],
        };
        let turn = 10.0 + index as f64;
        animators.insert(
            name,
            BoneAnimator {
                rotation: vec![key(0.0, -turn), key(1.0, turn), key(2.0, -turn)],
                ..BoneAnimator::default()
            },
        );
    }
    let clip = AnimationClip {
        name: CLIP.into(),
        length: 2.0,
        loop_mode: LoopMode::Loop,
        override_previous: false,
        blend_weight: 1.0,
        start_delay: 0.0,
        loop_delay: 0.0,
        animators,
    };
    Ok((Arc::new(Rig::new(RuntimeRig { nodes })?), clip))
}

/// Where figure `index` of `count` stands around the spawn.
fn place(index: usize, count: usize, ground: f64) -> [f64; 3] {
    let side = (count as f64).sqrt().ceil().max(1.0) as usize;
    let offset = |cell: usize| (cell as f64 - (side as f64 - 1.0) / 2.0) * SPACING;
    [offset(index % side), ground, offset(index / side)]
}

/// Time of the content in each tick, in buckets a fifth wider each. The
/// engine's own histogram of content leaves out the figures, which move in the
/// event at the end of a tick. That event and the content commands count here.
struct Content {
    counts: [u64; Self::BUCKETS],
    ticks: u64,
    seconds: f64,
    last: u64,
}

impl Content {
    /// The last bound is 1.95 s, like the one of the tick histogram.
    const BUCKETS: usize = 64;

    fn bound(index: usize) -> f64 {
        20e-6 * 1.2_f64.powi(index as i32)
    }

    fn new() -> Self {
        Self {
            counts: [0; Self::BUCKETS],
            ticks: 0,
            seconds: 0.0,
            last: 0,
        }
    }

    /// Count the latest tick once.
    fn observe(&mut self, tick: &TickMetrics) {
        if tick.tick_count == self.last {
            return;
        }
        self.last = tick.tick_count;
        self.ticks += 1;
        let seconds = (tick.content_duration + tick.end_event_duration).as_secs_f64();
        self.seconds += seconds;
        if let Some(bucket) = (0..Self::BUCKETS).find(|index| seconds <= Self::bound(*index)) {
            self.counts[bucket] += 1;
        }
    }

    fn render(&self) -> String {
        let mut text = String::new();
        let mut below = 0;
        for (index, count) in self.counts.iter().enumerate() {
            below += count;
            let bound = Self::bound(index);
            let _ = writeln!(
                text,
                "bench_tick_content_seconds_bucket{{le=\"{bound}\"}} {below}"
            );
        }
        let _ = write!(
            text,
            "bench_tick_content_seconds_bucket{{le=\"+Inf\"}} {}\nbench_tick_content_seconds_sum {}\n",
            self.ticks, self.seconds
        );
        text
    }
}

/// Run the server until it is asked to stop.
#[tokio::main]
pub(crate) async fn serve(arguments: &[String]) -> Result<()> {
    let [data, port, figures, floor] = arguments else {
        bail!("{COMMAND} is started by the benchmark itself");
    };
    let figures: usize = figures.parse()?;
    let mut config = EngineConfig {
        data_dir: data.into(),
        port: port.parse()?,
        max_players: 2000,
        online_mode: false,
        ..Distro::Lobby.settings()
    };
    config.storage.source = Some(floor.into());
    if let Some(lobby) = &mut config.lobby {
        lobby.spawn = [0, crate::suite::FEET, 0];
    }
    let engine = Engine::start(config).await.context("starting the server")?;
    let (rig, clip) = figure()?;
    let actors = engine.actors();
    for index in 0..figures {
        let at = place(index, figures, f64::from(crate::suite::FEET));
        let id = actors.spawn(ActorSpec::new(Arc::clone(&rig), vec![clip.clone()], at))?;
        actors.play(id, CLIP)?;
    }
    let stats = std::env::var_os("ATOLL_STATS_FILE").map(PathBuf::from);
    let mut content = Content::new();
    // Ticks are 50 ms apart, so this sees each one.
    let mut poll = tokio::time::interval(Duration::from_millis(5));
    let mut write = tokio::time::interval(Duration::from_millis(500));
    let stop = stop();
    tokio::pin!(stop);
    loop {
        tokio::select! {
            _ = poll.tick() => content.observe(&engine.metrics()),
            _ = write.tick() => if let Some(path) = &stats {
                let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
                let text = format!(
                    "{}{}atoll_stats_written_seconds {:.3}\n",
                    engine.tick_registry().render_prometheus(),
                    content.render(),
                    now.as_secs_f64()
                );
                let staging = path.with_extension("tmp");
                std::fs::write(&staging, text)
                    .and_then(|()| std::fs::rename(&staging, path))
                    .context("writing the counters")?;
            },
            result = &mut stop => {
                result?;
                break;
            }
        }
    }
    engine.drain(Duration::ZERO).await?;
    Ok(())
}

#[cfg(unix)]
async fn stop() -> std::io::Result<()> {
    let mut signal = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    signal.recv().await;
    Ok(())
}

#[cfg(not(unix))]
async fn stop() -> std::io::Result<()> {
    tokio::signal::ctrl_c().await
}

#[cfg(test)]
mod tests {
    use atoll_model::rig::{Affine, DisplayOptions, Motion};

    use super::*;

    #[test]
    fn every_bone_of_a_figure_is_drawn_and_moves() -> Result<()> {
        let (rig, clip) = figure()?;
        let anchor = Affine::trs([0.0; 3], [0.0; 3], [1.0; 3]);
        let pose = rig.pose(anchor, Motion::Rest)?;
        assert_eq!(
            pose.displays(DisplayOptions::default())?.items().len(),
            BONES
        );
        assert_eq!(clip.animators.len(), BONES);
        Ok(())
    }

    #[test]
    fn figures_stand_in_a_square_around_the_spawn() {
        assert_eq!(place(0, 100, -60.0), [-9.0, -60.0, -9.0]);
        assert_eq!(place(99, 100, -60.0), [9.0, -60.0, 9.0]);
        assert_eq!(place(0, 1, -60.0), [0.0, -60.0, 0.0]);
    }

    #[test]
    fn content_time_is_counted_once_per_tick_and_reads_back() {
        let mut content = Content::new();
        let before = crate::procs::parse_prometheus(&content.render());
        for tick_count in [1, 1, 2, 3, 4] {
            content.observe(&TickMetrics {
                tick_count,
                content_duration: Duration::from_millis(1),
                end_event_duration: Duration::from_millis(if tick_count == 4 { 5000 } else { 2 }),
                ..TickMetrics::default()
            });
        }
        let after = crate::procs::parse_prometheus(&content.render());
        let time = crate::record::quantiles(&before, &after, "bench_tick_content_seconds")
            .unwrap_or_default();
        assert_eq!(time["ticks"], 4.0);
        // The bucket around 3 ms is a fifth wide.
        let median = time["p50_ms"].as_f64().unwrap_or(f64::NAN);
        assert!((2.4..3.7).contains(&median), "{median}");
        assert!(time["p99_ms"].is_null());
    }
}
