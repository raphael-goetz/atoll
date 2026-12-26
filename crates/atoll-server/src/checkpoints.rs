//! Checkpoints of a writable world while its server runs.
//!
//! `[server.storage] checkpoint_seconds` sets the interval for every server of
//! a group, because a group pins one configuration. A checkpoint failure never
//! stops a server: the previous checkpoint stays current, the failure is
//! logged and the next interval tries again. The final checkpoint of a drain
//! supersedes one in progress.

use std::time::Duration;

use atoll_pumpkin::{BackgroundSave, EngineError, RunningEngine, SaveOutcome};
use tokio::{task::JoinHandle, time::Instant};
use tracing::{info, warn};

/// Start the first attempt early. Backups need a published checkpoint.
const FIRST: Duration = Duration::from_secs(60);

/// Checkpoints given up in a row before that is reported as a failure.
const GIVEN_UP: u32 = 3;

/// Drives the checkpoints of one server. Call [`Self::poll`] from its loop.
pub(crate) struct Checkpoints {
    interval: Option<Duration>,
    due: Instant,
    running: Option<(Instant, JoinHandle<BackgroundSave>)>,
    /// Checkpoints given up since the last one that was published.
    given_up: u32,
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
            given_up: 0,
        }
    }

    /// A managed server announces the save before it starts a flush.
    pub(crate) fn active_or_due(&self) -> bool {
        self.running.is_some() || (self.interval.is_some() && Instant::now() >= self.due)
    }

    /// Start a due checkpoint or report a finished one. Never waits for the
    /// world, so the caller's own reports stay on time.
    pub(crate) async fn poll(&mut self, engine: &RunningEngine) {
        let Some(interval) = self.interval else {
            return;
        };
        if let Some((started, task)) = self.running.take_if(|(_, task)| task.is_finished()) {
            let elapsed_ms = millis(started.elapsed());
            match task.await {
                Ok(save) => self.report(save, elapsed_ms),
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

    /// Log what a finished checkpoint did and how long the game waited for it,
    /// also when nothing was published.
    fn report(&mut self, save: BackgroundSave, elapsed_ms: u64) {
        let flush_ms = millis(save.stalls.flush);
        let stalled_ms = millis(save.stalls.settle);
        let settling_ms = millis(save.stalls.copy);
        let copied_bytes = save.stalls.copied_bytes;
        match save.outcome {
            Ok(SaveOutcome::Saved { digest, .. }) => {
                self.given_up = 0;
                info!(
                    %digest,
                    elapsed_ms,
                    flush_ms,
                    stalled_ms,
                    settling_ms,
                    copied_bytes,
                    "world checkpoint published"
                );
            }
            Ok(SaveOutcome::Discarded) => self.interval = None,
            Err(
                error @ (EngineError::CheckpointTooLarge { .. }
                | EngineError::CheckpointTooSlow { .. }),
            ) => {
                self.given_up = self.given_up.saturating_add(1);
                let given_up = self.given_up;
                if given_up < GIVEN_UP {
                    info!(
                        %error,
                        given_up,
                        elapsed_ms,
                        flush_ms,
                        stalled_ms,
                        settling_ms,
                        copied_bytes,
                        "world checkpoint given up, too much changed at once"
                    );
                } else {
                    warn!(
                        %error,
                        given_up,
                        elapsed_ms,
                        flush_ms,
                        stalled_ms,
                        settling_ms,
                        copied_bytes,
                        "world checkpoint failed, the previous one stays current"
                    );
                }
            }
            Err(error) => {
                warn!(
                    %error,
                    elapsed_ms,
                    flush_ms,
                    stalled_ms,
                    "world checkpoint failed, the previous one stays current"
                );
            }
        }
    }
}

fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}
