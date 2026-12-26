//! Report completed work without running OS probes or inspecting clients on the ticker.

use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};

use atoll_observe::{Gauge, MetricError, Registry, RuntimeMetrics};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};

use super::{EngineError, RunningEngine, TickMetrics};

// Twenty intervals require both endpoints.
const COMPLETIONS: usize = 21;

pub(super) fn nanos(duration: Duration) -> u64 {
    duration.as_nanos().try_into().unwrap_or(u64::MAX)
}

#[derive(Default)]
pub(super) struct TickWindow {
    pub(super) latest: TickMetrics,
    pub(super) profile: Option<super::profile::Capture>,
    /// Once the capture ends, world workers can skip the window lock entirely.
    pub(super) sampling: Arc<AtomicBool>,
    missed_deadlines: u64,
    completed: VecDeque<Instant>,
}

impl TickWindow {
    pub(super) fn record(&mut self, tick: TickMetrics, now: Instant) {
        if let Some(profile) = &mut self.profile
            && self.sampling.load(Relaxed)
        {
            profile.record(tick, now);
            if !profile.active(now) {
                self.sampling.store(false, Relaxed);
            }
        }
        if self.completed.len() == COMPLETIONS {
            self.completed.pop_front();
        }
        self.completed.push_back(now);
        self.latest = tick;
        self.missed_deadlines = self
            .missed_deadlines
            .saturating_add(u64::from(tick.missed_deadline));
    }

    fn tps_milli(&self, now: Instant) -> u32 {
        let (Some(first), Some(last)) = (self.completed.front(), self.completed.back()) else {
            return 0;
        };
        if first == last || now.duration_since(*last) >= Duration::from_secs(1) {
            return 0;
        }
        let intervals = self.completed.len() - 1;
        (intervals as f64 * 1000.0 / last.duration_since(*first).as_secs_f64()).round() as u32
    }

    fn snapshot(&self, now: Instant) -> RuntimeMetrics {
        let tick = self.latest;
        RuntimeMetrics {
            tick_count: tick.tick_count,
            tps_milli: self.tps_milli(now),
            tick_ns: nanos(tick.duration),
            command_ns: nanos(tick.command_duration),
            content_ns: nanos(tick.content_duration),
            simulation_ns: nanos(tick.simulation_duration),
            end_event_ns: nanos(tick.end_event_duration),
            scheduling_delay_ns: nanos(tick.scheduling_delay),
            missed_deadlines: self.missed_deadlines,
            command_queue_depth: tick.queue_depth.try_into().unwrap_or(u32::MAX),
            entities: tick.entities as u64,
            loaded_chunks: tick.loaded_chunks as u64,
            ..RuntimeMetrics::default()
        }
    }
}

pub(super) struct RuntimeSampler {
    process: Mutex<Option<System>>,
    tps: Gauge,
    participants: Gauge,
    rss: Gauge,
    cpu: Gauge,
    pending: Gauge,
    outbound: Gauge,
}

impl RuntimeSampler {
    pub(super) fn new(registry: &mut Registry) -> Result<Self, MetricError> {
        Ok(Self {
            process: Mutex::default(),
            tps: registry.gauge("atoll_ticks_per_second")?,
            participants: registry.gauge("atoll_participants")?,
            rss: registry.gauge("atoll_process_resident_memory_bytes")?,
            cpu: registry.gauge("atoll_process_cpu_seconds")?,
            pending: registry.gauge("atoll_pending_chunks")?,
            outbound: registry.gauge("atoll_outbound_queue_bytes")?,
        })
    }

    fn sample_process(&self, metrics: &mut RuntimeMetrics) {
        let mut guard = self.process.lock().unwrap_or_else(PoisonError::into_inner);
        if guard.is_none() {
            *guard = System::new().ok();
        }
        if let Some(system) = guard.as_mut() {
            let pid = Pid::from_u32(std::process::id());
            system.refresh_processes_specifics(
                ProcessesToUpdate::Some(&[pid]),
                true,
                ProcessRefreshKind::nothing()
                    .without_tasks()
                    .with_memory()
                    .with_cpu(),
            );
            if let Some(process) = system.process(pid) {
                metrics.rss_bytes = process.memory();
                metrics.cpu_time_ms = process.accumulated_cpu_time();
                self.rss.set(metrics.rss_bytes as f64);
                self.cpu.set(metrics.cpu_time_ms as f64 / 1000.0);
                return;
            }
        }
        self.rss.set(f64::NAN);
        self.cpu.set(f64::NAN);
    }
}

impl RunningEngine {
    /// Collect a node observation outside simulation. This refreshes process
    /// and client gauges, moving OS probes onto a blocking worker. Call at the
    /// reporting cadence.
    pub async fn sample_runtime_metrics(&self) -> Result<RuntimeMetrics, EngineError> {
        let mut metrics = self
            .ticks
            .latest
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .snapshot(Instant::now());
        let sampler = Arc::clone(&self.ticks.sampler);
        metrics.pending_chunks = Some(0);
        self.server.for_each_player(|player| {
            let Some(client) = player.client.java() else {
                return;
            };
            metrics.players = metrics.players.saturating_add(1);
            if !player.is_spectator() {
                metrics.participants = metrics.participants.saturating_add(1);
            }
            metrics.outbound_queue_bytes = metrics
                .outbound_queue_bytes
                .saturating_add(client.pending_bytes.load(Relaxed) as u64);
            // Never delay chunk dispatch for telemetry. A partial sum would
            // under-report pressure, so omit the reading if a sender is busy.
            metrics.pending_chunks = metrics.pending_chunks.and_then(|total| {
                let sender = player.chunk_sender.try_lock().ok()?;
                Some(total.saturating_add(sender.pending_chunks.len() as u64))
            });
        });
        sampler.tps.set(f64::from(metrics.tps_milli) / 1000.0);
        sampler.participants.set(f64::from(metrics.participants));
        sampler.outbound.set(metrics.outbound_queue_bytes as f64);
        sampler.pending.set(
            metrics
                .pending_chunks
                .map_or(f64::NAN, |count| count as f64),
        );
        Ok(tokio::task::spawn_blocking(move || {
            sampler.sample_process(&mut metrics);
            metrics
        })
        .await?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rate_window_rolls_over_and_does_not_hide_stalls() {
        let mut window = TickWindow::default();
        let mut now = Instant::now();
        for tick_count in 1..=10_000 {
            window.record(
                TickMetrics {
                    tick_count,
                    missed_deadline: tick_count % 3 == 0,
                    ..TickMetrics::default()
                },
                now,
            );
            assert!(window.completed.len() <= COMPLETIONS);
            assert_eq!(
                window.tps_milli(now),
                if tick_count == 1 { 0 } else { 20_000 }
            );
            now += Duration::from_millis(50);
        }
        assert_eq!(window.snapshot(now).missed_deadlines, 3333);
        assert_eq!(window.tps_milli(now + Duration::from_secs(1)), 0);
        for _ in 0..COMPLETIONS {
            now += Duration::from_millis(100);
            window.record(TickMetrics::default(), now);
        }
        assert_eq!(window.tps_milli(now), 10_000);
    }
}
