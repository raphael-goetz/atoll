//! Build only the authorized network's frozen Kraken inputs. Previewing a
//! draft never stages bytes, and staging never publishes public ZIPs.
use std::{
    collections::{BTreeMap, BTreeSet, HashSet, VecDeque},
    sync::{
        Mutex, MutexGuard, PoisonError, TryLockError,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use atoll_content::{AssetHash, ContentId, Key};
use atoll_kraken::{
    Kraken, ProposedRelease, ReleaseKind, RevisionMetadata,
    builtin::{FONT, MENU, in_pack},
    library_file,
    operations::{DiffTarget, PackSnapshot},
};
use atoll_pack::{
    compiler::{
        AssetSource, CompileOptions, CompiledPack, DiagnosticCode, PackLayer, PackManifest,
        compile, compile_release,
    },
    host::PreparedBuild,
    parts::{is_part_file, overlay},
};
use atoll_store::{BlobError, BlobId, BlobStore, Storage, Store};
use atoll_types::{NetworkId, OperationId, Timestamp};
use serde_json::json;

use super::*;
use crate::{
    AuditSink, Mode, PrincipalKind,
    audit::{AuditMetadata, AuditRequest, AuditRow, Outcome},
    kraken,
};

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct CheckInput {
    source: DiffTarget,
    #[serde(default = "pinned")]
    target: Target,
}

#[derive(Serialize, JsonSchema)]
struct Profile {
    target: Target,
    format: String,
    max_bytes: u64,
    max_files: usize,
    playable: bool,
}

#[derive(Serialize, JsonSchema)]
struct Issue {
    message: String,
    path: String,
    entry: Option<ContentId>,
    schema: Option<String>,
    version: Option<u32>,
    bedrock_only: bool,
}

#[derive(Serialize, JsonSchema)]
struct Changes {
    base: ReleaseId,
    bytes_before: u64,
    carriers_before: usize,
    added: usize,
    removed: usize,
    modified: usize,
    paths: Vec<String>,
}

#[derive(Serialize, JsonSchema)]
struct Summary {
    source: String,
    packs: Vec<PackLayer>,
    bytes: u64,
    files: usize,
    carriers: usize,
    items: usize,
    rigs: usize,
    diff: Option<Changes>,
}

#[derive(Serialize, JsonSchema)]
struct CheckResult {
    profile: Profile,
    edit_version: Option<u64>,
    pinned: bool,
    published: bool,
    summary: Option<Summary>,
    diagnostics: Vec<Issue>,
}

type Parent = Option<(ReleaseId, BlobId)>;

/// The release before this one. Collected releases keep their place in the
/// history, because their builds still hold the carriers of custom blocks.
fn parent(cms: &Kraken, release: ReleaseId) -> Result<Option<ReleaseId>, ApiError> {
    match cms.previous_release(release) {
        Ok(previous) => Ok(previous),
        Err(e) if e.code == ErrorCode::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// The nearest ancestor with a build. A release without one, for example
/// because no group followed it, does not end the search: a custom block
/// must keep its carrier for as long as worlds may contain it.
///
/// `reserving` skips builds that a restored release took from an earlier
/// one, because they lack what the releases in between reserved.
fn predecessor(
    tx: &impl ReadTransaction,
    cms: &Kraken,
    scope: &str,
    release: Option<ReleaseId>,
    target: Target,
    reserving: bool,
) -> Result<Parent, ApiError> {
    let (mut next, mut fallback) = (release, None);
    while let Some(id) = next {
        match PackHost::inspect(tx, scope, id, target) {
            Ok((info, _)) => {
                let found = Some((id, info.manifest));
                if !reserving || !PackHost::reused(tx, scope, id, target)? {
                    return Ok(found);
                }
                fallback = fallback.or(found);
            }
            Err(HostError::NotFound) => {}
            Err(e) => return Err(e.into()),
        }
        next = parent(cms, id)?;
    }
    Ok(fallback)
}

/// An earlier release whose build this one takes over. A restore takes the one
/// of the release that it brings back, which players had with that content.
/// Another release takes the one below it, as long as nothing between the two
/// changed the inputs of the pack: its entries and the files on record. Equal
/// inputs further back prove nothing. A release from before files were recorded
/// can have another pack than its content gives today.
///
/// A promoted release asks the environment it comes from, but only while its
/// own has no build yet, since builds can use other carriers.
fn reusable(
    tx: &impl ReadTransaction,
    cms: &Kraken,
    scope: &str,
    release: ReleaseId,
    target: Target,
) -> Result<Option<ReleaseId>, ApiError> {
    let manifest = cms.release(release)?;
    let built = PackHost::built(tx, scope, target)?;
    let same = |id: ReleaseId| match cms.release(id) {
        Ok(earlier) => Ok(earlier.compatibility == manifest.compatibility
            && earlier.bound == manifest.bound
            && earlier.artifacts == manifest.artifacts
            && pack_rows(&earlier.content).eq(pack_rows(&manifest.content))),
        Err(e) if e.code == ErrorCode::NotFound => Ok(false),
        Err(e) => Err(e),
    };
    // From this release back to the first one with a build or another pack.
    let nearest = |mut next: Option<ReleaseId>| -> Result<Option<ReleaseId>, ApiError> {
        while let Some(id) = next {
            if !same(id)? {
                break;
            }
            if built.contains(&id) {
                return Ok(Some(id));
            }
            next = parent(cms, id)?;
        }
        Ok(None)
    };
    let kind = match cms.release_audit(release) {
        Ok(audit) => audit.kind,
        Err(e) if e.code == ErrorCode::NotFound => ReleaseKind::Changes,
        Err(e) => return Err(e),
    };
    // A partial restore is a new mix of entries, so it counts as a change.
    if let ReleaseKind::Rollback(source) = kind {
        match cms.release(source) {
            Ok(earlier) if earlier.digest == manifest.digest => return nearest(Some(source)),
            Err(e) if e.code != ErrorCode::NotFound => return Err(e),
            _ => {}
        }
    }
    let own = nearest(manifest.parent)?;
    let ReleaseKind::Promotion(source) = kind else {
        return Ok(own);
    };
    if own.is_some() || predecessor(tx, cms, scope, manifest.parent, target, false)?.is_some() {
        return Ok(own);
    }
    nearest(Some(source))
}

fn manifest(store: &Store, id: BlobId) -> Result<PackManifest, ApiError> {
    let bytes = store.blobs().get(id).map_err(|_| unavailable())?;
    serde_json::from_slice(&bytes).map_err(|_| unavailable())
}

fn unavailable() -> ApiError {
    ApiError::new(
        ErrorCode::Unavailable,
        "The verified pack manifest is unavailable",
    )
}

fn files(m: &PackManifest) -> BTreeMap<String, BlobId> {
    let mut files: BTreeMap<_, _> = m
        .files
        .iter()
        .map(|(path, file)| (format!("base/{path}"), file.blake3))
        .collect();
    for layer in &m.layers {
        files.extend(
            layer
                .files
                .iter()
                .map(|(path, file)| (format!("{}/{path}", layer.delivery.name), file.blake3)),
        );
    }
    files
}

fn size(m: &PackManifest) -> u64 {
    m.packs().map(|layer| layer.pack.size).sum()
}

fn summary(m: &PackManifest, base: Option<&(ReleaseId, PackManifest)>) -> Summary {
    let next = files(m);
    let diff = base.map(|(id, previous)| {
        let old = files(previous);
        let mut diff = Changes {
            base: *id,
            bytes_before: size(previous),
            carriers_before: previous.allocations.blocks.assignments.len(),
            added: 0,
            removed: 0,
            modified: 0,
            paths: Vec::new(),
        };
        for path in old.keys().chain(next.keys()).collect::<BTreeSet<_>>() {
            let label = match (old.get(path), next.get(path)) {
                (Some(a), Some(b)) if a == b => continue,
                (None, Some(_)) => {
                    diff.added += 1;
                    "Added"
                }
                (Some(_), None) => {
                    diff.removed += 1;
                    "Removed"
                }
                _ => {
                    diff.modified += 1;
                    "Modified"
                }
            };
            if diff.paths.len() < 32 {
                diff.paths.push(format!("{label} · {path}"));
            }
        }
        diff
    });
    Summary {
        source: m.source_revision.to_string(),
        packs: m.packs().collect(),
        bytes: size(m),
        files: next.len(),
        carriers: m.allocations.blocks.assignments.len(),
        items: m.item_carriers.len(),
        rigs: m.rigs.len(),
        diff,
    }
}

// Defense in depth: even a proposed payload referring to a guessed blob ID
// can only read assets explicitly bound in this snapshot's artifact catalog.
struct Assets<'a> {
    blobs: &'a BlobStore,
    allowed: HashSet<BlobId>,
}

impl AssetSource for Assets<'_> {
    fn read(&self, id: BlobId) -> Result<Option<Vec<u8>>, BlobError> {
        if self.allowed.contains(&id) {
            self.blobs.read(id)
        } else {
            Ok(None)
        }
    }
}

struct Inputs {
    snapshot: PackSnapshot,
    /// Origin and target of each pack file, pinned like the other inputs.
    parts: Files,
    /// The files of the asset library when the snapshot was read.
    library: Files,
    parent: Option<(ReleaseId, PackManifest)>,
    /// Build whose carrier table the next one extends.
    reserved: Option<PackManifest>,
    staged: Option<(HostedRelease, bool)>,
    /// Build of an earlier release that this one will take, if not staged yet.
    reusable: Option<HostedRelease>,
}

// Describe the build that exists, or the one that `pack.build` would make.
fn check(site: &Site, source: DiffTarget, target: Target) -> Result<CheckResult, ApiError> {
    let source = site.inputs(source, target)?;
    let p = target.profile();
    let profile = Profile {
        target,
        format: format!("{}.{}", p.pack_format, p.minor),
        max_bytes: p.max_bytes,
        max_files: p.max_files,
        playable: target == pinned(),
    };
    let staged = source.staged.as_ref().map(|(info, _)| info);
    let (summary, mut diagnostics) = if let Some(info) = staged.or(source.reusable.as_ref()) {
        let m = manifest(&site.store, info.manifest)?;
        // Inspect the saved differences, even after rollback. A replacement
        // file in today's library must never change an earlier finding.
        let mut diagnostics = Vec::new();
        if let Some(meta) = &m.bedrock {
            for (i, id) in m.content_revisions.keys().enumerate() {
                if let Some(messages) = meta.warnings.get(id) {
                    for message in messages {
                        diagnostics.push(issue(
                            &source.snapshot,
                            Some(*id),
                            format!("/entries/{i}/definition/data"),
                            message.clone(),
                            true,
                        ));
                    }
                }
            }
        } else if let Some(omission) = &m.bedrock_omission {
            let warning = &omission.warning;
            let entry = entry_index(&warning.path)
                .and_then(|i| m.content_revisions.keys().nth(i))
                .copied();
            diagnostics.push(issue(
                &source.snapshot,
                entry,
                warning.path.clone(),
                warning.message.clone(),
                true,
            ));
        } else if target == pinned() {
            diagnostics.push(issue(
                &source.snapshot,
                None,
                "/bedrock".into(),
                "This older release has only a Java pack.".into(),
                true,
            ));
        }
        (Some(summary(&m, source.parent.as_ref())), diagnostics)
    } else {
        let Compiled { pack, issues, .. } = compile_inputs(site, &source, target)?;
        (
            pack.map(|p| summary(&p.manifest, source.parent.as_ref())),
            issues,
        )
    };
    // Menus are server-side entries. A menu-only edit can reuse an earlier
    // pack, so read its references from this snapshot even for pinned builds.
    if target == pinned() {
        for menu in source
            .snapshot
            .entries
            .values()
            .filter(|row| row.schema == MENU)
        {
            if let Some(edge) = menu
                .dependencies
                .iter()
                .find(|edge| edge.schema == FONT && edge.path.ends_with("/background/font"))
            {
                diagnostics.push(issue(
                    &source.snapshot,
                    Some(menu.id),
                    edge.path.clone(),
                    "Bedrock shows the menu without its custom background.".into(),
                    true,
                ));
            }
        }
    }
    Ok(CheckResult {
        profile,
        edit_version: source.snapshot.edit_version,
        pinned: source.staged.is_some(),
        published: source.staged.is_some_and(|(_, published)| published),
        summary,
        diagnostics,
    })
}

/// The authorized network whose frozen inputs a build may read.
struct Site {
    store: Store,
    cms: Kraken,
    scope: String,
}

impl Site {
    fn of(ctx: &Context) -> Result<Self, ApiError> {
        Ok(Self {
            store: ctx.service::<WriteServices>()?.store.clone(),
            cms: kraken::service(ctx)?,
            scope: ctx.principal.scope.clone(),
        })
    }

    fn inputs(&self, source: DiffTarget, target: Target) -> Result<Inputs, ApiError> {
        read_inputs(&self.store, &self.cms, &self.scope, source, target)
    }

    fn stage(&self, release: ReleaseId, target: Target) -> Result<PreparedBuild, ApiError> {
        let host = PackHost::new(self.store.clone());
        let earlier = self
            .store
            .read(|tx| Ok(reusable(tx, &self.cms, &self.scope, release, target)?))?;
        if let Some(earlier) = earlier {
            return Ok(host.prepare_reuse(&self.scope, earlier, release, target)?);
        }
        let source = self.inputs(DiffTarget::Release(release), target)?;
        let Compiled { pack, issues, .. } = compile_inputs(self, &source, target)?;
        let pack = pack.ok_or_else(|| {
            let mut err = ApiError::new(
                ErrorCode::InvalidInput,
                "Pack validation failed. Check the release for diagnostics.",
            );
            err.details = json!({"issues":issues});
            err
        })?;
        Ok(host.prepare_stage(&self.scope, release, &pack)?)
    }
}

/// Build and publish the packs of a release that a server group follows.
/// The release has passed Kraken's review, and players cannot join a server
/// that runs it before its pack is public. An existing build is kept, and a
/// restored release gets the one its content had before. Each
/// step commits together with its audit entry.
pub(crate) fn publish_followed(
    store: &Store,
    audit: &dyn AuditSink,
    network: atoll_types::NetworkId,
    release: ReleaseId,
) -> Result<(), ApiError> {
    let site = Site {
        store: store.clone(),
        cms: Kraken::new(store.clone(), network),
        scope: format!("network:{network}"),
    };
    let staged = store.read(|tx| Ok(PackHost::inspect(tx, &site.scope, release, pinned())))?;
    match staged {
        Ok((_, true)) => return Ok(()),
        Ok((_, false)) => {}
        Err(HostError::NotFound) => {
            let build = site.stage(release, pinned())?;
            let row = automatic(&site, release, Stage::NAME)?;
            store.write(|tx| {
                build
                    .commit(tx)?
                    .ok_or(HostError::Conflict)
                    .map_err(ApiError::from)?;
                Ok(audit.access(tx, row)?)
            })?;
        }
        Err(error) => return Err(error.into()),
    }
    let publication = PackHost::new(store.clone()).prepare(&site.scope, release, pinned())?;
    let row = automatic(&site, release, Publish::NAME)?;
    store.write(|tx| {
        publication.commit(tx)?;
        Ok(audit.access(tx, row)?)
    })?;
    Ok(())
}

// The account that published or rolled back to the release caused the step.
// The local controller ran it, which the principal kind and surface state.
fn automatic(
    site: &Site,
    release: ReleaseId,
    operation: &'static str,
) -> Result<AuditRow, ApiError> {
    let cause = site.cms.release_audit(release)?;
    Ok(AuditRow {
        actor: cause.publisher.to_string(),
        kind: PrincipalKind::Local,
        delegation: None,
        operation: operation.into(),
        scope: site.scope.clone(),
        target: release.to_string(),
        request_id: OperationId::generate(),
        timestamp: Timestamp::now(),
        outcome: Outcome::Success,
        metadata: AuditMetadata {
            risk: Some(Risk::Write),
            request: Some(AuditRequest {
                surface: "automatic".into(),
                tool: operation.into(),
                mode: Mode::Apply,
                params: json!({"release": release, "target": pinned()}),
            }),
            ..Default::default()
        },
    })
}

fn read_inputs(
    store: &Store,
    cms: &Kraken,
    scope: &str,
    source: DiffTarget,
    target: Target,
) -> Result<Inputs, ApiError> {
    let (snapshot, parts, library, base, reserved, staged, reusable) = store.read(|tx| {
        let snapshot = cms.pack_snapshot(tx, source)?;
        let mut parts = part_files(&snapshot.artifacts);
        if let Some(change) = &snapshot.part_files {
            change.overlay(&mut parts)?;
        }
        let library = crate::assets::bindings(tx, scope)?.into_iter().collect();
        let base = predecessor(tx, cms, scope, snapshot.base, target, false)?;
        let reserved = predecessor(tx, cms, scope, snapshot.base, target, true)?;
        let staged = match source {
            DiffTarget::Release(id) => match PackHost::inspect(tx, scope, id, target) {
                Ok(pair) => Some(pair),
                Err(HostError::NotFound) => None,
                Err(e) => return Err(ApiError::from(e).into()),
            },
            _ => None,
        };
        let earlier = match (source, &staged) {
            (DiffTarget::Release(id), None) => reusable(tx, cms, scope, id, target)?,
            _ => None,
        };
        let earlier = earlier
            .map(|id| PackHost::inspect(tx, scope, id, target).map(|(info, _)| info))
            .transpose()
            .map_err(ApiError::from)?;
        Ok((snapshot, parts, library, base, reserved, staged, earlier))
    })?;
    let parent = base
        .map(|(id, digest)| manifest(store, digest).map(|m| (id, m)))
        .transpose()?;
    let reserved = reserved
        .map(|(_, digest)| manifest(store, digest))
        .transpose()?;
    Ok(Inputs {
        snapshot,
        parts,
        library,
        parent,
        reserved,
        staged,
        reusable,
    })
}

fn issue(
    snapshot: &PackSnapshot,
    entry: Option<ContentId>,
    path: String,
    message: String,
    bedrock_only: bool,
) -> Issue {
    let source = entry.and_then(|id| snapshot.entries.get(&id));
    Issue {
        message,
        path,
        entry,
        schema: source.map(|s| s.schema.clone()),
        version: source.map(|s| s.schema_version),
        bedrock_only,
    }
}

/// Longest wait for the pack that another caller compiles.
const PERMIT_WAIT: Duration = Duration::from_secs(10);

/// Bound the number of expanded asset sets resident in the embedded host.
/// Never ask for it inside a write transaction, see [Reviewed].
fn permit() -> Result<MutexGuard<'static, ()>, ApiError> {
    static COMPILER: Mutex<()> = Mutex::new(());
    let end = Instant::now() + PERMIT_WAIT;
    loop {
        match COMPILER.try_lock() {
            Ok(permit) => return Ok(permit),
            // A compiler that panicked left nothing behind the lock.
            Err(TryLockError::Poisoned(permit)) => return Ok(permit.into_inner()),
            Err(TryLockError::WouldBlock) if Instant::now() < end => {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(TryLockError::WouldBlock) => {
                return Err(ApiError::new(
                    ErrorCode::RateLimited,
                    "Another pack is compiling. Retry when it finishes.",
                ));
            }
        }
    }
}

/// Files of the asset library by path.
type Files = BTreeMap<String, BlobId>;

/// A pack that compiled and the files it uses.
#[derive(Clone)]
struct Answer {
    /// Digest of the entries, of the files of the releases they come from and
    /// of the carriers that are taken already.
    inputs: BlobId,
    /// What the library had under each path that the compiler looked up. Files
    /// under other paths come and go without a change to the pack.
    consulted: BTreeMap<String, Option<BlobId>>,
    files: Files,
}

impl Answer {
    fn find<'a>(
        answers: impl IntoIterator<Item = &'a Self>,
        inputs: BlobId,
        library: &Files,
    ) -> Option<Self> {
        let mut answers = answers.into_iter();
        answers
            .find(|answer| {
                let mut paths = answer.consulted.iter();
                answer.inputs == inputs
                    && paths.all(|(path, digest)| library.get(path) == digest.as_ref())
            })
            .cloned()
    }
}

/// The last packs that compiled. A plan, its apply and the reads around them
/// ask about the same release.
static CHECKED: Mutex<VecDeque<Answer>> = Mutex::new(VecDeque::new());

/// The packs that one operation checked before its write transaction. Closed
/// inside it: a pack that is not among them is not compiled there.
#[derive(Default)]
pub(crate) struct Reviewed {
    packs: Mutex<Vec<Answer>>,
    closed: AtomicBool,
}

impl Reviewed {
    pub(crate) fn close(&self) {
        self.closed.store(true, Ordering::Release);
    }

    fn packs(&self) -> MutexGuard<'_, Vec<Answer>> {
        self.packs.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Compile the pack that a changeset would lead to, before anybody reviews
/// it. A missing file, bone or clip would otherwise show only after the
/// publication, when servers cannot follow the release. The error names the
/// entry and the file. The release is bound to the files in the answer, so a
/// file that somebody replaces later does not change it.
///
/// `reviewed` keeps the answer for the caller's own write transaction.
pub(crate) fn review(
    store: &Store,
    network: NetworkId,
    proposed: &ProposedRelease<'_>,
    reviewed: Option<&Reviewed>,
) -> Result<Option<Files>, ApiError> {
    let packed = proposed
        .content
        .values()
        .any(|row| in_pack(&row.schema, row.schema_version));
    if !packed
        && proposed.part_files.is_none()
        && proposed.parent.is_none()
        && proposed.restores.is_none()
    {
        return Ok(Some(Files::new()));
    }
    let site = Site {
        store: store.clone(),
        cms: Kraken::new(store.clone(), network),
        scope: format!("network:{network}"),
    };
    let (parent, restores, reserved, library) = store.read(|tx| {
        let release = |id| site.cms.pack_snapshot(tx, DiffTarget::Release(id));
        let parent = proposed.parent.map(release).transpose()?;
        let restores = proposed.restores.map(release).transpose()?;
        let base = predecessor(tx, &site.cms, &site.scope, proposed.parent, pinned(), true)?;
        let library = crate::assets::bindings(tx, &site.scope)?;
        Ok((
            parent,
            restores.map(|release| release.artifacts),
            base.map(|(_, manifest)| manifest),
            library.into_iter().collect::<Files>(),
        ))
    })?;
    let prior_parts = parent
        .as_ref()
        .map(|release| part_files(&release.artifacts))
        .unwrap_or_default();
    // An ordinary content edit inherits exactly the published pack. Only
    // a part's own import may replace that origin's contribution.
    let mut parts = prior_parts.clone();
    if let Some(change) = proposed.part_files {
        change.overlay(&mut parts)?;
    }
    if !packed && parts.is_empty() {
        return Ok(Some(Files::new()));
    }
    // A draft without a change to the pack takes over what players have. A
    // file that somebody replaced or a stricter compiler is not its concern.
    let unchanged = restores.is_none()
        && parts == prior_parts
        && parent
            .as_ref()
            .is_some_and(|release| pack_rows(&release.entries).eq(pack_rows(proposed.content)));
    let (artifacts, recorded) = parent
        .map(|release| (release.artifacts, release.bound))
        .unwrap_or_default();
    if unchanged {
        // A release from before files were recorded keeps its pack too, and
        // its next release says no more about the files than it did.
        let files = bound(&artifacts);
        return Ok((recorded || !files.is_empty()).then_some(files));
    }
    let key = json!([
        &site.scope,
        proposed.parent,
        proposed.content,
        parts,
        &artifacts,
        &restores,
        reserved
    ]);
    let key = BlobId::digest(key.to_string().as_bytes());
    if let Some(reviewed) = reviewed {
        if let Some(known) = Answer::find(&*reviewed.packs(), key, &library) {
            return Ok(Some(known.files));
        }
        if reviewed.closed.load(Ordering::Acquire) {
            return Err(ApiError::new(
                ErrorCode::Conflict,
                "The content or a file that it uses changed at the same moment. Create a new plan",
            ));
        }
    }
    let keep = |answer: Answer| {
        let files = answer.files.clone();
        if let Some(reviewed) = reviewed {
            reviewed.packs().push(answer);
        }
        Ok(Some(files))
    };
    let checked = || CHECKED.lock().unwrap_or_else(PoisonError::into_inner);
    let known = Answer::find(&*checked(), key, &library);
    if let Some(known) = known {
        return keep(known);
    }
    let inputs = Inputs {
        parts,
        snapshot: PackSnapshot {
            part_files: None,
            entries: proposed.content.clone(),
            artifacts,
            frozen: false,
            bound: false,
            restores,
            base: proposed.parent,
            edit_version: None,
            digest: None,
        },
        library,
        parent: None,
        reserved: reserved.map(|id| manifest(store, id)).transpose()?,
        staged: None,
        reusable: None,
    };
    let compiled = compile_inputs(&site, &inputs, pinned())?;
    let answer = Answer {
        inputs: key,
        consulted: compiled.consulted,
        files: compiled.files,
    };
    if compiled.pack.is_none() {
        return Err(refusal(&inputs.snapshot, compiled.issues));
    }
    let mut checked = checked();
    if checked.len() >= 64 {
        checked.pop_front();
    }
    checked.push_back(answer.clone());
    drop(checked);
    keep(answer)
}

/// The entries of a release that end up in its pack.
fn pack_rows(
    content: &BTreeMap<ContentId, RevisionMetadata>,
) -> impl Iterator<Item = &RevisionMetadata> {
    content
        .values()
        .filter(|row| in_pack(&row.schema, row.schema_version))
}

/// The library files that a release is bound to.
fn bound(artifacts: &BTreeMap<String, BlobId>) -> Files {
    artifacts
        .iter()
        .filter_map(|(name, digest)| Some((library_file(name)?.to_owned(), *digest)))
        .collect()
}

fn part_files(artifacts: &Files) -> Files {
    artifacts
        .iter()
        .filter_map(|(name, digest)| {
            let path = library_file(name)?;
            is_part_file(path).then(|| (path.to_owned(), *digest))
        })
        .collect()
}

// The first finding becomes the message, with its entry and field. The rest
// is in the details.
fn refusal(snapshot: &PackSnapshot, issues: Vec<Issue>) -> ApiError {
    let first = issues.first();
    let entry = first.and_then(|issue| issue.entry);
    let message = first.map_or("Pack validation failed", |issue| issue.message.as_str());
    let mut error = match entry.and_then(|id| snapshot.entries.get(&id)) {
        Some(row) => ApiError::new(ErrorCode::InvalidInput, format!("{}: {message}", row.key)),
        None => ApiError::new(ErrorCode::InvalidInput, message),
    };
    let path = first.map_or("", |issue| {
        let inside = issue.path.strip_prefix("/entries/");
        inside
            .and_then(|path| path.split_once("/definition/data"))
            .map_or(issue.path.as_str(), |(_, field)| field)
    });
    error.details = json!({"id": entry, "path": path, "issues": issues});
    error
}

/// A pack or the reasons why there is none.
struct Compiled {
    pack: Option<CompiledPack>,
    issues: Vec<Issue>,
    /// Files that the content uses.
    files: Files,
    /// See [Answer::consulted]. Empty without a pack.
    consulted: BTreeMap<String, Option<BlobId>>,
}

/// The library files that a pack may read, one per path. A release that was
/// reviewed with files gets exactly those, in every environment and for as
/// long as it exists. A draft gets the current files, and for a path that the
/// library no longer has the file of the release under it. The entries of a
/// partial restore come with the files of their releases.
fn available(snapshot: &PackSnapshot, library: &Files) -> BTreeMap<Key, BlobId> {
    let library = library.clone();
    let own = bound(&snapshot.artifacts);
    // A caller's own compiler can name its assets by their plain keys.
    let mut sources = vec![snapshot.artifacts.clone()];
    if snapshot.frozen {
        // Releases from before files were recorded have only the library. One
        // that uses no file stays without, whatever is uploaded later.
        let known = snapshot.bound || !own.is_empty();
        sources.push(if known { own } else { library });
    } else if let Some(earlier) = &snapshot.restores {
        sources.extend([own, bound(earlier), library]);
    } else {
        sources.extend([library, own]);
    }
    let mut files = BTreeMap::new();
    for (path, digest) in sources.into_iter().flatten() {
        if let Ok(key) = path.parse::<Key>() {
            files.entry(key).or_insert(digest);
        }
    }
    files
}

fn asset_hash(digest: BlobId) -> Result<AssetHash, ApiError> {
    digest.to_string().parse().map_err(|_| unavailable())
}

fn entry_index(path: &str) -> Option<usize> {
    path.strip_prefix("/entries/")?
        .split('/')
        .next()?
        .parse()
        .ok()
}

fn compile_inputs(site: &Site, inputs: &Inputs, target: Target) -> Result<Compiled, ApiError> {
    #[cfg(test)]
    tests::asked().insert(site.scope.clone());
    let _permit = permit()?;
    let snapshot = &inputs.snapshot;
    let mut files = available(snapshot, &inputs.library);
    // The entries come first. Which file each of them may use depends on what
    // they name, so only the compiler below compares the two.
    let mut content = match site.cms.pack_content(&snapshot.entries) {
        Ok(content) => content,
        Err(e) if e.code == ErrorCode::InvalidInput => {
            let entry = e.details["id"].as_str().and_then(|id| id.parse().ok());
            let path = e.details["path"].as_str().unwrap_or_default().into();
            return Ok(Compiled {
                pack: None,
                issues: vec![issue(snapshot, entry, path, e.message, false)],
                files: Files::new(),
                consulted: BTreeMap::new(),
            });
        }
        Err(e) => return Err(e),
    };
    content.assets = files
        .iter()
        .map(|(key, digest)| Ok((key.clone(), asset_hash(*digest)?)))
        .collect::<Result<_, ApiError>>()?;
    // An entry names its own files with their digests. One that somebody
    // replaced in the library stays what it was in an unchanged entry. A pack
    // holds only one file per path, so entries that share it must agree. If
    // they do not, the compiler reports those without the current contents.
    let direct: Vec<_> = content
        .analyze()
        .0
        .nodes
        .into_iter()
        .flat_map(|(id, node)| node.assets.into_iter().map(move |asset| (id, asset)))
        .collect();
    let mut selected: BTreeMap<&Key, BTreeMap<&AssetHash, ContentId>> = BTreeMap::new();
    for (id, asset) in &direct {
        let users = selected.entry(&asset.path).or_default();
        users.entry(&asset.hash).or_insert(*id);
    }
    // An outdated entry, with one that has the current contents.
    let mut outdated = BTreeMap::new();
    for (id, asset) in &direct {
        let current = content.assets.get(&asset.path);
        if current != Some(&asset.hash)
            && let Some(user) = current.and_then(|hash| selected.get(&asset.path)?.get(hash))
            && let Some(user) = snapshot.entries.get(user)
        {
            outdated.insert(*id, user.key.to_string());
        }
    }
    if !snapshot.frozen {
        let earlier = [Some(&snapshot.artifacts), snapshot.restores.as_ref()];
        let earlier: BTreeSet<_> = earlier
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|(name, digest)| Some((library_file(name)?.to_owned(), digest.to_string())))
            .collect();
        for (_, asset) in &direct {
            let agreed = selected
                .get(&asset.path)
                .is_some_and(|users| users.len() == 1);
            if agreed
                && content.assets.get(&asset.path) != Some(&asset.hash)
                && earlier.contains(&(asset.path.to_string(), asset.hash.to_string()))
                && let Ok(digest) = asset.hash.to_string().parse::<BlobId>()
            {
                content
                    .assets
                    .insert(asset.path.clone(), asset.hash.clone());
                files.insert(asset.path.clone(), digest);
            }
        }
    }
    let assets = Assets {
        blobs: site.store.blobs(),
        allowed: files.values().copied().collect(),
    };
    let mut options = CompileOptions::new(target);
    options.previous = inputs.reserved.as_ref().map(|m| &m.allocations);
    let layer = overlay(site.store.blobs(), target, &inputs.parts)?;
    if !layer.files.is_empty() {
        options.overlays = std::slice::from_ref(&layer);
    }
    let result = if target == pinned() {
        let empty = Default::default();
        let previous = inputs
            .reserved
            .as_ref()
            .and_then(PackManifest::bedrock_allocations);
        compile_release(&content, &assets, options, previous.unwrap_or(&empty))
    } else {
        compile(&content, &assets, options)
    };
    let (pack, findings) = match result {
        Ok(mut pack) => {
            let issues = std::mem::take(&mut pack.warnings);
            (Some(pack), issues)
        }
        Err(e) => (None, e.diagnostics),
    };
    // Keep the rejection payload bounded. A successful check reports every
    // affected entry, including ones beyond the first page of the library.
    let limit = if pack.is_some() { findings.len() } else { 32 };
    let issues = findings
        .into_iter()
        .take(limit)
        .map(|finding| {
            let entry = entry_index(&finding.path)
                .and_then(|i| content.entries.get(i))
                .map(|e| e.id);
            // Capacity warnings keep their original code in the saved omission.
            // Build failures always belong in the main report.
            let bedrock_only = pack.as_ref().is_some_and(|pack| {
                finding.code == DiagnosticCode::BedrockDifference
                    || pack
                        .manifest
                        .bedrock_omission
                        .as_ref()
                        .is_some_and(|omission| omission.warning == finding)
            });
            let mut message = finding.message;
            // The other entries of a partial restore cannot be edited in it.
            if finding.path.ends_with("/hash")
                && let Some(user) = entry.and_then(|id| outdated.get(&id))
            {
                message = match snapshot.restores {
                    Some(_) => format!(
                        "This entry and {user} use the same file with different contents. Restore both"
                    ),
                    None => format!("{message}, because {user} already uses its current contents"),
                };
            }
            issue(snapshot, entry, finding.path, message, bedrock_only)
        })
        .collect();
    let consulted = pack
        .iter()
        .flat_map(|pack| &pack.consulted)
        .map(|path| (path.to_string(), inputs.library.get(path.as_str()).copied()))
        .collect();
    let mut used = inputs.parts.clone();
    used.extend(
        pack.iter()
            .flat_map(|pack| &pack.used)
            .filter_map(|path| Some((path.to_string(), *files.get(path)?))),
    );
    Ok(Compiled {
        pack,
        issues,
        files: used,
        consulted,
    })
}

struct Check;
impl Operation for Check {
    type Input = CheckInput;
    type Output = CheckResult;
    const NAME: &'static str = "pack.check";
    const SUMMARY: &'static str =
        "Compile the pack of a saved draft or inspect the pack of a content release";
    const DESCRIPTION: &'static str = "Inspect the target, validation findings, ZIP and file changes without publishing or staging a build. Requires full network content access.";
    const CAPABILITY: &'static str = "content.read";
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for Check {
    async fn execute(&self, ctx: &Context, input: CheckInput) -> Result<CheckResult, ApiError> {
        let ctx = ctx.clone();
        tokio::task::spawn_blocking(move || {
            kraken::actor(&ctx)?;
            check(&Site::of(&ctx)?, input.source, input.target)
        })
        .await
        .map_err(worker_error)?
    }
}

struct Stage;
impl Operation for Stage {
    type Input = Selection;
    type Output = HostedRelease;
    const NAME: &'static str = "pack.build";
    const SUMMARY: &'static str = "Build the pack of a content release and keep it private";
    const DESCRIPTION: &'static str = "Verify the content release, target and predecessor allocations. Players get nothing until pack.publish makes the pack downloadable.";
    const CAPABILITY: &'static str = "content.publish";
    const RISK: Risk = Risk::Write;
    const IDEMPOTENT: bool = true;
}

struct Staging(Result<PreparedBuild, ApiError>);

fn stage(ctx: &Context, input: &Selection) -> Result<PreparedBuild, ApiError> {
    kraken::actor(ctx)?;
    Site::of(ctx)?.stage(input.release, input.target)
}

impl Mutation for Stage {
    fn normalized_input(input: &Selection, _: &Value) -> Result<Value, ApiError> {
        encode(input)
    }
    fn related_grants(_: &Selection, _: &impl ReadTransaction) -> Result<Vec<String>, ApiError> {
        Ok(vec![kraken::READ.into()])
    }
    fn preview(
        &self,
        ctx: &Context,
        input: &Selection,
        tx: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        kraken::actor(ctx)?;
        let cms = kraken::service(ctx)?;
        let source = cms.pack_snapshot(tx, DiffTarget::Release(input.release))?;
        let scope = &ctx.principal.scope;
        let base = predecessor(tx, &cms, scope, source.base, input.target, true)?;
        Ok(Preview {
            observed: encode((source.digest, base))?,
            impact: Impact {
                resources: vec![input.release.to_string()],
                changes: json!({"target":input.target,"release":input.release,"base":base.map(|(id,_)|id),"entries":source.entries.len(),"public":false}),
                ..Impact::default()
            },
        })
    }
    fn prepare(&self, ctx: &Context, input: &Selection) -> Result<Context, ApiError> {
        kraken::actor(ctx)?;
        Ok(ctx.clone().with_service(Staging(stage(ctx, input))))
    }
    fn apply(
        &self,
        ctx: &Context,
        _: Selection,
        tx: &mut WriteTx,
    ) -> Result<HostedRelease, ApiError> {
        let proof = ctx
            .service::<Staging>()?
            .0
            .as_ref()
            .map_err(ApiError::clone)?;
        proof.commit(tx)?.ok_or_else(|| HostError::Conflict.into())
    }
    fn audit_target(output: &HostedRelease, _: &Impact) -> String {
        output.release.to_string()
    }
}

pub(super) fn register(registry: &mut Registry) -> Result<(), RegistrationError> {
    registry.register_read(Check)?;
    registry.register_mutation(Stage)
}

#[cfg(test)]
mod tests {
    use atoll_kraken::{
        ContentRevision, DraftEdit, ReleaseManifest, Schema,
        builtin::{BLOCK, INTERACTION_VERSION, ITEM},
    };
    use atoll_types::{AccountId, NetworkId};
    use base64::{Engine as _, engine::general_purpose::STANDARD};

    use super::*;
    use crate::{AuditEvent, Authority, Principal};

    /// Two plain textures, 16 by 16 pixels.
    const RED: &str = "iVBORw0KGgoAAAANSUhEUgAAABAAAAAQCAIAAACQkWg2AAAAFklEQVR42mM4ISdHEmIY1TCqYfhqAADkYgQQ6ZuA8QAAAABJRU5ErkJggg==";
    const BLUE: &str = "iVBORw0KGgoAAAANSUhEUgAAABAAAAAQCAIAAACQkWg2AAAAFklEQVR42mOQkztBEmIY1TCqYfhqAACQUwQQlNl6vgAAAABJRU5ErkJggg==";

    /// Networks that asked for the compiler.
    pub(super) fn asked() -> MutexGuard<'static, BTreeSet<String>> {
        static ASKED: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
        ASKED.lock().unwrap()
    }

    struct Audit;

    impl Authority for Audit {
        fn check(&self, _: &Principal, _: &str, _: Option<&WriteTx>) -> Result<(), ApiError> {
            Ok(())
        }
    }

    impl AuditSink for Audit {
        fn record(&self, _: &mut WriteTx, _: &AuditEvent<'_>) -> Result<(), ApiError> {
            Ok(())
        }
    }

    struct Fixture {
        _dir: tempfile::TempDir,
        store: Store,
        network: NetworkId,
        cms: Kraken,
        ctx: Context,
    }

    impl Fixture {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let store = Store::open(dir.path()).unwrap();
            let network = NetworkId::generate();
            let mut principal = Principal::new(
                AccountId::generate().to_string(),
                ["content.read", "cms.write", "cms.review", "content.publish"],
            )
            .authenticated(
                PrincipalKind::Staff,
                atoll_types::TokenId::generate(),
                Audit,
            );
            principal.scope = format!("network:{network}");
            let ctx =
                Context::new(principal).with_service(WriteServices::new(store.clone(), Audit));
            let cms = kraken::service(&ctx).unwrap();
            cms.register_items().unwrap();
            cms.register_blocks().unwrap();
            Self {
                _dir: dir,
                store,
                network,
                cms,
                ctx,
            }
        }

        fn scope(&self) -> String {
            format!("network:{}", self.network)
        }

        fn item(&self, name: &str) -> ContentRevision {
            let model =
                br#"{"parent":"minecraft:item/generated","textures":{"layer0":"demo:coin"}}"#;
            let path = format!("demo:{name}.json");
            let hash = crate::assets::bind(&self.store, &self.scope(), &path, model);
            let payload = json!({"display_name": [{"text": name}], "material": "minecraft:paper",
                "model": {"path": path, "hash": hash}});
            let key = format!("demo:{name}").parse().unwrap();
            self.cms.create(key, ITEM, 1, payload).unwrap()
        }

        fn block(&self, name: &str) -> ContentRevision {
            let model = br#"{"parent":"minecraft:block/stone"}"#;
            let path = format!("demo:{name}.json");
            let hash = crate::assets::bind(&self.store, &self.scope(), &path, model);
            let payload = json!({"model": {"path": path, "hash": hash}, "hardness": 1.0,
                "carrier": "note_block", "collision": "full"});
            let key = format!("demo:{name}").parse().unwrap();
            self.cms.create(key, BLOCK, 1, payload).unwrap()
        }

        fn release(&self, edits: &[DraftEdit]) -> ReleaseId {
            let author = AccountId::generate();
            let draft = self.cms.create_draft("dev", "Next", author).unwrap();
            let draft = self
                .cms
                .save_draft(draft.id, draft.edit_version, edits)
                .unwrap();
            self.publish(draft)
        }

        /// A release like those from before files were bound.
        fn unbound(&self, environment: &str, row: &ContentRevision) -> ReleaseManifest {
            let author = AccountId::generate();
            let cms = Kraken::new(self.store.clone(), self.network);
            let draft = cms.create_draft(environment, "Old", author).unwrap();
            let edits = [DraftEdit::Pin(row.reference())];
            let draft = cms
                .save_draft(draft.id, draft.edit_version, &edits)
                .unwrap();
            let candidate = cms.submit_draft(draft.id, draft.edit_version).unwrap();
            let release = cms.publish(draft.id, candidate.digest, author).unwrap();
            assert!(release.artifacts.is_empty());
            release
        }

        fn restore(&self, release: ReleaseId) -> ReleaseId {
            self.publish(self.cms.rollback(release, AccountId::generate()).unwrap())
        }

        fn publish(&self, draft: atoll_kraken::Draft) -> ReleaseId {
            let candidate = self.cms.submit_draft(draft.id, draft.edit_version).unwrap();
            self.cms
                .publish(draft.id, candidate.digest, draft.author)
                .unwrap()
                .release
        }

        fn follow(&self, release: ReleaseId) -> HostedRelease {
            // Another test may hold the only compiler of this process.
            while let Err(error) = publish_followed(&self.store, &Audit, self.network, release) {
                assert_eq!(error.code, ErrorCode::RateLimited, "{error:?}");
                pause();
            }
            let build = self
                .store
                .read(|tx| {
                    let scope = self.scope();
                    Ok(PackHost::inspect(tx, &scope, release, pinned()))
                })
                .unwrap();
            let (info, published) = build.unwrap();
            assert!(published && info.release == release);
            info
        }

        /// A build like those of earlier versions: made from the files that the
        /// library has now, with all of them in the registry.
        fn earlier_build(&self, release: ReleaseId) {
            let site = Site {
                store: self.store.clone(),
                cms: self.cms.clone(),
                scope: self.scope(),
            };
            let inputs = site.inputs(DiffTarget::Release(release), pinned()).unwrap();
            let compiled = loop {
                match compile_inputs(&site, &inputs, pinned()) {
                    Ok(compiled) => break compiled,
                    Err(error) => assert_eq!(error.code, ErrorCode::RateLimited, "{error:?}"),
                }
                pause();
            };
            let mut pack = compiled.pack.unwrap();
            // These releases predate Bedrock. A companion built today would
            // still refer to the revision before the registry rewrite below.
            pack.bedrock = None;
            pack.manifest.bedrock = None;
            pack.manifest.bedrock_omission = None;
            let mut registry: Value = serde_json::from_slice(&pack.registry).unwrap();
            for (path, digest) in &inputs.library {
                registry["content"]["assets"][path] = json!(digest);
            }
            registry.sort_all_objects();
            pack.registry = serde_json::to_vec(&registry).unwrap();
            pack.manifest.registry.blake3 = BlobId::digest(&pack.registry);
            pack.manifest.registry.size = pack.registry.len() as u64;
            let content = serde_json::to_vec(&registry["content"]).unwrap();
            pack.manifest.source_revision = BlobId::digest(&content);
            let host = PackHost::new(self.store.clone());
            host.stage(&self.scope(), release, &pack).unwrap();
        }

        fn carrier(&self, build: &HostedRelease, block: &ContentRevision) -> Value {
            let manifest = manifest(&self.store, build.manifest).unwrap();
            let table = serde_json::to_value(manifest.allocations.blocks.assignments).unwrap();
            let id = json!(block.id);
            let mut rows = table.as_array().unwrap().iter();
            rows.find(|row| row["id"] == id).unwrap()["slot"].clone()
        }
    }

    // Free carriers go to blocks in ID order, so IDs must differ in time.
    fn pause() {
        std::thread::sleep(std::time::Duration::from_millis(3));
    }

    #[cfg(unix)]
    #[test]
    fn a_parts_texts_and_pack_survive_removal_in_the_release_that_used_them()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::PartContent;
        use atoll_kraken::{builtin::BindingCatalog, history::Attribution};
        let f = Fixture::new();
        f.cms.install_missing_builtins(&BindingCatalog::default())?;
        let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../examples/parts/beacon-quests");
        let set = atoll_part::ActiveSet::from_folders(1, &[folder]).unwrap();
        let content = PartContent::prepare(
            f.network,
            "trail.beacon_quests",
            Some(f.store.blobs()),
            &set,
        )?;
        let author = AccountId::generate();
        let aborted: atoll_store::Result<()> = f.store.write(|tx| {
            content.install(tx, &f.cms, Attribution::account(author))?;
            Err(ApiError::new(ErrorCode::Conflict, "The installation changed").into())
        });
        assert!(aborted.is_err());
        assert!(f.cms.schema("trail.quest", 1)?.is_none());
        assert!(
            f.store
                .read(|tx| atoll_pack::parts::PartAssets::active(tx, f.network))?
                .is_empty()
        );
        let draft = f.store.write(|tx| {
            Ok(content
                .install(tx, &f.cms, Attribution::account(author))?
                .unwrap())
        })?;
        assert!(f.cms.schema("trail.quest", 1)?.is_some());
        let site = Site::of(&f.ctx)?;
        let preview = check(&site, DiffTarget::Draft(draft.id), pinned())?;
        assert!(preview.summary.is_some() && preview.diagnostics.is_empty());
        let first = f.publish(draft);
        assert!(crate::follow::needs_pack(&f.store, f.network, first)?);
        let release = f.cms.release(first)?;
        assert_eq!(release.content.len(), 13);
        let bindings = part_files(&release.artifacts);
        assert_eq!(bindings.len(), 1);
        let original = bindings["part/trail.beacon_quests/trail/lang/en_us.json"];
        assert!(f.cms.retained_blobs()?.contains(&original));

        // The first actual build happens *after* the installer removed this part.
        let set = atoll_part::ActiveSet::from_folders(2, &[]).unwrap();
        let empty = PartContent::prepare(
            f.network,
            "trail.beacon_quests",
            Some(f.store.blobs()),
            &set,
        )?;
        let removal = f
            .store
            .write(|tx| Ok(empty.install(tx, &f.cms, Attribution::account(author))?))?
            .unwrap();
        let second = f.publish(removal);
        assert!(f.cms.release(second)?.content.is_empty());
        assert!(!crate::follow::needs_pack(&f.store, f.network, second)?);
        let built = manifest(&f.store, f.follow(first).manifest)?;
        assert!(built.files.contains_key("assets/trail/lang/en_us.json"));
        let restored = f.restore(first);
        assert_eq!(f.cms.release(restored)?.artifacts, release.artifacts);
        assert_eq!(f.follow(restored).manifest, f.follow(first).manifest);
        Ok(())
    }

    #[test]
    fn a_first_build_uses_the_texture_selected_at_submission() {
        let f = Fixture::new();
        let path = "demo:textures/coin.png";
        let red = crate::assets::bind(&f.store, &f.scope(), path, &STANDARD.decode(RED).unwrap());
        let first = f.release(&[DraftEdit::Pin(f.item("coin").reference())]);
        crate::assets::bind(&f.store, &f.scope(), path, &STANDARD.decode(BLUE).unwrap());
        let build = f.follow(first);
        let built = manifest(&f.store, build.manifest).unwrap();
        assert_eq!(built.files["assets/demo/textures/coin.png"].blake3, red);
    }

    #[tokio::test]
    async fn replacing_a_model_texture_invalidates_a_review_plan() {
        let f = Fixture::new();
        let path = "demo:textures/coin.png";
        crate::assets::bind(&f.store, &f.scope(), path, &STANDARD.decode(RED).unwrap());
        let item = f.item("coin");
        let author = f.ctx.principal.id.parse().unwrap();
        let draft = f.cms.create_draft("dev", "Coin", author).unwrap();
        let draft = f
            .cms
            .save_draft(
                draft.id,
                draft.edit_version,
                &[DraftEdit::Pin(item.reference())],
            )
            .unwrap();
        let registry = Registry::standard().unwrap();
        let operation = "kraken.review.request";
        let mut call = crate::Call {
            mode: Mode::Plan,
            input: json!({"draft_id":draft.id,"expected":draft.edit_version}),
            plan_id: None,
        };
        let plan = registry
            .dispatch(&f.ctx, operation, call.clone())
            .await
            .unwrap();
        crate::assets::bind(&f.store, &f.scope(), path, &STANDARD.decode(BLUE).unwrap());
        call.mode = Mode::Apply;
        call.plan_id = serde_json::from_value(plan["plan_id"].clone()).unwrap();
        let error = registry
            .dispatch(&f.ctx.fresh(), operation, call)
            .await
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::Conflict, "{error:?}");
        assert!(f.cms.draft(draft.id).unwrap().candidate.is_none());
    }

    #[tokio::test]
    async fn the_checks_the_review_and_the_publication_name_a_replaced_file() {
        let f = Fixture::new();
        let path = "demo:textures/coin.png";
        crate::assets::bind(&f.store, &f.scope(), path, &STANDARD.decode(RED).unwrap());
        f.release(&[DraftEdit::Pin(f.item("coin").reference())]);
        crate::assets::bind(&f.store, &f.scope(), path, &STANDARD.decode(BLUE).unwrap());
        let author = f.ctx.principal.id.parse().unwrap();
        let draft = f.cms.create_draft("dev", "Gem", author).unwrap();
        let edits = [DraftEdit::Pin(f.item("gem").reference())];
        let draft = f
            .cms
            .save_draft(draft.id, draft.edit_version, &edits)
            .unwrap();
        let registry = Registry::standard().unwrap();
        let named = |warnings: &Value| {
            let warnings = warnings.as_array().unwrap();
            let named = |text: &Value| text.as_str().unwrap().contains(path);
            assert_eq!(warnings.iter().filter(|w| named(w)).count(), 1);
        };
        let call = |mode, input: &Value| crate::Call {
            mode,
            input: input.clone(),
            plan_id: None,
        };
        let input = json!({"draft_id": draft.id, "expected": draft.edit_version});
        let checks = registry
            .dispatch(
                &f.ctx,
                "kraken.draft.validate",
                call(Mode::default(), &input),
            )
            .await
            .unwrap();
        named(&checks["warnings"]);
        let review = registry
            .dispatch(&f.ctx, "kraken.review.request", call(Mode::Plan, &input))
            .await
            .unwrap();
        named(&review["impact"]["warnings"]);
        // Studio submits only what the checks showed.
        assert_eq!(review["impact"]["changes"]["proposal"], checks);
        let candidate = f.cms.submit_draft(draft.id, draft.edit_version).unwrap();
        let input = json!({"draft_id": draft.id, "candidate": candidate.digest});
        let publish = registry
            .dispatch(&f.ctx, "kraken.release.publish", call(Mode::Plan, &input))
            .await
            .unwrap();
        named(&publish["impact"]["warnings"]);
    }

    #[tokio::test]
    async fn a_submission_from_before_the_upgrade_is_submitted_again() {
        let f = Fixture::new();
        let author = f.ctx.principal.id.parse().unwrap();
        let draft = f.cms.create_draft("dev", "Coin", author).unwrap();
        let edits = [DraftEdit::Pin(f.item("coin").reference())];
        let draft = f
            .cms
            .save_draft(draft.id, draft.edit_version, &edits)
            .unwrap();
        // The model names a texture that the library does not have.
        let old = Kraken::new(f.store.clone(), f.network)
            .submit_draft(draft.id, draft.edit_version)
            .unwrap();
        let registry = Registry::standard().unwrap();
        let send = async |operation: &str, input: Value| {
            let mode = if operation == "kraken.draft.validate" {
                Mode::default()
            } else {
                Mode::Plan
            };
            let call = crate::Call {
                mode,
                input,
                plan_id: None,
            };
            registry.dispatch(&f.ctx.fresh(), operation, call).await
        };
        let decision = json!({"draft_id": draft.id, "candidate": old.digest});
        for operation in ["kraken.review.approve", "kraken.release.publish"] {
            let error = send(operation, decision.clone()).await.unwrap_err();
            assert_eq!(error.code, ErrorCode::Conflict, "{error:?}");
            assert!(error.message.contains("Submit the draft again"));
        }
        // The checks answer as they do for a draft that nobody submitted.
        let version = json!({"draft_id": draft.id, "expected": draft.edit_version});
        for operation in ["kraken.draft.validate", "kraken.review.request"] {
            let error = send(operation, version.clone()).await.unwrap_err();
            assert_eq!(error.code, ErrorCode::InvalidInput, "{error:?}");
        }
        let red = STANDARD.decode(RED).unwrap();
        crate::assets::bind(&f.store, &f.scope(), "demo:textures/coin.png", &red);
        send("kraken.draft.validate", version.clone())
            .await
            .unwrap();
        send("kraken.review.request", version).await.unwrap();
        let next = f.cms.submit_draft(draft.id, draft.edit_version).unwrap();
        let decision = json!({"draft_id": draft.id, "candidate": next.digest});
        send("kraken.release.publish", decision).await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn other_writes_go_on_while_a_review_waits_for_the_compiler() {
        let f = Fixture::new();
        let bind = |path: &str| {
            let bytes = STANDARD.decode(RED).unwrap();
            crate::assets::bind(&f.store, &f.scope(), path, &bytes);
        };
        bind("demo:textures/coin.png");
        let coin = f.item("coin");
        let first = f.release(&[DraftEdit::Pin(coin.reference())]);
        let mut payload = coin.payload.clone();
        payload["display_name"] = json!([{"text": "Old coin"}]);
        let changed = f.cms.update(coin.id, 1, 1, payload).unwrap();
        let gem = f.item("gem");
        f.release(&[changed, gem].map(|row| DraftEdit::Pin(row.reference())));
        let author = f.ctx.principal.id.parse().unwrap();
        let draft = f.cms.create_draft("dev", "Ticket", author).unwrap();
        let edits = [DraftEdit::Pin(f.item("ticket").reference())];
        let draft = f
            .cms
            .save_draft(draft.id, draft.edit_version, &edits)
            .unwrap();

        let registry = std::sync::Arc::new(Registry::standard().unwrap());
        for (n, (operation, input)) in [
            (
                "kraken.review.request",
                json!({"draft_id": draft.id, "expected": draft.edit_version}),
            ),
            (
                "kraken.release.restore",
                json!({"release_id": first, "entries": [coin.id]}),
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let mut call = crate::Call {
                mode: Mode::Plan,
                input,
                plan_id: None,
            };
            let plan = registry
                .dispatch(&f.ctx, operation, call.clone())
                .await
                .unwrap();
            call.mode = Mode::Apply;
            call.plan_id = serde_json::from_value(plan["plan_id"].clone()).unwrap();
            // An upload that the pack does not use changes nothing. Without
            // the last answers the pack is compiled again.
            bind(&format!("demo:textures/unused_{n}.png"));
            let ctx = f.ctx.fresh();
            let apply = {
                let _compiling = permit().unwrap();
                CHECKED.lock().unwrap().clear();
                asked().remove(&f.scope());
                let (registry, ctx, call) = (registry.clone(), ctx.clone(), call.clone());
                let apply =
                    tokio::spawn(async move { registry.dispatch(&ctx, operation, call).await });
                while !asked().contains(&f.scope()) {
                    std::thread::sleep(Duration::from_millis(1));
                }
                for _ in 0..50 {
                    f.store.write(|_| Ok(())).unwrap();
                }
                assert!(!apply.is_finished());
                apply
            };
            let done = apply.await.unwrap().unwrap();
            // The change is done, so a repeated request only gets its receipt.
            let again = registry.dispatch(&ctx, operation, call).await.unwrap();
            assert_eq!(again, done);
        }
    }

    #[test]
    fn under_the_writer_only_a_change_to_a_file_of_the_pack_stops_an_operation() {
        let f = Fixture::new();
        let bind = |path: &str, bytes: &[u8]| {
            crate::assets::bind(&f.store, &f.scope(), path, bytes);
        };
        let [red, blue] = [RED, BLUE].map(|png| STANDARD.decode(png).unwrap());
        bind("demo:textures/coin.png", &red);
        let first = f.release(&[DraftEdit::Pin(f.item("coin").reference())]);
        let content = f.cms.release(first).unwrap().content;
        let proposed = ProposedRelease {
            part_files: None,
            content: &content,
            parent: None,
            restores: None,
        };
        let reviewed = Reviewed::default();
        let review = || {
            let files = review(&f.store, f.network, &proposed, Some(&reviewed))?;
            Ok::<_, ApiError>(files.unwrap())
        };
        let files = review().unwrap();
        reviewed.close();
        CHECKED.lock().unwrap().clear();
        asked().remove(&f.scope());
        let under_the_writer = || f.store.write(|_| Ok(review())).unwrap();
        // The same bytes under another name are another file.
        bind("demo:textures/gem.png", &red);
        assert_eq!(under_the_writer().unwrap(), files);
        assert!(!files.contains_key("demo:textures/gem.png"));
        // The compiler looked for this one, and there was none.
        bind("demo:textures/coin.png.mcmeta", b"{\"animation\":{}}");
        let conflict = |result: Result<Files, ApiError>| {
            assert_eq!(result.unwrap_err().code, ErrorCode::Conflict);
        };
        conflict(under_the_writer());
        bind("demo:textures/coin.png", &blue);
        conflict(under_the_writer());
        assert!(!asked().contains(&f.scope()));
    }

    #[test]
    fn a_file_replaced_during_the_wait_does_not_become_the_answer_for_the_earlier_one() {
        let f = Fixture::new();
        let bind = |png: &str| {
            let bytes = STANDARD.decode(png).unwrap();
            crate::assets::bind(&f.store, &f.scope(), "demo:textures/coin.png", &bytes)
        };
        let red = bind(RED);
        let coin = f.item("coin");
        let first = f.release(&[DraftEdit::Pin(coin.reference())]);
        let content = f.cms.release(first).unwrap().content;
        let review = || {
            let proposed = ProposedRelease {
                part_files: None,
                content: &content,
                parent: None,
                restores: None,
            };
            let files = review(&f.store, f.network, &proposed, None).unwrap();
            files.unwrap()
        };
        let compiling = permit().unwrap();
        CHECKED.lock().unwrap().clear();
        asked().remove(&f.scope());
        std::thread::scope(|threads| {
            let waiting = threads.spawn(review);
            while !asked().contains(&f.scope()) {
                pause();
            }
            bind(BLUE);
            drop(compiling);
            assert_eq!(waiting.join().unwrap()["demo:textures/coin.png"], red);
        });
        assert_ne!(review()["demo:textures/coin.png"], red);
        bind(RED);
        assert_eq!(review()["demo:textures/coin.png"], red);
    }

    #[test]
    fn promoting_into_an_environment_with_builds_keeps_the_reviewed_pack() {
        let f = Fixture::new();
        let author = AccountId::generate();
        let promote = |id| f.publish(f.cms.promote(id, "staging", author).unwrap());
        let bind = |png: &str| {
            let bytes = STANDARD.decode(png).unwrap();
            crate::assets::bind(&f.store, &f.scope(), "demo:textures/coin.png", &bytes);
        };
        bind(RED);
        let first = f.release(&[DraftEdit::Pin(f.item("coin").reference())]);
        f.follow(promote(first));
        let second = f.release(&[DraftEdit::Pin(f.item("gem").reference())]);
        let reviewed = f.follow(second);
        bind(BLUE);
        let promoted = promote(second);
        assert_eq!(
            f.cms.release(second).unwrap().digest,
            f.cms.release(promoted).unwrap().digest
        );
        assert_eq!(f.follow(promoted).packs, reviewed.packs);
    }

    #[test]
    fn an_entry_outside_the_draft_keeps_its_model_when_the_library_replaces_it() {
        let f = Fixture::new();
        let bind = |path: &str, bytes: &[u8]| {
            crate::assets::bind(&f.store, &f.scope(), path, bytes);
        };
        bind("demo:textures/coin.png", &STANDARD.decode(RED).unwrap());
        let first = f.release(&[DraftEdit::Pin(f.item("coin").reference())]);
        bind("demo:coin.json", br#"{"parent":"minecraft:block/stone"}"#);
        let next = f.release(&[DraftEdit::Pin(f.item("gem").reference())]);
        let model = |id| f.cms.release(id).unwrap().artifacts["file:demo:coin.json"];
        assert_eq!(model(next), model(first));
        f.follow(next);
    }

    #[test]
    fn a_draft_without_a_change_to_the_pack_keeps_the_files_of_the_running_release() {
        let f = Fixture::new();
        let path = "demo:textures/coin.png";
        let red = crate::assets::bind(&f.store, &f.scope(), path, &STANDARD.decode(RED).unwrap());
        let coin = f.item("coin");
        let first = f.release(&[DraftEdit::Pin(coin.reference())]);
        // Whatever replaces the texture, no pack could be built with it.
        crate::assets::bind(&f.store, &f.scope(), path, b"not a picture");
        let note = Schema::new("note", 1, json!({"type": "string"}));
        f.cms.register_schema(note).unwrap();
        let key = "demo:note".parse().unwrap();
        let note = f.cms.create(key, "note", 1, json!("Hello")).unwrap();
        let next = f.release(&[DraftEdit::Pin(note.reference())]);
        let [first, next] = [first, next].map(|id| f.cms.release(id).unwrap());
        assert_eq!(next.artifacts, first.artifacts);
        assert_eq!(next.artifacts["file:demo:textures/coin.png"], red);
    }

    #[test]
    fn a_draft_without_a_change_to_the_pack_passes_when_the_running_release_has_no_files() {
        let f = Fixture::new();
        let path = "demo:textures/coin.png";
        crate::assets::bind(&f.store, &f.scope(), path, &STANDARD.decode(RED).unwrap());
        let coin = f.item("coin");
        let first = f.release(&[DraftEdit::Pin(coin.reference())]);
        let content = f.cms.release(first).unwrap().content;
        crate::assets::bind(&f.store, &f.scope(), path, b"not a picture");
        let unbound = f.unbound("staging", &coin);

        let review = |content, parent| {
            let proposed = ProposedRelease {
                part_files: None,
                content,
                parent,
                restores: None,
            };
            review(&f.store, f.network, &proposed, None)
        };
        let parent = Some(unbound.release);
        assert_eq!(review(&content, parent).unwrap(), None);
        // An entry of the pack that is new still needs a pack that builds.
        assert!(review(&content, None).is_err());
    }

    #[test]
    fn a_registry_names_no_file_that_its_release_does_not_use() {
        let f = Fixture::new();
        let bind = |path: &str| {
            let bytes = STANDARD.decode(RED).unwrap();
            crate::assets::bind(&f.store, &f.scope(), path, &bytes);
        };
        // The same picture twice, once under a name nobody published.
        bind("demo:textures/coin.png");
        bind("demo:textures/surprise.png");
        let coin = f.item("coin");
        let key = "demo:ticket".parse().unwrap();
        let payload = json!({"display_name": [{"text": "Ticket"}], "material": "minecraft:paper"});
        let ticket = f.cms.create(key, ITEM, 1, payload).unwrap();
        let old = f.unbound("staging", &ticket);
        assert!(!old.bound);
        f.earlier_build(old.release);
        let plain = f.release(&[DraftEdit::Pin(ticket.reference())]);
        let plain_release = f.cms.release(plain).unwrap();
        assert!(plain_release.bound && plain_release.artifacts.is_empty());
        let both = f.release(&[DraftEdit::Pin(coin.reference())]);
        for release in [old.release, plain, both] {
            let build = f.follow(release);
            let registry = f.store.blobs().get(build.registry).unwrap();
            let registry = String::from_utf8(registry).unwrap();
            // The old build stays what it was, and no reviewed release takes it.
            assert_eq!(registry.contains("surprise"), release == old.release);
            let saved = manifest(&f.store, build.manifest).unwrap();
            assert_eq!(saved.bedrock.is_some(), release != old.release);
            if release == old.release {
                continue;
            }
            assert_eq!(registry.contains("demo:textures/coin.png"), release == both);
            let artifacts = f.cms.release(release).unwrap().artifacts;
            assert!(!artifacts.contains_key("file:demo:textures/surprise.png"));
        }
    }

    #[test]
    fn a_text_edit_keeps_the_pack_of_a_release_from_before_files_were_recorded() {
        let f = Fixture::new();
        let bind = |bytes: &[u8]| {
            crate::assets::bind(&f.store, &f.scope(), "demo:textures/coin.png", bytes);
        };
        bind(&STANDARD.decode(RED).unwrap());
        let old = f.follow(f.unbound("dev", &f.item("coin")).release);
        let note = Schema::new("note", 1, json!({"type": "string"}));
        f.cms.register_schema(note).unwrap();
        // Neither another picture nor one that cannot be read gets in.
        for (key, bytes) in [
            ("demo:first", STANDARD.decode(BLUE).unwrap()),
            ("demo:second", b"not a picture".to_vec()),
        ] {
            bind(&bytes);
            let key = key.parse().unwrap();
            let note = f.cms.create(key, "note", 1, json!("Hello")).unwrap();
            let next = f.release(&[DraftEdit::Pin(note.reference())]);
            assert!(!f.cms.release(next).unwrap().bound);
            let next = f.follow(next);
            assert_eq!(
                (next.packs, next.registry),
                (old.packs.clone(), old.registry)
            );
        }
    }

    #[test]
    fn a_shared_file_with_two_contents_names_the_entry_with_the_earlier_ones() {
        let f = Fixture::new();
        let texture = STANDARD.decode(RED).unwrap();
        crate::assets::bind(&f.store, &f.scope(), "demo:textures/coin.png", &texture);
        let coin = f.item("coin");
        let key = "demo:token".parse().unwrap();
        let token = f.cms.create(key, ITEM, 1, coin.payload.clone()).unwrap();
        f.release(&[&coin, &token].map(|row| DraftEdit::Pin(row.reference())));

        // Somebody replaces the file and selects it in one of the entries.
        let other = br#"{"parent":"minecraft:block/stone"}"#;
        let hash = crate::assets::bind(&f.store, &f.scope(), "demo:coin.json", other);
        let mut payload = token.payload.clone();
        payload["model"]["hash"] = json!(hash);
        let token = f.cms.update(token.id, 1, 1, payload.clone()).unwrap();
        let author = AccountId::generate();
        let draft = f.cms.create_draft("dev", "Token", author).unwrap();
        let edits = [DraftEdit::Pin(token.reference())];
        let draft = f
            .cms
            .save_draft(draft.id, draft.edit_version, &edits)
            .unwrap();
        let error = f
            .cms
            .submit_draft(draft.id, draft.edit_version)
            .unwrap_err();
        assert_eq!(error.details["id"], json!(coin.id), "{error:?}");
        for part in [
            "demo:coin: ",
            "demo:coin.json",
            "Select the file again",
            "demo:token",
        ] {
            assert!(error.message.contains(part), "{error:?}");
        }

        let coin = f.cms.update(coin.id, 1, 1, payload).unwrap();
        f.release(&[&coin, &token].map(|row| DraftEdit::Pin(row.reference())));
    }

    #[test]
    fn a_partial_restore_brings_the_file_that_its_entry_was_reviewed_with() {
        let f = Fixture::new();
        crate::assets::bind(
            &f.store,
            &f.scope(),
            "demo:textures/coin.png",
            &STANDARD.decode(RED).unwrap(),
        );
        let coin = f.item("coin");
        let first = f.release(&[DraftEdit::Pin(coin.reference())]);
        let old = coin.payload["model"].clone();
        let other = br#"{"parent":"minecraft:block/stone"}"#;
        let hash = crate::assets::bind(&f.store, &f.scope(), "demo:coin.json", other);
        let mut payload = coin.payload.clone();
        payload["model"]["hash"] = json!(hash);
        let changed = f.cms.update(coin.id, 1, 1, payload).unwrap();
        let gem = f.item("gem");
        f.release(&[changed, gem].map(|row| DraftEdit::Pin(row.reference())));

        let author = AccountId::generate();
        let draft = f
            .cms
            .restore_entries(first, &[coin.id].into(), author)
            .unwrap();
        let restored = f.cms.release(f.publish(draft)).unwrap();
        assert_eq!(restored.content.len(), 2);
        assert_eq!(
            json!(restored.artifacts["file:demo:coin.json"]),
            old["hash"]
        );
        f.follow(restored.release);
    }

    #[test]
    fn a_promoted_release_without_files_stays_so_until_the_pack_changes() {
        let f = Fixture::new();
        let path = "demo:textures/coin.png";
        let red = crate::assets::bind(&f.store, &f.scope(), path, &STANDARD.decode(RED).unwrap());
        let old = f.unbound("dev", &f.item("coin"));
        let author = AccountId::generate();
        let promoted = f.publish(f.cms.promote(old.release, "staging", author).unwrap());
        let manifest = f.cms.release(promoted).unwrap();
        assert_eq!(
            (manifest.digest, manifest.artifacts),
            (old.digest, old.artifacts)
        );
        f.follow(promoted);
        let next = f.release(&[DraftEdit::Pin(f.item("gem").reference())]);
        let next = f.cms.release(next).unwrap();
        assert_eq!(next.artifacts["file:demo:textures/coin.png"], red);
    }

    #[test]
    fn bedrock_menu_warnings_follow_the_current_menu_even_when_the_pack_is_reused() {
        let f = Fixture::new();
        f.cms.install_missing_builtins(&Default::default()).unwrap();
        let png = STANDARD.decode(RED).unwrap();
        let path = "demo:textures/coin.png";
        let hash = crate::assets::bind(&f.store, &f.scope(), path, &png);
        let item = f.item("coin");
        let font = f
            .cms
            .create(
                "demo:panel".parse().unwrap(),
                FONT,
                1,
                json!({
                    "glyphs":{"paper":{"kind":"bitmap","source":{"path":path,"hash":hash},
                        "height":8,"ascent":8}}
                }),
            )
            .unwrap();
        let first = f.release(&[
            DraftEdit::Pin(item.reference()),
            DraftEdit::Pin(font.reference()),
        ]);
        let original = f.follow(first);
        let text = json!({"translations":{"en":"Shop"},"packaged":"Shop"});
        let menu = f
            .cms
            .create(
                "demo:shop".parse().unwrap(),
                MENU,
                INTERACTION_VERSION,
                json!({
                    "locales":{"network_default":"en","required":["en"]},
                    "pages":[{"title":text,"rows":1,"background":{"font":font.id,"glyph":"paper"},
                        "slots":[{"item":item.id,"index":0,"label":text}]}]
                }),
            )
            .unwrap();
        let second = f.release(&[DraftEdit::Pin(menu.reference())]);
        assert_eq!(f.follow(second).manifest, original.manifest);
        let site = Site {
            store: f.store.clone(),
            cms: f.cms.clone(),
            scope: f.scope(),
        };
        for (release, expected) in [(first, false), (second, true)] {
            let report = check(&site, DiffTarget::Release(release), pinned()).unwrap();
            assert!(report.pinned && report.summary.is_some());
            assert_eq!(
                report.diagnostics.iter().any(|d| d.entry == Some(menu.id)
                    && d.path == "/pages/0/background/font"
                    && d.bedrock_only
                    && d.message.contains("Bedrock")),
                expected
            );
        }
    }

    #[test]
    fn a_restored_release_gets_the_pack_it_had() {
        let f = Fixture::new();
        let bind = |png: &str| {
            let bytes = STANDARD.decode(png).unwrap();
            crate::assets::bind(&f.store, &f.scope(), "demo:textures/coin.png", &bytes);
        };
        bind(RED);
        let first = f.release(&[DraftEdit::Pin(f.item("coin").reference())]);
        let a = f.follow(first);
        // The same path now holds another file.
        bind(BLUE);
        let second = f.release(&[DraftEdit::Pin(f.item("gem").reference())]);
        let b = f.follow(second);
        assert_ne!(a.packs, b.packs);

        let restored = f.restore(first);
        assert_ne!(restored, first);
        // The check describes that pack too, not one from today's files.
        let site = Site {
            store: f.store.clone(),
            cms: f.cms.clone(),
            scope: f.scope(),
        };
        let report = check(&site, DiffTarget::Release(restored), pinned()).unwrap();
        assert!(!report.pinned && report.diagnostics.is_empty());
        assert_eq!(report.summary.unwrap().packs, a.packs);
        let again = f.follow(restored);
        assert_eq!(again.packs, a.packs);
        // Retention keeps the release whose build this one took over.
        let sources = f
            .store
            .read(|tx| Ok(PackHost::sources(tx, &f.scope(), &[restored].into())))
            .unwrap();
        assert_eq!(sources.unwrap(), [first].into());
        assert_eq!((again.manifest, again.registry), (a.manifest, a.registry));
        let host = PackHost::new(f.store.clone());
        assert!(host.open(a.packs[0].pack.blake3).unwrap().is_some());
        // Changed content is compiled with the current files again.
        let row = f.item("ticket");
        let next = f.follow(f.release(&[DraftEdit::Pin(row.reference())]));
        assert_ne!(next.packs, a.packs);
        // A rollback restores the original connection table, but it must
        // not release the intervening gem's number to the new ticket.
        let index = |release| host.bedrock_index(&f.scope(), release).unwrap();
        let original = index(first);
        assert_eq!(index(restored), original);
        let prior = index(second);
        let current = index(next.release);
        for (id, coin) in original.entries {
            assert_eq!(current.entries[&id], coin);
        }
        let ticket = current.entries[&row.id].number;
        assert!(prior.entries.values().all(|entry| entry.number != ticket));
    }

    #[test]
    fn a_restore_takes_the_pack_of_its_source_and_not_of_a_later_text_edit() {
        let f = Fixture::new();
        let bind = |png: &str| {
            let bytes = STANDARD.decode(png).unwrap();
            crate::assets::bind(&f.store, &f.scope(), "demo:textures/coin.png", &bytes);
        };
        bind(RED);
        let first = f.unbound("dev", &f.item("coin")).release;
        f.earlier_build(first);
        // An earlier version compiled a text edit again, with the new picture.
        bind(BLUE);
        f.cms
            .register_schema(Schema::new("note", 1, json!({"type": "string"})))
            .unwrap();
        let key = "demo:note".parse().unwrap();
        let note = f.cms.create(key, "note", 1, json!("Hello")).unwrap();
        let second = f.unbound("dev", &note).release;
        f.earlier_build(second);
        let [red, blue] = [first, second].map(|release| f.follow(release));
        assert_ne!(red.packs, blue.packs);

        let restored = f.follow(f.restore(first));
        assert_eq!(
            (restored.packs, restored.registry),
            (red.packs, red.registry)
        );
        let again = f.follow(f.restore(second));
        assert_eq!((again.packs, again.registry), (blue.packs, blue.registry));
    }

    #[test]
    fn a_partial_restore_of_a_text_keeps_the_pack_of_the_running_release() {
        let f = Fixture::new();
        let png = STANDARD.decode(RED).unwrap();
        crate::assets::bind(&f.store, &f.scope(), "demo:textures/coin.png", &png);
        f.cms
            .register_schema(Schema::new("note", 1, json!({"type": "string"})))
            .unwrap();
        let key = "demo:note".parse().unwrap();
        let note = f.cms.create(key, "note", 1, json!("Hello")).unwrap();
        let first = f.release(&[&note, &f.item("coin")].map(|row| DraftEdit::Pin(row.reference())));
        f.follow(first);
        let changed = f.cms.update(note.id, 1, 1, json!("Bye")).unwrap();
        let gem = f.item("gem");
        let second = f.release(&[changed, gem].map(|row| DraftEdit::Pin(row.reference())));
        let running = f.follow(second);

        let author = AccountId::generate();
        let draft = f
            .cms
            .restore_entries(first, &[note.id].into(), author)
            .unwrap();
        let restored = f.publish(draft);
        let build = f.follow(restored);
        assert_eq!(
            (build.packs, build.registry),
            (running.packs, running.registry)
        );
        let reused = f
            .store
            .read(|tx| Ok(PackHost::sources(tx, &f.scope(), &[restored].into())))
            .unwrap();
        assert_eq!(reused.unwrap(), [second].into());
    }

    #[test]
    fn a_block_keeps_its_carrier_across_releases_without_a_build() {
        let f = Fixture::new();
        let texture = STANDARD.decode(RED).unwrap();
        crate::assets::bind(&f.store, &f.scope(), "demo:textures/coin.png", &texture);
        // A table built anew would hand the first carrier to the older ID.
        let tile = f.block("tile");
        pause();
        let lamp = f.block("lamp");
        let first = f.release(&[DraftEdit::Pin(lamp.reference())]);
        let before = f.carrier(&f.follow(first), &lamp);
        // Nobody follows these releases, so they have no build.
        f.release(&[DraftEdit::Pin(f.item("coin").reference())]);
        f.release(&[DraftEdit::Pin(f.item("gem").reference())]);
        // Collection removes them and the first one, but not its table.
        let policy = atoll_kraken::retention::RetentionPolicy {
            keep_releases: 1,
            keep_revisions: 1,
            pinned: Default::default(),
        };
        let plan = f.cms.plan_retention(&policy).unwrap();
        assert_eq!(plan.releases.len(), 2);
        f.cms.apply_retention(&policy, plan.digest).unwrap();
        assert!(f.cms.release(first).is_err());
        let next = f.follow(f.release(&[DraftEdit::Pin(tile.reference())]));
        assert_eq!(f.carrier(&next, &lamp), before);
        assert_ne!(f.carrier(&next, &tile), before);
    }

    #[test]
    fn a_restored_build_does_not_hide_later_carriers() {
        let f = Fixture::new();
        let brick = f.block("brick");
        pause();
        let lamp = f.block("lamp");
        pause();
        let tile = f.block("tile");
        let first = f.release(&[DraftEdit::Pin(lamp.reference())]);
        f.follow(first);
        let second = f.follow(f.release(&[DraftEdit::Pin(tile.reference())]));
        let before = [&lamp, &tile].map(|block| f.carrier(&second, block));
        f.follow(f.restore(first));
        // The tile returns together with a block that has an older ID.
        let edits = [&brick, &tile].map(|row| DraftEdit::Pin(row.reference()));
        let next = f.follow(f.release(&edits));
        assert_eq!([&lamp, &tile].map(|block| f.carrier(&next, block)), before);
    }
}
