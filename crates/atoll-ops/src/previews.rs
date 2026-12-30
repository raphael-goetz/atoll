//! Map previews are disposable products of a scoped revision. Bulk work is
//! replayable. Only the fenced job publication makes an artifact readable.

use std::{
    collections::HashSet,
    sync::{
        Arc, LazyLock, Mutex, TryLockError,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use atoll_mapgen::{RenderConfig, RenderReport, ThumbnailPreset, VanillaSource, render_step};
use atoll_store::{BlobId, ReadTransaction, Storage, Store, Table, WriteTransaction, WriteTx};
use atoll_types::{ApiError, ErrorCode};
use atoll_world::{MapAction, MapId, MapStore};
use base64::{Engine, engine::general_purpose::STANDARD};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

mod automatic;
mod settings;
pub(crate) use automatic::{SYSTEM, is_automatic};

use crate::{
    Context, Impact, Operation, Preview, ReadOperation, RegistrationError, Registry, Risk,
    WriteServices, encode,
    jobs::{self, JobOperation, JobRef, Step},
    mutation::digest,
};

/// Trusted host policy for map jobs. Attach the same service with
/// [Context::with_service] at admission and when restoring a worker context.
/// The default is offline, with one render worker and a 512 MiB budget.
#[derive(Clone, Default)]
pub struct RenderService {
    config: RenderConfig,
    pressure: Arc<AtomicBool>,
}

impl RenderService {
    /// Set operator policy outside the public operation input.
    pub fn new(config: RenderConfig) -> Self {
        Self {
            config,
            ..Self::default()
        }
    }

    /// Pause subsequent work units under tick or memory pressure. Clearing
    /// the signal lets queued renders resume from their durable checkpoint.
    pub fn set_pressure(&self, active: bool) {
        self.pressure.store(active, Ordering::Release);
    }

    fn from_context(ctx: &Context) -> &Self {
        static DEFAULT: LazyLock<RenderService> = LazyLock::new(RenderService::default);
        ctx.service::<Self>().unwrap_or(&DEFAULT)
    }

    // Admission, restarted workers and publication all use the same durable
    // installation setting. No network or filesystem work in this transaction.
    fn configured(&self, tx: &impl ReadTransaction) -> Result<(u64, RenderConfig), ApiError> {
        let policy = settings::policy(tx)?;
        let mut config = self.config.clone();
        if let Some(source) = policy.source {
            config.vanilla = source;
        }
        Ok((policy.generation, config))
    }
}

// One process owns the embedded store. Even if it runs multiple job loops,
// contending workers immediately yield their slots to unrelated operations.
static PERMIT: Mutex<()> = Mutex::new(());

// A digest is never authority to read a blob. Keep current and historical
// builds associated with their exact scope, map and source revision.
const BUILDS: Table<(String, MapId, BlobId), Vec<BlobId>> = Table::new("ops.map_builds", 1);
const ROOTS: Table<(), Vec<BlobId>> = Table::new("ops.map_render_roots", 1);
type Target = (String, MapId, BlobId);
// The first implementation stored only the setting number. Keep those rows
// readable, but rebuild them once because their game version is unknown.
#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum Stamp {
    Versioned { game: String, generation: u64 },
    Legacy(u64),
}

impl Stamp {
    fn new(generation: u64) -> Self {
        Self::Versioned {
            game: atoll_world::GAME_VERSION.into(),
            generation,
        }
    }

    fn generation(&self) -> Option<u64> {
        match self {
            Self::Versioned { game, generation } if game == atoll_world::GAME_VERSION => {
                Some(*generation)
            }
            _ => None,
        }
    }
}

const BUILT_WITH: Table<Target, Stamp> = Table::new("ops.map_build_generation", 1);

fn built_with(tx: &impl ReadTransaction, key: &Target) -> atoll_store::Result<Option<u64>> {
    // Pre-settings palette reports have no stamp at all.
    Ok(tx
        .get(BUILT_WITH, key)?
        .map_or(Some(0), |row| row.value.generation()))
}

fn current(tx: &impl ReadTransaction, key: &Target, generation: u64) -> atoll_store::Result<bool> {
    Ok(built_with(tx, key)? == Some(generation))
}

/// Include this callback among the non-world roots of [MapStore::collect].
/// Defer collection on conflict while a render can publish staged or reused
/// objects. The blob store does not renew the grace period on reuse.
pub fn mark_render_roots(
    store: &Store,
    tx: &WriteTx,
    live: &mut HashSet<BlobId>,
) -> atoll_store::Result<()> {
    if jobs::running(tx, Render::NAME)? {
        return Err(ApiError::new(ErrorCode::Conflict, "Map rendering in progress").into());
    }
    if let Some(roots) = tx.get(ROOTS, &())? {
        for id in roots.value {
            let report: RenderReport = serde_json::from_slice(&store.blobs().get(id)?)?;
            live.extend([id, report.thumbnail]);
            live.extend(report.isometric);
            live.extend(report.atlas);
            live.extend(report.tiles.into_iter().map(|tile| tile.blob));
        }
    }
    Ok(())
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct RenderInput {
    map: MapId,
    branch: String,
    #[schemars(with = "String")]
    revision: BlobId,
}

#[derive(Deserialize, Serialize)]
struct Checkpoint {
    state: BlobId,
    percent: u8,
    config: String,
}

struct Render;

impl Operation for Render {
    type Input = RenderInput;
    type Output = JobRef;
    const NAME: &'static str = "map.render";
    const SUMMARY: &'static str = "Render an immutable map revision in the background";
    const DESCRIPTION: &'static str = "Pin a branch head or a retained revision of this map. Poll job.get for progress and tiles.status for the published preview.";
    const CAPABILITY: &'static str = "maps.write";
    const RISK: Risk = Risk::Write;
    const IDEMPOTENT: bool = false;
}

fn unavailable() -> ApiError {
    ApiError::new(ErrorCode::Unavailable, "Map preview unavailable")
}

fn missing() -> ApiError {
    ApiError::new(ErrorCode::NotFound, "Map preview not found")
}

fn pending(state: &str, can_render: bool) -> ApiError {
    let mut error = missing();
    error.details = serde_json::json!({"preview": state, "can_render": can_render});
    error
}

fn conflict() -> ApiError {
    ApiError::new(ErrorCode::Conflict, "Map revision or render policy changed")
}

impl JobOperation for Render {
    fn preview(
        &self,
        ctx: &Context,
        input: &RenderInput,
        tx: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        // Check the branch and all affected regions again at publication.
        let store = &ctx.service::<WriteServices>()?.store;
        let maps = MapStore::new(store.clone());
        let scope = &ctx.principal.scope;
        let automatic = automatic::requested(ctx) && input.branch == "main";
        let head = if automatic {
            MapStore::main_head(tx, scope, input.map)?
        } else {
            maps.authorize_branch(
                tx,
                scope,
                input.map,
                &input.branch,
                &ctx.principal.id,
                MapAction::Read,
            )?
        };
        // A digest from a different map or a pruned build is never a target.
        // Bind the plan to whether this was a head, so a moving branch still
        // invalidates a job that was started against the current revision.
        let retained = head != input.revision;
        if retained
            && tx
                .get(BUILDS, &(scope.clone(), input.map, input.revision))?
                .is_none()
        {
            return Err(conflict());
        }
        if !automatic {
            maps.authorize_map(
                tx,
                scope,
                input.map,
                &ctx.principal.id,
                MapAction::Edit,
                input.revision,
            )?;
        }
        let (generation, config) = RenderService::from_context(ctx).configured(tx)?;
        let warnings = match &config.vanilla {
            VanillaSource::Disabled => {
                vec!["The server uses a flat-color palette for missing vanilla resources.".into()]
            }
            VanillaSource::Mojang {
                accept_minecraft_eula: false,
            } => {
                return Err(ApiError::new(
                    ErrorCode::Unavailable,
                    "The operator must accept the Minecraft EULA to enable client downloads",
                ));
            }
            _ => Vec::new(),
        };
        Ok(Preview {
            observed: encode((
                input.revision,
                retained,
                digest((atoll_world::GAME_VERSION, generation, &config))?,
            ))?,
            impact: Impact {
                resources: vec![input.map.to_string()],
                changes: encode(input)?,
                warnings,
                cost: Some(format!(
                    "One background worker, up to {} bytes of render memory",
                    config.memory_bytes
                )),
                ..Impact::default()
            },
        })
    }

    fn admitted(
        &self,
        ctx: &Context,
        input: &RenderInput,
        job: jobs::JobId,
        tx: &mut WriteTx,
    ) -> Result<(), ApiError> {
        automatic::admit(ctx, input, job, tx)
    }

    fn step(&self, ctx: &Context, input: &RenderInput, value: Value) -> Result<Step, ApiError> {
        let service = RenderService::from_context(ctx);
        let defer = || Step::Yield {
            checkpoint: value.clone(),
            retry_after: Duration::from_secs(1),
        };
        let store = &ctx.service::<WriteServices>()?.store;
        if service.pressure.load(Ordering::Acquire)
            || (automatic::requested(ctx) && store.read(|tx| Ok(automatic::busy(tx)?))?)
        {
            return Ok(defer());
        }
        let _permit = match PERMIT.try_lock() {
            Ok(permit) => permit,
            Err(TryLockError::WouldBlock) => return Ok(defer()),
            Err(TryLockError::Poisoned(_)) => return Err(unavailable()),
        };
        let previous: Option<Checkpoint> =
            serde_json::from_value(value).map_err(|_| unavailable())?;
        let key = (ctx.principal.scope.clone(), input.map, input.revision);
        let (generation, options) = store.read(|tx| {
            let config = service.configured(tx)?;
            // Check again advances the attempt number without retiring the
            // source generation. A job already running can still finish.
            if automatic::attempt(tx, &key)?.is_none_or(|round| round < config.0) {
                return Err(conflict().into());
            }
            Ok(config)
        })?;
        let config = digest((atoll_world::GAME_VERSION, generation, &options))?;
        if previous.as_ref().is_some_and(|p| p.config != config) {
            return Err(conflict());
        }
        let (state, percent) = render_step(
            store,
            input.revision,
            &options,
            previous.as_ref().map(|p| p.state),
        )
        .map_err(|error| match error {
            atoll_mapgen::Error::Budget => {
                ApiError::new(ErrorCode::RateLimited, "Map render budget exceeded")
            }
            atoll_mapgen::Error::Vanilla(reason) => {
                ApiError::new(ErrorCode::Unavailable, reason.to_string())
            }
            _ => unavailable(),
        })?;
        if percent == 100 {
            return Ok(Step::Ready(encode(state)?));
        }
        let checkpoint = encode(Checkpoint {
            state,
            percent,
            config,
        })?;
        if percent == previous.map_or(0, |p| p.percent) {
            return Ok(Step::Yield {
                checkpoint,
                retry_after: Duration::ZERO,
            });
        }
        Ok(Step::Progress {
            percent,
            checkpoint,
        })
    }

    fn publish(
        &self,
        ctx: &Context,
        input: &RenderInput,
        ready: Value,
        tx: &mut WriteTx,
    ) -> Result<Option<BlobId>, ApiError> {
        let report = serde_json::from_value(ready).map_err(|_| unavailable())?;
        let key = (ctx.principal.scope.clone(), input.map, input.revision);
        let generation = settings::policy(tx)?.generation;
        let mut builds = tx.get(BUILDS, &key)?.map(|r| r.value).unwrap_or_default();
        let mut retired = HashSet::new();
        if !current(tx, &key, generation)? {
            retired.extend(builds.drain(..));
        }
        builds.retain(|id| *id != report);
        builds.push(report);
        tx.put(BUILDS, &key, &builds, None)?;
        tx.put(BUILT_WITH, &key, &Stamp::new(generation), None)?;
        let mut roots = tx.get(ROOTS, &())?.map(|r| r.value).unwrap_or_default();
        if !retired.is_empty() {
            // Two maps can share the same report. Only drop the last root.
            tx.visit(BUILDS, |_, row| {
                for id in row.value {
                    retired.remove(&id);
                }
                Ok(())
            })?;
            roots.retain(|id| !retired.contains(id));
        }
        let new_root = !roots.contains(&report);
        if new_root {
            roots.push(report);
        }
        if !retired.is_empty() || new_root {
            tx.put(ROOTS, &(), &roots, None)?;
        }
        Ok(Some(report))
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Selection {
    map: MapId,
    #[schemars(with = "String")]
    revision: BlobId,
    #[schemars(with = "Option<String>")]
    report: Option<BlobId>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ThumbnailInput {
    map: MapId,
    #[schemars(with = "String")]
    revision: BlobId,
    #[schemars(with = "Option<String>")]
    report: Option<BlobId>,
    #[serde(default)]
    preset: ThumbnailPreset,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct TileInput {
    map: MapId,
    #[schemars(with = "String")]
    revision: BlobId,
    #[schemars(with = "Option<String>")]
    report: Option<BlobId>,
    #[schemars(with = "String")]
    key: BlobId,
}

#[derive(Serialize, JsonSchema)]
struct Status {
    #[schemars(with = "String")]
    report: BlobId,
    /// While enabling real blocks, the palette stays available until publication.
    #[serde(skip_serializing_if = "Option::is_none")]
    refresh: Option<&'static str>,
    /// Whether this caller may request a new picture of this revision.
    can_render: bool,
    #[serde(flatten)]
    data: RenderReport,
}

#[derive(Serialize, JsonSchema)]
struct Artifact {
    #[schemars(with = "String")]
    key: BlobId,
    #[schemars(with = "String")]
    digest: BlobId,
    media_type: &'static str,
    data_base64: String,
}

fn artifact(
    store: &Store,
    key: BlobId,
    digest: BlobId,
    media_type: &'static str,
) -> Result<Artifact, ApiError> {
    let bytes = store.blobs().get(digest).map_err(|_| unavailable())?;
    Ok(Artifact {
        key,
        digest,
        media_type,
        data_base64: STANDARD.encode(bytes),
    })
}

async fn read<T: Send + 'static>(
    ctx: &Context,
    selection: Selection,
    check_edit: bool,
    consume: impl FnOnce(&Store, Status) -> Result<T, ApiError> + Send + 'static,
) -> Result<T, ApiError> {
    let store = ctx.service::<WriteServices>()?.store.clone();
    let scope = ctx.principal.scope.clone();
    let actor = ctx.principal.id.clone();
    let editor = check_edit && ctx.principal.allows(Render::CAPABILITY);
    let staff =
        ctx.principal.kind() == crate::PrincipalKind::Staff && ctx.agent_surface().is_none();
    tokio::task::spawn_blocking(move || {
        let key = (scope, selection.map, selection.revision);
        let maps = MapStore::new(store.clone());
        let (builds, real, refresh, can_render) = store.read(|tx| {
            let builds = tx.get(BUILDS, &key)?;
            if builds.is_none() {
                if selection.report.is_some()
                    || maps.authorize_branch(
                        tx,
                        &key.0,
                        selection.map,
                        "main",
                        &actor,
                        MapAction::Read,
                    )? != selection.revision
                {
                    return Err(missing().into());
                }
            } else {
                // A historical preview is still subject to the live access policy.
                maps.authorize_map(
                    tx,
                    &key.0,
                    selection.map,
                    &actor,
                    MapAction::Read,
                    selection.revision,
                )?;
            }
            let can_render = editor
                && maps
                    .authorize_map(
                        tx,
                        &key.0,
                        selection.map,
                        &actor,
                        MapAction::Edit,
                        selection.revision,
                    )
                    .is_ok();
            let policy = settings::policy(tx)?;
            let real = matches!(
                policy.source,
                Some(
                    VanillaSource::Local { .. }
                        | VanillaSource::Pinned { .. }
                        | VanillaSource::Mojang { .. }
                )
            );
            let built = built_with(tx, &key)?;
            let current = built == Some(policy.generation);
            let refresh = if !current || builds.is_none() {
                if selection.report.is_some() && (built.is_none() || !real || !staff) {
                    return Err(missing().into());
                }
                let state = automatic::state(tx, &key, &maps)?;
                if builds.is_none() || built.is_none() || !real || !staff {
                    return Err(pending(state, can_render).into());
                }
                Some(state)
            } else {
                None
            };
            if real && !staff {
                return Err(ApiError::new(
                    ErrorCode::Forbidden,
                    "Sign in as staff to open real block pictures",
                )
                .into());
            }
            Ok((builds.ok_or_else(missing)?.value, real, refresh, can_render))
        })?;
        let report = match selection.report {
            Some(id) if builds.contains(&id) => id,
            Some(_) => return Err(missing()),
            None => builds.last().copied().ok_or_else(missing)?,
        };
        let bytes = store.blobs().get(report).map_err(|_| unavailable())?;
        let data: RenderReport = serde_json::from_slice(&bytes).map_err(|_| unavailable())?;
        if data.revision != selection.revision {
            return Err(unavailable());
        }
        // A report carrying client pixels must also match the live opt-in.
        // A host override, a digest or a report from another build cannot opt in.
        if data.atlas.is_some() && (!real || !staff) {
            return Err(missing());
        }
        // Only a palette report is safe across settings generations. Never
        // revive private pixels when someone switches off and back on.
        if let Some(state) = refresh
            && data.atlas.is_some()
        {
            return Err(if selection.report.is_some() {
                missing()
            } else {
                pending(state, can_render)
            });
        }
        consume(
            &store,
            Status {
                report,
                refresh,
                can_render,
                data,
            },
        )
    })
    .await
    .map_err(|_| unavailable())?
}

macro_rules! query {
    ($handler:ident, $name:literal, $summary:literal, $input:ty, $output:ty) => {
        struct $handler;
        impl Operation for $handler {
            type Input = $input;
            type Output = $output;
            const NAME: &'static str = $name;
            const SUMMARY: &'static str = $summary;
            const DESCRIPTION: &'static str =
                "Select a published map revision. Omit report for its latest build, or pin an exact report digest.";
            const CAPABILITY: &'static str = "maps.read";
            const RISK: Risk = Risk::Read;
            const IDEMPOTENT: bool = true;
        }
    };
}

query!(
    Inspect,
    "tiles.status",
    "Read tile keys, coverage and render diagnostics",
    Selection,
    Status
);
query!(
    Fetch,
    "tiles.get",
    "Read immutable tile bytes by dependency key as base64",
    TileInput,
    Artifact
);
query!(
    Thumbnail,
    "tiles.thumbnail",
    "Read an overhead or isometric PNG as base64",
    ThumbnailInput,
    Artifact
);
query!(
    Atlas,
    "tiles.atlas",
    "Read the private Minecraft sprites used by a map preview",
    Selection,
    Artifact
);

impl ReadOperation for Atlas {
    async fn execute(&self, ctx: &Context, input: Selection) -> Result<Artifact, ApiError> {
        read(ctx, input, false, |store, status| {
            let atlas = status.data.atlas.ok_or_else(missing)?;
            artifact(store, atlas, atlas, "application/octet-stream")
        })
        .await
    }
}

impl ReadOperation for Inspect {
    async fn execute(&self, ctx: &Context, input: Selection) -> Result<Status, ApiError> {
        read(ctx, input, true, |_, status| Ok(status)).await
    }
}

impl ReadOperation for Fetch {
    async fn execute(&self, ctx: &Context, input: TileInput) -> Result<Artifact, ApiError> {
        let TileInput {
            map,
            revision,
            report,
            key,
        } = input;
        read(
            ctx,
            Selection {
                map,
                revision,
                report,
            },
            false,
            move |store, status| {
                let tile = status
                    .data
                    .tiles
                    .iter()
                    .find(|tile| tile.key == key)
                    .ok_or_else(missing)?;
                artifact(store, key, tile.blob, "application/octet-stream")
            },
        )
        .await
    }
}

impl ReadOperation for Thumbnail {
    async fn execute(&self, ctx: &Context, input: ThumbnailInput) -> Result<Artifact, ApiError> {
        let ThumbnailInput {
            map,
            revision,
            report,
            preset,
        } = input;
        read(
            ctx,
            Selection {
                map,
                revision,
                report,
            },
            false,
            move |store, status| {
                let id = match preset {
                    ThumbnailPreset::Overhead => status.data.thumbnail,
                    ThumbnailPreset::Isometric => status.data.isometric.ok_or_else(missing)?,
                };
                let key = status
                    .data
                    .thumbnail_key(preset)
                    .map_err(|_| unavailable())?;
                artifact(store, key, id, "image/png")
            },
        )
        .await
    }
}

pub(super) fn register(registry: &mut Registry) -> Result<(), RegistrationError> {
    settings::register(registry)?;
    registry.maintenance.push(Box::new(automatic::maintain));
    registry.register_job(Render)?;
    registry.register_read(Inspect)?;
    registry.register_read(Fetch)?;
    registry.register_read(Atlas)?;
    registry.register_read(Thumbnail)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Audit;
    impl crate::AuditSink for Audit {
        fn record(&self, _: &mut WriteTx, _: &crate::AuditEvent<'_>) -> Result<(), ApiError> {
            Ok(())
        }
    }

    #[test]
    fn concurrent_render_yields_its_lease_with_checkpoint_intact() {
        let _busy = PERMIT.lock().unwrap();
        let checkpoint = serde_json::json!({"state":BlobId::digest(b"staged"), "percent":37});
        let input = RenderInput {
            map: MapId::generate(),
            branch: "main".into(),
            revision: BlobId::digest(b"world"),
        };
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let ctx = Context::local().with_service(WriteServices::new(store, Audit));
        let step = Render.step(&ctx, &input, checkpoint.clone()).unwrap();
        assert!(
            matches!(step, Step::Yield { checkpoint: saved, retry_after }
            if saved == checkpoint && !retry_after.is_zero())
        );
    }
}
