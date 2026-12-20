use std::{
    fs::{self, File, TryLockError},
    path::Path,
};

use crate::EngineError;

/// Keep a single writer per directory, including across dedicated processes.
/// The file descriptor stays with the serving task through its final save.
pub(crate) fn lock(root: &Path) -> Result<File, EngineError> {
    fs::create_dir_all(root)?;
    let lease = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(root.join(".atoll.lock"))?;
    try_lease(lease, false)
}

/// Lock the directory inode itself so replacing a lock file cannot admit
/// another writer. Readers need no write permissions or files in the source.
#[cfg(unix)]
pub(crate) fn lock_world(root: &Path, shared: bool) -> Result<File, EngineError> {
    try_lease(File::open(root)?, shared)
}

fn try_lease(lease: File, shared: bool) -> Result<File, EngineError> {
    let result = if shared {
        lease.try_lock_shared()
    } else {
        lease.try_lock()
    };
    match result {
        Ok(()) => Ok(lease),
        Err(TryLockError::WouldBlock) => Err(EngineError::AlreadyRunning),
        Err(TryLockError::Error(error)) => Err(error.into()),
    }
}

#[cfg(all(test, feature = "worldgen"))]
mod tests {
    use std::{
        sync::{Arc, atomic::Ordering},
        time::Duration,
    };

    use pumpkin_core::{
        PumpkinServer, ServerSetupError,
        server::{
            host::{PreparedServer, ServerPaths},
            ticker::TickHooks,
        },
    };
    use tokio::time::timeout;

    use crate::{EngineConfig, ExecutorBudget, WorldKind, world};

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn staged_host_uses_independent_roots_and_waits_for_the_first_tick()
    -> Result<(), Box<dyn std::error::Error>> {
        let root = tempfile::tempdir()?;
        let paths = ServerPaths {
            config: root.path().join("settings"),
            data: root.path().join("lists"),
            world: root.path().join("terrain"),
            logs: root.path().join("output"),
        };
        let settings = EngineConfig {
            online_mode: false,
            ..Default::default()
        };
        let (basic, advanced) = settings.settings()?;
        let mut config = paths.load_config();
        config.basic = basic;
        config.advanced = advanced;
        config.telemetry.enabled = false;
        assert!(paths.config.join("pumpkin.toml").is_file());
        drop(paths.file_logger(
            tracing::level_filters::LevelFilter::INFO,
            "server.log".into(),
        )?);
        assert!(paths.logs.join("server.log").is_file());
        let budget = ExecutorBudget {
            generation: 2,
            ..Default::default()
        }
        .for_server();
        let prepared = PreparedServer::new(
            config,
            paths.clone(),
            Some(budget),
            Default::default(),
            Vec::new(),
        )?;
        assert!(paths.data.join("ops.json").is_file());
        assert!(!paths.world.exists());
        world::prepare(&paths.world, &Default::default(), WorldKind::Void)?;
        let server = prepared.load_worlds().await?;
        assert_eq!(server.executor_budget(), Some(budget));
        let level = Arc::downgrade(&server.worlds.load()[0].level);
        let instance = PumpkinServer::bind(server, false).await?;
        assert_eq!(instance.server.tick_count.load(Ordering::Acquire), 0);
        let ready = instance.start_ticker(TickHooks::default())?;
        assert!(matches!(
            instance.start_ticker(TickHooks::default()),
            Err(ServerSetupError::TickerStarted)
        ));
        timeout(Duration::from_secs(5), ready.wait()).await??;
        assert!(instance.server.tick_count.load(Ordering::Acquire) > 0);
        instance.server.stop();
        instance.server.stop();
        instance.server.shutdown_result().await?;
        drop(instance);
        // A level retained by its world portal would also retain the worker pools.
        timeout(Duration::from_secs(5), async {
            while level.strong_count() != 0 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await?;
        Ok(())
    }
}
