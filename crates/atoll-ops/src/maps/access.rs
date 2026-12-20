//! Registry adapters for revisioned gameplay data and map-local restrictions.

use atoll_store::{BlobId, ReadTransaction, Storage, WriteTx};
use atoll_types::{ApiError, ErrorCode};
use atoll_world::{DependencyEdit, MapId, MapPolicy, MetadataEdit, PreparedMetadata, WorldError};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{diagnostic, maps};
use crate::{
    Context, Impact, Mutation, Operation, Preview, ReadOperation, RegistrationError, Registry,
    Risk, WriteServices, encode,
};

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct GetPolicy {
    map: MapId,
}

struct ReadPolicy;

impl Operation for ReadPolicy {
    type Input = GetPolicy;
    type Output = MapPolicy;
    const NAME: &'static str = "map.access.get";
    const SUMMARY: &'static str = "Inspect the current world and region access lists";
    const DESCRIPTION: &'static str =
        "Only administrators of the world and every restricted region may read its policy.";
    const CAPABILITY: &'static str = "maps.release";
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for ReadPolicy {
    async fn execute(&self, ctx: &Context, input: GetPolicy) -> Result<MapPolicy, ApiError> {
        let store = ctx.service::<WriteServices>()?.store.clone();
        let principal = ctx.principal.clone();
        tokio::task::spawn_blocking(move || {
            Ok(store.read(|tx| {
                Ok(MapPolicy::get(
                    tx,
                    &principal.scope,
                    input.map,
                    &principal.id,
                )?)
            })?)
        })
        .await
        .map_err(|_| ApiError::new(ErrorCode::Internal, "Map worker stopped"))?
    }
}

#[derive(Serialize, JsonSchema)]
struct PolicyReceipt {
    id: MapId,
    version: u64,
}

struct SetPolicy;

impl Operation for SetPolicy {
    type Input = MapPolicy;
    type Output = PolicyReceipt;
    const NAME: &'static str = "map.access.set";
    const SUMMARY: &'static str =
        "Replace map and region access lists at the expected policy version";
    const DESCRIPTION: &'static str = "Lists narrow project grants. Use version zero initially or submit the version from map.access.get. A null policy restores project-only permissions.";
    const CAPABILITY: &'static str = "maps.release";
    const RISK: Risk = Risk::Write;
    const IDEMPOTENT: bool = false;
}

impl Mutation for SetPolicy {
    fn preview(
        &self,
        ctx: &Context,
        input: &MapPolicy,
        tx: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        input
            .check(tx, &ctx.principal.scope, &ctx.principal.id)
            .map_err(diagnostic)?;
        Ok(Preview {
            observed: json!(input.version),
            impact: Impact {
                resources: vec![input.map.to_string()],
                changes: json!({
                    "project_only": input.policy.is_none(),
                    "subjects": input.policy.as_ref().map_or(0, |p| p.world.len()),
                    "restricted_regions": input.policy.as_ref().map_or(0, |p| p.regions.len()),
                }),
                ..Impact::default()
            },
        })
    }

    fn apply(
        &self,
        ctx: &Context,
        input: MapPolicy,
        tx: &mut WriteTx,
    ) -> Result<PolicyReceipt, ApiError> {
        let version = input.commit(tx, &ctx.principal.scope, &ctx.principal.id)?;
        Ok(PolicyReceipt {
            id: input.map,
            version,
        })
    }

    fn audit_target(output: &PolicyReceipt, _: &Impact) -> String {
        output.id.to_string()
    }
}

#[derive(Serialize, JsonSchema)]
struct MetadataReceipt {
    id: MapId,
    #[schemars(with = "String", regex(pattern = "^[0-9a-f]{64}$"))]
    revision: BlobId,
}

struct UpdateMetadata;
struct UpdateDependencies;
struct Staged(Result<PreparedMetadata, ApiError>);

// A write grant does not implicitly grant discovery of the latest manifest.
// The world store checks the map and region restrictions on the same head.
fn edit_error(ctx: &Context, error: WorldError) -> WorldError {
    if matches!(error, WorldError::StaleRevision { .. }) && !ctx.principal.allows("maps.read") {
        WorldError::Conflict
    } else {
        error
    }
}

impl Staged {
    fn attach(
        ctx: &Context,
        staged: atoll_world::Result<PreparedMetadata>,
    ) -> Result<Context, ApiError> {
        // A successful retry sees a stale head. Preserve receipt replay while
        // rejecting revoked world grants before the fast path.
        if matches!(staged, Err(WorldError::Forbidden)) {
            return Err(WorldError::Forbidden.into());
        }
        Ok(ctx.clone().with_service(Self(
            staged.map_err(|error| super::releases::diagnostic(edit_error(ctx, error))),
        )))
    }

    fn commit(ctx: &Context, id: MapId, tx: &mut WriteTx) -> Result<MetadataReceipt, ApiError> {
        let staged = ctx.service::<Self>()?.0.as_ref().map_err(ApiError::clone)?;
        Ok(MetadataReceipt {
            id,
            revision: staged.commit(tx).map_err(|error| edit_error(ctx, error))?,
        })
    }
}

#[derive(Serialize, JsonSchema)]
struct CheckedMetadata {
    #[schemars(with = "String")]
    revision: BlobId,
    #[schemars(with = "String")]
    profile: BlobId,
}

struct ValidateMetadata;

impl Operation for ValidateMetadata {
    type Input = MetadataEdit;
    type Output = CheckedMetadata;
    const NAME: &'static str = "map.metadata.validate";
    const SUMMARY: &'static str =
        "Check unsaved gameplay data against the current release rules and terrain";
    const DESCRIPTION: &'static str = "Requires map read and edit access. Returns the checked branch revision and profile digest without saving or creating publication evidence.";
    const CAPABILITY: &'static str = "maps.read";
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for ValidateMetadata {
    async fn execute(
        &self,
        ctx: &Context,
        input: MetadataEdit,
    ) -> Result<CheckedMetadata, ApiError> {
        ctx.principal.authorize("maps.write", None)?;
        let store = ctx.service::<WriteServices>()?.store.clone();
        let maps = maps(ctx)?;
        let principal = ctx.principal.clone();
        tokio::task::spawn_blocking(move || {
            let profile = store
                .read(|tx| Ok(input.validate(&maps, tx, &principal.scope, &principal.id)))?
                .map_err(super::releases::diagnostic)?;
            Ok(CheckedMetadata {
                revision: input.revision,
                profile,
            })
        })
        .await
        .map_err(|_| ApiError::new(ErrorCode::Internal, "Map worker stopped"))?
    }
}

impl Operation for UpdateMetadata {
    type Input = MetadataEdit;
    type Output = MetadataReceipt;
    const NAME: &'static str = "map.metadata.update";
    const SUMMARY: &'static str = "Save a gameplay document against its exact branch revision";
    const DESCRIPTION: &'static str = "Read map.metadata first. To edit one marker, change metadata.markers[id] and submit map, branch, the original revision and the full metadata document, including unchanged collections. Omitted entries are deleted. Moves require edit access at both positions. On conflict, read the current revision and reconcile your draft before planning again.";
    const CAPABILITY: &'static str = "maps.write";
    const RISK: Risk = Risk::Write;
    const IDEMPOTENT: bool = false;
}

impl Mutation for UpdateMetadata {
    fn normalized_input(input: &MetadataEdit, _: &Value) -> Result<Value, ApiError> {
        encode(input)
    }

    fn prepare(&self, ctx: &Context, input: &MetadataEdit) -> Result<Context, ApiError> {
        let staged = input.prepare(&maps(ctx)?, &ctx.principal.scope, &ctx.principal.id);
        Staged::attach(ctx, staged)
    }

    fn preview(
        &self,
        ctx: &Context,
        input: &MetadataEdit,
        tx: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        let policy = input
            .observe(&maps(ctx)?, tx, &ctx.principal.scope, &ctx.principal.id)
            .map_err(|error| diagnostic(edit_error(ctx, error)))?;
        Ok(Preview {
            observed: json!({"revision": input.revision, "policy": policy}),
            impact: Impact {
                resources: vec![input.map.to_string()],
                changes: json!({
                    "branch": input.branch,
                    "revision": input.revision,
                    "metadata_digest": crate::mutation::digest(&input.metadata)?,
                }),
                ..Impact::default()
            },
        })
    }

    fn apply(
        &self,
        ctx: &Context,
        input: MetadataEdit,
        tx: &mut WriteTx,
    ) -> Result<MetadataReceipt, ApiError> {
        Staged::commit(ctx, input.map, tx)
    }

    fn audit_target(output: &MetadataReceipt, _: &Impact) -> String {
        output.id.to_string()
    }
}

impl Operation for UpdateDependencies {
    type Input = DependencyEdit;
    type Output = MetadataReceipt;
    const NAME: &'static str = "map.dependencies.update";
    const SUMMARY: &'static str =
        "Pin a configured pack, registry and required capabilities to a branch";
    const DESCRIPTION: &'static str = "Use the profile digest from map.release.list and the expected branch manifest. Requires edit access throughout the world.";
    const CAPABILITY: &'static str = "maps.write";
    const RISK: Risk = Risk::Write;
    const IDEMPOTENT: bool = false;
}

impl Mutation for UpdateDependencies {
    fn normalized_input(input: &DependencyEdit, _: &Value) -> Result<Value, ApiError> {
        encode(input)
    }

    fn prepare(&self, ctx: &Context, input: &DependencyEdit) -> Result<Context, ApiError> {
        Staged::attach(
            ctx,
            input.prepare(&maps(ctx)?, &ctx.principal.scope, &ctx.principal.id),
        )
    }

    fn preview(
        &self,
        ctx: &Context,
        input: &DependencyEdit,
        tx: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        let (policy, dependencies) = input
            .observe(&maps(ctx)?, tx, &ctx.principal.scope, &ctx.principal.id)
            .map_err(super::releases::diagnostic)?;
        Ok(Preview {
            observed: json!({"revision":input.revision,"profile":input.profile,"policy":policy}),
            impact: Impact {
                resources: vec![input.map.to_string()],
                changes: json!({"branch":input.branch,"dependencies":dependencies}),
                ..Impact::default()
            },
        })
    }

    fn apply(
        &self,
        ctx: &Context,
        input: DependencyEdit,
        tx: &mut WriteTx,
    ) -> Result<MetadataReceipt, ApiError> {
        Staged::commit(ctx, input.map, tx)
    }

    fn audit_target(output: &MetadataReceipt, _: &Impact) -> String {
        output.id.to_string()
    }
}

pub(super) fn register(registry: &mut Registry) -> Result<(), RegistrationError> {
    registry.register_read(ReadPolicy)?;
    registry.register_read(ValidateMetadata)?;
    registry.register_mutation(SetPolicy)?;
    registry.register_mutation(UpdateDependencies)?;
    registry.register_mutation(UpdateMetadata)
}
