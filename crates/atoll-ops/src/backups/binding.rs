//! Configuration and repository leases are taken in that order. Never wait
//! for either from a database transaction. A scheduler run cannot straddle
//! a change of destination, even when two hosts drive the loop concurrently.

use std::{fs::File, path::Path};

use atoll_store::Record;

use super::*;

const BINDING: Table<(), Binding> = Table::new("backup.binding", 1);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Target {
    revision: u64,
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
    match setup {
        Setup::Create => Repository::create(path, &recipient, id).map(drop),
        Setup::Upgrade => Repository::open(path).and_then(|repo| {
            repo.check(&recipient, repo.id())?;
            repo.identify(id)
        }),
    }
    .map_err(|e| backup_error(&e))?;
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
        Ok(())
    })?;
    Ok(())
}
