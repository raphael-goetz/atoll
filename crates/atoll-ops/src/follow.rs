//! Content releases on deployed servers.
//!
//! - `node.content` hands a node the exact release its assignment pins, as
//!   one sealed Kraken snapshot for a server consumer, plus the Java item
//!   build when one is staged. Bytes still travel through `node.artifact`.
//! - [needs_pack] tells whether players need a pack to join on a release.
//! - [follow_content] is the installation controller's pass that moves
//!   groups to the current release of the Kraken environment they follow.

use std::collections::{BTreeMap, BTreeSet};

use atoll_control::{self as domain, Boundary, ProvisionContent};
use atoll_kraken::{
    Kraken, ReleaseManifest,
    builtin::{BindingCatalog, PACK_SCHEMAS},
    distribution::{ConsumerKind, Grant},
};
use atoll_pack::{
    compiler::Target,
    host::{HostError, PackHost},
};
use atoll_store::{BlobId, ReadTransaction, Storage, Store};
use atoll_types::{ApiError, ErrorCode, GroupId, NetworkId, ReleaseId, Timestamp};
use schemars::JsonSchema;
use serde::Serialize;
use serde_json::{Value, json};

use crate::{
    AuditSink, Call, Context, Mode, Operation, Plan, PrincipalKind, ReadOperation,
    RegistrationError, Registry, Risk, WriteServices,
    control::{NODE_ASSIGNMENTS, boundary},
};

/// Fetch the pinned content release of one running lifetime.
pub const NODE_CONTENT: &str = "node.content";

const JAVA: Target = Target::Java26_4_1;

/// Pins of a staged Java item build of the release.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, serde::Deserialize, JsonSchema)]
pub struct ItemBuild {
    /// Digest of the canonical build manifest, the server's trusted pin.
    #[schemars(with = "String")]
    pub manifest: BlobId,
    /// Digest of the server-only item registry.
    #[schemars(with = "String")]
    pub registry: BlobId,
}

/// Everything a node needs to provision one server consumer's cache.
#[derive(Clone, Debug, Serialize, serde::Deserialize, JsonSchema)]
pub struct ContentBundle {
    /// Exact release of the assignment.
    pub release: ReleaseId,
    /// Kraken environment the release was published to.
    pub environment: String,
    /// Consumer name the server presents.
    pub consumer: String,
    /// Capabilities the release requires and the grant negotiates.
    pub capabilities: BTreeSet<String>,
    /// Trusted projection fingerprint for the server's content section.
    #[schemars(with = "String")]
    pub projection: BlobId,
    /// Sealed `ServerMessage::Snapshot` frame of the Kraken protocol.
    pub snapshot: Value,
    /// Java item build, absent until `pack.build` staged one.
    pub items: Option<ItemBuild>,
}

// Every non-visual definition a server compiles, every release output and the
// allocation. Capabilities are the release's own requirements, which
// control already checked against the distro when the revision was pinned.
fn grant(consumer: &str, release: &ReleaseManifest) -> Grant {
    let mut grant = Grant::new(consumer, ConsumerKind::Server, &release.environment);
    // Visual definitions compile only for a consumer that offers packs. A
    // server reads items and blocks from the staged Java build instead.
    for schema in BindingCatalog::default().schemas() {
        if !PACK_SCHEMAS.contains(&schema.id.as_str()) {
            grant = grant.allow_schema(&schema.id);
        }
    }
    for name in release.artifacts.keys() {
        grant = grant.allow_artifact(name);
    }
    if release.compatibility.allocation.is_some() {
        grant = grant.allow_allocation();
    }
    for capability in &release.compatibility.required_capabilities {
        grant = grant.capability(capability);
    }
    grant
}

fn scope_of(network: NetworkId) -> String {
    format!("network:{network}")
}

fn items(
    tx: &impl ReadTransaction,
    network: NetworkId,
    release: ReleaseId,
) -> Result<Option<ItemBuild>, ApiError> {
    match PackHost::inspect(tx, &scope_of(network), release, JAVA) {
        Ok((build, _)) => Ok(Some(ItemBuild {
            manifest: build.manifest,
            registry: build.registry,
        })),
        Err(HostError::NotFound) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn bundle(
    store: &Store,
    input: &ProvisionContent,
    scope: Boundary,
) -> Result<Option<ContentBundle>, ApiError> {
    let Some(id) = store.read(|tx| Ok(input.release(tx, scope)?))? else {
        return Ok(None);
    };
    let cms = Kraken::new(store.clone(), input.network_id);
    let release = cms.release(id)?;
    let consumer = input.instance_id.to_string();
    let grant = grant(&consumer, &release);
    let hello = grant.hello();
    let snapshot = grant.pinned(&cms, &hello, id)?;
    let projection = snapshot.cursor.projection;
    let frame = serde_json::to_value(atoll_kraken::distribution::ServerMessage::Snapshot(
        snapshot,
    ))
    .map_err(|_| ApiError::new(ErrorCode::Internal, "Invalid Kraken snapshot"))?;
    let items = store.read(|tx| Ok(items(tx, input.network_id, id)?))?;
    Ok(Some(ContentBundle {
        release: id,
        environment: release.environment,
        consumer,
        capabilities: hello.capabilities,
        projection,
        snapshot: frame,
        items,
    }))
}

/// Whether `digest` belongs to the assignment's pinned content release:
/// a release output, its allocation or the staged item build.
pub(crate) fn content_pin(
    store: &Store,
    network: NetworkId,
    release: ReleaseId,
    digest: BlobId,
) -> Result<bool, ApiError> {
    let manifest = Kraken::new(store.clone(), network).release(release)?;
    if manifest
        .artifacts
        .values()
        .copied()
        .chain(manifest.compatibility.allocation)
        .any(|pin| pin == digest)
    {
        return Ok(true);
    }
    let build = store.read(|tx| Ok(items(tx, network, release)?))?;
    Ok(build.is_some_and(|b| b.manifest == digest || b.registry == digest))
}

struct Provision;

impl Operation for Provision {
    type Input = ProvisionContent;
    type Output = Option<ContentBundle>;
    const NAME: &'static str = NODE_CONTENT;
    const CAPABILITY: &'static str = NODE_ASSIGNMENTS;
    const SUMMARY: &'static str = "Fetch the pinned content release of a running assignment";
    const DESCRIPTION: &'static str = "Return the sealed Kraken snapshot for the instance's server consumer and the staged Java item build. Fetch each listed artifact with node.artifact.";
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for Provision {
    async fn execute(
        &self,
        ctx: &Context,
        input: ProvisionContent,
    ) -> Result<Option<ContentBundle>, ApiError> {
        let scope = boundary(ctx)?;
        let store = ctx.service::<WriteServices>()?.store.clone();
        tokio::task::spawn_blocking(move || bundle(&store, &input, scope))
            .await
            .map_err(|_| ApiError::new(ErrorCode::Internal, "Content worker stopped"))?
    }
}

pub(crate) fn register(registry: &mut Registry) -> Result<(), RegistrationError> {
    registry.register_read(Provision)
}

/// Whether a release has definitions that become part of a Java pack.
/// Servers with only server-side content are joinable without one.
pub fn needs_pack(store: &Store, network: NetworkId, release: ReleaseId) -> Result<bool, ApiError> {
    Ok(Kraken::new(store.clone(), network)
        .release(release)?
        .content
        .values()
        .any(|row| PACK_SCHEMAS.contains(&row.schema.as_str())))
}

// The servers read the item registry from the Java build, and players need
// the public pack to join, so both exist before the release is pinned.
fn prepare(
    store: &Store,
    audit: &dyn AuditSink,
    step: &domain::FollowStep,
) -> Result<(), ApiError> {
    if needs_pack(store, step.network_id, step.release)? {
        crate::packs::publish_followed(store, audit, step.network_id, step.release)?;
    }
    Ok(())
}

async fn change(
    registry: &Registry,
    ctx: &Context,
    name: &str,
    input: Value,
) -> Result<Value, ApiError> {
    let mut call = Call {
        input,
        mode: Mode::Plan,
        plan_id: None,
    };
    let plan: Plan =
        serde_json::from_value(registry.dispatch(&ctx.fresh(), name, call.clone()).await?)
            .map_err(|_| ApiError::new(ErrorCode::Internal, "Invalid plan"))?;
    call.mode = Mode::Apply;
    call.plan_id = Some(plan.plan_id);
    registry.dispatch(&ctx.fresh(), name, call).await
}

async fn advance(
    registry: &Registry,
    ctx: &Context,
    step: domain::FollowStep,
) -> Result<(), ApiError> {
    let revision = match step.revision {
        Some(revision) => revision,
        None => {
            let published = change(
                registry,
                ctx,
                "template.publish",
                json!({"network_id": step.network_id, "template_id": step.template_id, "manifest": step.manifest}),
            )
            .await?;
            published["revision"]
                .as_u64()
                .ok_or_else(|| ApiError::new(ErrorCode::Internal, "Invalid template revision"))?
        }
    };
    // Generous gates: content changes are checked by the node and server
    // before readiness, and a failed start halts the rollout on the old pin.
    let mut settings = json!({
        "canary": 1, "batch": 1,
        "limits": {
            "max_startup_seconds": 300, "max_tick_ns": 10_000_000_000u64,
            "max_rss_bytes": 64u64 << 30, "min_tps_milli": 1
        }
    });
    if step.manifest.world == domain::WorldPolicy::Writable {
        settings["migration"] = json!("reversible");
    }
    change(
        registry,
        ctx,
        "group.rollout.begin",
        json!({
            "network_id": step.network_id, "group_id": step.group_id,
            "expected_revision": step.expected_revision, "revision": revision,
            "settings": settings,
        }),
    )
    .await?;
    Ok(())
}

/// Run one pass for the installation that owns the store: every group that
/// follows a Kraken environment whose current release differs from its
/// serving pin gets a revision with that pin and a rolling deploy. Each
/// step goes through `template.publish` and `group.rollout.begin` with the
/// same review and audit path as a manual change.
pub async fn follow_content(
    registry: &Registry,
    ctx: &Context,
) -> Result<BTreeMap<GroupId, ApiError>, ApiError> {
    if ctx.principal.kind() != PrincipalKind::Local || boundary(ctx)? != Boundary::Installation {
        return Err(ApiError::new(
            ErrorCode::Forbidden,
            "Local controller required",
        ));
    }
    ctx.principal.authorize("network.write", None)?;
    let services = ctx.service::<WriteServices>()?;
    let (store, audit) = (services.store.clone(), services.audit.clone());
    let worker = store.clone();
    let (pending, settled) = tokio::task::spawn_blocking(move || {
        let follows =
            worker.read(|tx| Ok(domain::pending_follows(tx, &worker, Timestamp::now())?))?;
        let steps: Vec<_> = follows
            .steps
            .into_iter()
            .map(|step| {
                let prepared = prepare(&worker, audit.as_ref(), &step);
                (step, prepared)
            })
            .collect();
        Ok::<_, ApiError>((steps, follows.settled))
    })
    .await
    .map_err(|_| ApiError::new(ErrorCode::Internal, "Content worker stopped"))??;
    let mut errors = BTreeMap::new();
    let mut outcomes: Vec<_> = settled.into_iter().map(|key| (key, None)).collect();
    for (step, prepared) in pending {
        let (key, release) = ((step.network_id, step.group_id), step.release);
        let result = match prepared {
            Ok(()) => advance(registry, ctx, step).await,
            Err(error) => Err(error),
        };
        outcomes.push((key, result.err().map(|error| (release, error))));
    }
    // An operator sees the reason on the group, not only in this log.
    tokio::task::spawn_blocking(move || {
        for (key, blocked) in outcomes {
            let reason = blocked.as_ref().map(|(release, error)| (*release, error));
            store.write(|tx| Ok(domain::record_follow(tx, key, reason)?))?;
            if let Some((_, error)) = blocked {
                errors.insert(key.1, error);
            }
        }
        Ok(errors)
    })
    .await
    .map_err(|_| ApiError::new(ErrorCode::Internal, "Content worker stopped"))?
}
