//! Map-scoped reviews, immutable publications and generation-fenced channels.
//! Compute a [ReleasePlan] on a read snapshot. Commit it in the transaction
//! that also records the actor's receipt, audit record and outbox event.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use atoll_store::{BlobId, ReadTransaction, Storage, Table, WriteTransaction, WriteTx};
use atoll_types::{Impact, OperationId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    MapAction, MapId, MapMetadata, MapPolicy, MapStore, Result, ValidationProfile, WorldError,
    catalog, invalid, snapshot::EPOCH,
};

atoll_types::define_id!(CandidateId, "cand");
atoll_types::define_id!(MapReleaseId, "mrel");

/// All three values must match, even on a resubmission of identical bytes.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CandidateKey {
    /// World in the authenticated project.
    pub map: MapId,
    /// Unique submission round.
    pub candidate: CandidateId,
    /// Frozen manifest, never a mutable branch reference.
    #[schemars(with = "String")]
    pub revision: BlobId,
}

/// Reviewed target and game rules. Only map administrators may change these.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ReleaseProfile {
    /// Canonical address of every validation input except the candidate.
    #[schemars(with = "String")]
    pub digest: BlobId,
    /// Inputs used by both authoring and publication checks.
    pub profile: ValidationProfile,
}

/// A successful run. No public API accepts an externally supplied report.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ValidationEvidence {
    /// Hash of candidate, profile and verified size.
    #[schemars(with = "String")]
    pub digest: BlobId,
    /// Reviewed submission.
    pub key: CandidateKey,
    /// Includes runtime and game binaries, inventory, rules, suite and seed.
    #[schemars(with = "String")]
    pub profile: BlobId,
    /// Unique object bytes in this snapshot, excluding parent snapshots.
    pub size_bytes: u64,
}

/// One reviewer's vote on a particular passing run.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Approval {
    /// Opaque authenticated subject.
    pub reviewer: String,
    /// Exact reviewed manifest and round.
    pub key: CandidateKey,
    /// Passing report seen by the reviewer.
    #[schemars(with = "String")]
    pub evidence: BlobId,
}

/// Decisions on the current submission.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    /// Approve the exact passing report and revision.
    Approve,
    /// Close this round. A new submission starts with no votes or evidence.
    RequestChanges,
}

/// A pinned branch head remains stable while the branch continues advancing.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Candidate {
    /// Submission identity.
    pub key: CandidateKey,
    /// Source branch, recorded for attribution only.
    pub branch: String,
    /// Latest successful run on the current profile.
    pub evidence: Option<ValidationEvidence>,
    /// At most one vote per subject.
    pub approvals: Vec<Approval>,
    /// Reviewer who blocked publication, if any.
    pub changes_requested_by: Option<String>,
    /// Set once when published.
    pub published: Option<MapReleaseId>,
}

impl Candidate {
    /// Stable handle for subsequent review operations.
    pub fn key(&self) -> CandidateKey {
        self.key
    }

    fn open(&self) -> Result<()> {
        if self.published.is_some() || self.changes_requested_by.is_some() {
            return Err(WorldError::Conflict);
        }
        Ok(())
    }
}

/// Fully reconstructable record independent of the current review and channel.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct MapRelease {
    /// Publication identity, independent of the manifest address.
    pub id: MapReleaseId,
    /// Original submission and exact manifest.
    pub candidate: CandidateKey,
    /// Recorded votes on this submission.
    pub approvals: Vec<Approval>,
    /// Successful validation evidence.
    pub evidence: ValidationEvidence,
    /// Immutable target and game rules used to produce the evidence.
    pub profile: ReleaseProfile,
    /// Worlds and dimension IDs affected by deploying this release.
    pub worlds: BTreeMap<MapId, Vec<String>>,
}

/// One atomic channel head and the previous releases eligible for rollback.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Channel {
    /// Starts at one and advances on every switch, including rollback.
    pub generation: u64,
    /// Current concrete release.
    pub release: MapReleaseId,
    /// Previously deployed releases, oldest first.
    pub history: Vec<MapReleaseId>,
}

/// Compare-and-swap input for promotion and rollback.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ChannelChange {
    /// Owning map.
    pub map: MapId,
    /// Lowercase channel label.
    pub channel: String,
    /// Zero creates a channel. A stale value never overwrites a newer decision.
    pub expected_generation: u64,
    /// Exact retained publication.
    pub release: MapReleaseId,
}

/// Small mutable index per map. Published records are stored separately.
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
pub struct ReleaseIndex {
    /// Current validation policy.
    pub profile: Option<ReleaseProfile>,
    /// Latest round on each branch. A submission supersedes its predecessor.
    pub candidates: BTreeMap<String, Candidate>,
    /// Retained publications available for direct pins and rollback.
    pub releases: BTreeSet<MapReleaseId>,
    /// Deployment pointers.
    pub channels: BTreeMap<String, Channel>,
}

type ProjectMap = (String, MapId);
pub(crate) const INDEX: Table<ProjectMap, ReleaseIndex> = Table::new("world.release_index", 1);
pub(crate) const RELEASES: Table<(String, MapId, MapReleaseId), MapRelease> =
    Table::new("world.releases", 1);

pub(crate) fn release(
    tx: &impl ReadTransaction,
    scope: &str,
    map: MapId,
    id: MapReleaseId,
) -> Result<MapRelease> {
    tx.get(RELEASES, &(scope.into(), map, id))?
        .map(|r| r.value)
        .ok_or(WorldError::NotFound)
}

pub(crate) fn index(tx: &impl ReadTransaction, scope: &str, map: MapId) -> Result<ReleaseIndex> {
    catalog::record(tx, scope, map)?;
    Ok(tx
        .get(INDEX, &(scope.into(), map))?
        .map(|r| r.value)
        .unwrap_or_default())
}

fn digest(value: &impl Serialize) -> Result<BlobId> {
    Ok(BlobId::digest(&serde_json::to_vec(value)?))
}

impl ReleaseIndex {
    fn profile(&self) -> Result<&ReleaseProfile> {
        self.profile
            .as_ref()
            .ok_or_else(|| invalid("profile", "configure a release target first"))
    }

    fn candidate(&self, key: CandidateKey) -> Result<&Candidate> {
        self.candidates
            .values()
            .find(|c| c.key == key)
            .ok_or(WorldError::Conflict)
    }

    fn set_candidate(&mut self, candidate: &Candidate) {
        self.candidates
            .insert(candidate.branch.clone(), candidate.clone());
    }
}

// Short-lived, trusted plan. The proposed writes never come back from JSON.
struct WriteSet {
    key: ProjectMap,
    version: u64,
    catalog_version: u64,
    policy_version: u64,
    epoch: OperationId,
    next: ReleaseIndex,
    publication: Option<MapRelease>,
}

/// Prepared immutable inputs and proposed catalog changes. Use [Self::check]
/// in the plan comparison and [Self::commit] in the same writer transaction.
pub struct ReleasePlan<T> {
    writes: WriteSet,
    output: T,
    /// Public impact, with generated IDs omitted until commit.
    pub impact: Impact,
}

impl WriteSet {
    fn plan<T>(self, output: T, changes: Value) -> ReleasePlan<T> {
        let impact = Impact {
            resources: vec![self.key.1.to_string()],
            changes,
            ..Impact::default()
        };
        ReleasePlan {
            writes: self,
            output,
            impact,
        }
    }
}

impl<T: Clone> ReleasePlan<T> {
    /// Recheck authority, expected state and the collection fence. The
    /// transient epoch fences the staged work, without invalidating old plans
    /// whose unmodified inputs have since been reverified.
    pub fn check(&self, tx: &impl ReadTransaction) -> Result<Value> {
        let w = &self.writes;
        if tx.get(INDEX, &w.key)?.map_or(0, |r| r.version) != w.version
            || catalog::record(tx, &w.key.0, w.key.1)?.version != w.catalog_version
            || crate::access::policy_version(tx, &w.key.0, w.key.1)? != w.policy_version
            || tx.get(EPOCH, &())?.map(|r| r.value) != Some(w.epoch)
        {
            return Err(WorldError::Conflict);
        }
        Ok(json!({"catalog": w.catalog_version, "releases": w.version, "policy": w.policy_version}))
    }

    /// Apply exactly the checked state. Propagate errors to abort the caller's transaction.
    pub fn commit(&self, tx: &mut WriteTx) -> Result<T> {
        self.check(tx)?;
        let w = &self.writes;
        if let Some(record) = &w.publication {
            tx.put(
                RELEASES,
                &(w.key.0.clone(), w.key.1, record.id),
                record,
                Some(0),
            )?;
        }
        tx.put(INDEX, &w.key, &w.next, Some(w.version))?;
        Ok(self.output.clone())
    }
}

impl MapStore {
    fn writes(&self, tx: &impl ReadTransaction, scope: &str, map: MapId) -> Result<WriteSet> {
        let row = catalog::record(tx, scope, map)?;
        if row.value.archived {
            return Err(WorldError::Conflict);
        }
        let key = (scope.to_owned(), map);
        let (version, next) = tx
            .get(INDEX, &key)?
            .map(|r| (r.version, r.value))
            .unwrap_or_default();
        Ok(WriteSet {
            key,
            version,
            next,
            catalog_version: row.version,
            policy_version: crate::access::policy_version(tx, scope, map)?,
            epoch: tx.get(EPOCH, &())?.ok_or(WorldError::Conflict)?.value,
            publication: None,
        })
    }

    /// Inspect review and deployment state only when the caller can see all referenced worlds.
    pub fn release_index(
        &self,
        tx: &impl ReadTransaction,
        scope: &str,
        actor: &str,
        map: MapId,
    ) -> Result<ReleaseIndex> {
        let index = index(tx, scope, map)?;
        let check = |revision| self.authorize_map(tx, scope, map, actor, MapAction::Read, revision);
        for revision in catalog::record(tx, scope, map)?
            .value
            .branches
            .into_values()
        {
            check(revision)?;
        }
        for candidate in index.candidates.values() {
            check(candidate.key.revision)?;
        }
        for &id in &index.releases {
            check(release(tx, scope, map, id)?.candidate.revision)?;
        }
        Ok(index)
    }

    /// Read one retained release, including all of its evidence.
    pub fn map_release(
        &self,
        tx: &impl ReadTransaction,
        scope: &str,
        actor: &str,
        map: MapId,
        id: MapReleaseId,
    ) -> Result<MapRelease> {
        let record = release(tx, scope, map, id)?;
        self.authorize_map(
            tx,
            scope,
            map,
            actor,
            MapAction::Read,
            record.candidate.revision,
        )?;
        Ok(record)
    }

    /// Load the submitted revision for Studio or an isolated playtest.
    pub fn candidate_view(
        &self,
        tx: &impl ReadTransaction,
        scope: &str,
        actor: &str,
        key: CandidateKey,
    ) -> Result<(Candidate, MapMetadata)> {
        let index = index(tx, scope, key.map)?;
        let candidate = index.candidate(key)?;
        self.authorize_map(tx, scope, key.map, actor, MapAction::Read, key.revision)?;
        Ok((candidate.clone(), self.metadata(key.revision)?))
    }

    /// Change the authoritative game and runtime inputs. Invalidate all
    /// unpublished reports and votes, even if a later change restores a pin.
    pub fn configure(
        &self,
        tx: &impl ReadTransaction,
        scope: &str,
        actor: &str,
        map: MapId,
        expected: Option<BlobId>,
        profile: &ValidationProfile,
    ) -> Result<ReleasePlan<ReleaseProfile>> {
        MapPolicy::get(tx, scope, map, actor)?;
        let mut w = self.writes(tx, scope, map)?;
        let next = ReleaseProfile {
            profile: profile.clone(),
            digest: digest(profile)?,
        };
        if w.next.profile.as_ref().map(|p| p.digest) != expected || Some(next.digest) == expected {
            return Err(WorldError::Conflict);
        }
        for (path, blob) in profile_objects(profile) {
            self.store
                .blobs()
                .verify(blob)
                .map_err(|source| WorldError::Object {
                    path: path.into(),
                    source,
                })?;
        }
        if let Some(registry) = profile.target.dependencies.registry {
            for (name, id) in self.registry_assets(registry)? {
                self.store
                    .blobs()
                    .verify(id)
                    .map_err(|source| WorldError::Object {
                        path: format!("dependencies.registry/assets/{name}"),
                        source,
                    })?;
            }
        }
        for candidate in w
            .next
            .candidates
            .values_mut()
            .filter(|c| c.published.is_none())
        {
            candidate.approvals.clear();
            candidate.evidence = None;
        }
        w.next.profile = Some(next.clone());
        let changes = json!({"previous": expected, "profile": next.digest, "runtime": profile.runtime_digest, "game": profile.game, "suite": profile.suite_version, "seed": profile.seed});
        Ok(w.plan(next, changes))
    }

    /// Freeze only the observed head. Resubmission starts a fresh review round.
    pub fn submit(
        &self,
        tx: &impl ReadTransaction,
        scope: &str,
        actor: &str,
        map: MapId,
        branch: &str,
        revision: BlobId,
    ) -> Result<ReleasePlan<Candidate>> {
        let mut w = self.writes(tx, scope, map)?;
        if catalog::head(tx, scope, map, branch)? != revision {
            return Err(WorldError::Conflict);
        }
        self.authorize_map(tx, scope, map, actor, MapAction::Edit, revision)?;
        if let Some(previous) = w.next.candidates.get(branch) {
            self.authorize_map(
                tx,
                scope,
                map,
                actor,
                MapAction::Edit,
                previous.key.revision,
            )?;
        }
        self.manifest(revision)?;
        let candidate = Candidate {
            key: CandidateKey {
                map,
                candidate: CandidateId::generate(),
                revision,
            },
            branch: branch.into(),
            evidence: None,
            approvals: Vec::new(),
            changes_requested_by: None,
            published: None,
        };
        w.next.set_candidate(&candidate);
        Ok(w.plan(candidate, json!({"branch":branch, "revision":revision})))
    }

    fn checked_candidate(
        &self,
        tx: &impl ReadTransaction,
        scope: &str,
        actor: &str,
        key: CandidateKey,
        action: MapAction,
    ) -> Result<(WriteSet, Candidate)> {
        let w = self.writes(tx, scope, key.map)?;
        let candidate = w.next.candidate(key)?.clone();
        self.authorize_map(tx, scope, key.map, actor, action, key.revision)?;
        candidate.open()?;
        Ok((w, candidate))
    }

    fn evidence(&self, key: CandidateKey, profile: &ReleaseProfile) -> Result<ValidationEvidence> {
        self.validate_release(key.revision, &profile.profile)?;
        Self::report(key, profile, self.release_size(key.revision)?)
    }

    fn report(
        key: CandidateKey,
        profile: &ReleaseProfile,
        size_bytes: u64,
    ) -> Result<ValidationEvidence> {
        Ok(ValidationEvidence {
            key,
            profile: profile.digest,
            size_bytes,
            digest: digest(&(key, profile.digest, size_bytes))?,
        })
    }

    /// Run the same validator used by publication on the frozen objects.
    pub fn validate_candidate(
        &self,
        tx: &impl ReadTransaction,
        scope: &str,
        actor: &str,
        key: CandidateKey,
    ) -> Result<ReleasePlan<ValidationEvidence>> {
        self.validate_for(tx, scope, actor, key, None)
    }

    fn validate_for(
        &self,
        tx: &impl ReadTransaction,
        scope: &str,
        actor: &str,
        key: CandidateKey,
        arena: Option<&crate::GameArena>,
    ) -> Result<ReleasePlan<ValidationEvidence>> {
        let (mut w, mut candidate) =
            self.checked_candidate(tx, scope, actor, key, MapAction::Edit)?;
        let target = w.next.profile()?;
        let evidence = if let Some(checked) = arena {
            checked.world.check(tx)?;
            let mut profile = ValidationProfile::vanilla(checked.runtime);
            profile.seed = target.profile.seed;
            profile.game = target.profile.game;
            if checked.world.id() != key.revision || profile != target.profile {
                return Err(WorldError::Conflict);
            }
            // The component may only have arrived with this transaction.
            if let Some(game) = profile.game {
                self.store.blobs().verify(game)?;
            }
            Self::report(key, target, checked.size_bytes)?
        } else {
            self.evidence(key, target)?
        };
        if candidate.evidence.as_ref() != Some(&evidence) {
            candidate.approvals.clear();
        }
        candidate.evidence = Some(evidence.clone());
        w.next.set_candidate(&candidate);
        Ok(w.plan(evidence.clone(), json!(evidence)))
    }

    /// Approve a passing revision or close the round and request a replacement.
    pub fn review(
        &self,
        tx: &impl ReadTransaction,
        scope: &str,
        actor: &str,
        key: CandidateKey,
        decision: Decision,
    ) -> Result<ReleasePlan<Candidate>> {
        let (mut w, mut candidate) =
            self.checked_candidate(tx, scope, actor, key, MapAction::Review)?;
        match decision {
            Decision::Approve => {
                let evidence = candidate
                    .evidence
                    .as_ref()
                    .ok_or_else(|| invalid("evidence", "validation required before approval"))?;
                if evidence.key != key
                    || evidence.profile != w.next.profile()?.digest
                    || candidate.approvals.iter().any(|a| a.reviewer == actor)
                {
                    return Err(WorldError::Conflict);
                }
                candidate.approvals.push(Approval {
                    reviewer: actor.into(),
                    key,
                    evidence: evidence.digest,
                });
            }
            Decision::RequestChanges => {
                candidate.approvals.clear();
                candidate.changes_requested_by = Some(actor.into());
            }
        }
        let changes = json!({"key": key, "decision": decision, "evidence": candidate.evidence});
        w.next.set_candidate(&candidate);
        Ok(w.plan(candidate, changes))
    }

    /// Recompute evidence against the current target. Never accept a client
    /// report, a vote on a different round or a stale dependency inventory.
    pub fn publish(
        &self,
        tx: &impl ReadTransaction,
        scope: &str,
        actor: &str,
        key: CandidateKey,
        evidence: BlobId,
    ) -> Result<ReleasePlan<MapRelease>> {
        self.publish_with(tx, scope, actor, key, evidence, None)
    }

    /// The game's apply is one review of its own copy. Keep the normal
    /// edit, review and release checks, sharing evidence only in this writer.
    pub fn publish_game(
        &self,
        tx: &mut WriteTx,
        scope: &str,
        actor: &str,
        reviewer: &str,
        key: CandidateKey,
        arena: Option<&crate::GameArena>,
    ) -> Result<MapRelease> {
        let fresh = self
            .validate_for(tx, scope, actor, key, arena)?
            .commit(tx)?;
        self.review(tx, scope, reviewer, key, Decision::Approve)?
            .commit(tx)?;
        self.publish_with(tx, scope, actor, key, fresh.digest, Some(&fresh))?
            .commit(tx)
    }

    fn publish_with(
        &self,
        tx: &impl ReadTransaction,
        scope: &str,
        actor: &str,
        key: CandidateKey,
        evidence: BlobId,
        fresh: Option<&ValidationEvidence>,
    ) -> Result<ReleasePlan<MapRelease>> {
        let (mut w, mut candidate) =
            self.checked_candidate(tx, scope, actor, key, MapAction::Release)?;
        let profile = w.next.profile()?.clone();
        let report = candidate
            .evidence
            .as_ref()
            .ok_or_else(|| invalid("evidence", "missing validation evidence"))?;
        if report.digest != evidence || report.key != key || report.profile != profile.digest {
            return Err(invalid(
                "evidence",
                "validation evidence does not match this candidate",
            ));
        }
        if candidate.approvals.is_empty()
            || candidate
                .approvals
                .iter()
                .any(|vote| vote.key != key || vote.evidence != evidence)
        {
            return Err(invalid(
                "approvals",
                "approval of this exact candidate is required",
            ));
        }
        let current = match fresh {
            Some(checked) => checked == report,
            None => &self.evidence(key, &profile)? == report,
        };
        if !current {
            return Err(invalid("evidence", "validation inputs have changed"));
        }
        let record = MapRelease {
            id: MapReleaseId::generate(),
            candidate: key,
            approvals: candidate.approvals.clone(),
            evidence: report.clone(),
            profile,
            worlds: BTreeMap::from([(
                key.map,
                self.manifest(key.revision)?
                    .dimensions
                    .into_keys()
                    .collect(),
            )]),
        };
        candidate.published = Some(record.id);
        w.next.set_candidate(&candidate);
        w.next.releases.insert(record.id);
        w.publication = Some(record.clone());
        let changes = json!({"candidate": key, "evidence": report, "worlds": record.worlds, "approvals": record.approvals.len()});
        Ok(w.plan(record, changes))
    }

    /// Promote a retained publication or restore a previous channel head.
    /// No running instance, live world or player data is mutated.
    pub fn move_channel(
        &self,
        tx: &impl ReadTransaction,
        scope: &str,
        actor: &str,
        input: &ChannelChange,
        rollback: bool,
    ) -> Result<ReleasePlan<Channel>> {
        let mut w = self.writes(tx, scope, input.map)?;
        if input.channel.is_empty()
            || input.channel.len() > 64
            || !input
                .channel
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-'))
        {
            return Err(invalid("channel", "invalid channel label"));
        }
        let before = w.next.channels.get(&input.channel);
        if before.map_or(0, |c| c.generation) != input.expected_generation
            || before.is_some_and(|c| c.release == input.release)
            || rollback && !before.is_some_and(|c| c.history.contains(&input.release))
        {
            return Err(WorldError::Conflict);
        }
        let load = |id| {
            let r = release(tx, scope, input.map, id)?;
            self.authorize_map(
                tx,
                scope,
                input.map,
                actor,
                MapAction::Release,
                r.candidate.revision,
            )?;
            Ok::<_, WorldError>(r)
        };
        let old = before.map(|c| load(c.release)).transpose()?;
        let target = load(input.release)?;
        self.validate_published(target.candidate.revision, &target.profile.profile)?;
        let mut history = before.map(|c| c.history.clone()).unwrap_or_default();
        if let Some(old) = &old {
            history.push(old.id);
        }
        let next = Channel {
            generation: input
                .expected_generation
                .checked_add(1)
                .ok_or(WorldError::Conflict)?,
            release: target.id,
            history,
        };
        let changes = json!({
            "channel":input.channel, "rollback":rollback, "before":before.map(|c| c.release),
            "after":target.id, "generation":next.generation, "worlds":target.worlds,
            "revision":target.candidate.revision, "size_bytes":target.evidence.size_bytes,
            "previous_size_bytes":old.map(|r| r.evidence.size_bytes)
        });
        w.next.channels.insert(input.channel.clone(), next.clone());
        Ok(w.plan(next, changes))
    }
}

fn profile_objects(profile: &ValidationProfile) -> impl Iterator<Item = (&'static str, BlobId)> {
    [
        ("runtime_digest", Some(profile.runtime_digest)),
        ("game", profile.game),
        ("dependencies.pack", profile.target.dependencies.pack),
        (
            "dependencies.registry",
            profile.target.dependencies.registry,
        ),
    ]
    .into_iter()
    .filter_map(|(path, id)| Some((path, id?)))
}

pub(crate) fn roots(
    maps: &MapStore,
    tx: &impl ReadTransaction,
    scope: &str,
    map: MapId,
    revisions: &mut Vec<BlobId>,
    live: &mut HashSet<BlobId>,
) -> Result<()> {
    if let Some(row) = tx.get(INDEX, &(scope.to_owned(), map))? {
        let retain_profile = |p: &ReleaseProfile, live: &mut HashSet<_>| {
            live.extend(profile_objects(&p.profile).map(|(_, blob)| blob));
            live.extend(p.profile.target.placements.values().map(|(blob, _)| *blob));
        };
        if let Some(profile) = &row.value.profile {
            retain_profile(profile, live);
            // The target may have changed before a branch repins its registry.
            // Published registries are also traversed via their own manifests.
            if let Some(registry) = profile.profile.target.dependencies.registry {
                live.extend(maps.registry_assets(registry)?.into_values());
            }
        }
        revisions.extend(row.value.candidates.values().map(|c| c.key.revision));
        for id in row.value.releases {
            let publication = release(tx, scope, map, id)?;
            revisions.push(publication.candidate.revision);
            retain_profile(&publication.profile, live);
        }
    }
    Ok(())
}
