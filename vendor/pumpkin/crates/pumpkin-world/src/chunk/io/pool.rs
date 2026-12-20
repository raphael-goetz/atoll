//! Chunk IO's blocking work, on fixed Rayon pools.
//!
//! Tokio's blocking pool starts a thread whenever none counts as idle the
//! moment a task arrives, so bursts of short region reads grew it to hundreds
//! of threads that lingered for its keep-alive. Rayon's pools have a fixed size
//! and their idle threads sleep.
//!
//! Work that waits on the disk (opening, reading, writing region files) runs on
//! the `ChunkIO` pool, sized past the core count since its threads mostly wait.
//! (De)serialization uses a separate compute pool so a slow disk never holds up
//! decoding. Hosts can supply their own pools shared across all their levels.

use std::fmt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, OnceLock};

use rayon::ThreadPool;
use tracing::warn;

/// Fewest `ChunkIO` threads by default, for machines with few cores.
const MIN_IO_THREADS: usize = 16;

/// `None` when the pool failed to start; disk work then runs on the global pool.
static IO_POOL: OnceLock<Option<ThreadPool>> = OnceLock::new();

/// Instance-owned worker pools. Omitted pools retain the standalone defaults.
#[derive(Clone, Default)]
pub struct ChunkExecutors {
    pub generation: Option<Arc<ThreadPool>>,
    pub chunk_io: Option<Arc<ThreadPool>>,
    pub compute: Option<Arc<ThreadPool>>,
}

impl ChunkExecutors {
    /// Keep parallel region conversion on the instance pool even during startup.
    pub fn install_io<T: Send>(&self, task: impl FnOnce() -> T + Send) -> T {
        match &self.chunk_io {
            Some(pool) => pool.install(task),
            None => task(),
        }
    }

    pub(crate) fn spawn_cpu(&self, task: impl FnOnce() + Send + 'static) {
        match &self.compute {
            Some(pool) => pool.spawn(task),
            None => rayon::spawn(task),
        }
    }
}

/// A blocking task panicked; the panic hook has reported it.
#[derive(Debug)]
pub struct TaskFailed;

impl fmt::Display for TaskFailed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("chunk IO task panicked")
    }
}

impl std::error::Error for TaskFailed {}

/// Starts the `ChunkIO` pool with `threads` threads, `0` for the default.
///
/// Only the first call counts, and only before any disk work ran.
pub fn init_io_pool(threads: usize) {
    IO_POOL.get_or_init(|| build_io_pool(threads));
}

fn build_io_pool(threads: usize) -> Option<ThreadPool> {
    let threads = if threads == 0 {
        std::thread::available_parallelism()
            .map_or(1, std::num::NonZero::get)
            .max(MIN_IO_THREADS)
    } else {
        threads
    };
    rayon::ThreadPoolBuilder::new()
        .num_threads(threads)
        .thread_name(|i| format!("ChunkIO-{i}"))
        .build()
        .inspect_err(|err| warn!("Chunk IO pool failed to start, using the global pool: {err}"))
        .ok()
}

/// Runs `task`, which waits on the disk, on the `ChunkIO` pool.
pub async fn run_io<T, F>(executors: &ChunkExecutors, task: F) -> Result<T, TaskFailed>
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    let pool = executors
        .chunk_io
        .as_deref()
        .or_else(|| IO_POOL.get_or_init(|| build_io_pool(0)).as_ref());
    run_on(pool, task).await
}

/// Runs `task`, which keeps a core busy, on the compute pool.
pub async fn run_cpu<T, F>(executors: &ChunkExecutors, task: F) -> Result<T, TaskFailed>
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    run_on(executors.compute.as_deref(), task).await
}

/// Runs `task` on `pool` (the global one for `None`) and waits for it without
/// blocking the runtime.
async fn run_on<T, F>(pool: Option<&ThreadPool>, task: F) -> Result<T, TaskFailed>
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    let (send, recv) = tokio::sync::oneshot::channel();
    // A panic escaping a spawned Rayon job aborts the process.
    let job = move || {
        let _ = send.send(catch_unwind(AssertUnwindSafe(task)));
    };
    match pool {
        Some(pool) => pool.spawn(job),
        None => rayon::spawn(job),
    }
    match recv.await {
        Ok(Ok(value)) => Ok(value),
        _ => Err(TaskFailed),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    #[expect(clippy::panic, reason = "the panic is what the test is about")]
    async fn a_panicking_task_fails_instead_of_aborting() {
        let executors = ChunkExecutors::default();
        assert_eq!(run_cpu(&executors, || 7).await.ok(), Some(7));
        assert!(
            run_cpu(&executors, || -> u8 { panic!("boom") })
                .await
                .is_err()
        );
        assert!(
            run_io(&executors, || -> u8 { panic!("boom") })
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn disk_work_runs_on_the_io_pool() {
        let name = run_io(&ChunkExecutors::default(), || {
            std::thread::current().name().map(str::to_owned)
        })
        .await;
        assert!(
            name.ok()
                .flatten()
                .is_some_and(|name| name.starts_with("ChunkIO-"))
        );
    }
}
