//! Network-scoped retention and offline recovery.
//!
//! Inspect [Kraken::plan_retention] before applying its exact digest. This
//! reclaims metadata and unlinks unused addresses from this network's roots.
//! Only the store owner can safely run [atoll_store::BlobStore::gc], after
//! combining *all* domains, networks, readers and in-flight build roots.
//! See [Kraken::export_history] for the independent, portable backup format.

mod archive;

use std::collections::{BTreeMap, BTreeSet, HashSet};

use atoll_store::{BlobId, ReadTransaction, Storage, Table, WriteTransaction};
use atoll_types::{ContentId, NetworkId, ReleaseId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    DraftId, DraftStatus, Kraken, ReleaseKind, ReleaseManifest, Result, RevisionRef, distribution,
    draft, history, operations, publish,
    release::{self, conflict},
    storage,
};

pub use archive::HistoryArchive;

/// Keep the latest releases per environment and latest saves per identity.
/// Zero still keeps all heads, tombstones, open work, consumers, rollout
/// baselines and the releases of deployed servers. Explicit pins must identify retained releases of this network.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RetentionPolicy {
    /// Number of recent deployments in each environment.
    pub keep_releases: u32,
    /// Number of recent revisions of each permanent ID.
    pub keep_revisions: u32,
    /// Additional deployments to protect regardless of age.
    #[serde(default)]
    pub pinned: BTreeSet<ReleaseId>,
}

/// Exact removals. Blob addresses leave this network's reachability index
/// only. Other domains and networks may still own the same bytes.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RetentionPlan {
    /// Obsolete manifests. Release audit references are permanent.
    pub releases: Vec<ReleaseId>,
    /// Unreferenced immutable revisions, never the head of any ID.
    pub revisions: Vec<RevisionRef>,
    /// Superseded submissions that no longer serve an open or retained release.
    #[schemars(with = "Vec<String>")]
    pub candidates: Vec<BlobId>,
    /// Closed draft overlays. Authored saves and review records are independent.
    pub proposals: Vec<DraftId>,
    /// Addresses no longer needed by this network after collection.
    #[schemars(with = "Vec<String>")]
    pub blobs: Vec<BlobId>,
    /// Binds the network, policy and the exact sets above.
    #[schemars(with = "String")]
    pub digest: BlobId,
}

// Storage exposes point lookups. A small append-only index avoids rewriting
// every known identity on each create, and includes retired IDs and unopened
// submissions that cannot be found through the live namespace lists.
#[derive(Serialize, Deserialize)]
pub(crate) enum Item {
    Content(ContentId),
    Draft(DraftId),
    Candidate(BlobId),
}
const COUNT: Table<NetworkId, u64> = Table::new("kraken.inventory_count", 1);
const ITEMS: Table<(NetworkId, u64), Item> = Table::new("kraken.inventory", 1);
pub(crate) const COLLECTED: Table<(NetworkId, ReleaseId), ()> =
    Table::new("kraken.collected_releases", 1);

/// Recheck a previously resolved graph in the writer that acquires its pin.
/// Publication writes the audit identity and collection marks it permanently.
/// Neither lookup requires decoding the manifest under the writer lock.
pub fn require_retained(
    tx: &impl ReadTransaction,
    network: NetworkId,
    id: ReleaseId,
) -> atoll_store::Result<()> {
    let key = (network, id);
    if tx.get(COLLECTED, &key)?.is_some() || tx.get(release::AUDIT, &key)?.is_none() {
        return Err(conflict("The selected release is no longer available").into());
    }
    Ok(())
}

fn legacy(tx: &impl ReadTransaction, n: NetworkId) -> atoll_store::Result<bool> {
    Ok(tx.get(storage::BLOBS, &(n, None))?.is_some()
        || tx.get(operations::CATALOG, &n)?.is_some()
        || tx.get(operations::SEARCH_VERSION, &n)?.is_some()
        || release::environments(tx, n)?
            .values()
            .any(|e| e.generation != 0))
}

// Create the marker before the first schema, including the built-in catalog.
pub(crate) fn initialize(tx: &mut impl WriteTransaction, n: NetworkId) -> atoll_store::Result<()> {
    if tx.get(COUNT, &n)?.is_none() && !legacy(tx, n)? {
        tx.put(COUNT, &n, &0, Some(0))?;
    }
    Ok(())
}

pub(crate) fn track(
    tx: &mut impl WriteTransaction,
    n: NetworkId,
    item: Item,
) -> atoll_store::Result<()> {
    let count = match tx.get(COUNT, &n)? {
        Some(row) => row.value,
        // Continue serving old stores but never mistake a partial index for
        // a complete one. An offline backfill requires a table scan.
        None if legacy(tx, n)? => return Ok(()),
        None => 0,
    };
    let next = count.checked_add(1).ok_or(atoll_store::Error::Exhausted)?;
    tx.put(ITEMS, &(n, next), &item, Some(0))?;
    tx.put(COUNT, &n, &next, None)?;
    Ok(())
}

#[derive(Default)]
struct Inventory {
    ids: Vec<ContentId>,
    drafts: Vec<DraftId>,
    candidates: Vec<BlobId>,
}

fn incomplete() -> atoll_types::ApiError {
    conflict("Kraken history index is incomplete, rebuild it before collection or export")
}

fn inventory(tx: &impl ReadTransaction, n: NetworkId) -> atoll_store::Result<Inventory> {
    let mut result = Inventory::default();
    let Some(count) = tx.get(COUNT, &n)? else {
        if legacy(tx, n)? {
            return Err(incomplete().into());
        }
        return Ok(result);
    };
    for i in 1..=count.value {
        match tx.get(ITEMS, &(n, i))?.ok_or_else(incomplete)?.value {
            Item::Content(id) => result.ids.push(id),
            Item::Draft(id) => result.drafts.push(id),
            Item::Candidate(digest) => result.candidates.push(digest),
        }
    }
    Ok(result)
}

// Deployed generations and audit identities survive collection, so no
// immutable parent or revision number needs rewriting to cross a gap.
pub(crate) fn previous(
    tx: &impl ReadTransaction,
    n: NetworkId,
    env: &str,
    mut next: Option<ReleaseId>,
) -> atoll_store::Result<Option<ReleaseId>> {
    while let Some(id) = next {
        if tx.get(COLLECTED, &(n, id))?.is_none() {
            break;
        }
        let audit = tx
            .get(release::AUDIT, &(n, id))?
            .ok_or_else(incomplete)?
            .value;
        if audit.environment != env || audit.generation == 0 {
            return Err(incomplete().into());
        }
        next = if audit.generation == 1 {
            None
        } else {
            Some(generation(tx, n, env, audit.generation - 1)?)
        };
    }
    Ok(next)
}

impl<S: Storage> Kraken<S> {
    /// The release published before this one in its environment, also when
    /// either has been collected. Release audits are permanent.
    pub fn previous_release(&self, id: ReleaseId) -> Result<Option<ReleaseId>> {
        let audit = self.release_audit(id)?;
        if audit.generation <= 1 {
            return Ok(None);
        }
        let number = audit.generation - 1;
        Ok(Some(self.store.read(|tx| {
            generation(tx, self.network, &audit.environment, number)
        })?))
    }
}

fn generation(
    tx: &impl ReadTransaction,
    n: NetworkId,
    env: &str,
    number: u64,
) -> atoll_store::Result<ReleaseId> {
    Ok(tx
        .get(release::GENERATIONS, &(n, env.to_owned(), number))?
        .ok_or_else(incomplete)?
        .value)
}

#[derive(Default)]
struct Roots {
    releases: BTreeSet<ReleaseId>,
    revisions: BTreeSet<RevisionRef>,
    candidates: HashSet<BlobId>,
    blobs: HashSet<BlobId>,
}

impl Roots {
    fn manifest(&mut self, m: &ReleaseManifest) {
        self.blobs.extend(m.outputs());
        self.blobs.extend(m.content.values().map(|r| r.digest));
        self.revisions
            .extend(m.content.values().map(|r| r.reference()));
    }

    fn drafts(
        &mut self,
        tx: &impl ReadTransaction,
        n: NetworkId,
        drafts: &[DraftId],
    ) -> Result<Vec<DraftId>> {
        let mut closed = Vec::new();
        for &id in drafts {
            let item = draft::draft(tx, n, id)?;
            let overlay = operations::pending(tx, n, id)?;
            if matches!(
                item.status,
                DraftStatus::Published(_) | DraftStatus::Discarded
            ) {
                if !overlay.is_empty() {
                    closed.push(id);
                }
                continue;
            }
            if let Some(change) = &item.part_files {
                self.blobs.extend(change.files.values().copied());
            }
            self.blobs.extend(overlay.values().map(|row| row.digest));
            self.releases.extend(item.base);
            if let ReleaseKind::Promotion(source) | ReleaseKind::Rollback(source) = item.kind {
                self.releases.insert(source);
            }
            if let Some(digest) = item.candidate {
                self.candidates.insert(digest);
                // Submission can rebase without changing the saved draft base.
                // Older collections may already have removed this comparison.
                if let Some(parent) = publish::candidate(tx, n, digest)?.manifest.parent
                    && tx.get(COLLECTED, &(n, parent))?.is_none()
                {
                    self.releases.insert(parent);
                }
            }
            self.revisions
                .extend(item.changes.values().flatten().copied());
            // Stale edit diagnostics compare against historical draft bases.
            for version in 0..item.edit_version {
                let edit = tx
                    .get(draft::EDITS, &(n, id, version))?
                    .ok_or_else(incomplete)?
                    .value;
                self.releases.extend(edit.base);
                self.revisions
                    .extend(edit.changes.values().flatten().copied());
            }
        }
        Ok(closed)
    }
}

pub(crate) fn plan(
    tx: &impl ReadTransaction,
    n: NetworkId,
    policy: &RetentionPolicy,
    in_use: &BTreeSet<ReleaseId>,
) -> Result<RetentionPlan> {
    let index = inventory(tx, n)?;
    let mut roots = Roots::default();
    let mut proposals = roots.drafts(tx, n, &index.drafts)?;
    for &id in &policy.pinned {
        release::release(tx, n, id)?;
        roots.releases.insert(id);
    }
    for &id in in_use {
        if tx.get(release::RELEASES, &(n, id))?.is_some() {
            roots.releases.insert(id);
        }
    }
    let mut releases = Vec::new();
    for env in release::environments(tx, n)?.values() {
        let active = distribution::retained_generations(tx, n, &env.name)?;
        let cutoff = env
            .generation
            .saturating_sub(u64::from(policy.keep_releases.max(1)));
        for number in 1..=env.generation {
            let id = generation(tx, n, &env.name, number)?;
            let Some(row) = tx.get(release::RELEASES, &(n, id))? else {
                // A slow consumer's conservative pending interval can span
                // a previously collected gap after a snapshot reset. The
                // replay floor prevented delivery of those generations.
                if env.active == Some(id)
                    || roots.releases.contains(&id)
                    || tx.get(COLLECTED, &(n, id))?.is_none()
                {
                    return Err(incomplete());
                }
                continue;
            };
            if number > cutoff || active.contains(&number) || roots.releases.contains(&id) {
                roots.manifest(&row.value);
                let audit = tx
                    .get(release::AUDIT, &(n, id))?
                    .ok_or_else(incomplete)?
                    .value;
                roots.candidates.insert(audit.candidate);
            } else {
                releases.push(id);
            }
        }
    }
    let mut candidates = Vec::new();
    for digest in index.candidates {
        if let Some(row) = tx.get(publish::CANDIDATES, &(n, digest))? {
            if roots.candidates.contains(&digest) {
                roots.manifest(&row.value.manifest);
            } else {
                candidates.push(digest);
            }
        }
    }
    let mut revisions = Vec::new();
    for id in index.ids {
        let head = storage::lookup(tx, n, id, None)?.ok_or_else(incomplete)?;
        let cutoff = head
            .revision
            .saturating_sub(u64::from(policy.keep_revisions.max(1)));
        for number in 1..=head.revision {
            if let Some(row) = storage::lookup(tx, n, id, Some(number))? {
                if number > cutoff || roots.revisions.contains(&row.reference()) {
                    roots.blobs.insert(row.digest);
                } else {
                    revisions.push(row.reference());
                }
            }
        }
    }
    let retained = storage::retained_blobs(tx, n)?;
    if !roots.blobs.is_subset(&retained) {
        return Err(incomplete());
    }
    let mut blobs: Vec<_> = retained.difference(&roots.blobs).copied().collect();
    blobs.sort_by_cached_key(ToString::to_string);
    candidates.sort_by_cached_key(ToString::to_string);
    releases.sort_unstable();
    revisions.sort_unstable();
    proposals.sort_unstable();
    let digest = publish::hash((
        "kraken.retention.v1",
        n,
        policy,
        &releases,
        &revisions,
        &candidates,
        &proposals,
        &blobs,
    ))?;
    Ok(RetentionPlan {
        releases,
        revisions,
        candidates,
        proposals,
        blobs,
        digest,
    })
}

pub(crate) fn apply(
    tx: &mut impl WriteTransaction,
    n: NetworkId,
    policy: &RetentionPolicy,
    in_use: &BTreeSet<ReleaseId>,
    expected: BlobId,
) -> Result<RetentionPlan> {
    let plan = plan(tx, n, policy, in_use)?;
    if plan.digest != expected {
        return Err(conflict("retention roots changed, inspect a fresh plan"));
    }
    let mut floors = BTreeMap::<String, u64>::new();
    for &id in &plan.releases {
        let audit = tx
            .get(release::AUDIT, &(n, id))?
            .ok_or_else(incomplete)?
            .value;
        let floor = floors.entry(audit.environment).or_default();
        *floor = (*floor).max(
            audit
                .generation
                .checked_add(1)
                .ok_or(atoll_store::Error::Exhausted)?,
        );
        tx.delete(release::RELEASES, &(n, id), None)?;
        tx.put(COLLECTED, &(n, id), &(), Some(0))?;
    }
    for (name, floor) in floors {
        distribution::raise_floor(tx, n, &name, floor)?;
    }
    for pin in &plan.revisions {
        tx.delete(storage::REVISIONS, &(n, pin.id, pin.revision), None)?;
    }
    for &digest in &plan.candidates {
        tx.delete(publish::CANDIDATES, &(n, digest), None)?;
    }
    for &id in &plan.proposals {
        tx.delete(operations::PROPOSALS, &(n, id), None)?;
    }
    if !plan.blobs.is_empty() {
        let remove: HashSet<_> = plan.blobs.iter().copied().collect();
        let mut previous = None;
        let mut next = tx
            .get(storage::BLOBS, &(n, previous))?
            .and_then(|r| r.value);
        while let Some(digest) = next {
            let key = (n, Some(digest));
            next = tx.get(storage::BLOBS, &key)?.ok_or_else(incomplete)?.value;
            if remove.contains(&digest) {
                tx.put(storage::BLOBS, &(n, previous), &next, None)?;
                tx.delete(storage::BLOBS, &key, None)?;
            } else {
                previous = Some(digest);
            }
        }
    }
    Ok(plan)
}

impl<S: Storage> Kraken<S> {
    /// Compute the exact removals without changing the store. Run offline or
    /// on a blocking worker, as this scans the network's metadata.
    pub fn plan_retention(&self, policy: &RetentionPolicy) -> Result<RetentionPlan> {
        Ok(self
            .store
            .read(|tx| Ok(plan(tx, self.network, policy, &self.in_use)?))?)
    }

    /// Recompute reachability in the writer and atomically reclaim only the
    /// inspected plan. A racing pin, draft or activation can invalidate consent.
    pub fn apply_retention(
        &self,
        policy: &RetentionPolicy,
        expected: BlobId,
    ) -> Result<RetentionPlan> {
        let n = self.network;
        Ok(self.store.write(|tx| {
            let plan = apply(tx, n, policy, &self.in_use, expected)?;
            history::record(
                tx,
                n,
                self.attribution.clone(),
                "kraken.retention.apply",
                &n,
                &expected,
                &plan,
            )?;
            Ok(plan)
        })?)
    }
}
