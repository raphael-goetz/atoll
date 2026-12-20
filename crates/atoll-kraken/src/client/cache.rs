//! Single-owner restart cache. Only the two committed slots are roots. Blobs
//! staged before an interrupted switch are reclaimed on the next installation.

use std::{
    collections::{HashMap, HashSet},
    path::Path,
    sync::Arc,
    time::Duration,
};

use atoll_store::{BlobId, ReadTransaction, Storage, Store, Table, WriteTransaction};
use serde::{Deserialize, Serialize};

use crate::{
    Result,
    distribution::{Cursor, Snapshot},
    schema::invalid,
};

/// An isolated disk cache for one consumer and environment. Use a dedicated
/// directory per subscription. All methods that touch disk are blocking.
///
/// The newest and previous verified manifests share immutable artifact blobs.
/// A single redb commit replaces both pointers after all bytes are durable.
/// Running matches retain their own in-memory pins independently of these slots.
pub struct Cache {
    store: Store,
    max_bytes: u64,
    needs_gc: bool,
}

#[derive(Serialize, Deserialize)]
struct Pin {
    cursor: Cursor,
    manifest: BlobId,
    artifacts: Vec<BlobId>,
    bytes: u64,
}

type Slots = [Option<Pin>; 2];
const ACTIVE: Table<(), Slots> = Table::new("kraken.cache.active", 1);
const MAX_BLOB_BYTES: u64 = 256 * 1024 * 1024;

fn distinct_artifacts(snapshot: &Snapshot) -> Vec<BlobId> {
    let mut seen = HashSet::new();
    snapshot
        .artifact_ids()
        .filter(|id| seen.insert(*id))
        .collect()
}

impl Cache {
    /// Open an exclusive cache under `path/kraken-cache-v1`. Its private blob
    /// directory must never share storage with the publisher.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        Ok(Self {
            store: Store::open(path.as_ref().join("kraken-cache-v1"))?,
            max_bytes: MAX_BLOB_BYTES,
            needs_gc: true,
        })
    }

    /// Limit a complete snapshot, counting the encoded manifest and each
    /// distinct artifact once. Individual blobs remain limited to 256 MiB.
    /// Two such sets and one in-flight installation can coexist during a switch.
    pub fn with_max_bytes(mut self, bytes: u64) -> Self {
        self.max_bytes = bytes;
        self
    }

    /// Configured byte limit for one complete snapshot.
    pub fn max_bytes(&self) -> u64 {
        self.max_bytes
    }

    fn slots(&self) -> Result<Slots> {
        Ok(self
            .store
            .read(|tx| tx.get(ACTIVE, &()))?
            .map_or_else(Slots::default, |row| row.value))
    }

    // A changed authorization scope invalidates both slots even if the
    // replacement snapshot subsequently fails validation or never arrives.
    pub(super) fn invalidate(&mut self) -> Result<()> {
        self.store.write(|tx| {
            tx.delete(ACTIVE, &(), None)?;
            Ok(())
        })?;
        self.needs_gc = true;
        self.collect(&Slots::default())?;
        self.needs_gc = false;
        Ok(())
    }

    pub(super) fn load(&self, digest: BlobId) -> Option<Arc<[u8]>> {
        self.store
            .blobs()
            .clone()
            .with_max_bytes(self.max_bytes.min(MAX_BLOB_BYTES))
            .get(digest)
            .ok()
            .map(Arc::from)
    }

    // Treat a missing, corrupt or incompatible slot as a cache miss. The
    // caller attempts compilation in order and supplies the last working pin
    // on install, so a failed newest slot cannot evict its healthy fallback.
    pub(super) fn candidates(&self) -> Result<Vec<Snapshot>> {
        let mut results = Vec::new();
        for pin in self.slots()?.into_iter().flatten() {
            if pin.bytes <= self.max_bytes
                && let Ok(bytes) = self.store.blobs().get(pin.manifest)
                && let Ok(snapshot) = serde_json::from_slice::<Snapshot>(&bytes)
                && snapshot.cursor == pin.cursor
                && snapshot.verify().is_ok()
                && distinct_artifacts(&snapshot) == pin.artifacts
                && pin
                    .artifacts
                    .iter()
                    .all(|id| self.store.blobs().verify(*id).is_ok())
            {
                results.push(snapshot);
            }
        }
        Ok(results)
    }

    fn collect(&self, slots: &Slots) -> Result<()> {
        let mut live = HashSet::new();
        for pin in slots.iter().flatten() {
            live.insert(pin.manifest);
            live.extend(&pin.artifacts);
        }
        self.store
            .blobs()
            .gc(&live, Duration::ZERO)
            .map_err(atoll_store::Error::from)?;
        Ok(())
    }

    pub(super) fn install(
        &mut self,
        snapshot: &Snapshot,
        artifacts: &HashMap<BlobId, Arc<[u8]>>,
        previous: Option<Cursor>,
    ) -> Result<()> {
        self.replace(snapshot, artifacts, previous, || {})
    }

    fn replace(
        &mut self,
        snapshot: &Snapshot,
        artifacts: &HashMap<BlobId, Arc<[u8]>>,
        previous: Option<Cursor>,
        mut checkpoint: impl FnMut(),
    ) -> Result<()> {
        snapshot.verify()?;
        let encoded = serde_json::to_vec(snapshot).map_err(atoll_store::Error::from)?;
        let mut bytes = encoded.len() as u64;
        let ids = distinct_artifacts(snapshot);
        for id in &ids {
            let data = artifacts
                .get(id)
                .ok_or_else(|| invalid("missing required artifact"))?;
            bytes = bytes.saturating_add(data.len() as u64);
            if BlobId::digest(data) != *id {
                return Err(invalid("artifact digest mismatch"));
            }
        }
        if bytes > self.max_bytes {
            return Err(invalid("snapshot exceeds cache byte limit"));
        }

        let slots = self.slots()?;
        if self.needs_gc {
            self.collect(&slots)?;
        }
        self.needs_gc = true;

        // A retransmit of the active pin must not displace the other slot.
        // On projection changes discard old grants instead of reviving them
        // during an offline fallback.
        let fallback = slots.into_iter().flatten().find(|pin| {
            pin.cursor.projection == snapshot.cursor.projection
                && pin.cursor != snapshot.cursor
                && (previous == Some(pin.cursor) || previous == Some(snapshot.cursor))
        });
        checkpoint();
        for id in &ids {
            self.store
                .blobs()
                .put(&artifacts[id])
                .map_err(atoll_store::Error::from)?;
            checkpoint();
        }
        let manifest = self
            .store
            .blobs()
            .put(&encoded)
            .map_err(atoll_store::Error::from)?;
        checkpoint();
        let active = Pin {
            cursor: snapshot.cursor,
            manifest,
            artifacts: ids,
            bytes,
        };
        let next = [Some(active), fallback];
        self.store.write(|tx| {
            tx.put(ACTIVE, &(), &next, None)?;
            checkpoint();
            Ok(())
        })?;
        checkpoint();

        // A failed sweep cannot undo a durable commit. Retry before permitting
        // another stage so that repeated failures cannot grow the cache.
        self.needs_gc = self.collect(&next).is_err();
        checkpoint();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::{fs, process, thread};

    use atoll_types::{ReleaseId, Timestamp};

    use super::*;
    use crate::Compatibility;

    type TestResult = std::result::Result<(), Box<dyn std::error::Error>>;
    type Artifacts = HashMap<BlobId, Arc<[u8]>>;

    fn fixture(generation: u8) -> Result<(Snapshot, Artifacts)> {
        let mut artifacts = Artifacts::new();
        let mut add = |value: u8| {
            let bytes = [generation, value];
            let digest = BlobId::digest(&bytes);
            artifacts.insert(digest, Arc::from(bytes));
            digest
        };
        let pack = add(1);
        let mut snapshot = Snapshot {
            cursor: Cursor {
                generation: generation.into(),
                projection: BlobId::digest(b"game"),
                digest: BlobId::digest(b""),
            },
            release: Some(ReleaseId::generate()),
            published_at: Timestamp::now(),
            entries: Default::default(),
            artifacts: [
                ("pack".into(), pack),
                ("alias".into(), pack),
                ("models".into(), add(2)),
            ]
            .into(),
            compatibility: Compatibility {
                allocation: Some(add(3)),
                ..Default::default()
            },
        };
        snapshot.seal()?;
        Ok((snapshot, artifacts))
    }

    fn install(cache: &mut Cache, generation: u8, previous: Option<Cursor>) -> Result<Snapshot> {
        let (snapshot, artifacts) = fixture(generation)?;
        cache.install(&snapshot, &artifacts, previous)?;
        Ok(snapshot)
    }

    #[test]
    fn power_cut_at_each_install_step() -> TestResult {
        const CHILD: &str = "ATOLL_TEST_KRAKEN_CACHE_CUT";
        const EXIT: i32 = 63;
        if let Ok(value) = std::env::var(CHILD) {
            let mut cache = Cache::open(".")?;
            let cursor = cache.candidates()?[0].cursor;
            let (new, artifacts) = fixture(3)?;
            let mut remaining = value.parse::<usize>()?;
            cache.replace(&new, &artifacts, Some(cursor), || {
                if remaining == 0 {
                    // Simulate process loss without running any destructors,
                    // including redb's graceful shutdown or transaction abort.
                    process::exit(EXIT);
                }
                remaining -= 1;
            })?;
            panic!("installation did not reach checkpoint");
        }

        // Before download, after each of three unique artifacts, after the
        // manifest, before commit, after commit and after garbage collection.
        for point in 0..8 {
            let data = tempfile::tempdir()?;
            let mut cache = Cache::open(data.path())?;
            let first = install(&mut cache, 1, None)?;
            install(&mut cache, 2, Some(first.cursor))?;
            drop(cache);

            let result = process::Command::new(std::env::current_exe()?)
                .args(["--exact", thread::current().name().unwrap()])
                .current_dir(data.path())
                .env(CHILD, point.to_string())
                .output()?;
            assert_eq!(result.status.code(), Some(EXIT), "{result:?}");

            let cache = Cache::open(data.path())?;
            let recovered = cache.candidates()?;
            let generations = recovered
                .iter()
                .map(|s| s.cursor.generation)
                .collect::<Vec<_>>();
            assert_eq!(generations, if point < 6 { [2, 1] } else { [3, 2] });
            for snapshot in recovered {
                for id in snapshot.artifact_ids() {
                    assert_eq!(BlobId::digest(&cache.load(id).unwrap()), id);
                }
            }
        }
        Ok(())
    }

    #[test]
    fn corrupt_newest_manifest_or_artifact_cannot_evict_fallback() -> TestResult {
        for corrupt_manifest in [true, false] {
            let data = tempfile::tempdir()?;
            let mut cache = Cache::open(data.path())?;
            let first = install(&mut cache, 1, None)?;
            let newest = install(&mut cache, 2, Some(first.cursor))?;
            let id = if corrupt_manifest {
                cache.slots()?[0].as_ref().unwrap().manifest
            } else {
                newest.compatibility.allocation.unwrap()
            };
            drop(cache);

            let hex = id.to_string();
            let path = data
                .path()
                .join("kraken-cache-v1/blobs")
                .join(&hex[..2])
                .join(&hex[2..]);
            fs::write(path, b"damaged")?;
            let mut cache = Cache::open(data.path())?;
            assert_eq!(cache.candidates()?, std::slice::from_ref(&first));
            let third = install(&mut cache, 3, Some(first.cursor))?;
            assert_eq!(cache.candidates()?, [third, first]);
            assert!(cache.load(id).is_none());
        }
        Ok(())
    }

    #[test]
    fn invalid_downloads_and_retransmits_preserve_both_slots() -> TestResult {
        let data = tempfile::tempdir()?;
        let mut cache = Cache::open(data.path())?;
        let first = install(&mut cache, 1, None)?;
        let (second, artifacts) = fixture(2)?;
        cache.install(&second, &artifacts, Some(first.cursor))?;
        cache.install(&second, &artifacts, Some(second.cursor))?;
        let (mut next, mut outputs) = fixture(3)?;
        let id = next.artifacts["pack"];
        outputs.remove(&id);
        assert!(cache.install(&next, &outputs, Some(second.cursor)).is_err());
        outputs.insert(id, Arc::from(b"incorrect".as_slice()));
        assert!(cache.install(&next, &outputs, Some(second.cursor)).is_err());
        next.cursor.digest = BlobId::digest(b"invalid");
        assert!(cache.install(&next, &outputs, Some(second.cursor)).is_err());
        assert_eq!(cache.candidates()?, [second.clone(), first.clone()]);

        let third = install(&mut cache, 3, Some(second.cursor))?;
        assert_eq!(cache.candidates()?, [third.clone(), second]);
        for id in first.artifact_ids() {
            assert!(cache.load(id).is_none());
        }
        let (mut changed, outputs) = fixture(4)?;
        changed.cursor.projection = BlobId::digest(b"different grants");
        changed.seal()?;
        cache.install(&changed, &outputs, Some(third.cursor))?;
        assert_eq!(cache.candidates()?, [changed]);
        Ok(())
    }

    #[test]
    fn aggregate_limit_counts_shared_artifacts_once() -> TestResult {
        let data = tempfile::tempdir()?;
        let (snapshot, artifacts) = fixture(1)?;
        let bytes = serde_json::to_vec(&snapshot)?.len() as u64 + 6;
        let mut cache = Cache::open(data.path())?.with_max_bytes(bytes - 1);
        assert!(cache.install(&snapshot, &artifacts, None).is_err());
        assert!(cache.candidates()?.is_empty());
        cache = cache.with_max_bytes(bytes);
        cache.install(&snapshot, &artifacts, None)?;
        assert_eq!(cache.candidates()?, [snapshot]);
        assert!(cache.with_max_bytes(bytes - 1).candidates()?.is_empty());
        Ok(())
    }
}
