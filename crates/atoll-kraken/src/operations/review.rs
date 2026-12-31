use super::*;
use crate::{
    Candidate, ReleaseKind, ReviewDecision,
    distribution::{rollout, settle},
    publish,
};
use atoll_types::{ReleaseId, Timestamp};

/// Inspect the edit version and resolve its complete release graph.
#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Submission {
    draft_id: DraftId,
    expected: u64,
}

/// Pinned deployment summary. The digest covers all entries and build outputs.
#[derive(Serialize, JsonSchema)]
pub struct Validation {
    environment: String,
    parent: Option<ReleaseId>,
    generation: u64,
    settings_version: u64,
    digest: String,
    entries: usize,
    artifacts: usize,
    /// Part files added, replaced or removed by this release.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pack_files: Vec<String>,
    /// Effects outside the draft that a reviewer should know, such as files
    /// with other contents than in the running release.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    warnings: Vec<String>,
}

impl From<&Candidate> for Validation {
    fn from(proposal: &Candidate) -> Self {
        let m = &proposal.manifest;
        Self {
            environment: m.environment.clone(),
            parent: m.parent,
            generation: m.generation,
            settings_version: proposal.settings_version,
            digest: m.digest.to_string(),
            entries: m.content.len(),
            artifacts: m.artifacts.len(),
            pack_files: Vec::new(),
            warnings: Vec::new(),
        }
    }
}

fn furniture_warnings(cms: &Kraken, manifest: &crate::ReleaseManifest) -> Result<Vec<String>> {
    use crate::builtin::{BLOCK, FURNITURE};
    let rows = || manifest.content.values();
    if !rows().any(|row| row.schema == FURNITURE) {
        return Ok(Vec::new());
    }
    let entries = rows()
        .filter(|row| [BLOCK, FURNITURE].contains(&row.schema.as_str()))
        .map(|row| Ok((row, cms.payload(row.digest)?)))
        .collect::<Result<Vec<_>>>()?;
    Ok(crate::builtin::furniture_warnings(entries))
}

/// What the draft refers to without holding it, if the release the draft was
/// opened on has another version or none. A check of the draft alone could not
/// see it, so the reviewer reads which revision goes into the release.
fn selected_references(
    tx: &impl ReadTransaction,
    cms: &Kraken,
    item: &Draft,
    manifest: &crate::ReleaseManifest,
) -> Result<Vec<String>> {
    if item.kind != ReleaseKind::Changes {
        return Ok(Vec::new());
    }
    let base = item
        .base
        .map(|id| release::release(tx, cms.network, id))
        .transpose()?
        .map(|m| m.content)
        .unwrap_or_default();
    let referenced: BTreeSet<_> = item
        .changes
        .keys()
        .filter_map(|id| manifest.content.get(id))
        .flat_map(|row| &row.dependencies)
        .map(|edge| edge.id)
        .collect();
    Ok(referenced
        .iter()
        .filter(|id| !item.changes.contains_key(*id))
        .filter_map(|id| manifest.content.get(id))
        .filter(|row| base.get(&row.id) != Some(*row))
        .take(16)
        .map(|row| {
            let packed = crate::builtin::in_pack(&row.schema, row.schema_version);
            let checked = if packed && cms.release_check.is_some() {
                " Its files, bones and clips were checked together with the draft."
            } else {
                ""
            };
            format!(
                "The draft uses {}, which the release it was opened on has in another version or not at all. Revision {} goes into this release.{checked}",
                row.key, row.revision
            )
        })
        .collect())
}

// Compare release pins rather than the mutable installation. A vote on a
// frozen candidate must always show the same files, even after another update.
fn pack_changes(
    tx: &impl ReadTransaction,
    n: NetworkId,
    manifest: &crate::ReleaseManifest,
) -> Result<Vec<String>> {
    let before = manifest
        .parent
        .map(|id| release::release(tx, n, id))
        .transpose()?
        .map(|m| m.artifacts)
        .unwrap_or_default();
    let after = &manifest.artifacts;
    let names = before.keys().chain(after.keys()).collect::<BTreeSet<_>>();
    let mut changes = Vec::new();
    for name in names {
        let Some(file) = release::library_file(name).and_then(|path| path.strip_prefix("part/"))
        else {
            continue;
        };
        let action = match (before.get(name), after.get(name)) {
            (None, Some(_)) => "Add",
            (Some(_), None) => "Remove",
            (Some(old), Some(new)) if old != new => "Replace",
            _ => continue,
        };
        changes.push(format!("{action} {file}"));
    }
    Ok(changes)
}

/// Files that the running release has with other contents. A model names its
/// textures by path, so entries outside the draft can change with them.
fn replaced_files(
    tx: &impl ReadTransaction,
    n: NetworkId,
    manifest: &crate::ReleaseManifest,
) -> Result<Option<String>> {
    let Some(parent) = manifest.parent else {
        return Ok(None);
    };
    let before = release::release(tx, n, parent)?.artifacts;
    let changed: Vec<_> = manifest
        .artifacts
        .iter()
        .filter(|(name, digest)| before.get(*name).is_some_and(|old| old != *digest))
        .filter_map(|(name, _)| release::library_file(name))
        .filter(|name| !name.starts_with("part/"))
        .collect();
    if changed.is_empty() {
        return Ok(None);
    }
    let named = changed.iter().take(8).copied().collect::<Vec<_>>();
    let more = match changed.len() - named.len() {
        0 => String::new(),
        more => format!(" and {more} more"),
    };
    Ok(Some(format!(
        "These files have other contents than in the running release: {}{more}. Every entry that uses them changes, also one that is not in the draft.",
        named.join(", ")
    )))
}

/// Set if the release keeps a pack whose files nobody recorded. The host's
/// check lets it pass only without a change to the pack.
fn unbound_pack(cms: &Kraken, manifest: &crate::ReleaseManifest) -> Option<String> {
    let packed = manifest
        .content
        .values()
        .any(|row| crate::builtin::in_pack(&row.schema, row.schema_version));
    (cms.release_check.is_some() && packed && !manifest.bound).then(|| {
        "This release has a resource pack from before releases recorded the files they use. The next change to an item, a block or another entry of the pack records them.".into()
    })
}

/// Words and lists in this draft that no installed part answers. They stay
/// allowed, as the part may come later, but a player who clicks now gets
/// nothing. Nobody else would tell the author about a typing mistake.
fn unanswered(
    tx: &impl ReadTransaction,
    cms: &Kraken,
    item: &Draft,
    manifest: &crate::ReleaseManifest,
) -> Result<Vec<String>> {
    use crate::builtin::{FURNITURE, HOLOGRAM, MENU, NPC, sent_words};
    let clicked: Vec<_> = item
        .changes
        .keys()
        .filter_map(|id| manifest.content.get(id))
        .filter(|row| !row.tombstone)
        .filter(|row| matches!(row.schema.as_str(), MENU | NPC | HOLOGRAM | FURNITURE))
        .collect();
    if clicked.is_empty() {
        return Ok(Vec::new());
    }
    let parts = tx
        .get(atoll_store::parts::SETS, &cms.network)?
        .map(|row| row.value)
        .unwrap_or_default();
    let mut found = BTreeSet::new();
    for row in clicked {
        let payload = cms.payload(row.digest)?;
        for (family, word) in sent_words(&payload) {
            if !parts.hears(family, word) {
                found.insert(format!(
                    "{} sends the word {word} for {family}. No installed part knows it, so a click does nothing.",
                    row.key
                ));
            }
        }
        if row.schema == MENU
            && let Some(list) = payload["list"].as_str()
            && parts.list(list).is_none()
        {
            found.insert(format!(
                "{} shows the list {list}. No installed part has it, so players only read that it is not there.",
                row.key
            ));
        }
    }
    Ok(found.into_iter().take(16).collect())
}

/// What changes in this release without being in the draft.
fn side_effects(
    tx: &impl ReadTransaction,
    cms: &Kraken,
    item: &Draft,
    manifest: &crate::ReleaseManifest,
) -> Result<Vec<String>> {
    let mut warnings = selected_references(tx, cms, item, manifest)?;
    warnings.extend(unanswered(tx, cms, item, manifest)?);
    // A restore or a promotion brings its own files on purpose.
    if item.kind == ReleaseKind::Changes {
        warnings.extend(replaced_files(tx, cms.network, manifest)?);
        warnings.extend(unbound_pack(cms, manifest));
    }
    Ok(warnings)
}

fn effects(tx: &impl ReadTransaction, n: NetworkId, proposal: &Candidate) -> Result<Value> {
    let m = &proposal.manifest;
    let before = m
        .parent
        .map(|id| release::release(tx, n, id))
        .transpose()?
        .map(|r| r.content)
        .unwrap_or_default();
    let mut added = 0;
    let mut updated = 0;
    for (id, row) in &m.content {
        match before.get(id) {
            None => added += 1,
            Some(old) if old != row => updated += 1,
            Some(_) => (),
        }
    }
    let removed = before
        .keys()
        .filter(|id| !m.content.contains_key(id))
        .count();
    Ok(json!({"added":added,"updated":updated,"removed":removed}))
}

/// The frozen submission of a draft. One from before the upgrade has to be
/// submitted again, so until then the draft counts as not submitted.
fn submitted(tx: &impl ReadTransaction, cms: &Kraken, item: &Draft) -> Result<Option<Candidate>> {
    let frozen = item
        .candidate
        .map(|digest| publish::candidate(tx, cms.network, digest))
        .transpose()?;
    let published = matches!(item.status, DraftStatus::Published(_));
    Ok(frozen.filter(|frozen| published || cms.accepts(frozen)))
}

impl Submission {
    /// Name a draft at the edit version its reader saw.
    pub fn new(draft_id: DraftId, expected: u64) -> Self {
        Self { draft_id, expected }
    }

    /// The entries of the release this draft proposes, without a check of its
    /// pack and its files. [Self::candidate] checks them.
    pub fn entries(
        &self,
        tx: &impl ReadTransaction,
        cms: &Kraken,
    ) -> Result<BTreeMap<ContentId, RevisionMetadata>> {
        let n = cms.network;
        let item = draft::draft(tx, n, self.draft_id)?;
        item.check_version(self.expected)?;
        if let Some(frozen) = submitted(tx, cms, &item)? {
            let env = release::environment(tx, n, &item.environment)?;
            publish::check_submission(tx, n, &item, &frozen, &env)?;
            return Ok(frozen.manifest.content);
        }
        let rows = pending(tx, n, item.id)?;
        publish::proposed_content(tx, n, &item, self.expected, &rows)
    }

    /// The release this draft proposes: the frozen candidate once it was
    /// submitted, and what a submission would freeze before that.
    pub fn candidate(&self, tx: &impl ReadTransaction, cms: &Kraken) -> Result<Candidate> {
        let item = draft::draft(tx, cms.network, self.draft_id)?;
        item.check_version(self.expected)?;
        Ok(if let Some(frozen) = submitted(tx, cms, &item)? {
            // Validate what the reviewer will see, including the exact pinned
            // dependencies, even after a new authoring revision is available.
            let env = release::environment(tx, cms.network, &item.environment)?;
            publish::check_submission(tx, cms.network, &item, &frozen, &env)?;
            cms.verify(&frozen.manifest)?;
            frozen
        } else {
            let rows = pending(tx, cms.network, item.id)?;
            let proposal = publish::submission(
                tx,
                cms.network,
                &item,
                self.expected,
                &rows,
                cms.release_check.as_deref(),
            )?;
            // This read operation proves no editing capability. The host may
            // supply additional effective grants for the requesting principal.
            cms.verify_draft(&proposal.manifest, item.kind, &|cap| {
                cap == "content.read" || cms.binding_permissions.contains(cap)
            })?;
            proposal
        })
    }
}

impl Query for Submission {
    type Output = Validation;
    fn query(
        &self,
        tx: &impl ReadTransaction,
        cms: &Kraken,
        grant: Option<&Grant>,
    ) -> Result<Validation> {
        authoring(grant)?;
        let proposal = self.candidate(tx, cms)?;
        let item = draft::draft(tx, cms.network, self.draft_id)?;
        let mut report = Validation::from(&proposal);
        report.pack_files = pack_changes(tx, cms.network, &proposal.manifest)?;
        report.warnings = side_effects(tx, cms, &item, &proposal.manifest)?;
        Ok(report)
    }
}

impl Change for Submission {
    type Output = DraftSummary;
    fn preview(
        &self,
        tx: &impl ReadTransaction,
        cms: &Kraken,
        actor: Actor,
    ) -> Result<Prepared<DraftSummary>> {
        let item = draft::draft(tx, cms.network, self.draft_id)?;
        actor.owns(&item)?;
        item.check_version(self.expected)?;
        prepare_submission(tx, cms, item, false)
    }
}

/// Transfer an immutable source into a review under the destination's policy.
#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Promote {
    release_id: ReleaseId,
    environment: String,
}

impl Change for Promote {
    type Output = DraftSummary;
    fn preview(
        &self,
        tx: &impl ReadTransaction,
        cms: &Kraken,
        actor: Actor,
    ) -> Result<Prepared<DraftSummary>> {
        actor.require_staff()?;
        let item = draft::open(
            tx,
            cms.network,
            &self.environment,
            "Promotion",
            actor.account,
            None,
            ReleaseKind::Promotion(self.release_id),
        )?;
        prepare_submission(tx, cms, item, true)
    }
}

pub(super) fn prepare_submission(
    tx: &impl ReadTransaction,
    cms: &Kraken,
    item: Draft,
    promotion: bool,
) -> Result<Prepared<DraftSummary>> {
    let n = cms.network;
    crate::parts::ownership::check_import_change(tx, n, &item)?;
    let env = release::environment(tx, n, &item.environment)?;
    let rows = pending(tx, n, item.id)?;
    let proposal = publish::submission(
        tx,
        n,
        &item,
        item.edit_version,
        &rows,
        cms.release_check.as_deref(),
    )?;
    cms.verify_draft(&proposal.manifest, item.kind, &|cap| cms.editor_allows(cap))?;
    // The new deployment and promotion draft IDs are minted on apply. Bind
    // their complete deterministic inputs, including the verified snapshot.
    let mut summary = Validation::from(&proposal);
    summary.pack_files = pack_changes(tx, n, &proposal.manifest)?;
    if item.kind == ReleaseKind::Changes && item.changes.is_empty() && summary.pack_files.is_empty()
    {
        return Err(invalid("add a draft change before requesting review"));
    }
    summary.warnings = side_effects(tx, cms, &item, &proposal.manifest)?;
    let observed = json!((
        &env,
        &summary,
        &rows,
        (!promotion).then_some(&item),
        item.kind,
        item.content_author
    ));
    let mut impact = impact(
        &env.name,
        json!({
            "draft_id": (!promotion).then_some(item.id), "kind": item.kind,
            "review": item.policy(env.settings.review), "proposal": summary,
            "entries": effects(tx, n, &proposal)?,
        }),
    );
    impact
        .warnings
        .extend(furniture_warnings(cms, &proposal.manifest)?);
    impact.warnings.extend(summary.warnings);
    if promotion && env.protected() {
        impact.approvals.push("ops.production".into());
    }
    let id = item.id;
    let routes = release_routes(cms, &proposal.manifest)?;
    Ok(Prepared::new(observed, impact, move |tx| {
        if promotion {
            draft::insert(tx, n, &item)?;
        }
        Ok(DraftSummary::from(&publish::submit(
            tx, n, &item, &proposal,
        )?))
    })
    .leading_to(routes)
    .tracking(history::Resource::Draft(id)))
}

macro_rules! decisions {
    ($($(#[$attr:meta])* $name:ident { $($text:ident: String)? } |$input:ident| $decision:expr;)*) => {$(
        $(#[$attr])*
        #[derive(Serialize, Deserialize, JsonSchema)]
        #[serde(deny_unknown_fields)]
        pub struct $name {
            draft_id: DraftId,
            #[schemars(with = "String")]
            candidate: BlobId,
            $($text: String,)?
        }
        impl Change for $name {
            type Output = DraftSummary;
            fn preview(&self, tx: &impl ReadTransaction, cms: &Kraken, actor: Actor) -> Result<Prepared<DraftSummary>> {
                let $input = self;
                decide(tx, cms, actor, self.draft_id, self.candidate, $decision)
            }
        }
    )*};
}

decisions! {
    /// Append discussion without changing a vote.
    Comment { text: String } |i| ReviewDecision::Comment(i.text.clone());
    /// Block the candidate pending a revision or a changed vote.
    RequestChanges { text: String } |i| ReviewDecision::RequestChanges(i.text.clone());
    /// Cast an authenticated human vote for an exact candidate.
    Approve {} |_input| ReviewDecision::Approve;
}

fn decide(
    tx: &impl ReadTransaction,
    cms: &Kraken,
    actor: Actor,
    id: DraftId,
    digest: BlobId,
    decision: ReviewDecision,
) -> Result<Prepared<DraftSummary>> {
    let n = cms.network;
    // A delegated comment is an audit event, never a vote as the issuer.
    if !matches!(decision, ReviewDecision::Comment(_)) {
        actor.require_staff()?;
    }
    if let ReviewDecision::Comment(s) | ReviewDecision::RequestChanges(s) = &decision
        && s.len() > 2048
    {
        return Err(invalid("limit review text to 2048 bytes"));
    }
    let item = draft::draft(tx, n, id)?;
    let approves = decision == ReviewDecision::Approve;
    let reviewed = publish::reviewed(tx, n, &item, digest, actor.account, actor.agent, decision)?;
    if approves {
        cms.accept(&publish::candidate(tx, n, digest)?)?;
    }
    let impact = impact(
        id,
        json!({"candidate":digest,"from":item.status,"to":reviewed.status,"environment":item.environment}),
    );
    Ok(Prepared::new(json!(item), impact, move |tx| {
        tx.put(draft::DRAFTS, &(n, id), &reviewed, None)?;
        Ok(DraftSummary::from(&reviewed))
    })
    .tracking(history::Resource::Draft(id)))
}

/// Deploy exactly the submitted and approved digest.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Publish {
    draft_id: DraftId,
    #[schemars(with = "String")]
    candidate: BlobId,
    /// Publish to every consumer at once although the guarded rollout of this
    /// draft expired. Only accepted for such a draft.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    drop_guard: bool,
}

/// Receipt for a committed publication. Read the immutable manifest separately.
#[derive(Serialize, JsonSchema)]
pub struct Publication {
    release_id: ReleaseId,
    environment: String,
    generation: u64,
    digest: String,
}

impl Change for Publish {
    type Output = Publication;
    fn preview(
        &self,
        tx: &impl ReadTransaction,
        cms: &Kraken,
        actor: Actor,
    ) -> Result<Prepared<Publication>> {
        actor.require_staff()?;
        let n = cms.network;
        let item = draft::draft(tx, n, self.draft_id)?;
        let proposal = publish::approved(tx, n, &item, self.candidate)?;
        cms.accept(&proposal)?;
        let rows = pending(tx, n, item.id)?;
        cms.verify(&proposal.manifest)?;
        let retirements = rows
            .values()
            .filter(|r| r.tombstone)
            .map(|r| r.id)
            .collect::<Vec<_>>();
        let mut published = Validation::from(&proposal);
        published.pack_files = pack_changes(tx, n, &proposal.manifest)?;
        let mut impact = impact(
            &item.environment,
            json!({
                "draft_id":item.id, "candidate":self.candidate, "publish":published,
                "release_id": proposal.manifest.release, "retirements":retirements,
                "entries": effects(tx, n, &proposal)?,
            }),
        );
        impact.affected_players = None;
        impact
            .warnings
            .push("Consumers activate this generation at their next safe boundary.".into());
        impact
            .warnings
            .extend(furniture_warnings(cms, &proposal.manifest)?);
        impact
            .warnings
            .extend(side_effects(tx, cms, &item, &proposal.manifest)?);
        impact.recovery = vec!["Review a forward restore and publish a new generation.".into()];
        if release::environment(tx, n, &item.environment)?.protected() || !retirements.is_empty() {
            impact.approvals.push("ops.production".into());
        }
        let name = item.environment.clone();
        let routes = release_routes(cms, &proposal.manifest)?;
        let scope = (n, name.clone());
        let gate = rollout::Policy::load(tx, &scope)?;
        let mut current = gate.clone();
        settle::expire(tx, &scope, &mut current, Timestamp::now())?;
        if rollout::check_guard(&current, item.id, self.drop_guard)? {
            impact.warnings.push(
                "The guarded rollout of this draft expired. This publication reaches every consumer at once, without a canary and without automatic recovery."
                    .into(),
            );
        }
        let drop_guard = self.drop_guard;
        Ok(
            Prepared::new(json!((&item, &proposal, rows, gate)), impact, move |tx| {
                publish::commit(tx, n, &item, &proposal, actor.account, drop_guard)?;
                let m = &proposal.manifest;
                Ok(Publication {
                    release_id: m.release,
                    environment: m.environment.clone(),
                    generation: m.generation,
                    digest: m.digest.to_string(),
                })
            })
            .leading_to(routes)
            .tracking(history::Resource::Environment(name)),
        )
    }
}
