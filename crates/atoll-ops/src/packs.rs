//! Release-scoped pack publication, discovery and delivery. The build service
//! supplies immutable candidates. No caller-supplied blob ID can become public.

mod build;
use atoll_kraken::distribution::Grant;
use atoll_pack::{
    compiler::Target,
    host::{Delivery, HostError, HostedRelease, PackHost, PublicBaseUrl, Publication},
};
use atoll_store::{ReadTransaction, WriteTx};
use atoll_types::{ApiError, ErrorCode, ReleaseId};
pub(crate) use build::publish_followed;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    Context, Impact, Mutation, Operation, Preview, ReadOperation, RegistrationError, Registry,
    Risk, WriteServices, encode, kraken,
};

pub(super) fn register(registry: &mut Registry) -> Result<(), RegistrationError> {
    build::register(registry)?;
    registry.register_mutation(Publish)?;
    registry.register_read(List)?;
    registry.register_read(Sessions)?;
    registry.register_read(Deliver)
}

fn host(ctx: &Context) -> Result<PackHost, ApiError> {
    Ok(PackHost::new(ctx.service::<WriteServices>()?.store.clone()))
}

/// Load and query one private registry from a published, scoped Java pack.
pub(super) async fn query_registry<R: 'static, T: Send + 'static>(
    ctx: &Context,
    release: ReleaseId,
    load: fn(&PackHost, &str, ReleaseId, Target) -> Result<R, HostError>,
    read: impl FnOnce(&R) -> Result<T, ApiError> + Send + 'static,
) -> Result<T, ApiError> {
    // A projected Kraken consumer may only see selected fields. The compiled
    // registry contains complete definitions and cannot honor that projection.
    if ctx.service::<Grant>().is_ok() {
        return Err(ApiError::new(
            ErrorCode::Forbidden,
            "Restricted content view",
        ));
    }
    let host = host(ctx)?;
    let scope = ctx.principal.scope.clone();
    tokio::task::spawn_blocking(move || read(&load(&host, &scope, release, pinned())?))
        .await
        .map_err(worker_error)?
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Selection {
    release: ReleaseId,
    #[serde(default = "pinned")]
    target: Target,
}

fn pinned() -> Target {
    Target::Java26_4_1
}

struct Publish;

impl Operation for Publish {
    type Input = Selection;
    type Output = HostedRelease;
    const NAME: &'static str = "pack.publish";
    const SUMMARY: &'static str =
        "Publish the built pack of a content release at immutable public URLs";
    const DESCRIPTION: &'static str = "Only staged builds in this scope are eligible. Publishes all ZIPs together and changes neither the environment head nor any server group. If a server already runs the content release, players who join it are offered the pack from then on.";
    const CAPABILITY: &'static str = "content.publish";
    const RISK: Risk = Risk::Write;
    const IDEMPOTENT: bool = true;
}

// Keep verification failures until after the registry's authorized receipt lookup.
struct Prepared(Result<Publication, ApiError>);

impl Mutation for Publish {
    fn normalized_input(input: &Selection, _: &Value) -> Result<Value, ApiError> {
        encode(input)
    }

    fn preview(
        &self,
        ctx: &Context,
        input: &Selection,
        tx: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        let (info, published) =
            PackHost::inspect(tx, &ctx.principal.scope, input.release, input.target)?;
        let mut warnings = vec!["Anyone with a ZIP URL can download and cache it.".to_owned()];
        // Outside a network scope there are no servers that could run it.
        if !published && let Ok(network) = kraken::network(ctx) {
            let used = atoll_control::used_releases(tx, network)?;
            if let Some(groups) = used.get(&input.release) {
                let groups: Vec<_> = groups.iter().map(String::as_str).collect();
                warnings.push(format!(
                    "Server groups already use this release: {}. Players who join their servers from now on are offered the pack",
                    groups.join(", ")
                ));
            }
        }
        Ok(Preview {
            observed: encode((info.manifest, published))?,
            impact: Impact {
                changes: encode(&info)?,
                resources: vec![info.release.to_string()],
                warnings,
                ..Impact::default()
            },
        })
    }

    fn prepare(&self, ctx: &Context, input: &Selection) -> Result<Context, ApiError> {
        let checked = host(ctx)?
            .prepare(&ctx.principal.scope, input.release, input.target)
            .map_err(ApiError::from);
        Ok(ctx.clone().with_service(Prepared(checked)))
    }

    fn apply(
        &self,
        ctx: &Context,
        _: Selection,
        tx: &mut WriteTx,
    ) -> Result<HostedRelease, ApiError> {
        let publication = ctx
            .service::<Prepared>()?
            .0
            .as_ref()
            .map_err(ApiError::clone)?;
        Ok(publication.commit(tx)?)
    }

    fn audit_target(output: &HostedRelease, _: &Impact) -> String {
        output.release.to_string()
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ListInput {}

struct List;
struct Deliver;

fn worker_error(_: tokio::task::JoinError) -> ApiError {
    ApiError::new(ErrorCode::Internal, "Pack worker stopped")
}

impl Operation for List {
    type Input = ListInput;
    type Output = Vec<HostedRelease>;
    const NAME: &'static str = "pack.list";
    const SUMMARY: &'static str = "List built packs grouped by content release and target";
    const DESCRIPTION: &'static str =
        "Return ordered layer metadata for the published packs in the current scope.";
    const CAPABILITY: &'static str = "content.read";
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for List {
    async fn execute(&self, ctx: &Context, _: ListInput) -> Result<Vec<HostedRelease>, ApiError> {
        let host = host(ctx)?;
        let scope = ctx.principal.scope.clone();
        tokio::task::spawn_blocking(move || Ok(host.list(&scope)?))
            .await
            .map_err(worker_error)?
    }
}

impl Operation for Deliver {
    type Input = Selection;
    type Output = Delivery;
    const NAME: &'static str = "pack.delivery";
    const SUMMARY: &'static str =
        "Resolve the ordered pack offer of a content release with a published pack";
    const DESCRIPTION: &'static str = "Returns public URLs, digests, Java SHA-1 hashes and push UUIDs. The same layer always has the same push UUID, because clients cache a download under it. Use it once per connection.";
    const CAPABILITY: &'static str = "content.read";
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for Deliver {
    async fn execute(&self, ctx: &Context, input: Selection) -> Result<Delivery, ApiError> {
        let host = host(ctx)?;
        let scope = ctx.principal.scope.clone();
        let base = ctx.service::<PublicBaseUrl>().cloned().unwrap_or_default();
        tokio::task::spawn_blocking(move || {
            Ok(host
                .get(&scope, input.release, input.target)?
                .delivery(&base))
        })
        .await
        .map_err(worker_error)?
    }
}

#[derive(Serialize, JsonSchema)]
struct Recent {
    attached: bool,
    rows: Vec<atoll_pack::host::Application>,
}
struct Sessions;
impl Operation for Sessions {
    type Input = Selection;
    type Output = Recent;
    const NAME: &'static str = "pack.sessions";
    const SUMMARY: &'static str =
        "Inspect recent application reports for one published network pack";
    const DESCRIPTION: &'static str = "Client responses and local deadlines from the attached proxy. The in-memory window contains up to 512 pushes across releases and resets on restart.";
    const CAPABILITY: &'static str = "content.read";
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}
impl ReadOperation for Sessions {
    async fn execute(&self, ctx: &Context, input: Selection) -> Result<Recent, ApiError> {
        let network = crate::kraken::network(ctx)?;
        if ctx.service::<Grant>().is_ok() {
            return Err(ApiError::new(
                ErrorCode::Forbidden,
                "Restricted content view",
            ));
        }
        let host = host(ctx)?;
        let scope = ctx.principal.scope.clone();
        let observer = ctx
            .service::<atoll_pack::host::PackObservations>()
            .ok()
            .cloned();
        tokio::task::spawn_blocking(move || {
            host.get(&scope, input.release, input.target)?;
            let rows = observer
                .filter(|_| input.target == pinned())
                .and_then(|o| o.for_release(network, input.release));
            Ok(Recent {
                attached: rows.is_some(),
                rows: rows.unwrap_or_default(),
            })
        })
        .await
        .map_err(worker_error)?
    }
}
