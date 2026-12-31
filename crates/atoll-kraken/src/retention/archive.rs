use atoll_types::{AccountId, Timestamp};
use base64::{Engine, engine::general_purpose::STANDARD};

use super::*;
use crate::{
    Candidate, Draft, ListFilter, ReleaseAudit, RevisionMetadata, Schema, canonical_json, graph,
    index, schema::invalid,
};

/// Versioned, self-contained, network-bound backup of editorial data. Serialize
/// with Serde. Contains complete payloads, briefs and reviews. Restrict access
/// to trusted operators and authenticate the archive using a trusted channel.
/// The checksum detects damage but does not authenticate its sender.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HistoryArchive {
    format: u32,
    network: NetworkId,
    records: Records,
    // Address-sorted, base64-encoded bytes. The checksum binds all addresses.
    blobs: BTreeMap<String, String>,
    /// Stable digest of editorial records, release audits and blob addresses.
    pub digest: BlobId,
    /// Also covers all mutation records, including any previous import.
    pub checksum: BlobId,
}

#[derive(Serialize, Deserialize)]
struct Records {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    parts: Option<crate::parts::ownership::Contributions>,
    schemas: Vec<Schema>,
    environments: release::Environments,
    revisions: Vec<Vec<RevisionMetadata>>,
    drafts: Vec<DraftHistory>,
    candidates: Vec<Candidate>,
    deployments: Vec<(ReleaseAudit, Option<ReleaseManifest>)>,
    mutations: Vec<history::MutationAudit>,
}

#[derive(Serialize, Deserialize)]
struct DraftHistory {
    draft: Draft,
    edits: Vec<draft::EditSnapshot>,
    brief: Option<operations::Brief>,
    proposals: BTreeMap<ContentId, RevisionMetadata>,
}

fn bad_archive() -> atoll_types::ApiError {
    invalid("inconsistent Kraken history archive or missing dependency")
}

fn editorial_digest(
    network: NetworkId,
    records: &Records,
    blobs: &BTreeMap<String, String>,
) -> atoll_store::Result<BlobId> {
    let base = publish::hash((
        "kraken.history.v1",
        network,
        &records.schemas,
        &records.environments,
        &records.revisions,
        &records.drafts,
        &records.candidates,
        &records.deployments,
        blobs.keys().collect::<Vec<_>>(),
    ))?;
    match &records.parts {
        None => Ok(base), // Preserve the digest of pre-parts archives.
        Some(parts) => publish::hash(("kraken.history.parts.v1", base, parts)),
    }
}

fn export<S: Storage>(tx: &impl ReadTransaction, cms: &Kraken<S>) -> Result<HistoryArchive> {
    let n = cms.network;
    let index = inventory(tx, n)?;
    let mut schemas = Vec::new();
    if let Some(catalog) = tx.get(operations::CATALOG, &n)? {
        for (family, version) in catalog.value {
            schemas.push(
                tx.get(storage::SCHEMAS, &(n, family, version))?
                    .ok_or_else(incomplete)?
                    .value,
            );
        }
    }
    let mut revisions = Vec::new();
    for id in index.ids {
        let head = storage::lookup(tx, n, id, None)?.ok_or_else(incomplete)?;
        let mut saves = Vec::new();
        for number in 1..=head.revision {
            if let Some(row) = storage::lookup(tx, n, id, Some(number))? {
                saves.push(row);
            }
        }
        revisions.push(saves);
    }
    let mut drafts = Vec::new();
    for id in index.drafts {
        let item = draft::draft(tx, n, id)?;
        let mut edits = Vec::new();
        for version in 0..item.edit_version {
            edits.push(
                tx.get(draft::EDITS, &(n, id, version))?
                    .ok_or_else(incomplete)?
                    .value,
            );
        }
        drafts.push(DraftHistory {
            draft: item,
            edits,
            brief: tx.get(operations::BRIEFS, &(n, id))?.map(|row| row.value),
            proposals: operations::pending(tx, n, id)?,
        });
    }
    let mut candidates = Vec::new();
    for digest in index.candidates {
        if let Some(row) = tx.get(publish::CANDIDATES, &(n, digest))? {
            candidates.push(row.value);
        }
    }
    let environments = release::environments(tx, n)?;
    let mut deployments = Vec::new();
    for env in environments.values() {
        // A recovery must never expand a gated canary to every consumer.
        distribution::check_backup(tx, n, &env.name)?;
        for number in 1..=env.generation {
            let id = generation(tx, n, &env.name, number)?;
            let audit = tx
                .get(release::AUDIT, &(n, id))?
                .ok_or_else(incomplete)?
                .value;
            let manifest = tx.get(release::RELEASES, &(n, id))?.map(|row| row.value);
            if manifest.is_none()
                && (env.active == Some(id) || tx.get(COLLECTED, &(n, id))?.is_none())
            {
                return Err(incomplete());
            }
            deployments.push((audit, manifest));
        }
    }
    let records = Records {
        parts: crate::parts::ownership::Contributions::export(tx, n)?,
        schemas,
        environments,
        revisions,
        drafts,
        candidates,
        deployments,
        mutations: history::all(tx, n)?,
    };
    let mut blobs = BTreeMap::new();
    for digest in storage::retained_blobs(tx, n)? {
        let bytes = cms
            .store
            .blobs()
            .get(digest)
            .map_err(atoll_store::Error::from)?;
        if BlobId::digest(&bytes) != digest {
            return Err(bad_archive());
        }
        blobs.insert(digest.to_string(), STANDARD.encode(bytes));
    }
    let digest = editorial_digest(n, &records, &blobs)?;
    let checksum = publish::hash(("kraken.archive.v1", digest, &records.mutations))?;
    Ok(HistoryArchive {
        format: 1,
        network: n,
        records,
        blobs,
        digest,
        checksum,
    })
}

fn decode(key: &str, data: &str) -> Result<Vec<u8>> {
    let bytes = STANDARD.decode(data).map_err(|_| bad_archive())?;
    if BlobId::digest(&bytes).to_string() != key {
        return Err(bad_archive());
    }
    Ok(bytes)
}

impl HistoryArchive {
    /// Verify the network binding, metadata checksum, canonical payloads,
    /// schema validation, deployment chains and the bytes at every address.
    pub fn verify(&self, n: NetworkId) -> Result<()> {
        let records = &self.records;
        if self.format != 1
            || self.network != n
            || records
                .parts
                .as_ref()
                .is_some_and(|parts| !parts.valid(&records.schemas))
            || self.digest != editorial_digest(n, records, &self.blobs)?
            || self.checksum
                != publish::hash(("kraken.archive.v1", self.digest, &records.mutations))?
        {
            return Err(bad_archive());
        }
        for (key, data) in &self.blobs {
            decode(key, data)?;
        }
        let mut schemas = BTreeMap::new();
        for schema in &records.schemas {
            schema.check()?;
            if schemas
                .insert((&schema.id, schema.version), schema)
                .is_some()
            {
                return Err(bad_archive());
            }
        }
        let validate = |row: &RevisionMetadata| -> Result<()> {
            let key = row.digest.to_string();
            let bytes = decode(&key, self.blobs.get(&key).ok_or_else(bad_archive)?)?;
            let payload = serde_json::from_slice(&bytes).map_err(|_| bad_archive())?;
            let schema = schemas
                .get(&(&row.schema, row.schema_version))
                .ok_or_else(bad_archive)?;
            if row.revision == 0
                || row.parent != (row.revision > 1).then(|| row.revision - 1)
                || canonical_json(&payload).map_err(atoll_store::Error::from)? != bytes
                || schema.validate(row.id, &payload)? != row.dependencies
            {
                return Err(bad_archive());
            }
            Ok(())
        };
        let mut revisions = BTreeMap::new();
        for saves in &records.revisions {
            let head = saves.last().ok_or_else(bad_archive)?;
            let mut last = 0;
            for row in saves {
                validate(row)?;
                if row.id != head.id
                    || row.schema != head.schema
                    || row.revision <= last
                    || (row.tombstone && row != head)
                    || revisions.insert(row.reference(), row).is_some()
                {
                    return Err(bad_archive());
                }
                last = row.revision;
            }
        }
        for item in &records.drafts {
            if let Some(change) = &item.draft.part_files {
                change.overlay(&mut BTreeMap::new())?;
                if !matches!(
                    item.draft.status,
                    crate::DraftStatus::Discarded | crate::DraftStatus::Published(_)
                ) && change
                    .files
                    .values()
                    .any(|id| !self.blobs.contains_key(&id.to_string()))
                {
                    return Err(bad_archive());
                }
            }
            if item.edits.len() as u64 != item.draft.edit_version {
                return Err(bad_archive());
            }
            for row in item.proposals.values() {
                validate(row)?;
            }
        }
        for candidate in &records.candidates {
            self.check_snapshot(&candidate.manifest)?;
            for row in candidate.manifest.content.values() {
                // Older submissions can include superseded draft-local pins.
                if revisions.get(&row.reference()) != Some(&row) {
                    validate(row)?;
                }
            }
        }
        let mut deployed = records.deployments.iter();
        for (name, env) in &records.environments {
            let mut parent = None;
            let mut head = None;
            for number in 1..=env.generation {
                let (audit, manifest) = deployed.next().ok_or_else(bad_archive)?;
                if audit.network != n || audit.environment != *name || audit.generation != number {
                    return Err(bad_archive());
                }
                if let Some(m) = manifest {
                    if m.environment != *name
                        || m.generation != number
                        || m.release != audit.release
                        || m.parent != parent
                        || m.content
                            .values()
                            .any(|r| revisions.get(&r.reference()) != Some(&r))
                    {
                        return Err(bad_archive());
                    }
                    self.check_snapshot(m)?;
                }
                parent = Some(audit.release);
                head = manifest.as_ref().map(|m| m.release);
            }
            if env.name != *name || head != env.active || parent != env.active {
                return Err(bad_archive());
            }
        }
        if deployed.next().is_some() {
            return Err(bad_archive());
        }
        Ok(())
    }

    fn check_snapshot(&self, m: &ReleaseManifest) -> Result<()> {
        if m.digest
            != publish::hash((
                "kraken.snapshot.v1",
                &m.content,
                &m.artifacts,
                &m.compatibility,
            ))?
            || m.outputs()
                .any(|id| !self.blobs.contains_key(&id.to_string()))
            || m.content
                .iter()
                .any(|(id, row)| row.id != *id || row.tombstone)
        {
            return Err(bad_archive());
        }
        graph::validate_graph(&m.content)?;
        Ok(())
    }

    fn stage<S: Storage>(&self, cms: &Kraken<S>) -> Result<()> {
        self.verify(cms.network)?;
        for (key, data) in &self.blobs {
            let bytes = decode(key, data)?;
            cms.store
                .blobs()
                .put(&bytes)
                .map_err(atoll_store::Error::from)?;
        }
        Ok(())
    }

    // Only after stage(), under a fresh writer. No generated release events
    // or publication callbacks. Existing consumers must take a fresh snapshot.
    fn install(&self, tx: &mut impl WriteTransaction, n: NetworkId) -> Result<()> {
        fresh(tx)?;
        let records = &self.records;
        history::load(tx, n, &records.mutations)?;
        tx.put(COUNT, &n, &0, Some(0))?;
        let mut catalog = BTreeSet::new();
        for schema in &records.schemas {
            let family = schema.id.clone();
            catalog.insert((family.clone(), schema.version));
            tx.put(
                storage::SCHEMAS,
                &(n, family, schema.version),
                schema,
                Some(0),
            )?;
        }
        tx.put(operations::CATALOG, &n, &catalog, Some(0))?;
        for key in self.blobs.keys() {
            storage::retain(tx, n, key.parse().map_err(|_| bad_archive())?)?;
        }
        for saves in &records.revisions {
            let head = saves.last().ok_or_else(bad_archive)?;
            let id = head.id;
            track(tx, n, Item::Content(id))?;
            for row in saves {
                tx.put(storage::REVISIONS, &(n, id, row.revision), row, Some(0))?;
            }
            tx.put(storage::HEADS, &(n, id), &head.revision, Some(0))?;
            tx.put(storage::KEYS, &(n, head.key.clone()), &id, Some(0))?;
            if !head.tombstone {
                storage::index_references(tx, n, None, head)?;
                index::insert(tx, n, &ListFilter::Schema(head.schema.clone()), id)?;
                index::insert(
                    tx,
                    n,
                    &ListFilter::Namespace(head.key.namespace().into()),
                    id,
                )?;
            }
        }
        if let Some(parts) = &records.parts {
            parts.restore(tx, n)?;
        }
        tx.put(operations::SEARCH_VERSION, &n, &(), Some(0))?;
        for item in &records.drafts {
            let id = item.draft.id;
            draft::insert(tx, n, &item.draft)?;
            for (version, edit) in item.edits.iter().enumerate() {
                tx.put(draft::EDITS, &(n, id, version as u64), edit, Some(0))?;
            }
            if let Some(brief) = &item.brief {
                tx.put(operations::BRIEFS, &(n, id), brief, Some(0))?;
            }
            if !item.proposals.is_empty() {
                tx.put(operations::PROPOSALS, &(n, id), &item.proposals, Some(0))?;
            }
        }
        for candidate in &records.candidates {
            track(tx, n, Item::Candidate(candidate.digest))?;
            tx.put(
                publish::CANDIDATES,
                &(n, candidate.digest),
                candidate,
                Some(0),
            )?;
        }
        tx.put(release::ENVIRONMENTS, &n, &records.environments, Some(0))?;
        for (audit, manifest) in &records.deployments {
            let id = audit.release;
            tx.put(
                release::GENERATIONS,
                &(n, audit.environment.clone(), audit.generation),
                &id,
                Some(0),
            )?;
            tx.put(release::AUDIT, &(n, id), audit, Some(0))?;
            if let Some(m) = manifest {
                tx.put(release::RELEASES, &(n, id), m, Some(0))?;
            } else {
                tx.put(COLLECTED, &(n, id), &(), Some(0))?;
            }
        }
        for env in records.environments.values().filter(|e| e.generation > 0) {
            distribution::raise_floor(tx, n, &env.name, env.generation)?;
        }
        Ok(())
    }
}

// A pre-index store can contain drafts or schemas discoverable only by key.
// Check the tables themselves so even these cannot be silently merged.
fn fresh(tx: &impl ReadTransaction) -> atoll_store::Result<()> {
    for table in [
        COUNT.name,
        crate::parts::VERSIONS.name,
        crate::parts::ownership::PROVIDERS.name,
        crate::parts::ownership::IMPORTS.name,
        storage::SCHEMAS.name,
        draft::DRAFTS.name,
        storage::HEADS.name,
        release::ENVIRONMENTS.name,
        storage::BLOBS.name,
        operations::CATALOG.name,
        operations::SEARCH_VERSION.name,
    ] {
        if tx.schema_version(table)?.is_some() {
            return Err(conflict("history import requires a fresh Kraken store").into());
        }
    }
    Ok(())
}

impl<S: Storage> Kraken<S> {
    /// Capture one network in one snapshot. Run as an offline administrative
    /// task with GC paused. The complete base64 archive must fit in memory.
    /// Resolve any outstanding rollout and any draft with an expired guard
    /// before exporting. Consumer assignments,
    /// access credentials, player data and the operational outbox are excluded.
    pub fn export_history(&self) -> Result<HistoryArchive> {
        Ok(self.store.read(|tx| Ok(export(tx, self)?))?)
    }

    /// Restore a trusted backup to a fresh store with the original network ID.
    /// Verify and stage bytes before atomically installing metadata. A failed
    /// transaction can leave unreferenced blobs for the store owner to collect.
    /// For backups predating erasures or expiry, use [Self::import_history_with_privacy].
    pub fn import_history(&self, archive: &HistoryArchive) -> Result<()> {
        self.install_history(archive, None)
    }

    /// Restore and replay the current installation's erasure decisions and
    /// audit cutoff before any restored metadata becomes visible. The caller
    /// must supply decisions from outside the older backup. The source archive
    /// is unmodified and must still be expired by its custodian.
    pub fn import_history_with_privacy(
        &self,
        archive: &HistoryArchive,
        erased: &BTreeSet<AccountId>,
        cutoff: Timestamp,
    ) -> Result<()> {
        self.install_history(archive, Some((erased, cutoff)))
    }

    fn install_history(
        &self,
        archive: &HistoryArchive,
        privacy: Option<(&BTreeSet<AccountId>, Timestamp)>,
    ) -> Result<()> {
        self.store.read(fresh)?;
        archive.stage(self)?;
        let n = self.network;
        Ok(self.store.write(|tx| {
            archive.install(tx, n)?;
            history::record(
                tx,
                n,
                self.attribution.clone(),
                "kraken.history.import",
                &n,
                &(),
                &archive.digest,
            )?;
            if let Some((erased, cutoff)) = privacy {
                for &account in erased {
                    crate::privacy::erase(tx, account)?;
                }
                crate::privacy::retain(tx, cutoff)?;
            }
            Ok(())
        })?)
    }
}
