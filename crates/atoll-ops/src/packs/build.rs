//! Build only the authorized network's frozen Kraken inputs. Previewing a
//! draft never stages bytes, and staging never publishes public ZIPs.
use std::collections::{BTreeMap, BTreeSet, HashSet};

use atoll_content::{AssetHash, ContentId, Key};
use atoll_kraken::{
    Kraken,
    operations::{DiffTarget, PackSnapshot},
};
use atoll_pack::{
    compiler::{AssetSource, CompileOptions, CompiledPack, PackLayer, PackManifest, compile},
    host::PreparedBuild,
};
use atoll_store::{BlobError, BlobId, BlobStore, Storage, Store};
use atoll_types::{OperationId, Timestamp};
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

fn predecessor(
    tx: &impl ReadTransaction,
    scope: &str,
    release: Option<ReleaseId>,
    target: Target,
) -> Result<Parent, ApiError> {
    let Some(id) = release else { return Ok(None) };
    match PackHost::inspect(tx, scope, id, target) {
        Ok((info, _)) => Ok(Some((id, info.manifest))),
        Err(HostError::NotFound) => Ok(None),
        Err(e) => Err(e.into()),
    }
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
    staged: Option<(HostedRelease, bool)>,
}

fn inputs(ctx: &Context, source: DiffTarget, target: Target) -> Result<Inputs, ApiError> {
    kraken::actor(ctx)?;
    Site::of(ctx)?.inputs(source, target)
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
        Ok(PackHost::new(self.store.clone()).prepare_stage(&self.scope, release, &pack)?)
    }
}

/// Build and publish the Java pack of a release that a server group follows.
/// The release has passed Kraken's review, and players cannot join a server
/// that runs it before its pack is public. An existing build is kept. Each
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
    let (snapshot, base, staged) = store.read(|tx| {
        let snapshot = cms.pack_snapshot(tx, source)?;
        let base = predecessor(tx, scope, snapshot.base, target)?;
        let staged = match source {
            DiffTarget::Release(id) => match PackHost::inspect(tx, scope, id, target) {
                Ok(pair) => Some(pair),
                Err(HostError::NotFound) => None,
                Err(e) => return Err(ApiError::from(e).into()),
            },
            _ => None,
        };
        Ok((snapshot, base, staged))
    })?;
    let parent = base
        .map(|(id, digest)| manifest(store, digest).map(|m| (id, m)))
        .transpose()?;
    Ok(Inputs {
        snapshot,
        parent,
        staged,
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

fn compile_inputs(
    site: &Site,
    inputs: &Inputs,
    target: Target,
) -> Result<(Option<CompiledPack>, Vec<Issue>), ApiError> {
    // Bound the number of expanded asset sets resident in the embedded host.
    static COMPILER: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _permit = COMPILER.try_lock().map_err(|_| {
        ApiError::new(
            ErrorCode::RateLimited,
            "Another pack is compiling. Retry when it finishes.",
        )
    })?;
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
    options.previous = inputs.parent.as_ref().map(|(_, m)| &m.allocations);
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
    const SUMMARY: &'static str = "Compile a saved Kraken draft or inspect a pinned release pack";
    const DESCRIPTION: &'static str = "Inspect the target, validation findings, ZIP and file changes without publishing or staging a build. Requires full network content access.";
    const CAPABILITY: &'static str = "content.read";
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for Check {
    async fn execute(&self, ctx: &Context, input: CheckInput) -> Result<CheckResult, ApiError> {
        let ctx = ctx.clone();
        tokio::task::spawn_blocking(move || {
            let target = input.target;
            let source = inputs(&ctx, input.source, target)?;
            let p = target.profile();
            let profile = Profile {
                target,
                format: format!("{}.{}", p.pack_format, p.minor),
                max_bytes: p.max_bytes,
                max_files: p.max_files,
                playable: target == pinned(),
            };
            let (summary, diagnostics) = if let Some((info, _)) = &source.staged {
                let m = manifest(&ctx.service::<WriteServices>()?.store, info.manifest)?;
                (Some(summary(&m, source.parent.as_ref())), vec![])
            } else {
                let (pack, diagnostics) = compile_inputs(&Site::of(&ctx)?, &source, target)?;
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
    const SUMMARY: &'static str = "Compile and privately pin an immutable Kraken release";
    const DESCRIPTION: &'static str = "Verify the frozen release, target and predecessor allocations. Publication of downloadable ZIPs is a separate action.";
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
        let source = kraken::service(ctx)?.pack_snapshot(tx, DiffTarget::Release(input.release))?;
        let base = predecessor(tx, &ctx.principal.scope, source.base, input.target)?;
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
