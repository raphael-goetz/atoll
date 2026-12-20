use std::collections::{BTreeMap, BTreeSet, HashSet};

use atoll_store::{BlobId, ReadTransaction, Storage, Table, WriteTransaction};
use atoll_types::{AccountId, ApiError, ContentId, ErrorCode, NetworkId, ReleaseId, Timestamp};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{
    BuildOutput, Draft, DraftId, DraftStatus, Environment, Kraken, ReleaseAudit, ReleaseKind,
    ReleaseManifest, Result, Review, ReviewDecision, RevisionMetadata, canonical_json,
    draft::{DRAFTS, draft, rebase},
    graph,
    release::{
        AUDIT, ENVIRONMENTS, RELEASES, conflict, environment, environments, release,
        unknown_environment,
    },
    schema::{invalid, valid_id},
    storage,
};

/// An immutable review target. Its digest covers the proposed deployment,
/// including the destination, exact parent, generation, policy and edit version.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Candidate {
    /// Changeset or snapshot transfer under review.
    pub draft: DraftId,
    /// Version at submission.
    pub edit_version: u64,
    /// Target settings revision at submission.
    pub settings_version: u64,
    /// Approval token for this exact submission, distinct from the reusable snapshot digest.
    pub digest: BlobId,
    /// Fully resolved, verified proposal. Only publication adds it to history.
    pub manifest: ReleaseManifest,
}

const CANDIDATES: Table<(NetworkId, BlobId), Candidate> = Table::new("kraken.candidates", 1);

type Content = BTreeMap<ContentId, RevisionMetadata>;

fn hash(value: impl Serialize) -> atoll_store::Result<BlobId> {
    let value = serde_json::to_value(value)?;
    Ok(BlobId::digest(&canonical_json(&value)?))
}

fn candidate(
    tx: &impl ReadTransaction,
    network: NetworkId,
    digest: BlobId,
) -> atoll_store::Result<Candidate> {
    Ok(tx
        .get(CANDIDATES, &(network, digest))?
        .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "unknown Kraken candidate"))?
        .value)
}

fn check_candidate(item: &Draft, digest: BlobId) -> Result<()> {
    if item.candidate != Some(digest) {
        return Err(conflict("submit and review the current draft"));
    }
    Ok(())
}

fn check_target(proposal: &Candidate, env: &Environment) -> Result<()> {
    if proposal.settings_version != env.settings_version {
        return Err(conflict(
            "environment settings changed, resubmit for review",
        ));
    }
    if proposal.manifest.parent != env.active
        || env.generation.checked_add(1) != Some(proposal.manifest.generation)
    {
        let mut error = conflict("environment generation changed, resubmit to rebase");
        error.details =
            json!({"expected": proposal.manifest.generation - 1, "actual": env.generation});
        return Err(error);
    }
    env.check(&proposal.manifest.compatibility)
}

// Reconcile explicit changes against the current release, never against mutable
// authoring heads. A draft selecting the original value has no local delta.
fn resolve_changes(
    tx: &impl ReadTransaction,
    network: NetworkId,
    item: &Draft,
    head: Option<&ReleaseManifest>,
) -> atoll_store::Result<Content> {
    let changes = rebase(tx, network, item, head, &[])?;
    let mut pins: BTreeMap<_, _> = head
        .into_iter()
        .flat_map(|m| m.content.values())
        .map(|row| (row.id, row.reference()))
        .collect();
    let mut removed = BTreeSet::new();
    for (id, proposed) in changes {
        match proposed {
            Some(pin) => {
                pins.insert(id, pin);
            }
            None => {
                pins.remove(&id);
                removed.insert(id);
            }
        }
    }
    graph::resolve(tx, network, pins, &removed)
}

enum Inputs {
    Changes(Content),
    Retained(Box<ReleaseManifest>),
}

impl<S: Storage> Kraken<S> {
    /// Read a frozen candidate, including a previous round of review.
    pub fn candidate(&self, digest: BlobId) -> Result<Candidate> {
        Ok(self.store.read(|tx| candidate(tx, self.network, digest))?)
    }

    /// Submit a JSON-only changeset or a retained snapshot. A changeset on top
    /// of compiled outputs requires an explicit builder via [Self::submit_with].
    pub fn submit_draft(&self, id: DraftId, expected: u64) -> Result<Candidate> {
        self.submit(id, expected, true, |_| Ok(BuildOutput::default()))
    }

    /// Freeze and automatically rebase the draft, then build outside the
    /// transaction. The builder receives the entire pinned graph. It must stage
    /// all declared outputs in this store and maintain in-flight GC roots.
    /// Promotions and rollbacks reuse their source verbatim and skip the builder.
    pub fn submit_with(
        &self,
        id: DraftId,
        expected: u64,
        build: impl FnOnce(&Content) -> Result<BuildOutput>,
    ) -> Result<Candidate> {
        self.submit(id, expected, false, build)
    }

    fn submit(
        &self,
        id: DraftId,
        expected: u64,
        json_only: bool,
        build: impl FnOnce(&Content) -> Result<BuildOutput>,
    ) -> Result<Candidate> {
        let network = self.network;
        let (original, env, inputs) = self.store.read(|tx| {
            let item = draft(tx, network, id)?;
            item.check_version(expected)?;
            let env = environment(tx, network, &item.environment)?;
            if item.status == DraftStatus::ChangesRequested
                && let Some(digest) = item.candidate
                && check_target(&candidate(tx, network, digest)?, &env).is_ok()
            {
                return Err(conflict("resolve requested changes before resubmitting").into());
            }
            let inputs = match item.kind {
                ReleaseKind::Changes => {
                    let head = env.active.map(|id| release(tx, network, id)).transpose()?;
                    if json_only
                        && head.as_ref().is_some_and(|m| {
                            !m.artifacts.is_empty()
                                || m.compatibility != crate::Compatibility::default()
                        })
                    {
                        return Err(
                            invalid("provide an explicit build for compiled content").into()
                        );
                    }
                    Inputs::Changes(resolve_changes(tx, network, &item, head.as_ref())?)
                }
                ReleaseKind::Promotion(source) | ReleaseKind::Rollback(source) => {
                    if env.active == Some(source) {
                        return Err(conflict("source is already active").into());
                    }
                    Inputs::Retained(Box::new(release(tx, network, source)?))
                }
            };
            Ok((item, env, inputs))
        })?;
        let (content, artifacts, compatibility, digest) = match inputs {
            Inputs::Changes(content) => {
                let BuildOutput {
                    artifacts,
                    compatibility,
                } = build(&content)?;
                if !valid_id(&compatibility.compiler)
                    || artifacts.keys().any(|name| !valid_id(name))
                {
                    return Err(invalid("provide a compiler identity and named artifacts"));
                }
                let digest = hash(("kraken.snapshot.v1", &content, &artifacts, &compatibility))?;
                (content, artifacts, compatibility, digest)
            }
            Inputs::Retained(source) => (
                source.content,
                source.artifacts,
                source.compatibility,
                source.digest,
            ),
        };
        env.check(&compatibility)?;
        let manifest = ReleaseManifest {
            release: ReleaseId::generate(),
            environment: env.name.clone(),
            generation: env
                .generation
                .checked_add(1)
                .ok_or(atoll_store::Error::Exhausted)?,
            parent: env.active,
            content,
            artifacts,
            compatibility,
            digest,
        };
        self.verify(&manifest)?;
        let proposal = Candidate {
            draft: id,
            edit_version: expected,
            settings_version: env.settings_version,
            digest: hash((
                "kraken.candidate.v1",
                network,
                id,
                expected,
                original.kind,
                &env,
                manifest.release,
                digest,
            ))?,
            manifest,
        };
        self.store.write(|tx| {
            let mut item = draft(tx, network, id)?;
            item.check_version(expected)?;
            if item.candidate != original.candidate
                || (item.status == DraftStatus::ChangesRequested
                    && original.status != DraftStatus::ChangesRequested)
            {
                return Err(conflict("submission changed during build").into());
            }
            check_target(&proposal, &environment(tx, network, &item.environment)?)?;
            for output in proposal.manifest.outputs() {
                storage::retain(tx, network, output)?;
            }
            tx.put(CANDIDATES, &(network, proposal.digest), &proposal, Some(0))?;
            item.candidate = Some(proposal.digest);
            item.status = item.evaluate(env.settings.review);
            tx.put(DRAFTS, &(network, id), &item, None)?;
            Ok(())
        })?;
        Ok(proposal)
    }

    fn verify(&self, manifest: &ReleaseManifest) -> Result<()> {
        let mut verified = HashSet::new();
        for address in manifest
            .outputs()
            .chain(manifest.content.values().map(|row| row.digest))
        {
            if verified.insert(address) {
                self.store
                    .blobs()
                    .verify(address)
                    .map_err(atoll_store::Error::from)?;
            }
        }
        Ok(())
    }

    /// Record a discussion or decision against an exact, still-current submission.
    pub fn review(
        &self,
        id: DraftId,
        digest: BlobId,
        reviewer: AccountId,
        decision: ReviewDecision,
    ) -> Result<Draft> {
        if let ReviewDecision::Comment(text) | ReviewDecision::RequestChanges(text) = &decision
            && text.trim().is_empty()
        {
            return Err(invalid("provide review text"));
        }
        let network = self.network;
        Ok(self.store.write(|tx| {
            let mut item = draft(tx, network, id)?;
            check_candidate(&item, digest)?;
            let proposal = candidate(tx, network, digest)?;
            item.check_version(proposal.edit_version)?;
            let env = environment(tx, network, &item.environment)?;
            check_target(&proposal, &env)?;
            let policy = env.settings.review;
            if decision == ReviewDecision::Approve
                && policy.exclude_author
                && (reviewer == item.author || reviewer == item.content_author)
            {
                return Err(ApiError::new(
                    ErrorCode::Forbidden,
                    "an independent reviewer must approve",
                )
                .into());
            }
            item.reviews.push(Review {
                candidate: digest,
                reviewer,
                decision,
                at: Timestamp::now(),
            });
            item.status = item.evaluate(policy);
            tx.put(DRAFTS, &(network, id), &item, None)?;
            Ok(item)
        })?)
    }

    /// Publish this exact submission. The draft, digest and publisher identify
    /// retries. A stale generation must be resubmitted for a fresh review.
    pub fn publish(
        &self,
        id: DraftId,
        digest: BlobId,
        publisher: AccountId,
    ) -> Result<ReleaseManifest> {
        let network = self.network;
        let (item, proposal) = self.store.read(|tx| {
            let item = draft(tx, network, id)?;
            check_candidate(&item, digest)?;
            let proposal = candidate(tx, network, digest)?;
            Ok((item, proposal))
        })?;
        if let DraftStatus::Published(release) = item.status {
            return self.receipt(release, publisher);
        }
        if item.status != DraftStatus::Approved {
            return Err(conflict("approval required before publication"));
        }
        // Never hold the writer while hashing files. Re-read all mutable gates
        // inside the transaction, including votes cast during verification.
        self.verify(&proposal.manifest)?;
        let result = self.store.write(|tx| {
            let mut item = draft(tx, network, id)?;
            check_candidate(&item, digest)?;
            if let DraftStatus::Published(release) = item.status {
                return Ok(Some(release));
            }
            item.check_version(proposal.edit_version)?;
            let mut all = environments(tx, network)?;
            let env = all
                .get_mut(&item.environment)
                .ok_or_else(unknown_environment)?;
            if proposal.manifest.parent != env.active && item.kind == ReleaseKind::Changes {
                // Return every overlapping identity even when the head moved
                // between submission and the final generation comparison.
                let head = env.active.map(|id| release(tx, network, id)).transpose()?;
                rebase(tx, network, &item, head.as_ref(), &[])?;
            }
            check_target(&proposal, env)?;
            if item.evaluate(env.settings.review) != DraftStatus::Approved {
                return Err(conflict("approval required before publication").into());
            }
            let manifest = &proposal.manifest;
            let release = manifest.release;
            let audit = ReleaseAudit {
                network,
                release,
                environment: env.name.clone(),
                generation: manifest.generation,
                draft: id,
                candidate: digest,
                policy: env.settings.review,
                kind: item.kind,
                author: item.author,
                content_author: item.content_author,
                approvers: item.votes().0,
                publisher,
                at: Timestamp::now(),
            };
            tx.put(RELEASES, &(network, release), manifest, Some(0))?;
            tx.put(
                crate::release::GENERATIONS,
                &(network, env.name.clone(), manifest.generation),
                &release,
                Some(0),
            )?;
            env.active = Some(release);
            env.generation = manifest.generation;
            tx.put(ENVIRONMENTS, &network, &all, None)?;
            item.status = DraftStatus::Published(release);
            tx.put(DRAFTS, &(network, id), &item, None)?;
            tx.append(
                "kraken.release.published",
                json!({
                    "network": network, "release": release, "environment": manifest.environment,
                    "generation": manifest.generation, "digest": manifest.digest,
                }),
            )?;
            tx.put(AUDIT, &(network, release), &audit, Some(0))?;
            Ok(None)
        })?;
        match result {
            Some(release) => self.receipt(release, publisher),
            None => Ok(proposal.manifest),
        }
    }

    fn receipt(&self, release: ReleaseId, publisher: AccountId) -> Result<ReleaseManifest> {
        if publisher == crate::privacy::expired_actor()
            || self.release_audit(release)?.publisher != publisher
        {
            return Err(conflict("draft already published by another account"));
        }
        self.release(release)
    }
}
