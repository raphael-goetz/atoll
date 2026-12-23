use std::{marker::PhantomData, sync::Arc, time::Duration};

use atoll_pack::assets::AssetRecord;
use atoll_store::{BlobId, ReadTransaction, Storage, WriteTransaction, WriteTx};
use atoll_types::{ApiError, ErrorCode, OperationId};
use atoll_world::MapId;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::json;

use super::{
    Area, BuildAction, BuildEdit, BuildHost, Builds, HistoryEntry, PreparedRun, ProjectRef,
    RUN_TOPIC, RunRequest, RunState,
};
use crate::{
    Context, Impact, Mutation, Operation, Preview, ReadOperation, RegistrationError, Registry,
    Risk, WriteServices,
    assets::{self, AssetEntry},
};

/// Opening a world and reading a large area takes longer than one request.
const BUDGET: Duration = Duration::from_secs(120);

fn host(ctx: &Context) -> Result<Arc<dyn BuildHost>, ApiError> {
    if !ctx.principal.scope.starts_with("network:") {
        return Err(ApiError::new(
            ErrorCode::Forbidden,
            "Select a network before editing a build project",
        ));
    }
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
}

impl Request for EditInput {
    const NAME: &'static str = "build.edit";
    const SUMMARY: &'static str = "Change many blocks of a build project in one edit";
    const DESCRIPTION: &'static str = "Fill, outline, hollow, clear or copy an area, or paste a schematic of the asset library. The plan names the area, the number of changes and the chunks. Apply starts the edit and returns a run for build.run. A world that changed since the plan refuses it. The caller can take the edit back with build.undo.";

    fn project(&self) -> ProjectRef {
        ProjectRef {
            map: self.map,
            branch: self.branch.clone(),
        }
    }

    fn action(&self, ctx: &Context) -> Result<Resolved, ApiError> {
        let (hash, file) = match &self.edit {
            BuildEdit::Schematic { asset, .. } => {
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
}

/// The host's answer, computed before the write transaction. An error waits
/// for the preview, so that a repeated request still finds its receipt.
struct Admission(Result<Checked, ApiError>);

fn check<R: Request>(ctx: &Context, input: &R) -> Result<Checked, ApiError> {
    let host = host(ctx)?;
    let (action, asset) = input.action(ctx)?;
    let run = host.prepare(&ctx.principal, &input.project(), action)?;
    Ok(Checked { run, asset })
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
    fn prepare(&self, ctx: &Context, input: &R) -> Result<Context, ApiError> {
        Ok(ctx.clone().with_service(Admission(check(ctx, input))))
    }

    fn preview(
        &self,
        ctx: &Context,
        input: &R,
        _: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        // Only an apply is admitted beforehand. A plan or dry run reads a
        // snapshot, which blocks nobody while the host loads chunks.
        let Checked { run, asset } = match ctx.service::<Admission>() {
            Ok(Admission(result)) => result.clone()?,
            Err(_) => check(ctx, input)?,
        };
        let project = input.project();
        let warnings = run.effect.notes.clone();
        Ok(Preview {
            // Every check gets a run of its own. It is no part of the plan.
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
        let run = ctx.service::<Admission>()?.0.clone()?.run.run;
        tx.append(RUN_TOPIC, RunRequest { run })?;
        Ok(RunRef { run })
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
struct Stoppable(Result<(), ApiError>);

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
        Ok(ctx
            .clone()
            .with_service(Stoppable(stoppable(ctx, input.run))))
    }

    fn preview(
        &self,
        ctx: &Context,
        input: &RunRef,
        _: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        match ctx.service::<Stoppable>() {
            Ok(Stoppable(result)) => result.clone()?,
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

    fn apply(&self, ctx: &Context, input: RunRef, _: &mut WriteTx) -> Result<RunRef, ApiError> {
        // Only sets a flag. Should this transaction fail, the edit is taken
        // back all the same, which its builder can repeat.
        host(ctx)?.cancel(&ctx.principal, input.run)?;
        Ok(input)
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
    const CAPABILITY: &'static str = "maps.read";
    const RISK: Risk = Risk::Write;
    const IDEMPOTENT: bool = false;
}

impl Mutation for Export {
    fn related_grants(_: &ExportInput, _: &impl ReadTransaction) -> Result<Vec<String>, ApiError> {
        Ok(vec![LIBRARY_GRANT.into()])
    }

    fn prepare(&self, ctx: &Context, input: &ExportInput) -> Result<Context, ApiError> {
        let exported = (|| {
            let exported = export(ctx, input)?;
            let store = &ctx.service::<WriteServices>()?.store;
            store
                .blobs()
                .put(&exported.bytes)
                .map_err(|_| ApiError::new(ErrorCode::Unavailable, "Asset storage failed"))?;
            Ok(exported)
        })();
        Ok(ctx.clone().with_service(Artifact(exported)))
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
        let Exported { record, .. } = ctx.service::<Artifact>()?.0.clone()?;
        assets::insert_schematic(ctx, tx, input.asset, &record, input.replace)
    }

    fn audit_target(output: &AssetEntry, _: &Impact) -> String {
        output.hash.to_string()
    }
}

pub(crate) fn register(registry: &mut Registry) -> Result<(), RegistrationError> {
    registry.register_mutation(Start::<EditInput>(PhantomData))?;
    registry.register_mutation(Start::<UndoInput>(PhantomData))?;
    registry.register_mutation(Start::<RedoInput>(PhantomData))?;
    registry.register_mutation(Cancel)?;
    registry.register_mutation(Export)?;
    registry.register_read(ReadRun)?;
    registry.register_read(History)?;
    for name in [
        EditInput::NAME,
        UndoInput::NAME,
        RedoInput::NAME,
        <Export as Operation>::NAME,
        <History as Operation>::NAME,
    ] {
        registry.set_budget(name, BUDGET);
    }
    Ok(())
}

#[cfg(test)]
mod tests;
