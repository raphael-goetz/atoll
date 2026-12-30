//! A single anonymous record per join, including cancellations and timeouts.

use std::sync::{Arc, Mutex, PoisonError};

use tokio::time::Instant;

/// Delivery hook. The observer never receives an address, identity or packet.
pub type Reporter = Arc<dyn Fn(Report) + Send + Sync>;

/// Durations are in milliseconds. Each step starts where the previous one ended.
#[derive(Debug)]
pub struct Report {
    /// Completed steps, followed on failure by the time spent on the unfinished step.
    pub stages: Vec<(&'static str, u64)>,
    /// Total time through confirmation or abandonment.
    pub elapsed_ms: u64,
    /// Protocol number from the game, if settings arrived.
    pub protocol: Option<i32>,
    /// A fixed, public explanation when the player did not arrive.
    pub failure: Option<&'static str>,
}

struct Progress {
    started: Instant,
    last: Instant,
    stages: Vec<(&'static str, u64)>,
    protocol: Option<i32>,
    pending: &'static str,
    report: Reporter,
}

/// Follows one POST from the transport to the player's confirmed seat.
/// The last owner reports the outstanding step if the join is cancelled.
#[derive(Clone, Default)]
pub struct Attempt(Option<Arc<Trail>>);

struct Trail(Mutex<Option<Progress>>);

impl Attempt {
    pub(super) fn new(reporter: Option<Reporter>, started: Instant) -> Self {
        Self(reporter.map(|report| {
            Arc::new(Trail(Mutex::new(Some(Progress {
                started,
                last: started,
                stages: Vec::new(),
                protocol: None,
                pending: "The connection request did not finish.",
                report,
            }))))
        }))
    }

    fn update(&self, change: impl FnOnce(&mut Progress)) {
        if let Some(trail) = &self.0
            && let Some(progress) = trail
                .0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .as_mut()
        {
            change(progress);
        }
    }

    /// Save a protocol number even when the version cannot be accepted.
    pub fn protocol(&self, version: i32) {
        self.update(|progress| progress.protocol = Some(version));
    }

    /// Record a completed step and what will be missing if the player leaves now.
    pub fn mark(&self, stage: &'static str, pending: &'static str) {
        self.update(|progress| {
            let now = Instant::now();
            if progress.stages.len() < 24 {
                progress
                    .stages
                    .push((stage, (now - progress.last).as_millis() as u64));
            }
            progress.last = now;
            progress.pending = pending;
        });
    }

    /// Finish once. A successful join cannot subsequently become a failure.
    pub fn finish(&self, failure: Option<&'static str>) {
        if let Some(trail) = &self.0 {
            let progress = trail
                .0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take();
            if let Some(progress) = progress {
                progress.send(failure);
            }
        }
    }
}

impl Drop for Trail {
    fn drop(&mut self) {
        if let Some(progress) = self
            .0
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            let reason = progress.pending;
            progress.send(Some(reason));
        }
    }
}

impl Progress {
    fn send(mut self, failure: Option<&'static str>) {
        let now = Instant::now();
        if failure.is_some() {
            self.stages
                .push(("failed", (now - self.last).as_millis() as u64));
        }
        (self.report)(Report {
            stages: self.stages,
            elapsed_ms: (now - self.started).as_millis() as u64,
            protocol: self.protocol,
            failure,
        });
    }
}
