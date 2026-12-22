//! Checkpoints of a writable world while its server runs.
//!
//! `[server.storage] checkpoint_seconds` sets the interval for every server of
//! a group, because a group pins one configuration. A checkpoint failure never
//! stops a server: the previous checkpoint stays current, the failure is
//! logged and the next interval tries again. The final checkpoint of a drain
//! supersedes one in progress.

use std::time::Duration;

use atoll_pumpkin::{EngineError, RunningEngine, SaveOutcome};
use tokio::{task::JoinHandle, time::Instant};
use tracing::{info, warn};

/// A world that has never been checkpointed gets its first one this soon.
/// Until then a backup can only copy its live files.
const FIRST: Duration = Duration::from_secs(60);

/// Drives the checkpoints of one server. Call [`Self::poll`] from its loop.
pub(crate) struct Checkpoints {
    interval: Option<Duration>,
    due: Instant,
    running: Option<(Instant, JoinHandle<Result<SaveOutcome, EngineError>>)>,
}

impl Checkpoints {
    pub(crate) fn new(engine: &RunningEngine) -> Self {
        let interval = engine.checkpoint_interval();
        let first = match interval {
            Some(interval) if engine.has_checkpoint() => interval,
            Some(interval) => interval.min(FIRST),
            None => Duration::ZERO,
        };
        Self {
            interval,
            due: Instant::now() + first,
            running: None,
        }
    }

    /// Start a due checkpoint or report a finished one. Never waits for the
    /// world, so the caller's own reports stay on time.
    pub(crate) async fn poll(&mut self, engine: &RunningEngine) {
        let Some(interval) = self.interval else {
            return;
        };
        if let Some((started, task)) = self.running.take_if(|(_, task)| task.is_finished()) {
            let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
            match task.await {
                Ok(Ok(SaveOutcome::Saved { digest, .. })) => {
                    info!(%digest, elapsed_ms, "world checkpoint published");
                }
                Ok(Ok(SaveOutcome::Discarded)) => self.interval = None,
                Ok(Err(error)) => {
                    warn!(%error, elapsed_ms, "world checkpoint failed, the previous one stays current");
                }
                Err(_) => warn!("world checkpoint task stopped"),
            }
        }
        if self.running.is_none() && Instant::now() >= self.due {
            let started = Instant::now();
            // Counted from the start, so a slow disk does not stretch the
            // interval. An overdue checkpoint is not made up for.
            self.due = started + interval;
            self.running = Some((started, tokio::spawn(engine.background_checkpoint())));
        }
    }
}
