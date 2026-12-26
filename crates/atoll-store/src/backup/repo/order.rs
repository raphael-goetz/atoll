//! A publication sequence orders manifests. The snapshot's high water mark
//! in the erasure table separately orders it against deletion decisions.

use std::collections::{BTreeSet, HashMap};

use super::{BackupError, Expiry, Manifest, Repository, Retention, directory, slots};

impl Repository {
    pub(super) fn verified_survivor(&self, manifest: &Manifest) -> bool {
        !manifest.objects.is_empty()
            && manifest
                .objects
                .iter()
                .all(|o| self.check_object(o).is_ok())
    }

    // Do not read object contents for a no-op. If a candidate fails,
    // start over with its predecessor eligible for the vacant slot.
    pub(super) fn candidates(
        &self,
        policy: &Retention,
        expiry: Option<Expiry>,
        incoming: Option<u64>,
        approved: Option<&BTreeSet<String>>,
    ) -> Result<(Vec<Manifest>, Vec<String>), BackupError> {
        let (mut manifests, mut unreadable) = self.complete()?;
        let mut checked = BTreeSet::new();
        loop {
            let slots = slots(&manifests, policy, expiry, incoming);
            if !manifests.iter().any(|m| {
                !slots.contains(m.id.as_str()) && approved.is_none_or(|ids| ids.contains(&m.id))
            }) {
                break;
            }
            let mut damaged = BTreeSet::new();
            for manifest in &manifests {
                if slots.contains(manifest.id.as_str())
                    && checked.insert(manifest.id.clone())
                    && !self.intact_for_retention(manifest)
                {
                    damaged.insert(manifest.id.clone());
                }
            }
            if damaged.is_empty() {
                break;
            }
            manifests.retain(|m| !damaged.contains(&m.id));
            unreadable.extend(damaged.into_iter().map(|id| format!("{id}.json")));
        }
        unreadable.sort_unstable();
        Ok((manifests, unreadable))
    }

    fn intact_for_retention(&self, manifest: &Manifest) -> bool {
        !manifest.objects.is_empty()
            && manifest
                .objects
                .iter()
                .all(|object| self.intact_object(&object.id, object.size).unwrap_or(false))
    }

    // Retention must assign each slot from intact generations only. Hash a
    // shared object once per lease, including its declared length in the key.
    pub(super) fn verified(&self) -> Result<(Vec<Manifest>, Vec<String>), BackupError> {
        let (mut manifests, mut unreadable) = self.readable()?;
        let mut checked = HashMap::new();
        manifests.retain(|manifest| {
            let sound = !manifest.objects.is_empty()
                && manifest.objects.iter().all(|object| {
                    let key = (object.id.clone(), object.size);
                    *checked.entry(key).or_insert_with(|| {
                        self.intact_object(&object.id, object.size).unwrap_or(false)
                    })
                });
            if !sound {
                unreadable.push(format!("{}.json", manifest.id));
            }
            sound
        });
        unreadable.sort_unstable();
        Ok((manifests, unreadable))
    }

    pub(super) fn complete(&self) -> Result<(Vec<Manifest>, Vec<String>), BackupError> {
        let (mut manifests, mut unreadable) = self.readable()?;
        // Never allow a manifest without all its objects to become the
        // replacement for an older generation in the same retention slot.
        let objects = self.objects()?;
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
