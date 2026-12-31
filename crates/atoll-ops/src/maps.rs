//! Map operations always resolve identifiers inside the authenticated scope.
//! Use the audit service's store for both snapshots and the commit transaction.

mod access;
mod entry;
mod releases;
mod review;

use std::marker::PhantomData;

use atoll_store::{BlobId, ReadTransaction, Storage, WriteTx};
use atoll_types::{ApiError, ErrorCode};
use atoll_world::{
    Generator, MapEdit, MapId, MapMetadata, MapObservation, MapRecord, MapStore, PreparedEdit,
    UploadId, WorldError,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;

use crate::{
    Context, Impact, Mutation, Operation, Preview, ReadOperation, RegistrationError, Registry,
    Risk, WriteServices, encode,
    jobs::{JobOperation, JobRef, Step},
};

fn maps(ctx: &Context) -> Result<MapStore, ApiError> {
    Ok(MapStore::new(ctx.service::<WriteServices>()?.store.clone()))
}

// Never echo input-derived archive or filesystem paths in a wire diagnostic.
pub(crate) fn diagnostic(error: WorldError) -> ApiError {
    if let WorldError::Metadata(issue) = &error {
        let mut error = ApiError::new(ErrorCode::InvalidInput, issue.reason);
        error.details = serde_json::json!({ "path": issue.path });
        return error;
    }
    if let WorldError::Invalid { path, reason } = &error
        && matches!(
            path.as_str(),
            "name"
                | "category"
                | "upload"
                | "metadata.dimensions"
                | "policy.regions"
                | "policy.world"
        )
    {
        let mut error = ApiError::new(ErrorCode::InvalidInput, *reason);
        error.details = serde_json::json!({ "path": path });
        return error;
    }
    error.into()
}

trait Edit: DeserializeOwned + Serialize + JsonSchema + Clone + Into<MapEdit> + Send + 'static {
    const NAME: &'static str;
    const SUMMARY: &'static str;
}

macro_rules! edit {
    ($variant:ident, $name:literal, $summary:literal, { $($(#[$note:meta])* $field:ident: $ty:ty),+ }) => {
        #[derive(Clone, Deserialize, Serialize, JsonSchema)]
        #[serde(deny_unknown_fields)]
        struct $variant {
            $($(#[$note])* $field: $ty),+
        }

        impl From<$variant> for MapEdit {
            fn from(input: $variant) -> Self {
                Self::$variant { $($field: input.$field),+ }
            }
        }

        impl Edit for $variant {
            const NAME: &'static str = $name;
            const SUMMARY: &'static str = $summary;
        }
    };
}

edit!(Create, "map.create", "Create a void or flat map with a main branch", {
    name: String, category: Option<String>, generator: Generator
});
edit!(Import, "map.import", "Queue verification and import of a scoped Anvil upload", {
    name: String, category: Option<String>, upload: UploadId,
    /// Give only yourself access to the new map until you share it.
    restricted: Option<bool>
});
edit!(CloneMap, "map.clone", "Copy a branch into a new independent map", {
    map: MapId, branch: String, name: String, category: Option<String>
});
edit!(Rename, "map.rename", "Rename a map and optionally change its category", {
    map: MapId, name: String, category: Option<String>
});
edit!(Archive, "map.archive", "Archive or restore a map while retaining all revisions", {
    map: MapId, archived: bool
});
edit!(Branch, "map.branch", "Start a new branch at the selected branch head", {
    map: MapId, branch: String, name: String
});

struct Change<I>(PhantomData<fn() -> I>);

impl<I: Edit> Operation for Change<I> {
    type Input = I;
    type Output = MapRecord;
    const NAME: &'static str = I::NAME;
    const SUMMARY: &'static str = I::SUMMARY;
    const DESCRIPTION: &'static str = I::SUMMARY;
    const CAPABILITY: &'static str = "maps.write";
    const RISK: Risk = Risk::Write;
    const IDEMPOTENT: bool = false;
}

fn preview_edit(
    ctx: &Context,
    edit: MapEdit,
    tx: &impl ReadTransaction,
) -> Result<Preview, ApiError> {
    let policy = maps(ctx)?.authorize_edit(tx, &ctx.principal.scope, &ctx.principal.id, &edit)?;
    let observed = edit.observe(tx, &ctx.principal.scope).map_err(diagnostic)?;
    let mut warnings = Vec::new();
    if matches!(edit, MapEdit::Import { .. }) {
        let spawn = match ctx.service::<SpawnReview>() {
            Ok(review) if review.observed == observed => review.empty,
            Ok(_) => return Err(WorldError::Conflict.into()),
            // Plans and dry runs use a read transaction.
            Err(_) => observed.empty_import_spawn(&maps(ctx)?)?,
        };
        if let Some([x, y, z]) = spawn {
            warnings.push(format!(
                "The spawn column at ({x}, {y}, {z}) is empty and no ground will appear there. Move the spawn or build a floor before players join."
            ));
        }
    }
    if let MapEdit::CloneMap { map, branch, .. } | MapEdit::Branch { map, branch, .. } = &edit
        && maps(ctx)?.is_held(tx, &ctx.principal.scope, *map, branch)?
    {
        warnings.push(format!(
            "Branch \"{branch}\" is open in a build session. The copy is its last saved revision, without what was built since"
        ));
    }
    if let MapEdit::Import {
        restricted: Some(true),
        ..
    } = &edit
    {
        warnings.push(if ctx.principal.allows("maps.release") {
            "Only you can open the new map until you share it with map.access.set".into()
        } else {
            "Only you can open the new map, and you may not share it: map.access.set needs the grant maps.release, which admins and owners have. Ask an owner for it, or have one of them run this import instead of you".into()
        });
        warnings.push(
            "An import brings the world alone. Access rules, protected regions, starts, objectives, markers and undo history of an earlier map are missing"
                .into(),
        );
    }
    Ok(Preview {
        observed: encode((&observed, policy))?,
        impact: Impact {
            changes: encode(edit)?,
            resources: observed.map.into_iter().map(|id| id.to_string()).collect(),
            warnings,
            ..Impact::default()
        },
    })
}

// A retry may see a changed source. Defer preparation errors so the registry
// can first return an authorized receipt for an already committed edit.
struct Staging(Result<PreparedEdit, ApiError>);

impl<I: Edit> Mutation for Change<I> {
    fn normalized_input(input: &I, _: &Value) -> Result<Value, ApiError> {
        encode(input)
    }

    fn prepare(&self, ctx: &Context, input: &I) -> Result<Context, ApiError> {
        let edit: MapEdit = input.clone().into();
        let maps = maps(ctx)?;
        ctx.service::<WriteServices>()?.store.read(|tx| {
            maps.authorize_edit(tx, &ctx.principal.scope, &ctx.principal.id, &edit)?;
            Ok(())
        })?;
        let staged = edit
            .prepare_for(&maps, &ctx.principal.scope, &ctx.principal.id)
            .map_err(ApiError::from);
        Ok(ctx.clone().with_service(Staging(staged)))
    }

    fn preview(
        &self,
        ctx: &Context,
        input: &I,
        tx: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        preview_edit(ctx, input.clone().into(), tx)
    }

    fn apply(&self, ctx: &Context, _: I, tx: &mut WriteTx) -> Result<MapRecord, ApiError> {
        let staged = ctx
            .service::<Staging>()?
            .0
            .as_ref()
            .map_err(ApiError::clone)?;
        Ok(staged.commit(&maps(ctx)?, tx)?)
    }

    fn audit_target(output: &MapRecord, _: &Impact) -> String {
        output.id.to_string()
    }
}

struct ImportJob;

struct SpawnReview {
    observed: MapObservation,
    empty: Option<[i32; 3]>,
}

impl Operation for ImportJob {
    type Input = Import;
    type Output = JobRef;
    const NAME: &'static str = Import::NAME;
    // Version 1 returned a MapRecord synchronously. Its plans and receipts
    // cannot be reused as job admissions.
    const VERSION: u32 = 2;
    const SUMMARY: &'static str = Import::SUMMARY;
    const DESCRIPTION: &'static str =
        "Poll job.get for the published revision. The upload is consumed only on success.";
    const CAPABILITY: &'static str = "maps.write";
    const RISK: Risk = Risk::Write;
    const IDEMPOTENT: bool = false;
}

impl JobOperation for ImportJob {
    fn prepare_review(&self, ctx: &Context, input: &Import) -> Result<Context, ApiError> {
        // Admission and publication repeat the preview under the writer lock.
        // Read the chunk first, then compare the scoped revision under the lock.
        let edit = MapEdit::from(input.clone());
        let observed = ctx
            .service::<WriteServices>()?
            .store
            .read(|tx| Ok(edit.observe(tx, &ctx.principal.scope)))?;
        let Ok(observed) = observed else {
            // A retry can still have a receipt after the upload was consumed.
            // The preview checks the upload again if no receipt exists.
            return Ok(ctx.clone());
        };
        let empty = observed.empty_import_spawn(&maps(ctx)?)?;
        Ok(ctx.clone().with_service(SpawnReview { observed, empty }))
    }

    fn preview(
        &self,
        ctx: &Context,
        input: &Import,
        tx: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        preview_edit(ctx, input.clone().into(), tx)
    }

    fn step(&self, ctx: &Context, input: &Import, checkpoint: Value) -> Result<Step, ApiError> {
        let previous = serde_json::from_value(checkpoint).map_err(|_| invalid_checkpoint())?;
        let (check, percent) =
            maps(ctx)?.check_upload(&ctx.principal.scope, input.upload, previous)?;
        let checkpoint = encode(check)?;
        if percent == 100 {
            Ok(Step::Ready(checkpoint))
        } else {
            Ok(Step::Progress {
                percent,
                checkpoint,
            })
        }
    }

    fn publish(
        &self,
        ctx: &Context,
        input: &Import,
        ready: Value,
        tx: &mut WriteTx,
    ) -> Result<Option<BlobId>, ApiError> {
        let check = serde_json::from_value(ready).map_err(|_| invalid_checkpoint())?;
        let map = MapEdit::from(input.clone()).commit_upload(
            &maps(ctx)?,
            tx,
            &ctx.principal.scope,
            &ctx.principal.id,
            check,
        )?;
        Ok(Some(map.revision("main")?))
    }
}

fn invalid_checkpoint() -> ApiError {
    ApiError::new(ErrorCode::Internal, "Invalid map import checkpoint")
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct List {
    #[serde(default)]
    include_archived: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Metadata {
    map: MapId,
    branch: String,
    /// Check places and standing room on this saved version. Requires copy access.
    game: Option<crate::games::Template>,
}

#[derive(Serialize, JsonSchema)]
struct MetadataView {
    revision: String,
    metadata: MapMetadata,
    #[serde(skip_serializing_if = "Option::is_none")]
    game_problem: Option<String>,
    #[serde(skip)]
    check: Option<crate::ReadCheck>,
}

struct ListMaps;
struct ReadMetadata;

impl Operation for ListMaps {
    type Input = List;
    type Output = Vec<MapRecord>;
    const NAME: &'static str = "map.list";
    const SUMMARY: &'static str = "List maps and branch heads in the current scope";
    const DESCRIPTION: &'static str = "Include archived maps only when requested.";
    const CAPABILITY: &'static str = "maps.read";
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for ListMaps {
    async fn execute(&self, ctx: &Context, input: List) -> Result<Vec<MapRecord>, ApiError> {
        let maps = maps(ctx)?;
        let scope = ctx.principal.scope.clone();
        let actor = ctx.principal.id.clone();
        tokio::task::spawn_blocking(move || {
            Ok(maps.list_visible(&scope, &actor, input.include_archived)?)
        })
        .await
        .map_err(|_| ApiError::new(ErrorCode::Internal, "Map worker stopped"))?
    }
}

impl Operation for ReadMetadata {
    type Input = Metadata;
    type Output = MetadataView;
    const NAME: &'static str = "map.metadata";
    const SUMMARY: &'static str = "Read map metadata and the revision it describes";
    const DESCRIPTION: &'static str = "Return the metadata pinned by one branch head.";
    const CAPABILITY: &'static str = "maps.read";
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for ReadMetadata {
    fn read_grants(output: &MetadataView) -> &'static [&'static str] {
        if output.check.is_some() {
            &["maps.write"]
        } else {
            &[]
        }
    }

    fn read_check(output: &MetadataView) -> Option<crate::ReadCheck> {
        output.check.clone()
    }

    async fn execute(&self, ctx: &Context, input: Metadata) -> Result<MetadataView, ApiError> {
        let maps = maps(ctx)?;
        if input.game.is_some() {
            ctx.principal.authorize("maps.write", None)?;
        }
        let ctx = ctx.clone();
        let scope = ctx.principal.scope.clone();
        let actor = ctx.principal.id.clone();
        tokio::task::spawn_blocking(move || {
            let (revision, metadata) =
                maps.read_metadata(&scope, &actor, input.map, &input.branch)?;
            let (game_problem, check) = if let Some(game) = input.game {
                let (problem, check) = crate::games::preview_places(
                    &ctx,
                    input.map,
                    input.branch,
                    revision,
                    game,
                    &metadata,
                )?;
                (problem, Some(check))
            } else {
                (None, None)
            };
            Ok(MetadataView {
                revision: revision.to_string(),
                metadata,
                game_problem,
                check,
            })
        })
        .await
        .map_err(|_| ApiError::new(ErrorCode::Internal, "Map worker stopped"))?
    }
}

pub(super) fn register(registry: &mut Registry) -> Result<(), RegistrationError> {
    access::register(registry)?;
    entry::register(registry)?;
    releases::register(registry)?;
    review::register(registry)?;
    registry.register_read(ListMaps)?;
    registry.register_read(ReadMetadata)?;
    registry.register_mutation(Change::<Create>(PhantomData))?;
    registry.register_job(ImportJob)?;
    registry.register_mutation(Change::<CloneMap>(PhantomData))?;
    registry.register_mutation(Change::<Rename>(PhantomData))?;
    registry.register_mutation(Change::<Archive>(PhantomData))?;
    registry.register_mutation(Change::<Branch>(PhantomData))
}
