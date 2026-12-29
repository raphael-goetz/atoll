use std::{
    marker::PhantomData,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use atoll_pack::assets::AssetRecord;
use atoll_store::{
    BlobId, ReadTransaction, Storage, WriteTransaction, WriteTx,
    edits::{self, EditState},
};
use atoll_types::{ApiError, ErrorCode, OperationId};
use atoll_world::{MapAction, MapId, MapStore};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::json;

use super::{
    Area, BuildAction, BuildEdit, BuildHost, Builds, HistoryEntry, IndexedEdit, LostSession,
    MAPS_AUDIT, PreparedRun, ProjectRef, RUN_TOPIC, RunRequest, RunState,
};
use crate::{
    Context, Impact, Mutation, Operation, Preview, Principal, ReadOperation, RegistrationError,
    Registry, Risk, WriteServices,
    assets::{self, AssetEntry},
    context::NETWORK_ADVICE,
};

/// Opening a world and reading a large area takes longer than one request.
const BUDGET: Duration = Duration::from_secs(120);

/// Build projects belong to networks.
fn in_network(ctx: &Context) -> Result<(), ApiError> {
    if ctx.principal.scope.starts_with("network:") {
        Ok(())
    } else {
        Err(ApiError::new(
            ErrorCode::Forbidden,
            "Select the network of the build project",
        )
        .with_guidance(NETWORK_ADVICE))
    }
}

fn host(ctx: &Context) -> Result<Arc<dyn BuildHost>, ApiError> {
    in_network(ctx)?;
    Ok(ctx
        .service::<Builds>()
        .map_err(|_| {
            ApiError::new(
                ErrorCode::Unavailable,
                "This host does not run build projects",
            )
        })?
        .0
        .clone())
}

async fn on_worker<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, ApiError> + Send + 'static,
) -> Result<T, ApiError> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|_| ApiError::new(ErrorCode::Internal, "Build worker stopped"))?
}

/// Handle of an admitted edit.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct RunRef {
    /// Follow it with `build.run`, stop it with `build.cancel`.
    run: OperationId,
}

#[derive(Clone, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct EditInput {
    /// The map.
    map: MapId,
    /// Its branch.
    #[serde(default = "super::main_branch")]
    branch: String,
    /// What to change.
    edit: BuildEdit,
    /// Seed of random patterns. The same seed gives the same blocks.
    #[serde(default)]
    seed: u64,
}

#[derive(Clone, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct UndoInput {
    /// The map.
    map: MapId,
    /// Its branch.
    #[serde(default = "super::main_branch")]
    branch: String,
    /// Number from `build.history`.
    number: u64,
}

#[derive(Clone, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct RedoInput {
    /// The map.
    map: MapId,
    /// Its branch.
    #[serde(default = "super::main_branch")]
    branch: String,
    /// Number from `build.history`.
    number: u64,
}

/// An action together with the digest of the schematic it reads.
type Resolved = (BuildAction, Option<BlobId>);

trait Request: DeserializeOwned + Serialize + JsonSchema + Clone + Send + Sync + 'static {
    const NAME: &'static str;
    const SUMMARY: &'static str;
    const DESCRIPTION: &'static str;

    fn project(&self) -> ProjectRef;
    fn action(&self, ctx: &Context) -> Result<Resolved, ApiError>;

    /// Grants needed besides `maps.write`.
    fn related(&self) -> Vec<String> {
        Vec::new()
    }
}

impl Request for EditInput {
    const NAME: &'static str = "build.edit";
    const SUMMARY: &'static str = "Change many blocks of a build project in one edit";
    const DESCRIPTION: &'static str = "Fill, outline, hollow, clear or copy an area, or paste a schematic of the asset library. The plan names the area, the number of changes and the chunks. Apply starts the edit and returns a run for build.run. A world that changed since the plan refuses it. The caller can take the edit back with build.undo. A schematic requires content.read as well.";

    fn project(&self) -> ProjectRef {
        ProjectRef {
            map: self.map,
            branch: self.branch.clone(),
        }
    }

    fn action(&self, ctx: &Context) -> Result<Resolved, ApiError> {
        let (hash, file) = match &self.edit {
            BuildEdit::Schematic { asset, .. } => {
                if !ctx.principal.allows(READ_LIBRARY) {
                    return Err(ApiError::new(
                        ErrorCode::Forbidden,
                        "Pasting a file of the asset library requires content.read",
                    ));
                }
                crate::kraken::unrestricted(ctx)?;
                let store = &ctx.service::<WriteServices>()?.store;
                let (hash, bytes) = assets::schematic(store, &ctx.principal.scope, asset)?;
                (Some(hash), Some(Arc::new(bytes)))
            }
            _ => (None, None),
        };
        let action = BuildAction::Edit {
            edit: self.edit.clone(),
            file,
            seed: self.seed,
        };
        Ok((action, hash))
    }

    fn related(&self) -> Vec<String> {
        match &self.edit {
            BuildEdit::Schematic { .. } => vec![READ_LIBRARY.into()],
            _ => Vec::new(),
        }
    }
}

impl Request for UndoInput {
    const NAME: &'static str = "build.undo";
    const SUMMARY: &'static str = "Take back one of your own edits of a build project";
    const DESCRIPTION: &'static str = "Name the edit by its number from build.history. Blocks that somebody changed since stay as they are. Apply starts the work and returns a run for build.run.";

    fn project(&self) -> ProjectRef {
        ProjectRef {
            map: self.map,
            branch: self.branch.clone(),
        }
    }

    fn action(&self, _: &Context) -> Result<Resolved, ApiError> {
        Ok((BuildAction::Undo(self.number), None))
    }
}

impl Request for RedoInput {
    const NAME: &'static str = "build.redo";
    const SUMMARY: &'static str = "Repeat one of your own edits that was taken back";
    const DESCRIPTION: &'static str = "Name the edit by its number from build.history. Blocks that somebody changed since stay as they are. Apply starts the work and returns a run for build.run.";

    fn project(&self) -> ProjectRef {
        ProjectRef {
            map: self.map,
            branch: self.branch.clone(),
        }
    }

    fn action(&self, _: &Context) -> Result<Resolved, ApiError> {
        Ok((BuildAction::Redo(self.number), None))
    }
}

struct Start<R>(PhantomData<fn() -> R>);

#[derive(Clone)]
struct Checked {
    run: PreparedRun,
    asset: Option<BlobId>,
    claim: Option<Arc<Claim>>,
}

/// A run that waits at the host for this request. If the request fails, the
/// run makes room at once.
struct Claim {
    host: Arc<dyn BuildHost>,
    caller: Principal,
    run: OperationId,
    admitted: AtomicBool,
}

impl Drop for Claim {
    fn drop(&mut self) {
        if !*self.admitted.get_mut() {
            // It may have expired already.
            let _ = self.host.cancel(&self.caller, self.run);
        }
    }
}

/// The host's answer, computed before the write transaction. An error waits
/// for the preview, so that a repeated request still finds its receipt.
struct Admission(Result<Checked, ApiError>);

fn check<R: Request>(ctx: &Context, input: &R, admit: bool) -> Result<Checked, ApiError> {
    let host = host(ctx)?;
    let (action, asset) = input.action(ctx)?;
    let run = host.prepare(&ctx.principal, &input.project(), action, admit)?;
    let claim = run.run.map(|run| {
        Arc::new(Claim {
            host,
            caller: ctx.principal.clone(),
            run,
            admitted: AtomicBool::new(false),
        })
    });
    Ok(Checked { run, asset, claim })
}

impl<R: Request> Operation for Start<R> {
    type Input = R;
    type Output = RunRef;
    const NAME: &'static str = R::NAME;
    const SUMMARY: &'static str = R::SUMMARY;
    const DESCRIPTION: &'static str = R::DESCRIPTION;
    const CAPABILITY: &'static str = "maps.write";
    const RISK: Risk = Risk::Write;
    const IDEMPOTENT: bool = false;
}

impl<R: Request> Mutation for Start<R> {
    fn related_grants(input: &R, _: &impl ReadTransaction) -> Result<Vec<String>, ApiError> {
        Ok(input.related())
    }

    fn prepare(&self, ctx: &Context, input: &R) -> Result<Context, ApiError> {
        Ok(ctx.clone().with_service(Admission(check(ctx, input, true))))
    }

    fn preview(
        &self,
        ctx: &Context,
        input: &R,
        _: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        // Only an apply is admitted beforehand. A plan or dry run reads a
        // snapshot, which blocks nobody while the host loads chunks.
        let Checked { run, asset, .. } = match ctx.service::<Admission>() {
            Ok(Admission(result)) => result.clone()?,
            Err(_) => check(ctx, input, false)?,
        };
        let project = input.project();
        let warnings = run.effect.notes.clone();
        Ok(Preview {
            // The run is no part of the plan: only an apply has one.
            observed: json!({
                "revision": run.revision,
                "effect": run.effect,
                "asset": asset.map(|hash| hash.to_string()),
            }),
            impact: Impact {
                changes: json!({
                    "map": project.map,
                    "branch": project.branch,
                    "effect": run.effect,
                }),
                resources: vec![project.map.to_string()],
                warnings,
                recovery: vec![
                    "Take the edit back with build.undo, or repeat it with build.redo".into(),
                ],
                ..Impact::default()
            },
        })
    }

    fn apply(&self, ctx: &Context, _: R, tx: &mut WriteTx) -> Result<RunRef, ApiError> {
        let claim = ctx
            .service::<Admission>()?
            .0
            .clone()?
            .claim
            .ok_or_else(|| ApiError::new(ErrorCode::Internal, "This edit was not admitted"))?;
        let run = claim.run;
        // The host may have begun to stop since it admitted the edit. Then
        // nothing would start it, and it must not get a record.
        if !host(ctx)?.waits(run) {
            return Err(ApiError::new(
                ErrorCode::Unavailable,
                "This edit was dropped before it could start, because it waited too long or the network is stopping",
            ));
        }
        tx.append(RUN_TOPIC, RunRequest { run })?;
        Ok(RunRef { run })
    }

    fn committed(&self, ctx: &Context) {
        // Until the outbox entry is durable, dropping the prepared context
        // must still release the host's reservation.
        if let Ok(Admission(Ok(checked))) = ctx.service::<Admission>()
            && let Some(claim) = &checked.claim
        {
            claim.admitted.store(true, Ordering::Release);
        }
    }
}

struct ReadRun;

impl Operation for ReadRun {
    type Input = RunRef;
    type Output = RunState;
    const NAME: &'static str = "build.run";
    const SUMMARY: &'static str = "Follow one of your edits of a build project";
    const DESCRIPTION: &'static str = "Returns whether the edit waits, runs, is done, was cancelled or failed, with its progress and its number in the history. The host forgets a run some time after its end.";
    const CAPABILITY: &'static str = "maps.read";
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for ReadRun {
    async fn execute(&self, ctx: &Context, input: RunRef) -> Result<RunState, ApiError> {
        let (host, caller) = (host(ctx)?, ctx.principal.clone());
        on_worker(move || host.run(&caller, input.run)).await
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct HistoryInput {
    /// The map.
    map: MapId,
    /// Its branch.
    #[serde(default = "super::main_branch")]
    branch: String,
}

struct History;

impl Operation for History {
    type Input = HistoryInput;
    type Output = Vec<HistoryEntry>;
    const NAME: &'static str = "build.history";
    const SUMMARY: &'static str = "List your own edits of a build project";
    const DESCRIPTION: &'static str =
        "Oldest first, with the number that build.undo and build.redo take.";
    const CAPABILITY: &'static str = "maps.read";
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for History {
    async fn execute(
        &self,
        ctx: &Context,
        input: HistoryInput,
    ) -> Result<Vec<HistoryEntry>, ApiError> {
        let (host, caller) = (host(ctx)?, ctx.principal.clone());
        let project = ProjectRef {
            map: input.map,
            branch: input.branch,
        };
        on_worker(move || host.history(&caller, &project)).await
    }
}

struct Cancel;

/// Whether the run could still be stopped before the write transaction.
struct Stoppable {
    run: OperationId,
    checked: Result<(), ApiError>,
}

fn stoppable(ctx: &Context, run: OperationId) -> Result<(), ApiError> {
    match host(ctx)?.run(&ctx.principal, run)? {
        RunState::Waiting | RunState::Running { .. } => Ok(()),
        _ => Err(ApiError::new(
            ErrorCode::Conflict,
            "This edit is already over. Use build.undo to take it back",
        )),
    }
}

impl Operation for Cancel {
    type Input = RunRef;
    type Output = RunRef;
    const NAME: &'static str = "build.cancel";
    const SUMMARY: &'static str = "Stop one of your running edits of a build project";
    const DESCRIPTION: &'static str = "The host takes back what the edit has written so far. An edit that finishes first stays; take it back with build.undo.";
    const CAPABILITY: &'static str = "maps.write";
    const RISK: Risk = Risk::Write;
    const IDEMPOTENT: bool = true;
}

impl Mutation for Cancel {
    fn prepare(&self, ctx: &Context, input: &RunRef) -> Result<Context, ApiError> {
        Ok(ctx.clone().with_service(Stoppable {
            run: input.run,
            checked: stoppable(ctx, input.run),
        }))
    }

    fn preview(
        &self,
        ctx: &Context,
        input: &RunRef,
        _: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        match ctx.service::<Stoppable>() {
            Ok(prepared) => prepared.checked.clone()?,
            Err(_) => stoppable(ctx, input.run)?,
        }
        // The progress moves on between plan and apply and binds nothing.
        Ok(Preview {
            observed: json!({ "run": input.run }),
            impact: Impact {
                changes: json!({ "cancel": input.run }),
                resources: vec![input.run.to_string()],
                ..Impact::default()
            },
        })
    }

    fn apply(&self, _: &Context, input: RunRef, _: &mut WriteTx) -> Result<RunRef, ApiError> {
        Ok(input)
    }

    fn committed(&self, ctx: &Context) {
        // The flag belongs to a live run. Setting it cannot be rolled back.
        // A run that finishes first stays finished.
        if let Ok(prepared) = ctx.service::<Stoppable>()
            && let Err(error) = host(ctx).and_then(|host| host.cancel(&ctx.principal, prepared.run))
        {
            tracing::warn!(code = %error.code, "the live build run could no longer be cancelled");
        }
    }
}

#[derive(Clone, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ExportInput {
    /// The map.
    map: MapId,
    /// Its branch.
    #[serde(default = "super::main_branch")]
    branch: String,
    /// Blocks and displays to export.
    area: Area,
    /// Block that a later paste puts at its target. Defaults to `area.from`.
    #[serde(default)]
    origin: Option<[i32; 3]>,
    /// Library path, for example `mynetwork:schematics/tower.schem`.
    asset: String,
    /// Replace an existing asset at this path.
    #[serde(default)]
    replace: bool,
}

struct Export;

#[derive(Clone)]
struct Exported {
    record: AssetRecord,
    bytes: Arc<Vec<u8>>,
    notes: Vec<String>,
}

struct Artifact(Result<Exported, ApiError>);

const LIBRARY_GRANT: &str = "content.write";
const READ_LIBRARY: &str = "content.read";

fn export(ctx: &Context, input: &ExportInput) -> Result<Exported, ApiError> {
    let host = host(ctx)?;
    if !ctx.principal.allows(LIBRARY_GRANT) {
        return Err(ApiError::new(
            ErrorCode::Forbidden,
            "Adding to the asset library requires content.write",
        ));
    }
    let project = ProjectRef {
        map: input.map,
        branch: input.branch.clone(),
    };
    let origin = input.origin.unwrap_or(input.area.from);
    let file = host.export(&ctx.principal, &project, input.area, origin)?;
    Ok(Exported {
        record: assets::schematic_record(&file.bytes)?,
        bytes: Arc::new(file.bytes),
        notes: file.notes,
    })
}

impl Operation for Export {
    type Input = ExportInput;
    type Output = AssetEntry;
    const NAME: &'static str = "build.export";
    const SUMMARY: &'static str = "Save an area of a build project as a schematic";
    const DESCRIPTION: &'static str = "Adds a Sponge v3 file with the blocks, block entities and displays of the area to the network's asset library. Requires content.write as well. Set replace to overwrite the asset at that path. The world stays as it is.";
    const CAPABILITY: &'static str = "maps.write";
    const RISK: Risk = Risk::Write;
    const IDEMPOTENT: bool = false;
}

impl Mutation for Export {
    fn related_grants(_: &ExportInput, _: &impl ReadTransaction) -> Result<Vec<String>, ApiError> {
        Ok(vec![LIBRARY_GRANT.into()])
    }

    fn prepare(&self, ctx: &Context, input: &ExportInput) -> Result<Context, ApiError> {
        // The bytes stay in memory until the plan, the path and the room in
        // the library are checked.
        Ok(ctx.clone().with_service(Artifact(export(ctx, input))))
    }

    fn preview(
        &self,
        ctx: &Context,
        input: &ExportInput,
        tx: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        let Exported { record, notes, .. } = match ctx.service::<Artifact>() {
            Ok(Artifact(result)) => result.clone()?,
            Err(_) => export(ctx, input)?,
        };
        let current = assets::check_schematic(ctx, tx, &input.asset, &record, input.replace)?;
        Ok(Preview {
            observed: json!({
                "hash": record.hash.to_string(),
                "current": current,
            }),
            impact: Impact {
                changes: json!({
                    "path": input.asset,
                    "hash": record.hash.to_string(),
                    "size": record.size,
                    "metadata": record.metadata,
                }),
                resources: vec![input.asset.clone()],
                warnings: notes,
                ..Impact::default()
            },
        })
    }

    fn apply(
        &self,
        ctx: &Context,
        input: ExportInput,
        tx: &mut WriteTx,
    ) -> Result<AssetEntry, ApiError> {
        let Exported { record, bytes, .. } = ctx.service::<Artifact>()?.0.clone()?;
        let entry = assets::insert_schematic(ctx, tx, input.asset, &record, input.replace)?;
        ctx.service::<WriteServices>()?
            .store
            .blobs()
            .put(&bytes)
            .map_err(|_| ApiError::new(ErrorCode::Unavailable, "Asset storage failed"))?;
        Ok(entry)
    }

    fn audit_target(output: &AssetEntry, _: &Impact) -> String {
        output.hash.to_string()
    }
}

#[derive(Clone, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct AbandonInput {
    /// The map.
    map: MapId,
    /// Its branch.
    #[serde(default = "super::main_branch")]
    branch: String,
}

impl AbandonInput {
    fn project(&self) -> ProjectRef {
        ProjectRef {
            map: self.map,
            branch: self.branch.clone(),
        }
    }
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
struct Abandoned {
    /// The map.
    map: MapId,
    /// Its branch.
    branch: String,
    /// Folder of the session's files, relative to the host's data directory.
    folder: String,
    /// Whether the files are there. After a restore they are gone, because a
    /// backup does not hold them.
    files_kept: bool,
}

struct Abandon;

/// The lost session, looked up before the write transaction: the host may
/// have to wait for a save that needs a transaction itself.
struct Found(Result<LostSession, ApiError>);

fn lost(ctx: &Context, input: &AbandonInput) -> Result<LostSession, ApiError> {
    host(ctx)?.unsaved(&ctx.principal, &input.project())
}

impl Operation for Abandon {
    type Input = AbandonInput;
    type Output = Abandoned;
    const NAME: &'static str = "build.abandon";
    const SUMMARY: &'static str = "Give up a build session whose last save failed";
    const DESCRIPTION: &'static str = "A project whose last save failed stays closed, so that nobody builds on without the lost work. This opens it again from its last saved revision. The files of the lost session stay in the folder that the plan names. After a restore they are gone, because a backup does not hold them, and the plan says so. The confirmation requires ops.production.";
    const CAPABILITY: &'static str = "maps.write";
    const RISK: Risk = Risk::Destructive;
    const IDEMPOTENT: bool = false;
}

impl Mutation for Abandon {
    fn prepare(&self, ctx: &Context, input: &AbandonInput) -> Result<Context, ApiError> {
        Ok(ctx.clone().with_service(Found(lost(ctx, input))))
    }

    fn preview(
        &self,
        ctx: &Context,
        input: &AbandonInput,
        tx: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        let session = match ctx.service::<Found>() {
            Ok(Found(result)) => result.clone()?,
            Err(_) => lost(ctx, input)?,
        };
        MapStore::new(ctx.service::<WriteServices>()?.store.clone()).authorize_branch(
            tx,
            &ctx.principal.scope,
            input.map,
            &input.branch,
            &ctx.principal.id,
            MapAction::Edit,
        )?;
        let mut warnings = vec![
            "What was built since the last saved revision is not in the project any more".into(),
        ];
        let mut recovery = Vec::new();
        if session.kept {
            recovery.push(format!(
                "Keep the stopped session's files. From the data directory, run atoll ops import-world --from-build {}/instance/world --name Recovered to import the blocks saved on disk as a separate map that only the person who runs this can open and share. Sharing needs the grant maps.release, which admins and owners have. Its access rules, protected regions, starts, objectives, markers and undo history are missing and have to be set again",
                session.folder
            ));
        } else {
            warnings.push(
                "The files of this session are gone, so that work cannot be recovered here. A backup does not hold them"
                    .into(),
            );
        }
        Ok(Preview {
            observed: json!(session),
            impact: Impact {
                changes: json!({
                    "map": input.map,
                    "branch": input.branch,
                    "folder": session.folder,
                    "files_kept": session.kept,
                    "save_began": session.at,
                }),
                resources: vec![input.map.to_string()],
                warnings,
                recovery,
                ..Impact::default()
            },
        })
    }

    fn apply(
        &self,
        ctx: &Context,
        input: AbandonInput,
        tx: &mut WriteTx,
    ) -> Result<Abandoned, ApiError> {
        let session = ctx.service::<Found>()?.0.clone()?;
        MapStore::new(ctx.service::<WriteServices>()?.store.clone()).abandon_session(
            tx,
            &ctx.principal.scope,
            input.map,
            &input.branch,
            session.generation,
        )?;
        Ok(Abandoned {
            map: input.map,
            branch: input.branch,
            folder: session.folder,
            files_kept: session.kept,
        })
    }

    fn audit_target(output: &Abandoned, _: &Impact) -> String {
        output.map.to_string()
    }
}

struct ListEdits;

impl Operation for ListEdits {
    type Input = HistoryInput;
    type Output = Vec<IndexedEdit>;
    const NAME: &'static str = "build.edits";
    const SUMMARY: &'static str = "List every builder's bulk edits of a build project";
    const DESCRIPTION: &'static str = "Who changed how much, where and when, oldest first, from the game and the API. The index keeps the last 100 edits of each builder and branch. Blocks placed by hand are not in it. Unlike the audit log, it belongs to one network, so select that network.";
    const CAPABILITY: &'static str = MAPS_AUDIT;
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for ListEdits {
    async fn execute(
        &self,
        ctx: &Context,
        input: HistoryInput,
    ) -> Result<Vec<IndexedEdit>, ApiError> {
        in_network(ctx)?;
        let store = ctx.service::<WriteServices>()?.store.clone();
        let scope = ctx.principal.scope.clone();
        // Without a host here, no world is open.
        let builds = ctx.service::<Builds>().ok().cloned();
        on_worker(move || {
            // An unknown map or branch is an error, not an empty history.
            MapStore::new(store.clone())
                .get(&scope, input.map)?
                .revision(&input.branch)?;
            let project = ProjectRef {
                map: input.map,
                branch: input.branch,
            };
            let live = match builds {
                Some(Builds(host)) => host.open_generation(&scope, &project)?,
                None => None,
            };
            let branch = (scope, project.map.to_string(), project.branch);
            let rows = store.read(|tx| edits::list(tx, &branch))?;
            Ok(rows
                .into_iter()
                .filter_map(|(number, row)| Some((number, edits::current(row, live)?)))
                .map(|(number, row)| {
                    let count = |name: &str| row.plan[name].as_u64().unwrap_or_default();
                    let corner = |name: &str| serde_json::from_value(row.plan[name].clone()).ok();
                    IndexedEdit {
                        number,
                        at: row.at,
                        area: corner("min")
                            .zip(corner("max"))
                            .map(|(min, max)| [min, max]),
                        blocks: count("blocks"),
                        displays: count("displays"),
                        undone: row.state == EditState::Undone,
                        saved: row.published,
                        actor: row.actor,
                    }
                })
                .collect())
        })
        .await
    }
}

pub(crate) fn register(registry: &mut Registry) -> Result<(), RegistrationError> {
    registry.register_mutation(Start::<EditInput>(PhantomData))?;
    registry.register_mutation(Start::<UndoInput>(PhantomData))?;
    registry.register_mutation(Start::<RedoInput>(PhantomData))?;
    registry.register_mutation(Cancel)?;
    registry.register_mutation(Export)?;
    registry.register_mutation(Abandon)?;
    registry.register_read(ReadRun)?;
    registry.register_read(History)?;
    registry.register_read(ListEdits)?;
    for name in [
        EditInput::NAME,
        UndoInput::NAME,
        RedoInput::NAME,
        <Export as Operation>::NAME,
        <Abandon as Operation>::NAME,
    ] {
        registry.set_budget(name, BUDGET);
    }
    Ok(())
}

#[cfg(test)]
mod tests;
