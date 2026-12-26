//! Offline recovery. No live installation is opened or modified while the
//! replacement is being built.

use std::{
    fs::{self, File},
    io::{self, BufReader, Seek, Write},
    path::Path,
    time::Instant,
};

use super::{
    BackupError, Body, Entry, Kind, Manifest, RecoveryKey, Repository, RestoreReport, blob_name,
    source, world_of,
};
use crate::{
    Storage, Store, WriteTransaction,
    backup::{Erasure, ErasureKey, REPLAY},
};

#[cfg(unix)]
mod staging;

impl Repository {
    /// Restore a generation (the newest when `id` is absent) into an empty or
    /// absent directory. Check and sync the private copy before replacing the
    /// target in a single rename. A failed build never changes the target.
    pub fn restore(
        &self,
        id: Option<&str>,
        key: &RecoveryKey,
        target: &Path,
    ) -> Result<RestoreReport, BackupError> {
        self.restore_with_options(id, key, target, false)
    }

    /// Allow a deliberate recovery from a repository with no verifiable list.
    pub fn restore_with_options(
        &self,
        id: Option<&str>,
        key: &RecoveryKey,
        target: &Path,
        allow_missing_erasures: bool,
    ) -> Result<RestoreReport, BackupError> {
        let started = Instant::now();
        // Keep every referenced object and the selected generation in place
        // from the first inventory read until publication.
        let _repository = self.read_lock()?;
        if std::path::absolute(target)?.starts_with(std::path::absolute(self.root())?) {
            return Err(BackupError::TargetInRepository);
        }
        let (manifest, unreadable) = match id {
            Some(id) => (self.requested(id)?, self.complete()?.1),
            None => self.latest_locked()?,
        };
        let body = self.open_body(&manifest, key)?;
        let erasure_key = body.erasure_key.as_deref().and_then(ErasureKey::parse);
        let decisions = erasure_key
            .as_ref()
            .ok_or(BackupError::ErasureList)
            .and_then(|host| {
                self.decisions(
                    &manifest.id,
                    key,
                    host,
                    body.erasure_repository.as_deref(),
                    false,
                )
            });
        let (decisions, warning) = match decisions {
            Ok(decisions) => (decisions, None),
            Err(_) if allow_missing_erasures => {
                // A prepared decision may still be unsettled. Keep every
                // authenticated decision in the last published list.
                let known = erasure_key
                    .as_ref()
                    .and_then(|host| {
                        self.decisions(
                            &manifest.id,
                            key,
                            host,
                            body.erasure_repository.as_deref(),
                            true,
                        )
                        .ok()
                    })
                    .unwrap_or_default();
                (known, Some(
                    "Erasure list unavailable or incomplete. Erased data may be present. Reconcile deletions before allowing access. This installation cannot update the source repository.".to_owned()
                ))
            }
            Err(_) => return Err(BackupError::ErasureList),
        };
        if !exists {
            create_private_dir(target)?;
        }
        let mut report = staging::install(target, |private| {
            self.restore_into(
                &manifest,
                &body,
                private,
                erasure_key.as_ref(),
                &decisions,
                warning.is_some(),
            )
        })?;
        report.erasure_warning = warning;
        report.unreadable = unreadable;
        report.elapsed_ms = started.elapsed().as_millis() as u64;
        Ok(report)
    }

    fn restore_into(
        &self,
        manifest: &Manifest,
        body: &Body,
        target: &Path,
        erasure_key: Option<&ErasureKey>,
        decisions: &[(String, Erasure)],
        unverified: bool,
    ) -> Result<RestoreReport, BackupError> {
        let objects = manifest
            .objects
            .iter()
            .map(|o| (o.id.as_str(), o))
            .collect();
        let (worlds, mut problems) = self.check_worlds(&objects, body);
        if !problems.is_empty() {
            return Err(BackupError::Damaged(problems));
        }
        let mut report = RestoreReport {
            generation: manifest.id.clone(),
            erasures_staged: 0,
            erasure_warning: None,
            created_at: manifest.created_at,
            files: 0,
            bytes: 0,
            store: body.store,
            worlds,
            unreadable: Vec::new(),
            elapsed_ms: 0,
        };
        let mut dump = None;
        for entry in &body.entries {
            // These node records can be newer than the store. Authenticate
            // their contents too, but let the node rebuild them on startup.
            let omit = source::edge_cache(&entry.path)
                || entry.kind == Kind::File
                    && (source::node_dir(&entry.path, "cursor.json")
                        || source::node_dir(&entry.path, "restored"));
            let mut file = match entry.kind {
                Kind::Directory => {
                    let directory = target.join(safe_relative(&entry.path)?);
                    private_directory(&directory)?;
                    if source::node_dir(&entry.path, "instances") {
                        let mut marker = private_file(&directory.with_file_name("restored"))?;
                        marker.write_all(manifest.id.as_bytes())?;
                        marker.sync_all()?;
                    }
                    continue;
                }
                Kind::Store if dump.is_none() => Some(tempfile::tempfile_in(target)?),
                Kind::Store => return Err(damaged("duplicate store snapshot")),
                Kind::File if omit => None,
                Kind::File => {
                    let destination = target.join(safe_relative(&entry.path)?);
                    Some(private_file(&destination)?)
                }
            };
            let mut hash = blake3::Hasher::new();
            let mut failed = false;
            for chunk in &entry.chunks {
                match self.chunk_plain(&objects, chunk) {
                    Ok(plain) => {
                        hash.update(&plain);
                        if let Some(file) = &mut file {
                            file.write_all(&plain)?;
                            report.bytes += plain.len() as u64;
                        }
                    }
                    Err(problem) => {
                        problems.push(problem);
                        failed = true;
                        break;
                    }
                }
            }
            if failed {
                continue;
            }
            if hash.finalize().to_hex().as_str() != entry.digest {
                problems.push("file content digest mismatch".into());
                continue;
            }
            if blob_name(&entry.path).is_some_and(|name| name != entry.digest) {
                problems.push("blob digest mismatch".into());
            }
            if let Some(mut file) = file {
                if entry.kind == Kind::Store {
                    file.rewind()?;
                    dump = Some(file);
                } else {
                    finish_file(file, entry)?;
                    report.files += 1;
                }
            }
        }
        if !problems.is_empty() {
            return Err(BackupError::Damaged(problems));
        }
        let dump = dump.ok_or_else(|| damaged("missing store snapshot"))?;
        let (store, summary) = Store::import_snapshot(target, BufReader::new(dump))?;
        if summary != body.store {
            return Err(damaged("store snapshot counts differ from the manifest"));
        }
        if let Some(key) = erasure_key {
            key.install(target)?;
        }
        if unverified {
            store.quarantine_repository(self)?;
        }
        if !decisions.is_empty() {
            store.write(|tx| {
                for (id, decision) in decisions {
                    tx.put(REPLAY, id, decision, Some(0))?;
                    report.erasures_staged += 1;
                }
                Ok(())
            })?;
        }
        store.suspend_backups()?;
        drop(store);
        File::open(target.join(crate::DATABASE))?.sync_all()?;
        for world in body.entries.iter().filter_map(world_of) {
            rebuild_world(target, body, world)?;
        }
        sync_directories(target)?;
        Ok(report)
    }
}

fn damaged(reason: &str) -> BackupError {
    BackupError::Damaged(vec![reason.to_owned()])
}

fn safe_relative(path: &str) -> Result<&Path, BackupError> {
    let relative = Path::new(path);
    if path.is_empty()
        || !relative
            .components()
            .all(|c| matches!(c, std::path::Component::Normal(_)))
    {
        return Err(damaged("unsafe path in the backup"));
    }
    Ok(relative)
}

fn private_directory(path: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.recursive(true).create(path)
}

fn private_file(path: &Path) -> io::Result<File> {
    let mut options = File::options();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.read(true).write(true).create_new(true).open(path)
}

// Read back the finished file, including the live copy of each world file.
// The manifest's checkpoint digest was checked over these exact entries.
fn finish_file(mut file: File, entry: &Entry) -> Result<(), BackupError> {
    #[cfg(unix)]
    if entry.mode.is_some_and(|mode| mode & 0o100 != 0) {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(0o700))?;
    }
    file.sync_all()?;
    file.rewind()?;
    let mut hash = blake3::Hasher::new();
    hash.update_reader(file)?;
    if hash.finalize().to_hex().as_str() != entry.digest {
        return Err(damaged("restored file content digest mismatch"));
    }
    Ok(())
}

fn rebuild_world(target: &Path, body: &Body, world: &str) -> Result<(), BackupError> {
    let live = target.join(safe_relative(world)?);
    let current = fs::read_to_string(live.join(".atoll/CURRENT"))?;
    let digest = source::current_checkpoint(&current)
        .ok_or_else(|| damaged("invalid world checkpoint manifest"))?;
    let prefix = format!("{world}/.atoll/checkpoints/{digest}/");
    for entry in &body.entries {
        let Some(path) = entry.path.strip_prefix(&prefix) else {
            continue;
        };
        let relative = safe_relative(path)?;
        if relative.starts_with(".atoll") {
            return Err(damaged("checkpoint contains reserved world metadata"));
        }
        let destination = live.join(relative);
        if entry.kind == Kind::Directory {
            private_directory(&destination)?;
        } else {
            let mut source = File::open(target.join(safe_relative(&entry.path)?))?;
            let mut copy = private_file(&destination)?;
            io::copy(&mut source, &mut copy)?;
            finish_file(copy, entry)?;
        }
    }
    Ok(())
}

fn sync_directories(path: &Path) -> io::Result<()> {
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            sync_directories(&entry.path())?;
        }
    }
    File::open(path)?.sync_all()
}

#[cfg(not(unix))]
mod staging {
    use super::*;

    pub(super) fn install<T>(
        _: &Path,
        _: impl FnOnce(&Path) -> Result<T, BackupError>,
    ) -> Result<T, BackupError> {
        Err(io::Error::other("this platform cannot atomically replace an empty directory").into())
    }
}
