use std::{
    env, fs, io,
    path::{Path, PathBuf},
};

use tokio::sync::{Mutex, MutexGuard};

use crate::EngineError;

// Pumpkin resolves operator lists, bans and the player cache against the process
// working directory, including writes during play. Hold the lease through save.
static INSTANCE: Mutex<()> = Mutex::const_new(());

pub(crate) struct InstanceDirectory {
    previous: Option<PathBuf>,
    _lease: MutexGuard<'static, ()>,
}

impl InstanceDirectory {
    pub(crate) fn enter(path: &Path) -> Result<Self, EngineError> {
        let lease = INSTANCE
            .try_lock()
            .map_err(|_| EngineError::AlreadyRunning)?;
        let previous = env::current_dir()?;
        fs::create_dir_all(path)?;
        env::set_current_dir(path)?;
        Ok(Self {
            previous: Some(previous),
            _lease: lease,
        })
    }

    pub(crate) fn restore(&mut self) -> io::Result<()> {
        if let Some(previous) = &self.previous {
            env::set_current_dir(previous)?;
            self.previous = None;
        }
        Ok(())
    }
}

impl Drop for InstanceDirectory {
    fn drop(&mut self) {
        if let Err(error) = self.restore() {
            tracing::error!(%error, "Could not restore the launch directory");
        }
    }
}
