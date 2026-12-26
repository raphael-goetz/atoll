//! A single bounded capture per engine. Fold the world workers' measurements
//! into the next completed tick. No per-tick allocations, logs or retained
//! history, and no observer on a server that has never been profiled.

use std::{
    cmp::Reverse,
    sync::{Arc, PoisonError, atomic::Ordering::Relaxed},
    time::{Duration, Instant},
};

use atoll_observe::{
    MAX_PROFILE_SECONDS, MAX_PROFILE_TICKS, PROFILE_SYSTEMS, ProfileSystem, TickProfile,
};
use pumpkin_core::server::WorldTimings;

use super::{RunningEngine, TickMetrics, runtime::nanos};
use crate::Distro;

#[derive(Clone, Copy, Default)]
struct Timing {
    total: u64,
    peak: u64,
}

impl Timing {
    fn add(&mut self, ns: u64) {
        self.total = self.total.saturating_add(ns);
        self.peak = self.peak.max(ns);
    }

    fn mean(self, ticks: u32) -> u64 {
        self.total / u64::from(ticks.max(1))
    }
}

#[derive(Clone, Copy)]
pub(super) struct Capture {
    start: Instant,
    end: Instant,
    ticks: u32,
    missed: u32,
    whole: Timing,
    systems: [Timing; PROFILE_SYSTEMS.len()],
    world_ns: [u64; 5],
}

impl Capture {
    fn new(start: Instant, seconds: u32) -> Self {
        Self {
            start,
            end: start + Duration::from_secs(u64::from(seconds)),
            ticks: 0,
            missed: 0,
            whole: Timing::default(),
            systems: [Timing::default(); PROFILE_SYSTEMS.len()],
            world_ns: [0; 5],
        }
    }

    pub(super) fn active(&self, now: Instant) -> bool {
        now < self.end && self.ticks < MAX_PROFILE_TICKS
    }

    fn world(&mut self, work: WorldTimings, now: Instant) {
        if self.active(now) {
            let durations = [
                work.packets,
                work.chunks,
                work.players,
                work.entities,
                work.block_entities,
            ];
            for (sum, duration) in self.world_ns.iter_mut().zip(durations) {
                *sum = sum.saturating_add(nanos(duration));
            }
        }
    }

    pub(super) fn record(&mut self, tick: TickMetrics, now: Instant) {
        // A start may have landed partway through this tick. Discard the
        // partial world measurements and begin with the next full tick.
        if !self.active(now) {
            return;
        }
        let world_ns = std::mem::take(&mut self.world_ns);
        if now.saturating_duration_since(self.start) < tick.duration {
            return;
        }
        self.ticks += 1;
        self.missed += u32::from(tick.missed_deadline);
        self.whole.add(nanos(tick.duration));
        let phases = [
            tick.command_duration,
            tick.content_duration,
            tick.simulation_duration,
            tick.end_event_duration,
        ];
        let work = phases.into_iter().map(nanos).chain(world_ns);
        for (timing, ns) in self.systems.iter_mut().zip(work) {
            timing.add(ns);
        }
    }

    fn summary(self, now: Instant) -> TickProfile {
        let mut systems: Vec<_> = PROFILE_SYSTEMS
            .into_iter()
            .zip(self.systems)
            .map(|(name, timing)| ProfileSystem {
                name: name.to_owned(),
                mean_ns: timing.mean(self.ticks),
                max_ns: timing.peak,
            })
            .collect();
        systems.sort_by_key(|system| Reverse(system.mean_ns));
        TickProfile {
            active: self.active(now),
            ticks: self.ticks,
            missed: self.missed,
            mean_ns: self.whole.mean(self.ticks),
            max_ns: self.whole.peak,
            systems,
        }
    }
}

impl RunningEngine {
    /// Start a development capture of 1–60 seconds. Refuse an overlapping
    /// start without discarding the capture already in progress.
    pub fn start_profile(&self, seconds: u32) -> bool {
        if !(1..=MAX_PROFILE_SECONDS).contains(&seconds)
            || self.effective_settings().distro != Some(Distro::Dev)
        {
            return false;
        }
        let mut window = self
            .ticks
            .latest
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let now = Instant::now();
        if window.profile.is_some_and(|capture| capture.active(now)) {
            return false;
        }
        self.server.world_tick_observer.get_or_init(|| {
            let sampling = Arc::clone(&window.sampling);
            let latest = Arc::downgrade(&self.ticks.latest);
            Box::new(move |work| {
                if sampling.load(Relaxed)
                    && let Some(latest) = latest.upgrade()
                    && let Some(profile) = &mut latest
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .profile
                {
                    profile.world(work, Instant::now());
                }
            })
        });
        window.profile = Some(Capture::new(now, seconds));
        window.sampling.store(true, Relaxed);
        true
    }

    /// End the current capture early. A second stop leaves the summary intact.
    pub fn stop_profile(&self) -> bool {
        let mut window = self
            .ticks
            .latest
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let now = Instant::now();
        if let Some(capture) = &mut window.profile
            && capture.active(now)
        {
            capture.end = now;
            window.sampling.store(false, Relaxed);
            return true;
        }
        false
    }

    /// Read the active or last completed capture, if this engine has one.
    pub fn profile(&self) -> Option<TickProfile> {
        let capture = self
            .ticks
            .latest
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .profile?;
        Some(capture.summary(Instant::now()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Engine, EngineConfig};

    #[test]
    fn sums_worlds_per_complete_tick_and_stops_without_a_timer_task() {
        let now = Instant::now();
        let mut capture = Capture::new(now, 1);
        let work = WorldTimings {
            entities: Duration::from_nanos(90),
            ..WorldTimings::default()
        };
        let tick = TickMetrics {
            duration: Duration::from_nanos(200),
            simulation_duration: Duration::from_nanos(120),
            command_duration: Duration::from_nanos(60),
            content_duration: Duration::from_nanos(50),
            missed_deadline: true,
            ..TickMetrics::default()
        };
        capture.world(work, now);
        capture.record(tick, now);
        assert_eq!(capture.ticks, 0);
        let first = now + Duration::from_millis(50);
        capture.world(work, first);
        capture.world(work, first);
        capture.record(tick, first);
        capture.record(TickMetrics::default(), first + Duration::from_millis(50));
        let active = capture.summary(first + Duration::from_millis(100));
        assert!(active.valid() && active.active);
        assert_eq!((active.ticks, active.missed), (2, 1));
        assert_eq!((active.mean_ns, active.max_ns), (100, 200));
        assert_eq!(active.systems[0].name, "entities");
        assert_eq!(active.systems[0].mean_ns, 90);
        assert_eq!(active.systems[0].max_ns, 180);
        assert_eq!(active.systems[1].name, "simulation");
        let later = now + Duration::from_secs(2);
        let stopped = capture.summary(later);
        assert!(!stopped.active);
        capture.world(work, later);
        capture.record(tick, later);
        assert_eq!(stopped, capture.summary(later));
    }

    #[test]
    fn sprinting_cannot_extend_the_sample() {
        let now = Instant::now();
        let mut capture = Capture::new(now, MAX_PROFILE_SECONDS);
        for _ in 0..=MAX_PROFILE_TICKS {
            capture.record(TickMetrics::default(), now);
        }
        assert_eq!(capture.ticks, MAX_PROFILE_TICKS);
        assert!(!capture.active(now));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ordinary_server_has_no_profiling_access() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let engine = Engine::start(EngineConfig {
            data_dir: dir.path().to_owned(),
            port: 0,
            online_mode: false,
            ..Distro::Lobby.settings()
        })
        .await?;
        assert!(!engine.start_profile(1));
        assert!(!engine.stop_profile());
        assert_eq!(engine.profile(), None);
        assert!(engine.server.world_tick_observer.get().is_none());
        engine.shutdown().await?;
        Ok(())
    }

    #[cfg(feature = "full")]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn dev_profile_reads_live_world_work_and_keeps_stopped_summary()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let engine = Engine::start(EngineConfig {
            data_dir: dir.path().to_owned(),
            port: 0,
            online_mode: false,
            ..Distro::Dev.settings()
        })
        .await?;
        assert!(!engine.start_profile(0));
        assert!(!engine.start_profile(MAX_PROFILE_SECONDS + 1));
        assert!(engine.start_profile(MAX_PROFILE_SECONDS));
        assert!(!engine.start_profile(1));
        let sampling = Arc::clone(
            &engine
                .ticks
                .latest
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .sampling,
        );
        assert!(sampling.load(Relaxed));
        let next = || engine.commands().try_enqueue(|_| ());
        tokio::time::timeout(Duration::from_secs(20), async {
            while engine.profile().is_none_or(|profile| profile.ticks == 0) {
                next()?.wait().await?;
            }
            Ok::<_, crate::CommandError>(())
        })
        .await??;
        assert!(engine.stop_profile());
        assert!(!sampling.load(Relaxed));
        let summary = engine.profile().ok_or("missing capture")?;
        assert!(!summary.active && summary.valid());
        assert!(
            summary
                .systems
                .iter()
                .any(|system| system.name == "chunks" && system.max_ns > 0)
        );
        assert!(!engine.stop_profile());
        next()?.wait().await?;
        assert_eq!(engine.profile(), Some(summary));
        assert!(engine.start_profile(MAX_PROFILE_SECONDS));
        assert!(sampling.load(Relaxed));
        assert!(engine.stop_profile());
        engine.shutdown().await?;
        Ok(())
    }
}
