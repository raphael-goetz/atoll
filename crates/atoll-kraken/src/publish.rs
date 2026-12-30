use std::collections::{BTreeMap, BTreeSet, HashSet};

use atoll_store::{BlobId, ReadTransaction, Storage, Table, WriteTransaction};
use atoll_types::{
    AccountId, ApiError, ContentId, ErrorCode, NetworkId, ReleaseId, Timestamp, TokenId,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{
    BuildOutput, Draft, DraftId, DraftStatus, Environment, Kraken, ProposedRelease, ReleaseAudit,
    ReleaseCheck, ReleaseKind, ReleaseManifest, Result, Review, ReviewDecision, RevisionMetadata,
    canonical_json,
    draft::{DRAFTS, draft, rebase},
    graph,
    release::{
        AUDIT, ENVIRONMENTS, RELEASES, conflict, environment, environments, file_artifacts,
        library_file, release, unknown_environment,
    },
    restore::Mix,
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
    /// Whether the check of a host saw this submission, see
    /// [Kraken::with_release_check]. Submissions of earlier versions do not say
    /// it, and a host with a check accepts none without it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub checked: bool,
    /// Fully resolved, verified proposal. Only publication adds it to history.
    pub manifest: ReleaseManifest,
}

pub(crate) const CANDIDATES: Table<(NetworkId, BlobId), Candidate> =
    Table::new("kraken.candidates", 1);

type Content = BTreeMap<ContentId, RevisionMetadata>;

pub(crate) fn hash(value: impl Serialize) -> atoll_store::Result<BlobId> {
    let value = serde_json::to_value(value)?;
    Ok(BlobId::digest(&canonical_json(&value)?))
}

pub(crate) fn candidate(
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
    pending: &Content,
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
    let content = graph::resolve(tx, network, pins, &removed, pending)?;
    if let Some(head) = head {
        crate::restore::keeps_migrations(&content, head)?;
    }
    Ok(content)
}

enum Inputs {
    Changes {
        content: Content,
        restores: Option<ReleaseId>,
    },
    Retained(Box<ReleaseManifest>),
}

/// Who provides the artifacts of new content.
#[derive(Clone, Copy, Eq, PartialEq)]
enum Provider {
    /// A callback with a compiler of its own.
    Caller,
    /// The host's check, with the library files that the content uses.
    Check,
    /// Nobody. The content is JSON only.
    Nobody,
}

impl From<Option<&ReleaseCheck>> for Provider {
    fn from(check: Option<&ReleaseCheck>) -> Self {
        check.map_or(Self::Nobody, |_| Self::Check)
    }
}

// Provisional rows have no globally allocated revision until publication.
// A concurrent save must invalidate the proposal, even when both branches
// would otherwise use the same (id, revision) pair.
pub(crate) fn check_pending(
    tx: &impl ReadTransaction,
    network: NetworkId,
    item: &Draft,
    env: &Environment,
    pending: &Content,
) -> Result<()> {
    if !pending.is_empty() && item.base != env.active {
        let load = |id| release(tx, network, id);
        let base = item.base.map(load).transpose()?;
        let current = env.active.map(load).transpose()?;
        for id in pending.keys() {
            if base.as_ref().and_then(|m| m.content.get(id))
                != current.as_ref().and_then(|m| m.content.get(id))
            {
                return Err(conflict(
                    "release changed a staged entry, refresh the draft",
                ));
            }
        }
    }
    for (&id, row) in pending {
        let head = storage::lookup(tx, network, id, None)?;
        if row.id != id
            || tx
                .get(storage::KEYS, &(network, row.key.clone()))?
                .is_some_and(|existing| existing.value != id)
            || row.parent.unwrap_or_default().checked_add(1) != Some(row.revision)
            || head.as_ref().map(|r| r.revision) != row.parent
            || head.as_ref().is_some_and(|r| r.tombstone)
            || item.changes.get(&id) != Some(&(!row.tombstone).then_some(row.reference()))
        {
            return Err(conflict("staged revision changed, refresh the draft"));
        }
        if row.tombstone {
            storage::check_retirement(tx, network, id, pending)?;
        }
    }
    Ok(())
}

fn inputs(
    tx: &impl ReadTransaction,
    network: NetworkId,
    item: &Draft,
    expected: u64,
    pending: &Content,
    provider: Provider,
) -> Result<(Environment, Inputs)> {
    item.check_version(expected)?;
    let env = environment(tx, network, &item.environment)?;
    if item.status == DraftStatus::ChangesRequested
        && let Some(digest) = item.candidate
        && check_target(&candidate(tx, network, digest)?, &env).is_ok()
    {
        return Err(conflict("resolve requested changes before resubmitting"));
    }
    if item.part_files.is_some() && provider != Provider::Check {
        return Err(invalid("Part files require a release check"));
    }
    check_pending(tx, network, item, &env, pending)?;
    let inputs = match item.kind {
        ReleaseKind::Changes => {
            let head = env.active.map(|id| release(tx, network, id)).transpose()?;
            let lacking = head.as_ref().is_some_and(|m| match provider {
                Provider::Caller => false,
                Provider::Check => m.compiled(),
                Provider::Nobody => m.compiled() || !m.artifacts.is_empty(),
            });
            if lacking {
                return Err(invalid("provide an explicit build for compiled content"));
            }
            Inputs::Changes {
                content: resolve_changes(tx, network, item, head.as_ref(), pending)?,
                restores: None,
            }
        }
        ReleaseKind::Rollback(source) => {
            let restored = crate::restore::snapshot(tx, network, item)?;
            match restored.mix {
                Some(_) if provider == Provider::Check => Inputs::Changes {
                    content: restored.manifest.content,
                    restores: Some(source),
                },
                Some(Mix { files: true }) => return Err(crate::restore::mixed_build()),
                _ => Inputs::Retained(Box::new(restored.manifest)),
            }
        }
        ReleaseKind::Promotion(source) => {
            if env.active == Some(source) {
                return Err(conflict("source is already active"));
            }
            let source = release(tx, network, source)?;
            if let Some(head) = env.active {
                crate::restore::keeps_migrations(&source.content, &release(tx, network, head)?)?;
            }
            Inputs::Retained(Box::new(source))
        }
    };
    let rows = match &inputs {
        Inputs::Changes { content, .. } => content,
        Inputs::Retained(source) => &source.content,
    };
    crate::parts::check_versions(tx, network, rows)?;
    Ok((env, inputs))
}

/// The entries that a submission would release now, without the host's check.
/// Who only wants to look at them need not wait for a compiler.
pub(crate) fn proposed_content(
    tx: &impl ReadTransaction,
    network: NetworkId,
    item: &Draft,
    expected: u64,
    pending: &Content,
) -> Result<Content> {
    let (_, inputs) = inputs(tx, network, item, expected, pending, Provider::Check)?;
    Ok(match inputs {
        Inputs::Changes { content, .. } => content,
        Inputs::Retained(source) => source.content,
    })
}

fn candidate_digest(
    network: NetworkId,
    item: &Draft,
    env: &Environment,
    manifest: &ReleaseManifest,
    pending: &Content,
) -> Result<BlobId> {
    let identity = (
        "kraken.candidate.v1",
        network,
        item.id,
        item.edit_version,
        item.kind,
        env,
        manifest.release,
        manifest.digest,
    );
    // Preserve the digest of existing candidates. For pending edits, bind even
    // the tombstone metadata that is absent from the published content graph.
    Ok(if pending.is_empty() {
        hash(identity)?
    } else {
        hash((identity, item.author, item.agent, pending))?
    })
}

fn build_candidate(
    network: NetworkId,
    item: &Draft,
    env: &Environment,
    inputs: Inputs,
    pending: &Content,
    build: impl FnOnce(&ProposedRelease<'_>) -> Result<Built>,
) -> Result<Candidate> {
    let (content, artifacts, bound, compatibility, digest) = match inputs {
        Inputs::Changes { content, restores } => {
            let Built { output, bound } = build(&ProposedRelease {
                part_files: item.part_files.as_ref(),
                content: &content,
                parent: env.active,
                restores,
            })?;
            let BuildOutput {
                artifacts,
                compatibility,
            } = output;
            if !valid_id(&compatibility.compiler) || artifacts.keys().any(|name| !valid_id(name)) {
                return Err(invalid("provide a compiler identity and named artifacts"));
            }
            let digest = hash(("kraken.snapshot.v1", &content, &artifacts, &compatibility))?;
            (content, artifacts, bound, compatibility, digest)
        }
        Inputs::Retained(source) => (
            source.content,
            source.artifacts,
            source.bound,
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
        bound,
        compatibility,
        digest,
    };

    Ok(Candidate {
        draft: item.id,
        edit_version: item.edit_version,
        settings_version: env.settings_version,
        digest: candidate_digest(network, item, env, &manifest, pending)?,
        checked: false,
        manifest,
    })
}

/// Resolve a JSON-only submission. A changeset passes the host's check, a
/// retained snapshot keeps the outputs it was reviewed with.
pub(crate) fn submission(
    tx: &impl ReadTransaction,
    network: NetworkId,
    item: &Draft,
    expected: u64,
    pending: &Content,
    check: Option<&ReleaseCheck>,
) -> Result<Candidate> {
    let (env, inputs) = inputs(tx, network, item, expected, pending, check.into())?;
    let mut proposal = build_candidate(network, item, &env, inputs, pending, |proposed| {
        checked(check, proposed)
    })?;
    proposal.checked = check.is_some();
    Ok(proposal)
}

/// The outputs of new content, and whether they name all files it uses.
struct Built {
    output: BuildOutput,
    bound: bool,
}

fn checked(check: Option<&ReleaseCheck>, proposed: &ProposedRelease<'_>) -> Result<Built> {
    let files = check.map(|check| check(proposed)).transpose()?.flatten();
    if proposed.part_files.is_some() && files.is_none() {
        return Err(invalid("Part files require checked file bindings"));
    }
    Ok(Built {
        bound: files.is_some(),
        output: BuildOutput {
            artifacts: file_artifacts(files.unwrap_or_default()),
            ..BuildOutput::default()
        },
    })
}

pub(crate) fn check_submission(
    tx: &impl ReadTransaction,
    network: NetworkId,
    item: &Draft,
    proposal: &Candidate,
    env: &Environment,
) -> Result<()> {
    item.check_version(proposal.edit_version)?;
    check_target(proposal, env)?;
    crate::parts::check_versions(tx, network, &proposal.manifest.content)?;
    // Stored candidates may predate the check during resolution.
    if item.kind == ReleaseKind::Changes
        && let Some(id) = env.active
    {
        let head = release(tx, network, id)?;
        crate::restore::keeps_migrations(&proposal.manifest.content, &head)?;
    }
    let pending = crate::operations::pending(tx, network, item.id)?;
    check_pending(tx, network, item, env, &pending)?;
    if candidate_digest(network, item, env, &proposal.manifest, &pending)? != proposal.digest {
        return Err(conflict("submission changed, request a new review"));
    }
    Ok(())
}

pub(crate) fn submit(
    tx: &mut impl WriteTransaction,
    network: NetworkId,
    original: &Draft,
    proposal: &Candidate,
) -> Result<Draft> {
    let mut item = draft(tx, network, original.id)?;
    crate::parts::ownership::check_import_change(tx, network, &item)?;
    if item.author != original.author
        || item.agent != original.agent
        || item.candidate != original.candidate
        || (item.status == DraftStatus::ChangesRequested
            && original.status != DraftStatus::ChangesRequested)
    {
        return Err(conflict("submission changed during build"));
    }
    let env = environment(tx, network, &item.environment)?;
    check_submission(tx, network, &item, proposal, &env)?;
    // A build can span collection. Implicit dependencies might have stopped
    // being authoring heads while the compiler ran outside this transaction.
    let pending = crate::operations::pending(tx, network, item.id)?;
    for row in proposal.manifest.content.values() {
        if pending.get(&row.id) != Some(row)
            && storage::lookup(tx, network, row.id, Some(row.revision))?.as_ref() != Some(row)
        {
            return Err(conflict("build input expired, resubmit the draft"));
        }
    }
    crate::retention::track(
        tx,
        network,
        crate::retention::Item::Candidate(proposal.digest),
    )?;
    for output in proposal.manifest.outputs() {
        storage::retain(tx, network, output)?;
    }
    tx.put(CANDIDATES, &(network, proposal.digest), proposal, Some(0))?;
    item.candidate = Some(proposal.digest);
    item.status = item.evaluate(env.settings.review);
    tx.put(DRAFTS, &(network, item.id), &item, None)?;
    Ok(item)
}

pub(crate) fn reviewed(
    tx: &impl ReadTransaction,
    network: NetworkId,
    item: &Draft,
    digest: BlobId,
    reviewer: AccountId,
    agent: Option<TokenId>,
    decision: ReviewDecision,
) -> Result<Draft> {
    if agent.is_some() && !matches!(decision, ReviewDecision::Comment(_)) {
        return Err(ApiError::new(
            ErrorCode::Forbidden,
            "a human reviewer is required",
        ));
    }
    if let ReviewDecision::Comment(text) | ReviewDecision::RequestChanges(text) = &decision
        && text.trim().is_empty()
    {
        return Err(invalid("provide review text"));
    }
    check_candidate(item, digest)?;
    let proposal = candidate(tx, network, digest)?;
    let env = environment(tx, network, &item.environment)?;
    check_submission(tx, network, item, &proposal, &env)?;
    let policy = env.settings.review;
    if decision == ReviewDecision::Approve
        && policy.exclude_author
        && (reviewer == item.author || reviewer == item.content_author)
    {
        return Err(ApiError::new(
            ErrorCode::Forbidden,
            "an independent reviewer must approve",
        ));
    }
    let mut item = item.clone();
    item.reviews.push(Review {
        candidate: digest,
        reviewer,
        agent,
        decision,
        at: Timestamp::now(),
    });
    item.status = item.evaluate(policy);
    Ok(item)
}

fn check_approved(
    tx: &impl ReadTransaction,
    network: NetworkId,
    item: &Draft,
    proposal: &Candidate,
    env: &Environment,
) -> Result<()> {
    check_candidate(item, proposal.digest)?;
    if proposal.manifest.parent != env.active && item.kind == ReleaseKind::Changes {
        // Report overlapping identities when the target changed since review.
        let head = env.active.map(|id| release(tx, network, id)).transpose()?;
        rebase(tx, network, item, head.as_ref(), &[])?;
    }
    check_submission(tx, network, item, proposal, env)?;
    if item.evaluate(env.settings.review) != DraftStatus::Approved {
        return Err(conflict("approval required before publication"));
    }
    Ok(())
}

pub(crate) fn approved(
    tx: &impl ReadTransaction,
    network: NetworkId,
    item: &Draft,
    digest: BlobId,
) -> Result<Candidate> {
    check_candidate(item, digest)?;
    let proposal = candidate(tx, network, digest)?;
    let env = environment(tx, network, &item.environment)?;
    check_approved(tx, network, item, &proposal, &env)?;
    Ok(proposal)
}

pub(crate) fn commit(
    tx: &mut impl WriteTransaction,
    network: NetworkId,
    item: &Draft,
    proposal: &Candidate,
    publisher: AccountId,
    drop_guard: bool,
) -> Result<()> {
    let current = draft(tx, network, item.id)?;
    if current != *item {
        return Err(conflict("draft or review changed before publication"));
    }
    let env = environment(tx, network, &item.environment)?;
    check_approved(tx, network, item, proposal, &env)?;
    crate::distribution::check_rollout(tx, network, proposal, publisher, drop_guard)?;
    crate::operations::materialize(tx, network, item)?;
    deploy(tx, network, current, proposal, publisher, None)
}

/// Why the guard of a rollout publishes its baseline again.
#[derive(Clone, Copy)]
pub(crate) struct GuardRecovery {
    /// Distinct rejecting consumers, if they were the reason.
    pub(crate) rejections: Option<usize>,
}

// Both reviewed publications and preauthorized canary recovery use the
// same CAS, audit, delivery event and retry receipt.
pub(crate) fn deploy(
    tx: &mut impl WriteTransaction,
    network: NetworkId,
    mut item: Draft,
    proposal: &Candidate,
    publisher: AccountId,
    recovery: Option<GuardRecovery>,
) -> Result<()> {
    let mut all = environments(tx, network)?;
    if !all.contains_key(&item.environment) {
        return Err(unknown_environment(&all));
    }
    let env = all
        .get_mut(&item.environment)
        .ok_or_else(|| conflict("environment changed"))?;
    check_target(proposal, env)?;
    let manifest = &proposal.manifest;
    let release = manifest.release;
    let replaced_halted = recovery.is_none()
        && crate::distribution::rollout::Policy::load(tx, &(network, env.name.clone()))?
            .rollout
            .is_some_and(|gate| gate.plan.generation == env.generation && gate.halted());
    let audit = ReleaseAudit {
        guard_recovery: recovery.is_some(),
        replaced_halted,
        automatic_rejections: recovery.and_then(|recovery| recovery.rejections),
        network,
        release,
        environment: env.name.clone(),
        generation: manifest.generation,
        draft: item.id,
        candidate: proposal.digest,
        policy: item.policy(env.settings.review),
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
    tx.put(DRAFTS, &(network, item.id), &item, None)?;
    tx.append(
        "kraken.release.published",
        json!({
            "network": network, "release": release, "environment": manifest.environment,
            "generation": manifest.generation, "digest": manifest.digest,
        }),
    )?;
    tx.put(AUDIT, &(network, release), &audit, Some(0))?;

    Ok(())
}

impl<S: Storage> Kraken<S> {
    /// Read a frozen candidate, including a previous round of review.
    pub fn candidate(&self, digest: BlobId) -> Result<Candidate> {
        Ok(self.store.read(|tx| candidate(tx, self.network, digest))?)
    }

    /// Submit a JSON-only changeset or a retained snapshot. A changeset on top
    /// of compiled outputs requires an explicit builder via [Self::submit_with].
    pub fn submit_draft(&self, id: DraftId, expected: u64) -> Result<Candidate> {
        let check = self.release_check.as_deref();
        self.submit(id, expected, check.into(), |proposed| {
            checked(check, proposed)
        })
    }

    /// Freeze and automatically rebase the draft, then build outside the
    /// transaction. The builder receives the entire pinned graph. It must stage
    /// all declared outputs in this store and maintain in-flight GC roots.
    /// Promotions and rollbacks reuse their source verbatim and skip the builder.
    ///
    /// Only for a handle without [Self::with_release_check]. That check cannot
    /// see the outputs of another builder, so nobody could publish them.
    pub fn submit_with(
        &self,
        id: DraftId,
        expected: u64,
        build: impl FnOnce(&Content) -> Result<BuildOutput>,
    ) -> Result<Candidate> {
        if self.release_check.is_some() {
            return Err(invalid(
                "this host builds releases itself, submit the draft without a build of your own",
            ));
        }
        self.submit(id, expected, Provider::Caller, |proposed| {
            let output = build(proposed.content)?;
            if output
                .artifacts
                .keys()
                .any(|name| library_file(name).is_some())
            {
                return Err(invalid(
                    "a build output cannot have a name that starts with file:",
                ));
            }
            Ok(Built {
                output,
                bound: false,
            })
        })
    }

    fn submit(
        &self,
        id: DraftId,
        expected: u64,
        provider: Provider,
        build: impl FnOnce(&ProposedRelease<'_>) -> Result<Built>,
    ) -> Result<Candidate> {
        let network = self.network;
        let (item, env, inputs, pending) = self.store.read(|tx| {
            let item = draft(tx, network, id)?;
            let pending = crate::operations::pending(tx, network, item.id)?;
            let (env, inputs) = inputs(tx, network, &item, expected, &pending, provider)?;
            Ok((item, env, inputs, pending))
        })?;
        let mut proposal = build_candidate(network, &item, &env, inputs, &pending, build)?;
        proposal.checked = provider == Provider::Check;
        self.verify_draft(&proposal.manifest, item.kind, &|capability| {
            self.binding_permissions.contains(capability)
        })?;
        self.store.write(|tx| {
            let before = draft(tx, network, item.id)?;
            let saved = submit(tx, network, &item, &proposal)?;
            crate::history::record(
                tx,
                network,
                self.attribution.by(saved.author),
                "kraken.review.request",
                &item.id,
                &before,
                &saved,
            )
        })?;
        Ok(proposal)
    }

    /// Whether this handle's host may approve and publish the submission. An
    /// earlier version let pass what the check of this one can refuse.
    pub(crate) fn accepts(&self, proposal: &Candidate) -> bool {
        self.release_check.is_none() || proposal.checked
    }

    pub(crate) fn accept(&self, proposal: &Candidate) -> Result<()> {
        if self.accepts(proposal) {
            return Ok(());
        }
        Err(conflict(
            "This submission is from before the upgrade, and nobody checked the files of its resource pack. Submit the draft again and have it approved again",
        ))
    }

    pub(crate) fn verify(&self, manifest: &ReleaseManifest) -> Result<()> {
        // A reviewer or publisher inspects an immutable, previously authorized
        // submission. The reviewer's permissions cannot authorize a draft.
        let check = hash(("kraken.verified", manifest.digest))?;
        self.verify_once(&[check], || self.verify_with(manifest, None, &|_, _| true))
    }

    /// Skip a check that this handle's [Verified](crate::Verified) contains.
    /// All of them count as done when the first one is.
    fn verify_once(&self, checks: &[BlobId], check: impl FnOnce() -> Result<()>) -> Result<()> {
        let Some(verified) = &self.verified else {
            return check();
        };
        if let Some(first) = checks.first()
            && verified.contains(*first)?
        {
            return Ok(());
        }
        check()?;
        verified.done().extend(checks);
        Ok(())
    }

    pub(crate) fn verify_draft(
        &self,
        manifest: &ReleaseManifest,
        kind: ReleaseKind,
        allows: &dyn Fn(&str) -> bool,
    ) -> Result<()> {
        let permissions: BTreeSet<_> = self.binding_permissions.iter().collect();
        let draft = hash((
            "kraken.verified.draft",
            manifest.digest,
            manifest.parent,
            kind,
            permissions,
            ["content.read", "cms.write"].map(allows),
        ))?;
        // Whoever reads the frozen candidate later asks for less.
        let frozen = hash(("kraken.verified", manifest.digest))?;
        self.verify_once(&[draft, frozen], || {
            self.verify_editable(manifest, kind, allows)
        })
    }

    fn verify_editable(
        &self,
        manifest: &ReleaseManifest,
        kind: ReleaseKind,
        allows: &dyn Fn(&str) -> bool,
    ) -> Result<()> {
        use crate::builtin::{FONT, FURNITURE, GAME, HOLOGRAM, ITEM, MENU, NPC};
        if matches!(kind, ReleaseKind::Rollback(_))
            || !manifest
                .content
                .values()
                .any(|r| matches!(r.schema.as_str(), MENU | NPC | HOLOGRAM | FURNITURE | GAME))
        {
            return self.verify(manifest);
        }
        // Raw pins and transitive references can introduce interactions even
        // without an explicit menu patch. Recheck every newly selected binding.
        // A changed target can also change the effect of an inherited action.
        // Reauthorize the whole interaction in that case. Icons and background
        // fonts are presentation dependencies and cannot retarget clicks.
        let mut inherited = HashSet::new();
        let parent = manifest.parent.map(|id| self.release(id)).transpose()?;
        if let Some(previous) = &parent {
            let before = &previous.content;
            for row in manifest.content.values() {
                if matches!(row.schema.as_str(), MENU | NPC | HOLOGRAM | FURNITURE)
                    && before.get(&row.id) == Some(row)
                    && row.dependencies.iter().all(|edge| {
                        matches!(edge.schema.as_str(), ITEM | FONT)
                            || before.get(&edge.id) == manifest.content.get(&edge.id)
                    })
                {
                    inherited.insert(row.id);
                }
            }
        }
        if kind == ReleaseKind::Changes && self.operations.is_some() {
            for row in manifest.content.values() {
                if !inherited.contains(&row.id) {
                    self.check_operations(row.id, &row.schema, &self.payload(row.digest)?)?;
                }
            }
        }
        self.verify_with(manifest, parent.as_ref(), &|row, capability| {
            kind != ReleaseKind::Changes || inherited.contains(&row.id) || allows(capability)
        })
    }

    fn verify_with(
        &self,
        manifest: &ReleaseManifest,
        parent: Option<&ReleaseManifest>,
        allows: &dyn Fn(&RevisionMetadata, &str) -> bool,
    ) -> Result<()> {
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
        graph::validate_graph(&manifest.content)?;
        // A retained pin may predate wildcard expansion. Rebuild declared
        // edges from the immutable payload before accepting its metadata.
        // Compile at most one validator per referenced schema version.
        let mut schemas = BTreeMap::new();
        for row in manifest.content.values() {
            let key = (row.schema.as_str(), row.schema_version);
            let (schema, validator) = match schemas.entry(key) {
                std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
                std::collections::btree_map::Entry::Vacant(entry) => {
                    let schema = self.require_schema(&row.schema, row.schema_version)?;
                    let validator = (!schema.references.is_empty())
                        .then(|| schema.validator())
                        .transpose()?;
                    entry.insert((schema, validator))
                }
            };
            if let Some(validator) = validator {
                let edges = schema.validate_with(
                    validator,
                    row.id,
                    &self.payload(row.digest)?,
                    &|cap| allows(row, cap),
                    |_, _| Ok(()),
                )?;
                if edges != row.dependencies {
                    let path = edges
                        .iter()
                        .zip(&row.dependencies)
                        .find(|(a, b)| a != b)
                        .map(|(edge, _)| edge)
                        .or_else(|| edges.get(row.dependencies.len()))
                        .or_else(|| row.dependencies.get(edges.len()))
                        .map_or("/schema", |edge| edge.path.as_str());
                    return Err(crate::schema::field_error(
                        row.id,
                        path,
                        "save this revision with the current dependency checks",
                    ));
                }
            }
        }
        crate::builtin::validation::check_graph(&manifest.content, |row| {
            let payload = self.payload(row.digest)?;
            if crate::builtin::validation::supported(&row.schema, row.schema_version) {
                let schema = &schemas[&(row.schema.as_str(), row.schema_version)].0;
                // Raw pins and promotions skip the authoring update path.
                // Compare them with the deployed guest contract as well.
                if row.schema == crate::builtin::GAME
                    && let Some(previous) = parent.and_then(|m| m.content.get(&row.id))
                    && previous != row
                {
                    self.check_game_update(previous, schema, &payload)?;
                }
                // Recheck the pinned vocabulary, including older revisions
                // created before this family had built-in semantics.
                let edges =
                    crate::builtin::validation::local(schema, &payload, &|cap| allows(row, cap))
                        .map_err(|problem| problem.api(row.id))?;
                if !row.dependencies.starts_with(&edges) {
                    return Err(crate::schema::field_error(
                        row.id,
                        "/schema",
                        "save this revision with the current dependency checks",
                    ));
                }
            }
            Ok(payload)
        })
    }

    /// Record a discussion or decision against an exact, still-current submission.
    pub fn review(
        &self,
        id: DraftId,
        digest: BlobId,
        reviewer: AccountId,
        decision: ReviewDecision,
    ) -> Result<Draft> {
        let network = self.network;
        Ok(self.store.write(|tx| {
            let item = draft(tx, network, id)?;
            let action = match decision {
                ReviewDecision::Approve => "kraken.review.approve",
                ReviewDecision::Comment(_) => "kraken.review.comment",
                ReviewDecision::RequestChanges(_) => "kraken.review.request_changes",
            };
            let approves = decision == ReviewDecision::Approve;
            let saved = reviewed(tx, network, &item, digest, reviewer, None, decision)?;
            if approves {
                self.accept(&candidate(tx, network, digest)?)?;
            }
            tx.put(DRAFTS, &(network, id), &saved, None)?;
            crate::history::record(
                tx,
                network,
                self.attribution.by(reviewer),
                action,
                &id,
                &item,
                &saved,
            )?;
            Ok(saved)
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
        self.accept(&proposal)?;
        // Never hold the writer while hashing files. Re-read all mutable gates
        // inside the transaction, including votes cast during verification.
        self.verify(&proposal.manifest)?;
        let result = self.store.write(|tx| {
            let item = draft(tx, network, id)?;
            check_candidate(&item, digest)?;
            if let DraftStatus::Published(release) = item.status {
                return Ok(Some(release));
            }
            commit(tx, network, &item, &proposal, publisher, false)?;
            let mut who = self.attribution.by(publisher);
            who.approvals.extend(item.votes().0);
            if matches!(item.kind, ReleaseKind::Rollback(_)) {
                who.reason = crate::history::Reason::Restore;
            }
            let before = proposal
                .manifest
                .parent
                .map(|id| release(tx, network, id))
                .transpose()?;
            crate::history::record(
                tx,
                network,
                who,
                "kraken.release.publish",
                &item.environment,
                &before,
                &proposal.manifest,
            )?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use atoll_store::Store;

    #[test]
    fn delegated_drafts_require_a_vote_even_under_solo_policy()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let network = NetworkId::generate();
        let cms = Kraken::new(Store::open(dir.path())?, network);
        let author = AccountId::generate();
        let agent = TokenId::generate();
        let open = || {
            cms.store.write(|tx| {
                let item = crate::draft::open(
                    tx,
                    network,
                    "dev",
                    "Copy",
                    author,
                    Some(agent),
                    ReleaseKind::Changes,
                )?;
                crate::draft::insert(tx, network, &item)?;
                Ok(item.id)
            })
        };

        cms.register_schema(crate::Schema::new("card", 1, json!({"type":"string"})))?;
        let card = cms.create("hub:card".parse()?, "card", 1, json!("first"))?;
        let id = open()?;
        let raw_edit = [crate::DraftEdit::Pin(card.reference())];
        assert_eq!(
            cms.save_draft(id, 0, &raw_edit).unwrap_err().code,
            ErrorCode::Conflict
        );
        let proposal = cms.submit_draft(id, 0)?;
        assert_eq!(cms.draft(id)?.status, DraftStatus::InReview);
        cms.store.read(|tx| {
            let item = draft(tx, network, id)?;
            let decide = |decision| {
                reviewed(
                    tx,
                    network,
                    &item,
                    proposal.digest,
                    author,
                    Some(agent),
                    decision,
                )
            };
            assert_eq!(
                decide(ReviewDecision::Approve).unwrap_err().code,
                ErrorCode::Forbidden
            );
            let discussion = decide(ReviewDecision::Comment("Ready for review".into()))?;
            assert_eq!(discussion.reviews[0].agent, Some(agent));
            assert_eq!(discussion.status, DraftStatus::InReview);
            Ok(())
        })?;
        assert_eq!(
            cms.publish(id, proposal.digest, author).unwrap_err().code,
            ErrorCode::Conflict
        );
        let approved = cms.review(id, proposal.digest, author, ReviewDecision::Approve)?;
        assert_eq!(approved.agent, Some(agent));
        let release = cms.publish(id, proposal.digest, author)?;
        let evidence = cms.release_audit(release.release)?;
        assert_eq!(evidence.policy.required_approvals, 1);
        assert_eq!(evidence.approvers, [author].into());

        let id = open()?;
        let proposal = cms.submit_draft(id, 0)?;
        cms.store.write(|tx| {
            let current = draft(tx, network, id)?;
            let closed = crate::draft::discard(&current, 0)?;
            tx.put(DRAFTS, &(network, id), &closed, None)?;
            Ok(())
        })?;
        assert_eq!(cms.draft(id)?.status, DraftStatus::Discarded);
        assert!(cms.submit_draft(id, 0).is_err());
        assert!(
            cms.review(id, proposal.digest, author, ReviewDecision::Approve)
                .is_err()
        );
        assert!(cms.publish(id, proposal.digest, author).is_err());
        assert!(cms.save_draft(id, 0, &raw_edit).is_err());
        Ok(())
    }

    #[test]
    fn pending_revision_cannot_alias_a_concurrent_save()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let network = NetworkId::generate();
        let cms = Kraken::new(Store::open(dir.path())?, network);
        cms.register_schema(crate::Schema::new("card", 1, json!({"type":"string"})))?;
        let card = cms.create("hub:card".parse()?, "card", 1, json!("first"))?;
        let mut item = cms.create_draft("dev", "Proposal", AccountId::generate())?;
        let mut row = cms
            .store
            .read(|tx| storage::lookup(tx, network, card.id, None))?
            .unwrap();
        row.parent = Some(1);
        row.revision = 2;
        row.digest = BlobId::digest(br#""proposed""#);
        item.changes.insert(card.id, Some(row.reference()));
        let pending = Content::from([(card.id, row.clone())]);
        let resolve = || {
            cms.store
                .read(|tx| Ok(submission(tx, network, &item, 0, &pending, None)?))
        };
        let preview = resolve()?;
        assert_eq!(preview.manifest.content[&card.id], row);
        assert_eq!(cms.get(card.id, None)?, Some(card.clone()));
        let winner = cms.update(card.id, 1, 1, json!("concurrent"))?;
        assert_eq!(winner.reference(), row.reference());
        assert_ne!(winner.digest, row.digest);
        assert_eq!(
            ApiError::from(resolve().unwrap_err()).code,
            ErrorCode::Conflict
        );
        Ok(())
    }
}
