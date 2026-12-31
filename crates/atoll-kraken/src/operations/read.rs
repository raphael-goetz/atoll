use super::*;
use crate::{
    ContentRevision, ReleaseManifest, Review, builtin,
    distribution::{self, Snapshot},
    publish,
};
use atoll_types::{Cursor, Page, ReleaseId};

pub(super) fn authoring(grant: Option<&Grant>) -> Result<()> {
    if grant.is_some() {
        return Err(denied());
    }
    Ok(())
}

// Reuse distribution's path filtering, digest replacement and removal of
// reverse dependencies. Never expose the original manifest by a known ID.
pub(super) fn projected(
    tx: &impl ReadTransaction,
    cms: &Kraken,
    grant: &Grant,
    requested: Option<ReleaseId>,
) -> Result<Option<(ReleaseManifest, Snapshot)>> {
    let n = cms.network;
    let hello = grant.hello();
    let projection = grant.projection(n, &hello)?;
    let Some(id) = crate::distribution::projected_release(tx, n, grant)? else {
        return Ok(None);
    };
    if requested.is_some_and(|r| r != id) {
        return Err(missing());
    }
    let mut m = release::release(tx, n, id)?;
    let mut snapshot = Snapshot {
        cursor: distribution::Cursor {
            generation: m.generation,
            projection,
            digest: BlobId::digest(&[]),
        },
        release: Some(id),
        published_at: tx
            .get(release::AUDIT, &(n, id))?
            .ok_or_else(missing)?
            .value
            .at,
        entries: BTreeMap::new(),
        artifacts: BTreeMap::new(),
        compatibility: Default::default(),
    };
    grant.project(cms, &hello, &m, None, &mut snapshot)?;
    snapshot.seal()?;
    grant.check()?;
    m.content.retain(|id, row| {
        let Some(visible) = snapshot.entries.get(id) else {
            return false;
        };
        row.dependencies.clone_from(&visible.dependencies);
        row.digest = visible.digest;
        true
    });
    m.artifacts.clone_from(&snapshot.artifacts);
    m.compatibility.clone_from(&snapshot.compatibility);
    m.digest = snapshot.cursor.digest;
    m.parent = None;
    Ok(Some((m, snapshot)))
}

/// Fetch an exact revision, or the latest visible revision when omitted.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GetEntry {
    id: ContentId,
    revision: Option<u64>,
}

/// One immutable save and its authoring restrictions.
#[derive(Serialize, JsonSchema)]
pub struct EntryView {
    #[serde(flatten)]
    entry: ContentRevision,
    /// Absent provider that keeps this entry read-only.
    missing_part: Option<String>,
}

impl EntryView {
    fn authored(tx: &impl ReadTransaction, cms: &Kraken, entry: ContentRevision) -> Result<Self> {
        let missing_part =
            crate::parts::ownership::missing_provider(tx, cms.network, &entry.schema, entry.id)?;
        Ok(Self {
            entry,
            missing_part,
        })
    }
}

impl Query for GetEntry {
    type Output = EntryView;
    fn query(
        &self,
        tx: &impl ReadTransaction,
        cms: &Kraken,
        grant: Option<&Grant>,
    ) -> Result<Self::Output> {
        if let Some(grant) = grant {
            return projected(tx, cms, grant, None)?
                .and_then(|(_, mut s)| s.entries.remove(&self.id))
                .filter(|r| self.revision.is_none_or(|v| v == r.revision))
                .map(|entry| EntryView {
                    entry,
                    missing_part: None,
                })
                .ok_or_else(missing);
        }
        let entry = cms
            .hydrate(storage::lookup(tx, cms.network, self.id, self.revision)?)?
            .ok_or_else(missing)?;
        EntryView::authored(tx, cms, entry)
    }
}

/// Read the immutable release manifest in the current network.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GetRelease {
    release_id: ReleaseId,
}

impl Query for GetRelease {
    type Output = ReleaseManifest;
    fn query(
        &self,
        tx: &impl ReadTransaction,
        cms: &Kraken,
        grant: Option<&Grant>,
    ) -> Result<Self::Output> {
        if let Some(g) = grant {
            return projected(tx, cms, g, Some(self.release_id))?
                .map(|(m, _)| m)
                .ok_or_else(missing);
        }
        Ok(release::release(tx, cms.network, self.release_id)?)
    }
}

/// Read one proposed revision, including changes awaiting review.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DraftEntry {
    draft_id: DraftId,
    id: ContentId,
}

fn entry(
    tx: &impl ReadTransaction,
    cms: &Kraken,
    draft_id: DraftId,
    id: ContentId,
) -> Result<ContentRevision> {
    let item = draft::draft(tx, cms.network, draft_id)?;
    let row = if let Some(digest) = item.candidate {
        publish::candidate(tx, cms.network, digest)?
            .manifest
            .content
            .remove(&id)
            .ok_or_else(missing)?
    } else {
        edit::selected(tx, cms.network, &item, id)?
    };
    let payload = cms.payload(row.digest)?;
    Ok(row.attach(payload))
}

impl Query for DraftEntry {
    type Output = EntryView;
    fn query(
        &self,
        tx: &impl ReadTransaction,
        cms: &Kraken,
        grant: Option<&Grant>,
    ) -> Result<Self::Output> {
        authoring(grant)?;
        EntryView::authored(tx, cms, entry(tx, cms, self.draft_id, self.id)?)
    }
}

/// Render a proposed presentation with untrusted sample values.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PreviewDraft {
    draft_id: DraftId,
    id: ContentId,
    locale: String,
    #[serde(default)]
    bindings: builtin::Values,
}

impl Query for PreviewDraft {
    type Output = builtin::Preview;
    fn query(
        &self,
        tx: &impl ReadTransaction,
        cms: &Kraken,
        grant: Option<&Grant>,
    ) -> Result<Self::Output> {
        authoring(grant)?;
        let row = entry(tx, cms, self.draft_id, self.id)?;
        if row.tombstone || row.schema_version != builtin::VERSION {
            return Err(invalid("select a live v1 presentation"));
        }
        let def = schema(tx, cms.network, &row.schema, row.schema_version)?;
        builtin::Presentation::compile(&def, &row.payload)
            .and_then(|p| p.render(&self.locale, &self.bindings))
            .map_err(|e| e.api(row.id))
    }
}

/// Inspect draft ownership, current gates and author-supplied context.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GetDraft {
    draft_id: DraftId,
}

/// Review summary with separate paged discussion and diff operations.
#[derive(Serialize, JsonSchema)]
pub struct Details {
    #[serde(flatten)]
    draft: DraftSummary,
    name: String,
    brief: Brief,
    content_author: AccountId,
    source_release: Option<ReleaseId>,
    base: Option<ReleaseId>,
    proposal: Option<Validation>,
    required_approvals: u16,
    exclude_author: bool,
    approvals: usize,
    blocked: bool,
}

impl Query for GetDraft {
    type Output = Details;
    fn query(
        &self,
        tx: &impl ReadTransaction,
        cms: &Kraken,
        grant: Option<&Grant>,
    ) -> Result<Details> {
        authoring(grant)?;
        let n = cms.network;
        let item = draft::draft(tx, n, self.draft_id)?;
        let env = release::environment(tx, n, &item.environment)?;
        let policy = item.policy(env.settings.review);
        let (votes, blocked) = item.votes();
        // A collected deployment keeps its draft, digest and votes for
        // inspection, even after its candidate snapshot has been reclaimed.
        let candidate = match item.status {
            DraftStatus::Published(id) if tx.get(release::RELEASES, &(n, id))?.is_none() => None,
            _ => item
                .candidate
                .map(|d| publish::candidate(tx, n, d))
                .transpose()?,
        };
        Ok(Details {
            draft: DraftSummary::from(&item),
            content_author: item.content_author,
            source_release: match item.kind {
                crate::ReleaseKind::Changes => None,
                crate::ReleaseKind::Promotion(source) | crate::ReleaseKind::Rollback(source) => {
                    Some(source)
                }
            },
            name: item.name,
            base: item.base,
            brief: tx
                .get(BRIEFS, &(n, item.id))?
                .map(|r| r.value)
                .unwrap_or_default(),
            proposal: candidate.as_ref().map(Validation::from),
            required_approvals: policy.required_approvals,
            exclude_author: policy.exclude_author,
            approvals: votes.len(),
            blocked,
        })
    }
}

/// Read discussion and decisions in order, across all submissions.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Reviews {
    draft_id: DraftId,
    limit: Option<usize>,
    cursor: Option<Cursor>,
}

impl Query for Reviews {
    type Output = Page<Review>;
    fn query(
        &self,
        tx: &impl ReadTransaction,
        cms: &Kraken,
        grant: Option<&Grant>,
    ) -> Result<Self::Output> {
        authoring(grant)?;
        let item = draft::draft(tx, cms.network, self.draft_id)?;
        search::page(
            item.reviews.into_iter(),
            self.limit,
            self.cursor.as_ref(),
            (cms.network, item.id, item.edit_version),
        )
    }
}

/// Inspect additions, edits and removals against the actual candidate parent.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DraftDiff {
    draft_id: DraftId,
    limit: Option<usize>,
    cursor: Option<Cursor>,
}

/// A concise per-entry change. Use draft.entry and entry.get for exact values.
#[derive(Serialize, JsonSchema)]
pub struct Difference {
    id: ContentId,
    before: Option<EntrySummary>,
    after: Option<EntrySummary>,
    fields: Vec<String>,
    more_fields: bool,
}

fn changed_paths(path: &str, a: &Value, b: &Value, out: &mut Vec<String>) {
    if a == b || out.len() > 8 {
        return;
    }
    if let (Value::Object(a), Value::Object(b)) = (a, b) {
        for k in a.keys().chain(b.keys()).collect::<BTreeSet<_>>() {
            if out.len() > 8 {
                break;
            }
            let sub = format!("{path}/{}", k.replace('~', "~0").replace('/', "~1"));
            match (a.get(k), b.get(k)) {
                (Some(a), Some(b)) => changed_paths(&sub, a, b, out),
                _ => out.push(sub),
            }
        }
    } else {
        out.push(path.to_owned());
    }
}

impl Query for DraftDiff {
    type Output = Page<Difference>;
    fn query(
        &self,
        tx: &impl ReadTransaction,
        cms: &Kraken,
        grant: Option<&Grant>,
    ) -> Result<Self::Output> {
        authoring(grant)?;
        let n = cms.network;
        let item = draft::draft(tx, n, self.draft_id)?;
        let candidate = item
            .candidate
            .map(|d| publish::candidate(tx, n, d))
            .transpose()?;
        let parent = candidate.as_ref().map_or(item.base, |c| c.manifest.parent);
        let base = parent
            .map(|id| release::release(tx, n, id))
            .transpose()?
            .map(|m| m.content)
            .unwrap_or_default();
        let mut after = base.clone();
        let staged = pending(tx, n, item.id)?;
        if item.status == DraftStatus::Discarded && staged.is_empty() {
            return Err(missing());
        }
        if let Some(candidate) = candidate {
            after = candidate.manifest.content;
        } else {
            for (&id, pin) in &item.changes {
                if let Some(pin) = pin {
                    let row = match staged.get(&id) {
                        Some(r) => r.clone(),
                        None => {
                            storage::lookup(tx, n, id, Some(pin.revision))?.ok_or_else(missing)?
                        }
                    };
                    after.insert(id, row);
                } else {
                    after.remove(&id);
                }
            }
        }
        let keys = base
            .keys()
            .chain(after.keys())
            .chain(staged.keys())
            .copied()
            .collect::<BTreeSet<_>>();
        let ids = keys
            .into_iter()
            .filter(|id| base.get(id) != after.get(id) || staged.contains_key(id));
        let page = search::page(
            ids,
            self.limit,
            self.cursor.as_ref(),
            (n, item.id, item.edit_version, item.candidate),
        )?;
        let mut items = Vec::new();
        for id in page.items {
            let previous = match (base.get(&id), staged.get(&id).and_then(|r| r.parent)) {
                (None, Some(v)) => storage::lookup(tx, n, id, Some(v))?,
                (row, _) => row.cloned(),
            };
            let next = after.get(&id);
            let mut fields = Vec::new();
            if let (Some(a), Some(b)) = (&previous, next) {
                if a.key != b.key {
                    fields.push("/key".into());
                }
                if a.digest != b.digest {
                    changed_paths(
                        "/payload",
                        &cms.payload(a.digest)?,
                        &cms.payload(b.digest)?,
                        &mut fields,
                    );
                }
            }
            let more_fields = fields.len() > 8 || fields.iter().any(|f| f.len() > 256);
            fields.retain(|f| f.len() <= 256);
            fields.truncate(8);
            items.push(Difference {
                id,
                before: previous.as_ref().map(Into::into),
                after: next.map(Into::into),
                fields,
                more_fields,
            });
        }
        Ok(Page {
            items,
            next_cursor: page.next_cursor,
        })
    }
}
