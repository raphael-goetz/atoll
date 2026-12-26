//! Build only the authorized network's frozen Kraken inputs. Previewing a
//! draft never stages bytes, and staging never publishes public ZIPs.
use std::{
    collections::{BTreeMap, BTreeSet, HashSet, VecDeque},
    sync::{Mutex, MutexGuard, PoisonError, TryLockError},
    time::{Duration, Instant},
};

use atoll_content::{AssetHash, ContentId, Key};
use atoll_kraken::{
    Kraken, ProposedRelease,
    builtin::in_pack,
    operations::{DiffTarget, PackSnapshot},
};
use atoll_pack::{
    compiler::{AssetSource, CompileOptions, CompiledPack, PackLayer, PackManifest, compile},
    host::PreparedBuild,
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

/// An earlier release with a build and the same content digest. Library
/// files are bound by path, so compiling a restored release again could give
/// it another pack than it had. Releases of its own history come first.
/// Another environment is asked only while this one has no build yet,
/// since its builds can use other carriers.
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
        Ok(earlier) => Ok(earlier.digest == manifest.digest),
        Err(e) if e.code == ErrorCode::NotFound => Ok(false),
        Err(e) => Err(e),
    };
    let (mut next, mut own) = (manifest.parent, false);
    while let Some(id) = next {
        if built.contains(&id) {
            own = true;
            if same(id)? {
                return Ok(Some(id));
            }
        }
        next = parent(cms, id)?;
    }
    if !own {
        for id in built {
            if id != release && same(id)? {
                return Ok(Some(id));
            }
        }
    }
    Ok(None)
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
    let (summary, diagnostics) = if let Some(info) = staged.or(source.reusable.as_ref()) {
        let m = manifest(&site.store, info.manifest)?;
        (Some(summary(&m, source.parent.as_ref())), vec![])
    } else {
        let (pack, diagnostics) = compile_inputs(site, &source, target)?;
        (
            pack.map(|p| summary(&p.manifest, source.parent.as_ref())),
            diagnostics,
        )
    };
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
        let (pack, issues) = compile_inputs(self, &source, target)?;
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

/// Build and publish the Java pack of a release that a server group follows.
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
    let (snapshot, base, reserved, staged, reusable) = store.read(|tx| {
        let snapshot = cms.pack_snapshot(tx, source)?;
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
        Ok((snapshot, base, reserved, staged, earlier))
    })?;
    let parent = base
        .map(|(id, digest)| manifest(store, digest).map(|m| (id, m)))
        .transpose()?;
    let reserved = reserved
        .map(|(_, digest)| manifest(store, digest))
        .transpose()?;
    Ok(Inputs {
        snapshot,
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
) -> Issue {
    let source = entry.and_then(|id| snapshot.entries.get(&id));
    Issue {
        message,
        path,
        entry,
        schema: source.map(|s| s.schema.clone()),
        version: source.map(|s| s.schema_version),
    }
}

/// Longest wait for the pack that another caller compiles.
const PERMIT_WAIT: Duration = Duration::from_secs(10);

/// Bound the number of expanded asset sets resident in the embedded host.
/// Whoever holds the permit only reads, so a caller inside a write
/// transaction can wait for it.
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

/// Inputs of the last releases that compiled. A plan, its apply and the reads
/// around them ask about the same release. The answer for equal inputs stays
/// true, so the writer need not compile.
static CHECKED: Mutex<VecDeque<BlobId>> = Mutex::new(VecDeque::new());

/// Compile the pack that a changeset would lead to, before anybody reviews
/// it. A missing file, bone or clip would otherwise show only after the
/// publication, when servers cannot follow the release. The error names the
/// entry and the file.
pub(crate) fn review(
    store: &Store,
    network: NetworkId,
    proposed: &ProposedRelease<'_>,
) -> Result<(), ApiError> {
    if !proposed
        .content
        .values()
        .any(|row| in_pack(&row.schema, row.schema_version))
    {
        return Ok(());
    }
    let site = Site {
        store: store.clone(),
        cms: Kraken::new(store.clone(), network),
        scope: format!("network:{network}"),
    };
    let (artifacts, reserved, library) = store.read(|tx| {
        let artifacts = match proposed.parent {
            Some(id) => {
                let parent = site.cms.pack_snapshot(tx, DiffTarget::Release(id))?;
                parent.artifacts
            }
            None => BTreeMap::new(),
        };
        let base = predecessor(tx, &site.cms, &site.scope, proposed.parent, pinned(), true)?;
        let library = crate::assets::bindings(tx, &site.scope)?;
        Ok((artifacts, base.map(|(_, manifest)| manifest), library))
    })?;
    let key = json!([
        &site.scope,
        proposed.parent,
        proposed.content,
        &artifacts,
        reserved,
        library
    ]);
    let key = BlobId::digest(key.to_string().as_bytes());
    let checked = || CHECKED.lock().unwrap_or_else(PoisonError::into_inner);
    if checked().contains(&key) {
        return Ok(());
    }
    let inputs = Inputs {
        snapshot: PackSnapshot {
            entries: proposed.content.clone(),
            artifacts,
            base: proposed.parent,
            edit_version: None,
            digest: None,
        },
        parent: None,
        reserved: reserved.map(|id| manifest(store, id)).transpose()?,
        staged: None,
        reusable: None,
    };
    let (pack, issues) = compile_inputs(&site, &inputs, pinned())?;
    if pack.is_none() {
        return Err(refusal(&inputs.snapshot, issues));
    }
    let mut checked = checked();
    if checked.len() >= 64 {
        checked.pop_front();
    }
    checked.push_back(key);
    Ok(())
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

fn compile_inputs(
    site: &Site,
    inputs: &Inputs,
    target: Target,
) -> Result<(Option<CompiledPack>, Vec<Issue>), ApiError> {
    let _permit = permit()?;
    let snapshot = &inputs.snapshot;
    let mut bindings = BTreeMap::new();
    let mut assets = Assets {
        blobs: site.store.blobs(),
        allowed: HashSet::new(),
    };
    for (name, &digest) in &snapshot.artifacts {
        if let Ok(key) = name.parse::<Key>() {
            let hash = digest
                .to_string()
                .parse::<AssetHash>()
                .map_err(|_| unavailable())?;
            bindings.insert(key, hash);
            assets.allowed.insert(digest);
        }
    }
    // Files registered in this scope's asset library are bound to it as well,
    // by path for model texture references and by hash for direct reads.
    let library = site
        .store
        .read(|tx| crate::assets::bindings(tx, &site.scope))?;
    for (path, digest) in library {
        if let (Ok(key), Ok(hash)) = (path.parse::<Key>(), digest.to_string().parse::<AssetHash>())
        {
            bindings.entry(key).or_insert(hash);
            assets.allowed.insert(digest);
        }
    }
    let content = match site.cms.hud_content(&snapshot.entries, bindings) {
        Ok(content) => content,
        Err(e) if e.code == ErrorCode::InvalidInput => {
            let entry = e.details["id"].as_str().and_then(|id| id.parse().ok());
            let path = e.details["path"].as_str().unwrap_or_default().into();
            return Ok((None, vec![issue(snapshot, entry, path, e.message)]));
        }
        Err(e) => return Err(e),
    };
    let mut options = CompileOptions::new(target);
    options.previous = inputs.reserved.as_ref().map(|m| &m.allocations);
    let (pack, findings) = match compile(&content, &assets, options) {
        Ok(mut pack) => {
            let issues = std::mem::take(&mut pack.warnings);
            (Some(pack), issues)
        }
        Err(e) => (None, e.diagnostics),
    };
    let issues = findings
        .into_iter()
        .take(32)
        .map(|finding| {
            let entry = finding
                .path
                .strip_prefix("/entries/")
                .and_then(|p| p.split('/').next())
                .and_then(|s| s.parse::<usize>().ok())
                .and_then(|i| content.entries.get(i))
                .map(|e| e.id);
            issue(snapshot, entry, finding.path, finding.message)
        })
        .collect();
    Ok((pack, issues))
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
        ContentRevision, DraftEdit,
        builtin::{BLOCK, ITEM},
    };
    use atoll_types::{AccountId, NetworkId};
    use base64::{Engine as _, engine::general_purpose::STANDARD};

    use super::*;
    use crate::{AuditEvent, Authority, Principal};

    /// Two plain textures, 16 by 16 pixels.
    const RED: &str = "iVBORw0KGgoAAAANSUhEUgAAABAAAAAQCAIAAACQkWg2AAAAFklEQVR42mM4ISdHEmIY1TCqYfhqAADkYgQQ6ZuA8QAAAABJRU5ErkJggg==";
    const BLUE: &str = "iVBORw0KGgoAAAANSUhEUgAAABAAAAAQCAIAAACQkWg2AAAAFklEQVR42mOQkztBEmIY1TCqYfhqAACQUwQQlNl6vgAAAABJRU5ErkJggg==";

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
                ["content.read", "cms.write"],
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
