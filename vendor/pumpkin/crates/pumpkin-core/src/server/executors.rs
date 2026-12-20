//! Worker limits for one server. The host supplies the async runtime separately.

use super::Server;
use pumpkin_world::chunk::io::ChunkExecutors;
use rayon::{ThreadPool, ThreadPoolBuilder};
use std::{io, num::NonZeroUsize, sync::Arc};

/// Fixed worker counts shared by all dimensions of an embedded server.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ExecutorBudget {
    pub simulation: NonZeroUsize,
    pub compute: NonZeroUsize,
    pub generation: NonZeroUsize,
    pub chunk_io: NonZeroUsize,
}

fn pool(name: &'static str, threads: usize) -> io::Result<Arc<ThreadPool>> {
    if threads > rayon::max_num_threads() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "worker count exceeds Rayon thread limit",
        ));
    }
    ThreadPoolBuilder::new()
        .num_threads(threads)
        .thread_name(move |i| format!("{name}-{i}"))
        .build()
        .map(Arc::new)
        .map_err(io::Error::other)
}

type Pools = (Arc<ThreadPool>, Arc<ThreadPool>, ChunkExecutors);

pub(super) fn build(budget: Option<ExecutorBudget>, generate: bool) -> io::Result<Pools> {
    if generate && !cfg!(feature = "worldgen") {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "worldgen is not compiled in",
        ));
    }
    let Some(budget) = budget else {
        // Keep the standalone server's sizing and process-wide chunk I/O defaults.
        let cpus = std::thread::available_parallelism().map_or(1, NonZeroUsize::get);
        return Ok((
            pool("Simulation", cpus)?,
            pool("Compute", (cpus / 2).clamp(2, 8))?,
            ChunkExecutors::default(),
        ));
    };
    let simulation = pool("Simulation", budget.simulation.get())?;
    let compute = pool("Compute", budget.compute.get())?;
    let chunks = ChunkExecutors {
        compute: Some(compute.clone()),
        generation: generate
            .then(|| pool("ChunkGen", budget.generation.get()))
            .transpose()?,
        chunk_io: Some(pool("ChunkIO", budget.chunk_io.get())?),
    };
    Ok((simulation, compute, chunks))
}

impl Server {
    /// Actual pool sizes, or `None` for standalone pools or a disabled generator.
    #[must_use]
    pub fn executor_budget(&self) -> Option<ExecutorBudget> {
        let chunks = &self.level_options.executors;
        Some(ExecutorBudget {
            simulation: NonZeroUsize::new(self.simulation_pool.current_num_threads())?,
            compute: NonZeroUsize::new(self.compute_pool.current_num_threads())?,
            generation: NonZeroUsize::new(chunks.generation.as_ref()?.current_num_threads())?,
            chunk_io: NonZeroUsize::new(chunks.chunk_io.as_ref()?.current_num_threads())?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn budgets_are_independent_and_chunk_cpu_uses_the_compute_pool() -> io::Result<()> {
        let first = ExecutorBudget {
            simulation: NonZeroUsize::MIN,
            compute: NonZeroUsize::MIN,
            generation: NonZeroUsize::MIN,
            chunk_io: NonZeroUsize::MIN,
        };
        let (simulation, compute, chunks) = build(Some(first), true)?;
        let (_, _, other) = build(
            Some(ExecutorBudget {
                chunk_io: NonZeroUsize::new(2).unwrap(),
                ..first
            }),
            false,
        )?;
        assert!(other.generation.is_none());
        assert_eq!(simulation.current_num_threads(), 1);
        assert_eq!(compute.current_num_threads(), 1);
        assert!(Arc::ptr_eq(chunks.compute.as_ref().unwrap(), &compute));
        assert_eq!(chunks.generation.as_ref().unwrap().current_num_threads(), 1);
        assert_eq!(chunks.install_io(rayon::current_num_threads), 1);
        assert_eq!(other.install_io(rayon::current_num_threads), 2);
        Ok(())
    }
}
