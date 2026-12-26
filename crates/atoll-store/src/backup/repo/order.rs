//! A publication sequence orders manifests. The snapshot's high water mark
//! in the erasure table separately orders it against deletion decisions.

use super::{BackupError, Manifest, Repository, directory};

impl Repository {
    pub(super) fn verified_survivor(&self, manifest: &Manifest) -> bool {
        !manifest.objects.is_empty()
            && manifest
                .objects
                .iter()
                .all(|o| self.check_object(o).is_ok())
    }

    pub(super) fn complete(&self) -> Result<(Vec<Manifest>, Vec<String>), BackupError> {
        let (mut manifests, mut unreadable) = self.readable()?;
        // Never allow a manifest without all its objects to become the
        // replacement for an older generation in the same retention slot.
        let objects = directory::child(&self.folder, "objects", false)?;
        manifests.retain(|manifest| {
            let present = !manifest.objects.is_empty()
                && manifest.objects.iter().all(|o| {
                    directory::child(&objects, &o.id[..2], false)
                        .and_then(|dir| {
                            self.require_owned(&dir)?;
                            directory::open_file(&dir, o.id[2..].as_ref())
                        })
                        .and_then(|f| f.metadata())
                        .is_ok_and(|m| m.len() == o.size)
                });
            if !present {
                unreadable.push(format!("{}.json", manifest.id));
            }
            present
        });
        unreadable.sort_unstable();
        Ok((manifests, unreadable))
    }
}
