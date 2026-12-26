//! Keep the exact incoming generation pinned from sizing through publication.
//! Only ciphertext that didn't fit is staged on the installation disk.

use std::{
    fs::File,
    io::{self, ErrorKind, Read, Seek, Write},
    path::Path,
};

use super::{BackupError, Retention, Writer};

#[derive(Default)]
pub(super) struct Spill {
    data: Option<File>,
    objects: Vec<(String, usize)>,
    full: bool,
}

fn full(error: &BackupError) -> bool {
    matches!(error, BackupError::Io(e) if matches!(e.kind(), ErrorKind::StorageFull | ErrorKind::QuotaExceeded))
}

impl Writer<'_> {
    pub(super) fn write_or_count(&mut self, id: &str, bytes: &[u8]) -> Result<(), BackupError> {
        let size = bytes.len() as u64;
        if self.counted == 0 && self.check_limit(size).is_ok() {
            match self.repo.put_object(id, bytes) {
                Ok(created) => {
                    self.created.push(created);
                    self.added += size;
                    return Ok(());
                }
                Err(error) if self.policy.is_some() && full(&error) => self.spill.full = true,
                Err(error) => return Err(error),
            }
        }
        self.counted += size;
        if self.policy.is_some() {
            self.spill
                .push(self.data, id, bytes)
                .map_err(|error| BackupError::Store(Box::new(error.into())))?;
        }
        Ok(())
    }

    pub(super) fn finish_objects(&mut self, at: u64, manifest: u64) -> Result<(), BackupError> {
        let Some(policy) = self.policy else {
            return self.check_limit(manifest);
        };
        let remaining = self.counted.saturating_add(manifest);
        let short = self.limit.map_or(0, |limit| {
            (self.base + self.added + remaining).saturating_sub(limit)
        });
        let disk = if self.spill.full {
            remaining
        } else {
            let stat = rustix::fs::fstatvfs(&*self.repo.folder).map_err(io::Error::from)?;
            remaining.saturating_sub(stat.f_bavail.saturating_mul(stat.f_frsize))
        };
        let needed = short.max(disk);
        if needed > 0 && !self.reclaim(policy, at, needed)? {
            self.check_limit(manifest)?;
            return Err(io::Error::from(ErrorKind::StorageFull).into());
        }
        if let Some(mut pending) = self.spill.data.take() {
            pending.rewind()?;
            for (id, size) in self.spill.objects.drain(..) {
                let mut bytes = vec![0; size];
                pending.read_exact(&mut bytes)?;
                // A retried world may have superseded a staged chunk.
                if !self.referenced.contains_key(&id) {
                    continue;
                }
                if blake3::hash(&bytes).to_hex().as_str() != id {
                    return Err(BackupError::DamagedSource("staged backup object".into()));
                }
                self.created.push(self.repo.put_object(&id, &bytes)?);
            }
        }
        Ok(())
    }

    fn reclaim(&self, policy: &Retention, at: u64, needed: u64) -> Result<bool, BackupError> {
        let inventory = self.repo.inventory_locked()?;
        let plan = inventory.plan_for(policy, None, Some(at), &self.referenced);
        if plan.removed.is_empty() || !plan.unreadable.is_empty() || plan.bytes_freed < needed {
            return Ok(false);
        }
        let report = self
            .repo
            .delete_locked(policy, &self.referenced, |manifests| {
                manifests
                    .iter()
                    .filter(|m| !plan.removed.iter().any(|g| g.id == m.id))
                    .map(|m| m.id.as_str())
                    .collect()
            })?;
        Ok(report.bytes_freed >= needed)
    }
}

impl Spill {
    pub(super) fn position(&self) -> usize {
        self.objects.len()
    }

    pub(super) fn rollback(&mut self, position: usize, counted: u64) -> io::Result<()> {
        if let Some(data) = &mut self.data {
            data.set_len(counted)?;
            data.seek(io::SeekFrom::Start(counted))?;
        }
        self.objects.truncate(position);
        Ok(())
    }

    fn push(&mut self, data: &Path, id: &str, bytes: &[u8]) -> io::Result<()> {
        let file = match &mut self.data {
            Some(file) => file,
            None => self.data.insert(tempfile::tempfile_in(data)?),
        };
        file.write_all(bytes)?;
        self.objects.push((id.to_owned(), bytes.len()));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_repository_space_errors_allow_reclamation() {
        let io = |kind| BackupError::Io(io::Error::from(kind));
        assert!(full(&io(ErrorKind::StorageFull)));
        assert!(full(&io(ErrorKind::QuotaExceeded)));
        assert!(!full(&io(ErrorKind::PermissionDenied)));
    }
}
