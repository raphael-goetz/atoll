//! A delegated cgroup v2 subtree is optional. When selected, do not launch
//! without all controllers. Only the exec helper joins the leaf so a hard
//! memory limit cannot take down its monitor or sibling instances.

use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    thread,
};

use atoll_control::Resources;

use super::Launch;

impl Launch {
    pub(super) fn workers(&self) -> u32 {
        let host = thread::available_parallelism().map_or(1, |n| n.get() as u32);
        self.steady.cpu_millis.div_ceil(1000).clamp(1, host)
    }

    fn leaf(&self) -> Option<PathBuf> {
        let root = self.cgroup_root.as_ref()?;
        Some(root.join(format!("atoll-{}-{}", self.instance, self.generation)))
    }

    pub(super) fn limits(&self) -> io::Result<Option<Limits>> {
        let Some(path) = self.leaf() else {
            return Ok(None);
        };
        if !cfg!(target_os = "linux") || !path.is_absolute() {
            return Err(io::Error::other("expected delegated Linux cgroup v2 root"));
        }
        fs::create_dir(&path)?;
        let limits = Limits(path);
        limits.apply(self.startup)?;
        write(&limits.0, "pids.max", 64 + 16 * self.workers())?;
        Ok(Some(limits))
    }

    pub(super) fn join(&self) -> io::Result<()> {
        let path = self
            .leaf()
            .ok_or_else(|| io::Error::other("missing cgroup"))?;
        write(&path, "cgroup.procs", 0)
    }
}

// Never create a missing control file. A regular directory is not a delegation.
fn write(leaf: &Path, file: &str, value: impl std::fmt::Display) -> io::Result<()> {
    let mut control = OpenOptions::new().write(true).open(leaf.join(file))?;
    control.write_all(format!("{value}\n").as_bytes())
}

pub(super) struct Limits(PathBuf);

impl Limits {
    pub(super) fn apply(&self, resources: Resources) -> io::Result<()> {
        // Even the smallest positive budget needs a quota of at least 1 ms.
        let period = if resources.cpu_millis < 10 {
            1_000_000
        } else {
            100_000
        };
        let quota = u64::from(resources.cpu_millis) * period / 1000;
        write(&self.0, "cpu.max", format_args!("{quota} {period}"))?;
        write(&self.0, "memory.max", u64::from(resources.memory_mib) << 20)
    }
}

impl Drop for Limits {
    fn drop(&mut self) {
        if fs::remove_dir(&self.0).is_err() {
            tracing::warn!("could not release instance cgroup");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_require_existing_controllers_and_use_kernel_units() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let leaf = Limits(directory.path().to_owned());
        let budget = Resources {
            cpu_millis: 750,
            memory_mib: 256,
        };
        assert!(leaf.apply(budget).is_err());
        let cpu = leaf.0.join("cpu.max");
        let memory = leaf.0.join("memory.max");
        fs::File::create_new(&cpu)?;
        fs::File::create_new(&memory)?;
        leaf.apply(budget)?;
        assert_eq!(fs::read_to_string(&cpu)?, "75000 100000\n");
        assert_eq!(fs::read_to_string(&memory)?, "268435456\n");
        fs::remove_file(cpu)?;
        fs::remove_file(memory)?;
        Ok(())
    }
}
