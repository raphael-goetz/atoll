//! Configuration and repository leases are taken in that order. Never wait
//! for either from a database transaction. A scheduler run cannot straddle
//! a change of destination, even when two hosts drive the loop concurrently.

use std::{fs::File, path::Path};

use atoll_store::Record;

use super::*;

pub(super) const SUSPENDED: &str = "Backups, retention and privacy expiry are suspended after restore. Review and apply backup.configure to reattach a repository";

pub(super) fn suspended(tx: &impl ReadTransaction) -> atoll_store::Result<bool> {
    Ok(tx.get(atoll_store::backup::SUSPENDED, &())?.is_some())
}

const BINDING: Table<(), Binding> = Table::new("backup.binding", 1);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Target {
    pub(super) revision: u64,
    pub(super) id: String,
    recipient: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Binding {
    target: Target,
    // Creation is durable work. Only a new path may be initialized from
    // scratch. An empty mount point is never enough to resume a legacy upgrade.
    pending: Option<Setup>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
enum Setup {
    Create,
    Upgrade,
}

pub(super) fn guard(store: &Store) -> Result<File, ApiError> {
    let dir =
        File::open(store.data_dir()).map_err(|_| unavailable("Cannot lock backup settings"))?;
    dir.try_lock()
        .map_err(|_| unavailable("A backup or settings change is running. Try again"))?;
    Ok(dir)
}

fn changed() -> ApiError {
    ApiError::new(
        ErrorCode::Conflict,
        "The backup repository changed. Check its mount and plan again",
    )
}

pub(super) fn current(tx: &impl ReadTransaction) -> atoll_store::Result<Option<Target>> {
    Ok(tx.get(BINDING, &())?.map(|row| row.value.target))
}

pub(super) fn checked(tx: &impl ReadTransaction) -> Result<(BackupConfig, Target), ApiError> {
    if suspended(tx)? {
        return Err(unavailable(SUSPENDED));
    }
    let row = tx.get(CONFIG, &())?.ok_or_else(not_configured)?;
    let binding = tx
        .get(BINDING, &())?
        .ok_or_else(|| unavailable("Backup setup is pending"))?
        .value;
    if binding.pending.is_some() {
        return Err(unavailable("Backup setup is pending"));
    }
    binding.target.matches(&row)?;
    Ok((row.value, binding.target))
}

impl Target {
    // An operator may have copied a repository to a different directory.
    // Cleaning that copy cannot settle an obligation at the old location.
    pub(super) fn location(&self, config: &BackupConfig) -> String {
        let path: PathBuf = Path::new(&config.repository).components().collect();
        let mut hash = blake3::Hasher::new();
        hash.update(self.id.as_bytes());
        hash.update(path.as_os_str().as_encoded_bytes());
        hash.finalize().to_hex().to_string()
    }

    fn matches(&self, config: &Record<BackupConfig>) -> Result<(), ApiError> {
        if self.revision != config.version || self.recipient != config.value.recipient {
            return Err(changed());
        }
        Ok(())
    }

    pub(super) fn open(&self, config: &BackupConfig) -> Result<Repository, BackupError> {
        let repo = Repository::open(&config.repository)?;
        repo.check(&self.recipient.parse()?, Some(&self.id))?;
        Ok(repo)
    }

    pub(super) fn check_result(&self, tx: &impl ReadTransaction) -> Result<(), ApiError> {
        self.matches(&tx.get(CONFIG, &())?.ok_or_else(not_configured)?)?;
        if current(tx)?.as_ref() != Some(self) {
            return Err(changed());
        }
        Ok(())
    }
}

/// Keep old configuration rows readable. A separate table pins their
/// revision, so migrating a legacy installation does not edit its settings.
pub(super) fn bind(
    tx: &mut WriteTx,
    config: &BackupConfig,
    revision: u64,
    existing: Option<&str>,
    create: bool,
) -> Result<Target, ApiError> {
    let (id, pending) = match existing {
        Some(id) => (id.to_owned(), None),
        None => (
            Repository::new_id().map_err(|e| backup_error(&e))?,
            Some(if create {
                Setup::Create
            } else {
                Setup::Upgrade
            }),
        ),
    };
    let target = Target {
        revision,
        id,
        recipient: config.recipient.clone(),
    };
    tx.put(
        BINDING,
        &(),
        &Binding {
            target: target.clone(),
            pending,
        },
        None,
    )?;
    Ok(target)
}

/// Under the installation lease, finish only the exact work committed by
/// Configure. A crash after the marker rename is safe to retry.
pub(super) fn activate(store: &Store) -> Result<(), ApiError> {
    let (config, binding) = store.read(|tx| Ok((tx.get(CONFIG, &())?, tx.get(BINDING, &())?)))?;
    let Some(config) = config else { return Ok(()) };
    let binding = match binding {
        Some(row) => row.value,
        None => {
            // Previous versions had only the public key. Adopt an existing
            // repository once, never an empty replacement mount.
            let repo = Repository::open(&config.value.repository).map_err(|e| backup_error(&e))?;
            repo.check(
                &config
                    .value
                    .recipient
                    .parse()
                    .map_err(|e| backup_error(&e))?,
                repo.id(),
            )
            .map_err(|e| backup_error(&e))?;
            let target = store.write(|tx| {
                let target = bind(tx, &config.value, config.version, repo.id(), false)?;
                let mut state = tx.get(STATUS, &())?.map(|r| r.value).unwrap_or_default();
                state.cancel_requests();
                tx.put(STATUS, &(), &state, None)?;
                Ok(target)
            })?;
            Binding {
                target,
                pending: repo.id().is_none().then_some(Setup::Upgrade),
            }
        }
    };
    binding.target.matches(&config)?;
    let Some(setup) = binding.pending else {
        return Ok(());
    };
    let recipient = binding
        .target
        .recipient
        .parse()
        .map_err(|e| backup_error(&e))?;
    let path = Path::new(&config.value.repository);
    let id = &binding.target.id;
    let active = match setup {
        Setup::Create => Repository::create(path, &recipient, id),
        Setup::Upgrade => Repository::open(path).and_then(|repo| {
            repo.check(&recipient, repo.id())?;
            repo.identify(id)?;
            Ok(repo)
        }),
    }
    .map_err(|e| refused(&e))?;
    let _lease = active.read_lock().map_err(|e| backup_error(&e))?;
    store.write(|tx| {
        binding.target.check_result(tx)?;
        tx.put(
            BINDING,
            &(),
            &Binding {
                pending: None,
                ..binding
            },
            None,
        )?;
        // What stood in the way of a new folder is over.
        if matches!(setup, Setup::Create)
            && let Some(row) = tx.get(STATUS, &())?
            && row.value.last_failure.is_some()
        {
            let mut state = row.value;
            state.last_failure = None;
            tx.put(STATUS, &(), &state, None)?;
        }
        Ok(())
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use atoll_store::backup::RecoveryKey;

    #[cfg(unix)]
    #[test]
    fn a_settings_transaction_uses_only_the_prepared_paths() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::open(root.path().join("data")).unwrap();
        let key = RecoveryKey::generate().unwrap();
        let path = root.path().join("old");
        let repo = Repository::init(&path, &key.recipient()).unwrap();
        let config = BackupConfig {
            repository: path.to_str().unwrap().into(),
            recipient: key.recipient().to_string(),
            interval_minutes: 15,
            retention: Retention::default(),
            enabled: true,
        };
        store
            .write(|tx| {
                let revision = tx.put(CONFIG, &(), &config, None)?;
                bind(tx, &config, revision, repo.id(), false)?;
                Ok(())
            })
            .unwrap();
        let next = root.path().join("next");
        let input = BackupConfig {
            repository: next.to_str().unwrap().into(),
            ..config.clone()
        };
        let ctx = Context::local().with_service(Staged::read(&input, Some(&config)));
        // A filesystem lookup now would make this look like the old repository.
        std::os::unix::fs::symlink(&path, &next).unwrap();
        store
            .write(|tx| {
                let preview = Configure.preview(&ctx, &input, tx)?;
                assert!(
                    preview
                        .impact
                        .approvals
                        .iter()
                        .any(|a| a == "ops.production")
                );
                Configure.apply(&ctx, input, tx)?;
                Ok(())
            })
            .unwrap();
        // Activation outside the transaction still refuses the changed path.
        assert!(activate(&store).is_err());
        assert_eq!(Repository::open(path).unwrap().id(), repo.id());
    }

    #[test]
    fn only_the_current_worker_can_acknowledge_an_erasure() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::open(root.path().join("data")).unwrap();
        let key = RecoveryKey::generate().unwrap();
        let install = |name| {
            let path = root.path().join(name);
            let repo = Repository::init(&path, &key.recipient()).unwrap();
            let config = BackupConfig {
                repository: path.to_str().unwrap().into(),
                recipient: key.recipient().to_string(),
                interval_minutes: 15,
                retention: Retention::default(),
                enabled: true,
            };
            store
                .write(|tx| {
                    let revision = tx.put(CONFIG, &(), &config, None)?;
                    Ok(bind(tx, &config, revision, repo.id(), false)?)
                })
                .unwrap()
        };
        let first = install("first");
        let worker = guard(&store).unwrap();
        assert!(tick(&store, 100).is_err());
        assert!(guard(&store).is_err());
        drop(worker);

        let second = install("second");
        let acknowledge = |target| {
            update(&store, target, |state| {
                state.expired_revision = 7;
                Some(json!({"action": "prune"}))
            })
        };
        assert!(acknowledge(&first).is_err());
        assert!(store.read(|tx| tx.get(STATUS, &())).unwrap().is_none());
        acknowledge(&second).unwrap();
        assert_eq!(
            store
                .read(|tx| tx.get(STATUS, &()))
                .unwrap()
                .unwrap()
                .value
                .expired_revision,
            7
        );
    }
}
