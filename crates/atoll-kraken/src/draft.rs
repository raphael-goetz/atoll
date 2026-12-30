use std::collections::{BTreeMap, BTreeSet};

use atoll_store::{BlobId, ReadTransaction, Storage, Table, WriteTransaction};
use atoll_types::{
    AccountId, ApiError, ContentId, ErrorCode, NetworkId, ReleaseId, Timestamp, TokenId,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    Kraken, ReleaseKind, ReleaseManifest, Result, ReviewPolicy, RevisionRef, conflicts,
    release::{AUDIT, conflict, environment, release},
    schema::invalid,
    storage,
};

atoll_types::define_id!(DraftId, "drf");

/// A patch to the selected pins. Use a rename revision to stage a new key.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DraftEdit {
    /// Select an immutable authored revision. A tombstone stages removal.
    /// Submission rejects pins that would undo a deployed schema migration.
    Pin(RevisionRef),
    /// Remove from this environment without retiring the authored identity.
    Remove(ContentId),
    /// Drop the local change, inheriting the release's version again.
    Revert(ContentId),
}

/// Stored review evidence. Only decisions on the current candidate count.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Review {
    /// Exact submission digest seen by the reviewer.
    #[schemars(with = "String")]
    pub candidate: BlobId,
    /// Authenticated reviewer supplied by the caller.
    pub reviewer: AccountId,
    /// Delegated credential reference for an agent comment. Votes are human.
    #[serde(default)]
    pub agent: Option<TokenId>,
    /// Review action.
    pub decision: ReviewDecision,
    /// UTC time of the decision.
    pub at: Timestamp,
}

/// The last non-comment decision per reviewer determines their vote.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ReviewDecision {
    /// Discuss without changing an approval or a request.
    Comment(String),
    /// Approve this exact candidate or withdraw a previous objection.
    Approve,
    /// Block publication until the reviewer approves or the draft changes.
    RequestChanges(String),
}

/// State of the most recent submission. Publication also checks live settings
/// and generation, which may have changed since this state was recorded.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DraftStatus {
    /// Editable, with no current candidate.
    Editing,
    /// Submitted, awaiting the required approvals.
    InReview,
    /// One or more reviewers requested changes.
    ChangesRequested,
    /// All gates on this submission passed at the last review.
    Approved,
    /// Terminal. The enclosed ID is also the durable retry receipt.
    Published(ReleaseId),
    /// Terminal. The original edits and discussion are retained for audit.
    Discarded,
}

type Changes = BTreeMap<ContentId, Option<RevisionRef>>;

#[derive(Serialize, Deserialize)]
pub(crate) struct EditSnapshot {
    pub(crate) base: Option<ReleaseId>,
    pub(crate) changes: Changes,
}

/// A named changeset in one network and destination environment.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Draft {
    /// Stable draft identity.
    pub id: DraftId,
    /// Display name.
    pub name: String,
    /// Target environment.
    pub environment: String,
    /// Proposing account.
    pub author: AccountId,
    /// Non-secret delegated credential reference. The author is its issuer.
    #[serde(default)]
    pub agent: Option<TokenId>,
    /// Original author, including across successive promotions.
    pub content_author: AccountId,
    /// Destination head when opened or explicitly rebased.
    pub base: Option<ReleaseId>,
    /// Incremented on each changeset edit, independent of votes.
    pub edit_version: u64,
    // An ordinary draft inherits the released files. Only the installer
    // can attach an origin's checked replacement to an import.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) part_files: Option<crate::parts::FileChange>,
    /// Explicit pins by ID. A null value is an environment tombstone.
    pub changes: BTreeMap<ContentId, Option<RevisionRef>>,
    /// Changeset, promotion, or restoration of a retained manifest.
    pub kind: ReleaseKind,
    /// Most recently submitted digest. Cleared on every edit.
    pub candidate: Option<BlobId>,
    /// Lifecycle state at the last transition.
    pub status: DraftStatus,
    /// Closure time for discarded drafts, which have no publication record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discarded_at: Option<Timestamp>,
    /// Discussion and decisions across submissions, subject to privacy retention.
    pub reviews: Vec<Review>,
}

impl Draft {
    pub(crate) fn check_version(&self, expected: u64) -> Result<()> {
        if self.edit_version != expected {
            return Err(stale(expected, self.edit_version));
        }
        self.check_open()
    }

    fn check_open(&self) -> Result<()> {
        if matches!(self.status, DraftStatus::Published(_)) {
            return Err(conflict("draft already published"));
        }
        if self.status == DraftStatus::Discarded {
            return Err(conflict("draft already discarded"));
        }
        Ok(())
    }

    pub(crate) fn votes(&self) -> (BTreeSet<AccountId>, bool) {
        let mut decisions = BTreeMap::new();
        for review in &self.reviews {
            if review.agent.is_none() && Some(review.candidate) == self.candidate {
                match review.decision {
                    ReviewDecision::Comment(_) => continue,
                    ReviewDecision::Approve => decisions.insert(review.reviewer, true),
                    ReviewDecision::RequestChanges(_) => decisions.insert(review.reviewer, false),
                };
            }
        }
        let blocked = decisions.values().any(|approved| !approved);
        (
            decisions
                .into_iter()
                .filter_map(|(id, approved)| approved.then_some(id))
                .collect(),
            blocked,
        )
    }

    pub(crate) fn policy(&self, mut policy: ReviewPolicy) -> ReviewPolicy {
        // A solo environment still needs a human vote on a delegated change.
        if self.agent.is_some() {
            policy.required_approvals = policy.required_approvals.max(1);
        }
        policy
    }

    pub(crate) fn evaluate(&self, policy: ReviewPolicy) -> DraftStatus {
        let (approvals, blocked) = self.votes();
        let policy = self.policy(policy);
        if blocked {
            DraftStatus::ChangesRequested
        } else if approvals.len() >= usize::from(policy.required_approvals) {
            DraftStatus::Approved
        } else {
            DraftStatus::InReview
        }
    }
}

pub(crate) const DRAFTS: Table<(NetworkId, DraftId), Draft> = Table::new("kraken.drafts", 1);
pub(crate) const EDITS: Table<(NetworkId, DraftId, u64), EditSnapshot> =
    Table::new("kraken.draft_edits", 1);

pub(crate) fn draft(
    tx: &impl ReadTransaction,
    network: NetworkId,
    id: DraftId,
) -> atoll_store::Result<Draft> {
    Ok(tx
        .get(DRAFTS, &(network, id))?
        .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "unknown Kraken draft"))?
        .value)
}

fn stale(expected: u64, actual: u64) -> ApiError {
    let mut error = conflict("draft edit version changed");
    error.details = json!({"expected": expected, "actual": actual});
    error
}

fn apply(
    tx: &impl ReadTransaction,
    network: NetworkId,
    changes: &mut Changes,
    edits: &[DraftEdit],
) -> atoll_store::Result<()> {
    for &edit in edits {
        match edit {
            DraftEdit::Pin(pin) => {
                let row = storage::lookup(tx, network, pin.id, Some(pin.revision))?
                    .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "unknown Kraken revision"))?;
                changes.insert(pin.id, (!row.tombstone).then_some(pin));
            }
            DraftEdit::Remove(id) => {
                if storage::lookup(tx, network, id, None)?.is_none() {
                    return Err(ApiError::new(ErrorCode::NotFound, "unknown content ID").into());
                }
                changes.insert(id, None);
            }
            DraftEdit::Revert(id) => {
                changes.remove(&id);
            }
        }
    }
    Ok(())
}

fn pin(base: Option<&ReleaseManifest>, id: ContentId) -> Option<RevisionRef> {
    base?.content.get(&id).map(|row| row.reference())
}

// Keep disjoint changes and identical edits. Explicit resolutions apply after
// this comparison and must be guarded by the generation the editor inspected.
pub(crate) fn rebase(
    tx: &impl ReadTransaction,
    network: NetworkId,
    item: &Draft,
    head: Option<&ReleaseManifest>,
    resolutions: &[DraftEdit],
) -> atoll_store::Result<Changes> {
    let mut changes = item.changes.clone();
    if item.base == head.map(|m| m.release) {
        return Ok(changes);
    }
    let base = item.base.map(|id| release(tx, network, id)).transpose()?;
    let resolved: BTreeSet<_> = resolutions
        .iter()
        .map(|edit| match edit {
            DraftEdit::Pin(pin) => pin.id,
            DraftEdit::Revert(id) | DraftEdit::Remove(id) => *id,
        })
        .collect();
    let mut conflicts = Vec::new();
    for (&id, &proposed) in &item.changes {
        let before = pin(base.as_ref(), id);
        let current = pin(head, id);
        if current == before || current == proposed || resolved.contains(&id) {
            continue;
        }
        if proposed == before {
            changes.remove(&id);
        } else {
            conflicts
                .push(json!({"id": id, "base": before, "current": current, "proposed": proposed}));
        }
    }
    if !conflicts.is_empty() {
        let mut error = conflict("release changed the same content");
        error.details =
            json!({"conflicts": conflicts, "generation": head.map_or(0, |m| m.generation)});
        return Err(error.into());
    }
    // Implicit graph traversal must not resurrect a concurrent deletion.
    if let Some(base) = base {
        for id in base.content.into_keys() {
            if pin(head, id).is_none() {
                changes.entry(id).or_insert(None);
            }
        }
    }
    Ok(changes)
}

pub(crate) fn open(
    tx: &impl ReadTransaction,
    network: NetworkId,
    target: &str,
    name: &str,
    author: AccountId,
    agent: Option<TokenId>,
    kind: ReleaseKind,
) -> Result<Draft> {
    if name.trim().is_empty() {
        return Err(invalid("provide a draft name"));
    }
    let env = environment(tx, network, target)?;
    let content_author = match kind {
        ReleaseKind::Changes => author,
        ReleaseKind::Promotion(source) | ReleaseKind::Rollback(source) => {
            // Audit references outlive their manifests after collection.
            release(tx, network, source)?;
            let audit = tx
                .get(AUDIT, &(network, source))?
                .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "unknown content release audit"))?
                .value;
            match kind {
                ReleaseKind::Promotion(_) if audit.environment == target => {
                    return Err(invalid("promote to a different environment"));
                }
                ReleaseKind::Rollback(_)
                    if audit.environment != target || env.active == Some(source) =>
                {
                    return Err(invalid("select an older release for rollback"));
                }
                _ => {}
            }
            audit.content_author
        }
    };
    Ok(Draft {
        id: DraftId::generate(),
        name: name.into(),
        environment: env.name,
        author,
        agent,
        content_author,
        base: env.active,
        edit_version: 0,
        changes: BTreeMap::new(),
        part_files: None,
        kind,
        candidate: None,
        status: DraftStatus::Editing,
        discarded_at: None,
        reviews: Vec::new(),
    })
}

pub(crate) fn insert(
    tx: &mut impl WriteTransaction,
    network: NetworkId,
    item: &Draft,
) -> Result<()> {
    crate::retention::track(tx, network, crate::retention::Item::Draft(item.id))?;
    tx.put(DRAFTS, &(network, item.id), item, Some(0))?;
    Ok(())
}

pub(crate) fn advance(item: &mut Draft, expected: u64) -> Result<()> {
    item.check_version(expected)?;
    if item.kind != ReleaseKind::Changes {
        return Err(conflict("retained snapshots cannot be edited"));
    }
    item.edit_version = expected
        .checked_add(1)
        .ok_or(atoll_store::Error::Exhausted)?;
    item.candidate = None;
    item.status = DraftStatus::Editing;
    Ok(())
}

pub(crate) fn discard(item: &Draft, expected: u64) -> Result<Draft> {
    item.check_version(expected)?;
    let mut discarded = item.clone();
    discarded.status = DraftStatus::Discarded;
    discarded.discarded_at = Some(Timestamp::now());
    discarded.candidate = None;
    Ok(discarded)
}

pub(crate) fn save(
    tx: &mut impl WriteTransaction,
    network: NetworkId,
    before: &Draft,
    after: &Draft,
) -> Result<()> {
    if draft(tx, network, before.id)? != *before {
        return Err(conflict("draft changed before save"));
    }
    crate::parts::ownership::check_import_change(tx, network, before)?;
    let previous = EditSnapshot {
        base: before.base,
        changes: before.changes.clone(),
    };
    tx.put(
        EDITS,
        &(network, before.id, before.edit_version),
        &previous,
        Some(0),
    )?;
    tx.put(DRAFTS, &(network, before.id), after, None)?;
    Ok(())
}

impl<S: Storage> Kraken<S> {
    /// Start an independent changeset against the current destination release.
    pub fn create_draft(&self, target: &str, name: &str, author: AccountId) -> Result<Draft> {
        self.open_draft(target, name, author, ReleaseKind::Changes)
    }

    /// Propose the exact retained snapshot for another environment. Submit,
    /// review and publish the returned draft under the destination policy.
    pub fn promote(&self, source: ReleaseId, target: &str, author: AccountId) -> Result<Draft> {
        self.open_draft(target, "Promotion", author, ReleaseKind::Promotion(source))
    }

    /// Propose an older snapshot as a new generation of its own environment.
    pub fn rollback(&self, source: ReleaseId, author: AccountId) -> Result<Draft> {
        self.open_draft(
            &self.release_audit(source)?.environment,
            "Rollback",
            author,
            ReleaseKind::Rollback(source),
        )
    }

    fn open_draft(
        &self,
        target: &str,
        name: &str,
        author: AccountId,
        kind: ReleaseKind,
    ) -> Result<Draft> {
        Ok(self.store.write(|tx| {
            // Read promotion and restore provenance in the same writer that
            // inserts the draft, so a concurrent erasure cannot be undone.
            let draft = open(tx, self.network, target, name, author, None, kind)?;
            insert(tx, self.network, &draft)?;
            let action = match kind {
                ReleaseKind::Changes => "kraken.draft.create",
                ReleaseKind::Promotion(_) => "kraken.release.promote",
                ReleaseKind::Rollback(_) => "kraken.release.restore",
            };
            crate::history::record(
                tx,
                self.network,
                self.attribution.by(author),
                action,
                &draft.id,
                &(),
                &draft,
            )?;
            Ok(draft)
        })?)
    }

    /// Fetch a draft with its decision history.
    pub fn draft(&self, id: DraftId) -> Result<Draft> {
        Ok(self.store.read(|tx| draft(tx, self.network, id))?)
    }

    /// Apply a batch at the expected version. Stale edits never modify a draft.
    /// Conflict values are for callers authorized to read all three revisions.
    pub fn save_draft(&self, id: DraftId, expected: u64, edits: &[DraftEdit]) -> Result<Draft> {
        self.edit(id, expected, None, edits)
    }

    /// Resolve conflicts against an inspected destination generation. Supply
    /// a pin, removal or revert for every conflict. Revert accepts the head.
    /// Ordinary disjoint changes are already rebased automatically at submission.
    pub fn rebase_draft(
        &self,
        id: DraftId,
        expected: u64,
        generation: u64,
        resolutions: &[DraftEdit],
    ) -> Result<Draft> {
        self.edit(id, expected, Some(generation), resolutions)
    }

    fn edit(
        &self,
        id: DraftId,
        expected: u64,
        generation: Option<u64>,
        edits: &[DraftEdit],
    ) -> Result<Draft> {
        let result = self.store.write(|tx| {
            let previous = draft(tx, self.network, id)?;
            previous.check_open()?;
            // A proposed revision only exists in its owning draft. The raw
            // pin editor and its conflict reader can only resolve durable saves.
            if previous.agent.is_some()
                || tx
                    .get(crate::operations::BRIEFS, &(self.network, id))?
                    .is_some()
                || !crate::operations::pending(tx, self.network, id)?.is_empty()
            {
                return Err(conflict("edit a managed draft through Kraken operations").into());
            }
            if previous.edit_version != expected {
                return Ok(Err(previous));
            }
            let mut item = previous.clone();
            advance(&mut item, expected)?;
            if let Some(generation) = generation {
                let env = environment(tx, self.network, &item.environment)?;
                if env.generation != generation {
                    return Err(conflict("environment changed during conflict resolution").into());
                }
                let head = env
                    .active
                    .map(|id| release(tx, self.network, id))
                    .transpose()?;
                item.changes = rebase(tx, self.network, &item, head.as_ref(), edits)?;
                item.base = env.active;
            }
            apply(tx, self.network, &mut item.changes, edits)?;
            if item.changes == previous.changes && item.base == previous.base {
                return Err(invalid("provide a change to the draft").into());
            }
            save(tx, self.network, &previous, &item)?;
            crate::history::record(
                tx,
                self.network,
                self.attribution.by(item.author),
                "kraken.draft.save",
                &id,
                &previous,
                &item,
            )?;
            Ok(Ok(item))
        })?;
        match result {
            Ok(saved) => Ok(saved),
            Err(current) => Err(self.edit_conflict(&current, expected, edits)?),
        }
    }

    // Read large payloads only after releasing the writer. Revision pins and
    // old edit snapshots are immutable, so the diagnostics match the failed CAS.
    fn edit_conflict(
        &self,
        current: &Draft,
        expected: u64,
        edits: &[DraftEdit],
    ) -> Result<ApiError> {
        let mut error = stale(expected, current.edit_version);
        if expected > current.edit_version {
            return Ok(error);
        }
        let (before, proposed, base_release, current_release) = self.store.read(|tx| {
            let before = tx
                .get(EDITS, &(self.network, current.id, expected))?
                .ok_or_else(|| ApiError::new(ErrorCode::Internal, "missing draft version"))?
                .value;
            let mut proposed = before.changes.clone();
            apply(tx, self.network, &mut proposed, edits)?;
            let load = |id| release(tx, self.network, id);
            let base_release = before.base.map(load).transpose()?;
            let current_release = current.base.map(load).transpose()?;
            Ok((before.changes, proposed, base_release, current_release))
        })?;
        let ids: BTreeSet<_> = before.keys().chain(proposed.keys()).copied().collect();
        let mut items = Vec::new();
        for id in ids {
            let resolve = |changes: &Changes, release: &Option<ReleaseManifest>| {
                changes
                    .get(&id)
                    .copied()
                    .unwrap_or_else(|| pin(release.as_ref(), id))
            };
            let (base, now, new) = (
                resolve(&before, &base_release),
                resolve(&current.changes, &current_release),
                resolve(&proposed, &base_release),
            );
            if base != new && base != now && now != new {
                let fields = conflicts::fields(
                    self.edit_value(base)?.as_ref(),
                    self.edit_value(now)?.as_ref(),
                    self.edit_value(new)?.as_ref(),
                );
                items.push(json!({"id": id, "base": base, "current": now, "proposed": new, "fields": fields}));
            }
        }
        error.details["conflicts"] = Value::Array(items);
        Ok(error)
    }

    fn edit_value(&self, pin: Option<RevisionRef>) -> Result<Option<Value>> {
        let Some(pin) = pin else {
            return Ok(None);
        };
        let row = self
            .get(pin.id, Some(pin.revision))?
            .ok_or_else(|| ApiError::new(ErrorCode::Internal, "missing draft revision"))?;
        Ok(Some(
            json!({"key": row.key, "schema": row.schema, "schema_version": row.schema_version, "payload": row.payload}),
        ))
    }
}
