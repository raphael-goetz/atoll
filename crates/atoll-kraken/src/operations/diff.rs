//! Semantic comparison of retained content, independent of the current heads.

use std::collections::VecDeque;

use atoll_store::Storage;
use atoll_types::{Cursor, ReleaseId};

use super::*;
use crate::{BuildOutput, ReleaseKind, ReleaseManifest, builtin, canonical_json, publish};

/// The right side of a comparison. A draft can be open or already submitted.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DiffTarget {
    /// Compare with another retained deployment, including across environments.
    Release(ReleaseId),
    /// Compare with the saved edits, frozen candidate or published result.
    Draft(DraftId),
}

/// Compare two snapshots in the authenticated network. Requires authoring visibility.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SemanticDiff {
    /// Retained release to use as the baseline.
    pub from: ReleaseId,
    /// Snapshot to compare with the baseline.
    pub to: DiffTarget,
    /// Between 1 and 32 detail rows. Defaults to 10.
    pub limit: Option<usize>,
    /// Continue with the same pair and draft version.
    pub cursor: Option<Cursor>,
}

/// Independent facets of a semantic change.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DiffKind {
    /// Added, removed or replaced revision pin.
    Revision,
    /// Logical key, independent of the permanent ID.
    Key,
    /// Schema family/version or a changed field of the pinned schema.
    Schema,
    /// Changed field in the canonical payload.
    Field,
    /// Added, removed or redirected typed reference at this payload path.
    Dependency,
    /// A downstream entry. Each side gives one affected dependency on that side.
    Dependent,
    /// Named output or carrier allocation digest.
    Asset,
    /// Compiler, target, required capabilities or a schema's declared boundary.
    /// Custom schemas may declare `x-atoll-activation` as `live`, `next_match`,
    /// `pack_ready` or `restart`. Unknown hints pass through unchanged. The SDK
    /// compiler remains authoritative for actual runtime boundaries.
    Activation,
}

/// A present value. A missing side is distinct from an inline JSON null.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DiffValue {
    /// Canonical JSON fitting the inline budget.
    Value(Value),
    /// BLAKE3 of a larger canonical value. Fetch the source separately.
    Digest {
        /// Lowercase BLAKE3 hash of the value.
        digest: String,
        /// Canonical length in bytes.
        bytes: usize,
    },
}

impl DiffValue {
    fn bounded(value: &Value) -> Result<Self> {
        let bytes = canonical_json(value).map_err(atoll_store::Error::from)?;
        Ok(if bytes.len() <= 512 {
            Self::Value(value.clone())
        } else {
            Self::Digest {
                digest: BlobId::digest(&bytes).to_string(),
                bytes: bytes.len(),
            }
        })
    }
}

/// One bounded field or impact row. Paths are relative to the indicated entry
/// or to the whole manifest for global assets and compatibility.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, JsonSchema)]
pub struct SemanticChange {
    /// Which facet changed.
    pub kind: DiffKind,
    /// None for release-wide changes.
    pub id: Option<ContentId>,
    /// JSON Pointer. Paths over 512 bytes use `blake3:<digest>` of the pointer.
    pub path: String,
    /// Value on the baseline, absent for additions.
    pub before: Option<DiffValue>,
    /// Value on the target, absent for removals.
    pub after: Option<DiffValue>,
}

/// Complete counts, stable across detail pages.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, JsonSchema)]
pub struct DiffSummary {
    /// Entries new to the target.
    pub added: usize,
    /// Entries present on both sides with different revision metadata.
    pub changed: usize,
    /// Entries absent on the target.
    pub removed: usize,
    /// Number of detail rows by facet. Zero counts are omitted.
    pub counts: BTreeMap<DiffKind, usize>,
    /// Total number of rows across every page.
    pub total: usize,
    /// An editable draft has no frozen build. Asset and compatibility
    /// comparisons are deferred until submission.
    pub build_pending: bool,
}

/// Summary plus the next bounded detail page.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, JsonSchema)]
pub struct DiffReport {
    /// Counts for the entire comparison.
    pub summary: DiffSummary,
    /// Entries in ID order, then downstream effects and build outputs.
    pub items: Vec<SemanticChange>,
    /// Opaque continuation, absent on the last page.
    pub next_cursor: Option<Cursor>,
}

type Entries = BTreeMap<ContentId, RevisionMetadata>;

struct Snapshot {
    /// Destination baseline, even when the entries come from a transfer.
    base: Option<ReleaseId>,
    entries: Entries,
    build: Option<BuildOutput>,
    /// See [ReleaseManifest::bound].
    bound: bool,
}

impl From<ReleaseManifest> for Snapshot {
    fn from(m: ReleaseManifest) -> Self {
        Self {
            base: m.parent,
            entries: m.content,
            build: Some(BuildOutput {
                artifacts: m.artifacts,
                compatibility: m.compatibility,
            }),
            bound: m.bound,
        }
    }
}

fn draft_snapshot(tx: &impl ReadTransaction, n: NetworkId, item: &Draft) -> Result<Snapshot> {
    if let DraftStatus::Published(id) = item.status {
        return Ok(release::release(tx, n, id)?.into());
    }
    // Closed overlays can be collected. An authored revision with the same
    // provisional number would be an unrelated save, never a valid fallback.
    if item.status == DraftStatus::Discarded {
        return Err(release::conflict(
            "discarded draft has no reviewable snapshot",
        ));
    }
    if let Some(digest) = item.candidate {
        return Ok(publish::candidate(tx, n, digest)?.manifest.into());
    }
    match item.kind {
        ReleaseKind::Promotion(id) => {
            return Ok(Snapshot {
                base: item.base,
                ..Snapshot::from(release::release(tx, n, id)?)
            });
        }
        ReleaseKind::Rollback(_) => {
            let restored = crate::restore::snapshot(tx, n, item)?;
            let undecided = restored.mix.is_some_and(|mix| mix.files);
            let mut snapshot = Snapshot::from(restored.manifest);
            snapshot.base = item.base;
            if undecided {
                snapshot.build = None;
            }
            return Ok(snapshot);
        }
        ReleaseKind::Changes => {}
    }
    // A work in progress may contain dangling edges. Show exactly what was
    // saved against its original base, without a rebase, build or validation.
    let mut entries = item
        .base
        .map(|id| release::release(tx, n, id))
        .transpose()?
        .map(|m| m.content)
        .unwrap_or_default();
    let mut staged = pending(tx, n, item.id)?;
    for (&id, pin) in &item.changes {
        if let Some(pin) = pin {
            let row = match staged.remove(&id) {
                Some(row) => row,
                None => storage::lookup(tx, n, id, Some(pin.revision))?.ok_or_else(missing)?,
            };
            entries.insert(id, row);
        } else {
            entries.remove(&id);
        }
    }
    Ok(Snapshot {
        base: item.base,
        entries,
        build: None,
        bound: false,
    })
}

/// Immutable authoring inputs for a pack build. Resolve these in the
/// authenticated network, never from a caller-supplied digest or payload.
pub struct PackSnapshot {
    /// Pending edit of one origin. Frozen snapshots use their artifacts.
    pub part_files: Option<crate::parts::FileChange>,
    /// Complete revision graph, including pending edits for a draft.
    pub entries: BTreeMap<ContentId, RevisionMetadata>,
    /// Artifact bindings of the selected snapshot, or of the release under a
    /// draft that nobody submitted yet.
    pub artifacts: BTreeMap<String, BlobId>,
    /// Whether the artifacts belong to exactly these entries. The current
    /// files of the asset library then have no say.
    pub frozen: bool,
    /// Whether frozen artifacts name every file that the entries use, which
    /// can be none.
    pub bound: bool,
    /// Artifacts of the earlier release that a partial restore takes entries
    /// from, until it is submitted.
    pub restores: Option<BTreeMap<String, BlobId>>,
    /// Immediate predecessor used for allocation continuity and comparison.
    pub base: Option<ReleaseId>,
    /// Version to display beside draft diagnostics.
    pub edit_version: Option<u64>,
    /// Digest for immutable deployments.
    pub digest: Option<BlobId>,
}

impl<S: Storage> Kraken<S> {
    /// Resolve a release or the same saved draft used by semantic comparison.
    /// Requires full authoring visibility. Callers must never accept projected
    /// credentials when exposing this data or its compiler diagnostics.
    pub fn pack_snapshot(
        &self,
        tx: &impl ReadTransaction,
        source: DiffTarget,
    ) -> Result<PackSnapshot> {
        let n = self.network;
        let mut restores = None;
        let mut part_files = None;
        let (snapshot, edit_version, digest) = match source {
            DiffTarget::Release(id) => {
                let release = release::release(tx, n, id)?;
                let digest = release.digest;
                (Snapshot::from(release), None, Some(digest))
            }
            DiffTarget::Draft(id) => {
                let item = draft::draft(tx, n, id)?;
                let snapshot = draft_snapshot(tx, n, &item)?;
                if snapshot.build.is_none() {
                    part_files = item.part_files;
                }
                if let (ReleaseKind::Rollback(source), None) = (item.kind, &snapshot.build) {
                    restores = Some(release::release(tx, n, source)?.artifacts);
                }
                (snapshot, Some(item.edit_version), None)
            }
        };
        let base = snapshot.base;
        let frozen = snapshot.build.is_some();
        let artifacts = match snapshot.build {
            Some(build) => build.artifacts,
            None => base
                .map(|id| release::release(tx, n, id).map(|m| m.artifacts))
                .transpose()?
                .unwrap_or_default(),
        };
        Ok(PackSnapshot {
            part_files,
            entries: snapshot.entries,
            artifacts,
            frozen,
            bound: snapshot.bound,
            restores,
            base,
            edit_version,
            digest,
        })
    }

    /// Read a semantic comparison in one network snapshot. As with other direct
    /// authoring APIs, the caller must authorize full access to the contents.
    pub fn semantic_diff(&self, query: &SemanticDiff) -> Result<DiffReport> {
        Ok(self.store.read(|tx| Ok(query.compare(tx, self)?))?)
    }
}

impl Query for SemanticDiff {
    type Output = DiffReport;

    fn query(
        &self,
        tx: &impl ReadTransaction,
        cms: &Kraken,
        grant: Option<&Grant>,
    ) -> Result<DiffReport> {
        read::authoring(grant)?;
        self.compare(tx, cms)
    }
}

/// Read just the counts when a transport only relays the items of paged data.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SemanticDiffSummary {
    /// Retained release to use as the baseline.
    pub from: ReleaseId,
    /// Snapshot to compare with the baseline.
    pub to: DiffTarget,
}

impl Query for SemanticDiffSummary {
    type Output = DiffSummary;

    fn query(
        &self,
        tx: &impl ReadTransaction,
        cms: &Kraken,
        grant: Option<&Grant>,
    ) -> Result<DiffSummary> {
        let diff = SemanticDiff {
            from: self.from,
            to: self.to,
            limit: Some(1),
            cursor: None,
        };
        Ok(diff.query(tx, cms, grant)?.summary)
    }
}

impl SemanticDiff {
    fn compare<S: Storage>(
        &self,
        tx: &impl ReadTransaction,
        cms: &Kraken<S>,
    ) -> Result<DiffReport> {
        let n = cms.network;
        let limit = search::limit(self.limit)?;
        let from = release::release(tx, n, self.from)?;
        let (to, version) = match self.to {
            DiffTarget::Release(id) => (Snapshot::from(release::release(tx, n, id)?), None),
            DiffTarget::Draft(id) => {
                let item = draft::draft(tx, n, id)?;
                (
                    draft_snapshot(tx, n, &item)?,
                    Some((item.edit_version, item.candidate)),
                )
            }
        };
        let key = search::binding(("kraken.release.diff.v1", n, self.from, self.to, version))?;
        let start = search::decode(self.cursor.as_ref(), key)?;
        let mut page = Collector {
            limit,
            start,
            report: DiffReport::default(),
        };
        let mut changed = BTreeSet::new();
        for id in from
            .content
            .keys()
            .chain(to.entries.keys())
            .copied()
            .collect::<BTreeSet<_>>()
        {
            let pair = (from.content.get(&id), to.entries.get(&id));
            if pair.0 != pair.1 {
                changed.insert(id);
                page.entry(tx, cms, id, pair.0, pair.1)?;
            }
        }

        // Traverse each graph separately. Combining their edges first could
        // invent dependency paths that never existed on either side.
        let old = downstream(&from.content, &changed);
        let new = downstream(&to.entries, &changed);
        for id in old.keys().chain(new.keys()).collect::<BTreeSet<_>>() {
            page.push(
                DiffKind::Dependent,
                Some(*id),
                "/dependencies",
                old.get(id).map(|d| json!(d)).as_ref(),
                new.get(id).map(|d| json!(d)).as_ref(),
            )?;
        }
        if let Some(build) = to.build {
            page.build(
                BuildOutput {
                    artifacts: from.artifacts,
                    compatibility: from.compatibility,
                },
                build,
            )?;
        } else {
            page.report.summary.build_pending = true;
        }

        if start > page.report.summary.total {
            return Err(invalid("invalid diff offset"));
        }
        let end = start + page.report.items.len();
        if end < page.report.summary.total {
            page.report.next_cursor = Some(search::encode(key, end)?);
        }
        Ok(page.report)
    }
}

fn downstream(entries: &Entries, changed: &BTreeSet<ContentId>) -> BTreeMap<ContentId, ContentId> {
    if changed.is_empty() {
        return BTreeMap::new();
    }
    let mut reverse = BTreeMap::<_, Vec<_>>::new();
    for row in entries.values() {
        for edge in &row.dependencies {
            reverse.entry(edge.id).or_default().push(row.id);
        }
    }
    let mut queue: VecDeque<_> = changed.iter().copied().collect();
    let mut affected = BTreeMap::new();
    while let Some(id) = queue.pop_front() {
        for dependent in reverse.remove(&id).unwrap_or_default() {
            if let std::collections::btree_map::Entry::Vacant(slot) = affected.entry(dependent) {
                slot.insert(id);
                queue.push_back(dependent);
            }
        }
    }
    affected
}

// Count every difference, but only copy values that fit on the requested page.
struct Collector {
    start: usize,
    limit: usize,
    report: DiffReport,
}

impl Collector {
    fn push(
        &mut self,
        kind: DiffKind,
        id: Option<ContentId>,
        path: &str,
        a: Option<&Value>,
        b: Option<&Value>,
    ) -> Result<()> {
        let summary = &mut self.report.summary;
        summary.total += 1;
        *summary.counts.entry(kind).or_default() += 1;
        if summary.total > self.start && self.report.items.len() < self.limit {
            self.report.items.push(SemanticChange {
                kind,
                id,
                path: if path.len() > 512 {
                    format!("blake3:{}", BlobId::digest(path.as_bytes()))
                } else {
                    path.to_owned()
                },
                before: a.map(DiffValue::bounded).transpose()?,
                after: b.map(DiffValue::bounded).transpose()?,
            });
        }
        Ok(())
    }

    fn fields(
        &mut self,
        kind: DiffKind,
        id: Option<ContentId>,
        path: &str,
        a: Option<&Value>,
        b: Option<&Value>,
    ) -> Result<()> {
        if a == b {
            return Ok(());
        }
        if a.is_none_or(Value::is_object) && b.is_none_or(Value::is_object) {
            let keys = [a, b]
                .into_iter()
                .flatten()
                .filter_map(Value::as_object)
                .flat_map(|m| m.keys())
                .collect::<BTreeSet<_>>();
            if !keys.is_empty() {
                for key in keys {
                    let sub = format!("{path}/{}", key.replace('~', "~0").replace('/', "~1"));
                    self.fields(
                        kind,
                        id,
                        &sub,
                        a.and_then(|v| v.get(key)),
                        b.and_then(|v| v.get(key)),
                    )?;
                }
                return Ok(());
            }
        }
        if a.is_none_or(Value::is_array) && b.is_none_or(Value::is_array) {
            let len = [a, b]
                .into_iter()
                .flatten()
                .filter_map(Value::as_array)
                .map(Vec::len)
                .max()
                .unwrap_or(0);
            if len > 0 {
                for i in 0..len {
                    self.fields(
                        kind,
                        id,
                        &format!("{path}/{i}"),
                        a.and_then(|v| v.get(i)),
                        b.and_then(|v| v.get(i)),
                    )?;
                }
                return Ok(());
            }
        }
        self.push(kind, id, path, a, b)
    }

    fn entry<S: Storage>(
        &mut self,
        tx: &impl ReadTransaction,
        cms: &Kraken<S>,
        id: ContentId,
        a: Option<&RevisionMetadata>,
        b: Option<&RevisionMetadata>,
    ) -> Result<()> {
        match (a, b) {
            (None, _) => self.report.summary.added += 1,
            (_, None) => self.report.summary.removed += 1,
            _ => self.report.summary.changed += 1,
        }
        let id = Some(id);
        self.push(
            DiffKind::Revision,
            id,
            "/revision",
            a.map(|r| json!(r.revision)).as_ref(),
            b.map(|r| json!(r.revision)).as_ref(),
        )?;
        self.fields(
            DiffKind::Key,
            id,
            "/key",
            a.map(|r| json!(r.key)).as_ref(),
            b.map(|r| json!(r.key)).as_ref(),
        )?;
        let pin = |r: &RevisionMetadata| json!({"id": r.schema, "version": r.schema_version});
        if a.map(pin) != b.map(pin) {
            self.push(
                DiffKind::Schema,
                id,
                "/schema",
                a.map(pin).as_ref(),
                b.map(pin).as_ref(),
            )?;
            let load = |r: &RevisionMetadata| schema(tx, cms.network, &r.schema, r.schema_version);
            let mut left = a.map(load).transpose()?;
            let mut right = b.map(load).transpose()?;
            let old = left.as_mut().and_then(activation);
            let new = right.as_mut().and_then(activation);
            if old != new {
                self.push(
                    DiffKind::Activation,
                    id,
                    "/activation",
                    old.as_ref(),
                    new.as_ref(),
                )?;
            }
            if let (Some(left), Some(right)) = (left, right) {
                let definition = |s: Schema| json!({"json_schema":s.json_schema, "references":s.references, "migrations":s.migrations, "editor":s.editor});
                self.fields(
                    DiffKind::Schema,
                    id,
                    "/schema",
                    Some(&definition(left)),
                    Some(&definition(right)),
                )?;
            }
        }
        if a.map(|r| r.digest) != b.map(|r| r.digest) {
            let payload = |r: &RevisionMetadata| cms.payload(r.digest);
            self.fields(
                DiffKind::Field,
                id,
                "/payload",
                a.map(payload).transpose()?.as_ref(),
                b.map(payload).transpose()?.as_ref(),
            )?;
        }
        let edges = |r: &RevisionMetadata| {
            r.dependencies
                .iter()
                .map(|edge| {
                    (
                        edge.path.clone(),
                        json!({"id":edge.id,"schema":edge.schema}),
                    )
                })
                .collect::<BTreeMap<_, _>>()
        };
        let old = a.map(edges).unwrap_or_default();
        let new = b.map(edges).unwrap_or_default();
        for path in old.keys().chain(new.keys()).collect::<BTreeSet<_>>() {
            if old.get(path) != new.get(path) {
                self.push(
                    DiffKind::Dependency,
                    id,
                    &format!("/payload{path}"),
                    old.get(path),
                    new.get(path),
                )?;
            }
        }
        Ok(())
    }

    fn build(&mut self, a: BuildOutput, b: BuildOutput) -> Result<()> {
        if a == b {
            return Ok(());
        }
        self.fields(
            DiffKind::Asset,
            None,
            "/artifacts",
            Some(&json!(a.artifacts)),
            Some(&json!(b.artifacts)),
        )?;
        let (a, b) = (a.compatibility, b.compatibility);
        self.fields(
            DiffKind::Asset,
            None,
            "/compatibility/allocation",
            a.allocation.map(|d| json!(d)).as_ref(),
            b.allocation.map(|d| json!(d)).as_ref(),
        )?;
        self.fields(
            DiffKind::Activation,
            None,
            "/compatibility/compiler",
            Some(&json!(a.compiler)),
            Some(&json!(b.compiler)),
        )?;
        self.fields(
            DiffKind::Activation,
            None,
            "/compatibility/target",
            Some(&json!(a.target)),
            Some(&json!(b.target)),
        )?;
        // Requirements form a set, so inserting a name never reorders the rest.
        let (old, new) = (a.required_capabilities, b.required_capabilities);
        for cap in old.symmetric_difference(&new) {
            let value = json!(cap);
            self.push(
                DiffKind::Activation,
                None,
                "/compatibility/required_capabilities",
                old.contains(cap).then_some(&value),
                new.contains(cap).then_some(&value),
            )?;
        }
        Ok(())
    }
}

// The boundary at which the servers' compiler takes each built-in family, see
// `Compiler::server`.
fn activation(schema: &mut Schema) -> Option<Value> {
    use builtin::{
        BLOCK, FONT, FURNITURE, GAME, HOLOGRAM, HUD, ITEM, KIT, MAP, MENU, MESSAGE, MOB, MOTD,
        NETWORK_SETTINGS, NPC, REWARD, RIG, SCENE, SERVER_LIST, SIDEBAR, SOUND, SOUND_EMITTER,
        TAB_LIST,
    };
    let declared = schema
        .json_schema
        .as_object_mut()?
        .remove("x-atoll-activation");
    match (schema.id.as_str(), schema.version) {
        (
            MESSAGE | MOTD | SERVER_LIST | SIDEBAR | TAB_LIST | NETWORK_SETTINGS,
            builtin::VERSION,
        ) => Some(json!("live")),
        (MENU, builtin::VERSION..=builtin::INTERACTION_VERSION)
        | (HOLOGRAM, builtin::VERSION..=builtin::HOLOGRAM_VERSION)
        | (NPC, builtin::VERSION..=builtin::NPC_VERSION) => Some(json!("live")),
        (GAME, builtin::GAME_VERSION)
        | (MAP, builtin::MAP_VERSION)
        | (GAME | MAP | KIT | REWARD, builtin::VERSION) => Some(json!("next_match")),
        (ITEM | BLOCK | FONT | HUD | RIG | MOB | SOUND, atoll_content::SCHEMA_VERSION) => {
            Some(json!("pack_ready"))
        }
        (FURNITURE, builtin::FURNITURE_VERSION)
        | (SOUND_EMITTER, builtin::VERSION..=builtin::SOUND_EMITTER_VERSION)
        | (SCENE, builtin::VERSION..=builtin::SCENE_VERSION) => Some(json!("pack_ready")),
        _ => declared,
    }
}
