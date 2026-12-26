use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
};

use atoll_kraken::{
    ContentKey, DraftId, DraftStatus, Kraken, RevisionMetadata, Schema, history::Attribution,
    operations::DraftBatch,
};
use atoll_store::{BlobId, ReadTransaction, Table, WriteTransaction, WriteTx};
use atoll_types::{ApiError, ContentId, ErrorCode, NetworkId};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{
    Action, Decision, Gap, Mapping, Plan, Provenance, Report, Result, Scan, Summary, Target,
    conflict, digest,
    mapping::operational,
    provenance,
    report::{REPORTS, VERSIONS, mismatch, reconcile},
    source::{Record, valid_key},
};

#[derive(Serialize, Deserialize)]
struct Run {
    draft: Option<DraftId>,
    edit: u64,
    source: BlobId,
    report: BlobId,
}

const RUNS: Table<(NetworkId, String), Run> = Table::new("import.octopus.runs", 1);
const LATEST: Table<(NetworkId, String, String), u64> = Table::new("import.octopus.latest", 1);
const OWNERS: Table<(NetworkId, ContentKey), (String, String)> =
    Table::new("import.octopus.owners", 1);

struct Route<'a> {
    rule: Cow<'a, Mapping>,
    key: ContentKey,
    id: ContentId,
    schema: Rc<Schema>,
    head: Option<RevisionMetadata>,
    latest: Option<u64>,
}

type Proposal = (RevisionMetadata, Value);
struct Prepared {
    batch: DraftBatch,
    plan: Plan,
    // Source row position -> validated draft value, including retained history.
    writes: BTreeMap<usize, Proposal>,
    source: BlobId,
    prior: Option<Run>,
}

fn identity(network: NetworkId, profile: &str, key: &str) -> ContentId {
    // Mint the same opaque identity in dry runs and after an interrupted job.
    let mut hash = blake3::Hasher::new_derive_key("Atoll Octopus content identity v1");
    hash.update(&network.into_ulid().to_bytes());
    hash.update(profile.as_bytes())
        .update(&[0])
        .update(key.as_bytes());
    let mut bytes = [0; 16];
    hash.finalize_xof().fill(&mut bytes);
    ContentId::from_ulid(ulid::Ulid::from_bytes(bytes))
}

fn inspect(record: &Record, rules: &[Mapping]) -> Result<Decision> {
    let declared = rules
        .iter()
        .any(|rule| rule.content && rule.matches(&record.key));
    let collection = record.key.split_once('.').map_or("", |(ns, _)| ns);
    let operational = !declared && operational(collection);
    let trusted = valid_key(&record.key);
    let mut decision = Decision {
        key: if trusted && !operational && !record.transient {
            record.key.clone()
        } else {
            format!("redacted-{}", BlobId::digest(record.key.as_bytes()))
        },
        version: record.version,
        revision: record.revision,
        digest: digest(&record.value)?.to_string(),
        action: Action::Create,
        mapping: None,
        reason: None,
        target: None,
    };
    if let Some(reason) = &record.issue {
        decision.reject(Action::Quarantine, reason);
    } else if !trusted
        || record.revision == 0
        || record.version < record.revision
        || record.version > i64::MAX as u64
        || decision.digest != record.digest
    {
        decision.reject(
            Action::Quarantine,
            "invalid source identity, version or digest",
        );
    } else if operational {
        // The name of a collection comes from the profile, not from a player.
        decision.reject(
            Action::Exclude,
            format!(
                "the collection {collection} is named like player or service state; set \"content\": true in its mapping rule if it holds content"
            ),
        );
    } else if record.transient {
        decision.reject(Action::Exclude, "cached, expiring or deleted record");
    }
    Ok(decision)
}

fn reject(rows: &mut [Decision], reason: &str) {
    for row in rows.iter_mut().filter(|row| row.reason.is_none()) {
        row.reject(Action::Quarantine, reason);
    }
}

fn history(rows: &mut [Decision], gaps: &mut Vec<Gap>) {
    if rows.windows(2).any(|p| {
        p[0].version >= p[1].version
            || p[0].revision >= p[1].revision
            || p[1].revision - p[0].revision > p[1].version - p[0].version
    }) {
        reject(rows, "duplicate version or inconsistent revision order");
    }
    // Never resurrect an earlier preserved value in place of a rejected head.
    if rows.last().is_some_and(|row| row.reason.is_some()) {
        reject(rows, "latest source version unavailable");
    }
    let mut next = 1;
    for row in rows {
        if row.version > next && row.reason.is_none() {
            gaps.push(Gap {
                key: row.key.clone(),
                first: next,
                last: row.version - 1,
            });
        }
        if row.action != Action::Quarantine {
            next = row.version.saturating_add(1);
        }
    }
}

impl Scan {
    fn route<'a>(
        &'a self,
        tx: &impl ReadTransaction,
        batch: &DraftBatch,
        source: &str,
        rows: &mut [Decision],
        schemas: &mut BTreeMap<(String, u32), Rc<Schema>>,
    ) -> Result<Option<Route<'a>>> {
        let (index, rule, key) = match Mapping::select(&self.mappings, source) {
            Ok(selection) => selection,
            Err(reason) => {
                reject(rows, reason);
                return Ok(None);
            }
        };
        for row in rows.iter_mut().filter(|r| r.reason.is_none()) {
            row.mapping = Some(index);
        }
        // A map entry vouches for terrain that somebody checked. Only the
        // import of a published world can do that, as in the editor.
        if rule.schema == atoll_kraken::builtin::MAP {
            reject(rows, "import a verified world release");
            return Ok(None);
        }
        let schema = match schemas.entry((rule.schema.clone(), rule.version)) {
            std::collections::btree_map::Entry::Occupied(entry) => entry.get().clone(),
            std::collections::btree_map::Entry::Vacant(entry) => {
                match batch.schema(tx, &rule.schema, rule.version) {
                    Ok(schema) => entry.insert(Rc::new(schema)).clone(),
                    Err(e) if e.code == ErrorCode::NotFound => {
                        reject(rows, "unknown schema or version");
                        return Ok(None);
                    }
                    Err(e) => return Err(e),
                }
            }
        };
        let latest = tx
            .get(
                LATEST,
                &(self.network, self.profile.clone(), source.to_owned()),
            )?
            .map(|r| r.value);
        let head = batch.lookup(tx, &key)?;
        let id = head
            .as_ref()
            .map_or_else(|| identity(self.network, &self.profile, source), |r| r.id);
        if tx
            .get(OWNERS, &(self.network, key.clone()))?
            .is_some_and(|owner| owner.value.0 != self.profile || owner.value.1 != source)
        {
            reject(rows, "target already mapped to another source");
            return Ok(None);
        }
        if let Some(version) = latest {
            let previous = provenance(tx, self.network, &self.profile, source, version)?
                .ok_or_else(mismatch)?;
            let revision = previous.decision.revision;
            if rows.iter().any(|r| {
                r.version > version
                    && (r.revision < revision || r.revision - revision > r.version - version)
            }) {
                reject(rows, "inconsistent revision since the last import");
                return Ok(None);
            }
            if previous.revision.key != key
                || previous.revision.id != id
                || batch.pending().get(&id).or(head.as_ref()) != Some(&previous.revision)
            {
                reject(rows, "mapped destination changed");
                return Ok(None);
            }
        }
        Ok(Some(Route {
            rule,
            key,
            id,
            schema,
            head,
            latest,
        }))
    }

    /// Build a repeatable, write-free plan from the supplied store snapshot.
    pub fn plan(
        &self,
        tx: &impl ReadTransaction,
        cms: &Kraken,
        actor: atoll_kraken::operations::Actor,
    ) -> Result<Plan> {
        let prepared = self.prepare(tx, cms)?;
        if !prepared.writes.is_empty()
            && prepared
                .batch
                .draft()
                .is_some_and(|draft| draft.author != actor.account || draft.agent != actor.agent)
        {
            return Err(ApiError::new(
                ErrorCode::Forbidden,
                "Only the draft author may extend this import",
            ));
        }
        Ok(prepared.plan)
    }

    fn prepare(&self, tx: &impl ReadTransaction, cms: &Kraken) -> Result<Prepared> {
        let prior = tx
            .get(RUNS, &(self.network, self.profile.clone()))?
            .map(|row| row.value);
        let mut batch = DraftBatch::load(tx, cms, prior.as_ref().and_then(|r| r.draft))?;
        if batch.network() != self.network {
            return Err(ApiError::new(ErrorCode::Forbidden, "Wrong Octopus network"));
        }
        if let Some(draft) = batch.draft() {
            if matches!(draft.status, DraftStatus::Published(_)) {
                batch = DraftBatch::load(tx, cms, None)?;
            } else if draft.status == DraftStatus::Discarded
                || prior
                    .as_ref()
                    .is_none_or(|run| run.edit != draft.edit_version)
            {
                return Err(conflict());
            }
        }
        let mut decisions = self
            .records
            .iter()
            .map(|record| inspect(record, &self.mappings))
            .collect::<Result<Vec<_>>>()?;
        let source = digest((self.network, &self.profile, &self.mappings, &decisions))?;
        let mut gaps = vec![];
        let mut schemas = BTreeMap::new();
        let mut routes = BTreeMap::new();
        let mut targets = BTreeMap::new();
        let mut duplicates = BTreeSet::new();
        let mut remaining = decisions.as_mut_slice();
        for records in self.records.chunk_by(|a, b| a.key == b.key) {
            let (group, tail) = remaining.split_at_mut(records.len());
            remaining = tail;
            history(group, &mut gaps);
            if let Some(source) = group
                .iter()
                .find(|r| r.reason.is_none())
                .map(|r| r.key.clone())
                && let Some(route) = self.route(tx, &batch, &source, group, &mut schemas)?
            {
                if let Some(other) = targets.insert(route.key.clone(), source.clone()) {
                    duplicates.insert(other);
                    duplicates.insert(source.clone());
                }
                routes.insert(source, route);
            }
        }
        routes.retain(|source, _| !duplicates.contains(source));
        let ids = routes.iter().map(|(k, r)| (k.clone(), r.id)).collect();
        let mut writes = BTreeMap::new();
        let mut seen = BTreeSet::new();
        for (i, row) in decisions.iter_mut().enumerate() {
            if row.reason.is_some() {
                continue;
            }
            let Some(route) = routes.get(&row.key) else {
                row.reject(Action::Quarantine, "ambiguous target key");
                continue;
            };
            let payload = match route
                .rule
                .project(&self.records[i].value, &route.schema, &ids)
            {
                Ok(value) => value,
                Err(reason) => {
                    row.reject(Action::Quarantine, reason);
                    continue;
                }
            };
            if let Some(saved) = provenance(tx, self.network, &self.profile, &row.key, row.version)?
            {
                if saved.decision.digest != row.digest
                    || saved.decision.revision != row.revision
                    || saved.revision.digest != digest(&payload)?
                    || saved.revision.key != route.key
                    || saved.revision.schema != route.schema.id
                    || saved.revision.schema_version != route.schema.version
                {
                    row.reject(Action::Quarantine, "source version or mapping changed");
                } else {
                    row.action = Action::Unchanged;
                    row.target = Some(Target::from(&saved.revision));
                }
                continue;
            }
            if route.latest.is_some_and(|v| row.version <= v) {
                row.reject(Action::Quarantine, "older than the mapped version");
                continue;
            }
            let proposal =
                match batch.propose(tx, route.id, route.key.clone(), &route.schema, &payload) {
                    Ok(row) => row,
                    Err(e) if matches!(e.code, ErrorCode::InvalidInput | ErrorCode::Conflict) => {
                        row.reject(Action::Quarantine, "incompatible key, schema or payload");
                        continue;
                    }
                    Err(e) => return Err(e),
                };
            if route.latest.is_some() || route.head.is_some() || !seen.insert(route.id) {
                row.action = Action::Update;
            }
            row.target = Some(Target::from(&proposal));
            writes.insert(i, (proposal, payload));
        }
        check_graph(tx, &batch, &ids, &mut decisions, &mut writes)?;
        if !writes.is_empty()
            && batch
                .draft()
                .is_some_and(|d| d.status != DraftStatus::Editing)
        {
            return Err(conflict());
        }
        let mut summary = Summary {
            profile: self.profile.clone(),
            ..Summary::default()
        };
        for row in &decisions {
            match row.action {
                Action::Create => summary.create += 1,
                Action::Update => summary.update += 1,
                Action::Unchanged => summary.unchanged += 1,
                Action::Exclude => summary.excluded += 1,
                Action::Quarantine => summary.quarantined += 1,
            }
        }
        let mappings = reconcile(&decisions, self.mappings.len(), |_, target| {
            Ok(target.digest.clone())
        })?;
        let heads: BTreeMap<_, _> = routes.iter().map(|(key, r)| (key, &r.head)).collect();
        summary.digest = digest((
            source,
            batch.observed()?,
            heads,
            &decisions,
            &gaps,
            &mappings,
        ))?
        .to_string();
        Ok(Prepared {
            batch,
            plan: Plan {
                summary,
                decisions,
                gaps,
                mappings,
            },
            writes,
            source,
            prior,
        })
    }
}

// Validate forward references against the full overlay. If a target is
// quarantined, an older pending or authored row must not hide that failure.
fn check_graph(
    tx: &impl ReadTransaction,
    batch: &DraftBatch,
    ids: &BTreeMap<String, ContentId>,
    decisions: &mut [Decision],
    writes: &mut BTreeMap<usize, Proposal>,
) -> Result<()> {
    let mut overlay = batch.pending().clone();
    let mut inbound = BTreeMap::<ContentId, BTreeSet<ContentId>>::new();
    let mut rejected: BTreeSet<_> = decisions
        .iter()
        .filter(|row| row.action == Action::Quarantine)
        .filter_map(|row| ids.get(&row.key).copied())
        .collect();
    for (revision, _) in writes.values() {
        for edge in &revision.dependencies {
            inbound.entry(edge.id).or_default().insert(revision.id);
        }
        overlay.insert(revision.id, revision.clone());
    }
    for (revision, _) in writes.values() {
        if let Err(error) = batch.check(tx, revision, &overlay) {
            if error.code != ErrorCode::InvalidInput {
                return Err(error);
            }
            rejected.insert(revision.id);
        }
    }
    let mut pending = Vec::from_iter(rejected.iter().copied());
    while let Some(id) = pending.pop() {
        for parent in inbound.get(&id).into_iter().flatten() {
            if rejected.insert(*parent) {
                pending.push(*parent);
            }
        }
    }
    writes.retain(|&i, (revision, _)| {
        if rejected.contains(&revision.id) {
            decisions[i].reject(
                Action::Quarantine,
                "invalid version chain or broken or cyclic reference",
            );
            return false;
        }
        true
    });
    Ok(())
}

impl Scan {
    /// Recompute the exact approved plan under the job's fenced writer. The
    /// caller must check the import grant, approval and job lease, and propagate
    /// any failure so the entire transaction rolls back.
    pub fn apply(
        &self,
        tx: &mut WriteTx,
        cms: &Kraken,
        who: Attribution,
        approved: &Summary,
    ) -> Result<BlobId> {
        let Prepared {
            batch,
            mut plan,
            writes,
            source,
            prior,
        } = self.prepare(tx, cms)?;
        if let Some(run) = &prior
            && writes.is_empty()
            && run.source == source
        {
            let mut previous = super::report(tx, self.network, run.report)?;
            for row in &mut previous.plan.decisions {
                if row.target.is_some() {
                    row.action = Action::Unchanged;
                }
            }
            if previous.plan.decisions == plan.decisions
                && (approved == &plan.summary || approved == &previous.plan.summary)
            {
                return Ok(run.report);
            }
        }
        if &plan.summary != approved {
            return Err(conflict());
        }

        // v1 can return multiple preserved values. Keep all validated versions
        // in provenance and stage only the newest one for each permanent ID.
        let mut latest = BTreeMap::new();
        for (&i, (row, _)) in &writes {
            latest.insert(row.id, i);
        }
        let (draft_id, edit_version) = if writes.is_empty() {
            prior
                .as_ref()
                .map_or((None, 0), |run| (run.draft, run.edit))
        } else {
            let changes = latest
                .iter()
                .map(|(&id, &i)| (id, writes[&i].clone()))
                .collect();
            let draft = batch.save(tx, cms, who, changes)?;
            let staged = DraftBatch::load(tx, cms, Some(draft.id))?;
            for (&id, &i) in &latest {
                if staged.pending().get(&id) != Some(&writes[&i].0) {
                    return Err(mismatch());
                }
            }
            for (i, (revision, payload)) in writes {
                let decision = plan.decisions[i].clone();
                let key = (self.network, self.profile.clone(), decision.key.clone());
                let version = decision.version;
                let owner = (self.network, revision.key.clone());
                let value = Provenance {
                    profile: self.profile.clone(),
                    api_version: 1,
                    plan_digest: plan.summary.digest.clone(),
                    draft_id: draft.id,
                    edit_version: draft.edit_version,
                    decision,
                    revision,
                    payload,
                };
                if tx.get(OWNERS, &owner)?.is_none() {
                    tx.put(OWNERS, &owner, &(key.1.clone(), key.2.clone()), Some(0))?;
                }
                tx.put(LATEST, &key, &version, None)?;
                tx.put(VERSIONS, &(key.0, key.1, key.2, version), &value, Some(0))?;
            }
            (Some(draft.id), draft.edit_version)
        };
        plan.mappings = reconcile(&plan.decisions, self.mappings.len(), |row, target| {
            let saved = provenance(tx, self.network, &self.profile, &row.key, row.version)?
                .ok_or_else(mismatch)?;
            if &Target::from(&saved.revision) != target || saved.decision.digest != row.digest {
                return Err(mismatch());
            }
            Ok(digest(&saved.payload)?.to_string())
        })?;
        let report = Report { draft_id, plan };
        let id = digest(&report)?;
        let run = Run {
            draft: draft_id,
            edit: edit_version,
            source,
            report: id,
        };
        if tx.get(REPORTS, &(self.network, id))?.is_none() {
            tx.put(REPORTS, &(self.network, id), &report, Some(0))?;
        }
        tx.put(RUNS, &(self.network, self.profile.clone()), &run, None)?;
        Ok(id)
    }
}
