//! One compare-and-set point per network. The active index never contains
//! file bytes. Keep exact old file sets for readers draining a generation.
use std::collections::{BTreeMap, BTreeSet, HashSet};

use atoll_types::NetworkId;
use serde::{Deserialize, Serialize};

use crate::{BlobId, Error, ReadTransaction, Result, Table, WriteTransaction, WriteTx};

/// One network's installed providers, including switched-off parts.
pub const SETS: Table<NetworkId, InstalledSet> = Table::new("parts.sets", 1);
/// Files retained for an exact release. Keys include the network and digest
/// of the computed lock, which covers all dependency pins.
pub const FILES: Table<(NetworkId, BlobId), BTreeMap<String, BlobId>> =
    Table::new("parts.files", 1);
/// Durable notice for consumers to refresh their snapshot.
pub const CHANGED: &str = "parts.changed";
/// Last consumed outbox position per provider. Starting at the activation
/// notice excludes historical events, even if the host stops before the
/// worker observes the installation.
pub const CURSORS: Table<(NetworkId, String), u64> = Table::new("parts.cursor", 1);

/// Never delete an empty set. Its generation fences old plans and callers.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct InstalledSet {
    /// Monotonic across switches, including retirement and reinstall.
    pub generation: u64,
    /// Permanent part ID to one selected release.
    pub parts: BTreeMap<String, InstalledPart>,
}

/// Exact selection made when the consumer's lock was computed.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DependencyPin {
    /// Resolved semantic version of the provider.
    pub version: String,
    /// Digest of its lock, including transitive dependencies.
    pub release: BlobId,
}

/// Metadata needed to list a release or check a grant without opening blobs.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct InstalledPart {
    /// Exact semantic version.
    pub version: String,
    /// Switched off parts keep their pins, entries and state.
    pub enabled: bool,
    /// BLAKE3 of the canonical lock.
    pub release: BlobId,
    /// Verified repository and full commit. Absent for a folder upload.
    pub git: Option<(String, String)>,
    /// Opaque approving account ID. Empty after erasure, denying all grants.
    pub issuer: String,
    /// Approved rights ceiling.
    pub grants: BTreeSet<String>,
    /// Public export name to its kind and checked file digest.
    pub exports: BTreeMap<String, (String, BlobId)>,
    /// Actual providers, including stand-ins. Only unresolved previews
    /// have no pin. Switching off a consumer retains the original selection.
    pub requires: BTreeMap<String, Option<DependencyPin>>,
    /// Operator choices by recipe ID, then step ID. Never edit the folder.
    pub choices: BTreeMap<String, BTreeMap<String, String>>,
}

/// The event carries no source, account or data from the installed part.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct Changed {
    /// Network that switched.
    pub network: NetworkId,
    /// New generation, for stale readers to detect a missed notice.
    pub generation: u64,
}

/// Switch the entire set in the same writer as the audit and receipt.
pub fn save(tx: &mut WriteTx, network: NetworkId, set: &InstalledSet, expected: u64) -> Result<()> {
    let current = tx.get(SETS, &network)?;
    let previous = current.as_ref().map_or(0, |row| row.value.generation);
    if previous.checked_add(1).ok_or(Error::Exhausted)? != set.generation {
        return Err(Error::Conflict {
            expected: set.generation.saturating_sub(1),
            actual: previous,
        });
    }
    tx.put(SETS, &network, set, Some(expected))?;
    let position = tx.append(
        CHANGED,
        Changed {
            network,
            generation: set.generation,
        },
    )?;
    for (id, part) in &set.parts {
        let prior = current.as_ref().and_then(|row| row.value.parts.get(id));
        if part.enabled && prior.is_none_or(|old| !old.enabled) {
            tx.put(CURSORS, &(network, id.clone()), &position, None)?;
        }
    }
    if let Some(old) = current {
        for id in old.value.parts.into_keys() {
            if !set.parts.contains_key(&id) {
                tx.delete(CURSORS, &(network, id), None)?;
            }
        }
    }
    Ok(())
}

/// Include in the shared blob sweep. Retirement must not break an existing
/// consumer or a retained release.
pub fn roots(tx: &impl ReadTransaction, live: &mut HashSet<BlobId>) -> Result<()> {
    tx.visit(FILES, |_, row| {
        live.extend(row.value.into_values());
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Storage, Store};

    #[test]
    fn activation_skips_history_but_an_update_keeps_pending_work() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::open(dir.path())?;
        let network = NetworkId::generate();
        let key = (network, "garden.events".to_owned());
        let mut set = InstalledSet {
            generation: 1,
            ..Default::default()
        };
        set.parts.insert(
            key.1.clone(),
            InstalledPart {
                enabled: true,
                version: "1.0.0".into(),
                release: BlobId::digest(b"release"),
                issuer: "reviewer".into(),
                grants: Default::default(),
                exports: Default::default(),
                choices: Default::default(),
                requires: Default::default(),
                git: None,
            },
        );
        store.write(|tx| {
            tx.append("past.event", ())?;
            save(tx, network, &set, 0)?;
            assert_eq!(tx.get(CURSORS, &key)?.unwrap().value, 2);
            tx.append("new.event", ())?;
            let version = tx.get(SETS, &network)?.unwrap().version;
            set.generation += 1;
            save(tx, network, &set, version)?;
            assert_eq!(tx.get(CURSORS, &key)?.unwrap().value, 2);
            Ok(())
        })
    }

    #[test]
    fn failure_after_switch_and_stale_generation_cannot_publish() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let network = NetworkId::generate();
        let initial = InstalledSet {
            generation: 1,
            ..Default::default()
        };
        {
            let store = Store::open(dir.path())?;
            store.write(|tx| save(tx, network, &initial, 0))?;
            let next = InstalledSet {
                generation: 2,
                ..Default::default()
            };
            let result: Result<()> = store.write(|tx| {
                let row = tx.get(SETS, &network)?.unwrap();
                save(tx, network, &next, row.version)?;
                Err(Error::Io(std::io::ErrorKind::StorageFull.into()))
            });
            assert!(result.is_err());
        }
        let store = Store::open(dir.path())?;
        let current = store.read(|tx| tx.get(SETS, &network))?.unwrap();
        assert_eq!(current.value.generation, 1);
        assert!(
            store
                .write(|tx| save(tx, network, &initial, current.version))
                .is_err()
        );
        assert_eq!(store.read(|tx| tx.outbox_tail())?, 1);
        Ok(())
    }
}
