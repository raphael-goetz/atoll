//! Map publication uses the registry's normal plan, receipt and audit boundary.
//! Verification runs on the blocking worker before the exclusive transaction.

use std::{marker::PhantomData, sync::OnceLock};

use atoll_control::{Change, MapTemplate, MapTemplateRef, PublishMapTemplate, Query};
use atoll_store::{BlobId, ReadTransaction, Storage, WriteTx};
use atoll_types::{ApiError, ErrorCode, Timestamp};
use atoll_world::{
    Candidate, CandidateKey, Channel, ChannelChange, Decision, MapAction, MapId, MapMetadata,
    MapRelease, MapReleaseId, MapSource, PlaytestCheck, ReleaseIndex, ReleasePlan, ReleaseProfile,
    ResolvedMap, ValidationEvidence, ValidationProfile, WorldError,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

use super::maps;
use crate::{
    Context, Mutation, Operation, Preview, PrincipalKind, ReadOperation, RegistrationError,
    Registry, Risk, WriteServices, control::boundary, encode,
};

// These errors refer to scoped manifest fields and chunk positions. Never
// expose the underlying filesystem, binary decoder or storage error.
pub(super) fn diagnostic(error: WorldError) -> ApiError {
    let (path, reason) = match error {
        WorldError::Invalid { path, reason } => (path, reason),
        WorldError::Nbt { path, .. } => (path, "Required terrain is missing or unreadable"),
        WorldError::Object { path, .. } => (path, "Required object is missing or damaged"),
        other => return super::diagnostic(other),
    };
    let mut error = ApiError::new(ErrorCode::InvalidInput, reason);
    error.details = json!({"path": path});
    error
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Configure {
    map: MapId,
    #[schemars(with = "Option<String>")]
    expected: Option<BlobId>,
    profile: ValidationProfile,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Submit {
    map: MapId,
    branch: String,
    #[schemars(with = "String")]
    revision: BlobId,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Review {
    key: CandidateKey,
    decision: Decision,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Publish {
    key: CandidateKey,
    #[schemars(with = "String")]
    evidence: BlobId,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct MapRef {
    map: MapId,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ReleaseRef {
    map: MapId,
    release: MapReleaseId,
}

#[derive(Serialize, JsonSchema)]
struct CandidateView {
    candidate: Candidate,
    metadata: MapMetadata,
}

struct Read<I>(PhantomData<fn() -> I>);
struct Write<I>(PhantomData<fn() -> I>);

trait Inspect {
    type Input: DeserializeOwned + JsonSchema + Send + 'static;
    type Output: Serialize + JsonSchema + Send + 'static;

    fn inspect(
        ctx: &Context,
        input: Self::Input,
        tx: &impl ReadTransaction,
    ) -> Result<Self::Output, ApiError>;
}

impl<I: Inspect + 'static> ReadOperation for Read<I>
where
    Self: Operation<Input = I::Input, Output = I::Output>,
{
    async fn execute(&self, ctx: &Context, input: I::Input) -> Result<I::Output, ApiError> {
        let store = ctx.service::<WriteServices>()?.store.clone();
        let ctx = ctx.clone();
        tokio::task::spawn_blocking(move || store.read(|tx| Ok(I::inspect(&ctx, input, tx)))?)
            .await
            .map_err(|_| ApiError::new(ErrorCode::Internal, "Map reader stopped"))?
    }
}

trait Command {
    type Input: DeserializeOwned + Serialize + JsonSchema + Send + 'static;
    type Output: Clone + Serialize + JsonSchema + Send + Sync + 'static;
    fn stage(
        ctx: &Context,
        input: &Self::Input,
        tx: &impl ReadTransaction,
    ) -> Result<ReleasePlan<Self::Output>, ApiError>;
    fn channel(_: &Self::Input) -> Option<&ChannelChange> {
        None
    }
    fn publication(_: &Self::Output) -> Option<&MapRelease> {
        None
    }
}

struct Staged<T>(Result<ReleasePlan<T>, ApiError>);

impl<I: Command + 'static> Mutation for Write<I>
where
    Self: Operation<Input = I::Input, Output = I::Output>,
{
    fn normalized_input(input: &I::Input, _: &Value) -> Result<Value, ApiError> {
        encode(input)
    }

    fn prepare(&self, ctx: &Context, input: &I::Input) -> Result<Context, ApiError> {
        let store = &ctx.service::<WriteServices>()?.store;
        let staged = store.read(|tx| {
            let staged = I::stage(ctx, input, tx);
            if staged.is_ok()
                && let Some(change) = I::channel(input)
            {
                // A channel can select new terrain for several lobby templates.
                // Recheck the affected groups and approvals in the writer.
                let _ = atoll_control::affected_groups(tx, store, &ctx.principal.scope, change);
            }
            Ok(staged)
        })?;
        // A replay can legitimately observe a closed round or moved channel.
        // Defer those errors until the registry has checked its retry receipt.
        if let Err(e) = &staged
            && e.code == ErrorCode::Forbidden
        {
            return Err(e.clone());
        }
        Ok(ctx.clone().with_service(Staged(staged)))
    }

    fn preview(
        &self,
        ctx: &Context,
        input: &I::Input,
        tx: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        let plan;
        let staged = match ctx.service::<Staged<I::Output>>() {
            Ok(staged) => staged.0.as_ref().map_err(ApiError::clone)?,
            Err(_) => {
                plan = I::stage(ctx, input, tx)?;
                &plan
            }
        };
        let observed = staged.check(tx)?;
        let mut impact = staged.impact.clone();
        if let Some(change) = I::channel(input) {
            let groups = atoll_control::affected_groups(
                tx,
                &ctx.service::<WriteServices>()?.store,
                &ctx.principal.scope,
                change,
            )?;
            if matches!(change.channel.as_str(), "prod" | "production")
                || groups.iter().any(|(_, production)| *production)
            {
                impact.approvals.push("ops.production".into());
            }
            let ids: Vec<_> = groups.into_iter().map(|(id, _)| id).collect();
            impact.resources.extend(ids.iter().map(ToString::to_string));
            impact.changes["affected_groups"] = json!(ids);
            impact.recovery.push("Restore a previous channel head with map.channel.rollback. Running generations keep their original worlds.".into());
        }
        Ok(Preview { observed, impact })
    }

    fn apply(&self, ctx: &Context, _: I::Input, tx: &mut WriteTx) -> Result<I::Output, ApiError> {
        let staged = ctx
            .service::<Staged<I::Output>>()?
            .0
            .as_ref()
            .map_err(ApiError::clone)?;
        let output = staged.commit(tx).map_err(diagnostic)?;
        if let Some(release) = I::publication(&output) {
            crate::hooks::events::map_published(
                tx,
                &ctx.principal.scope,
                release.candidate.map,
                release.id,
            )?;
        }
        Ok(output)
    }
}

impl Command for Configure {
    type Input = Self;
    type Output = ReleaseProfile;
    fn stage(
        ctx: &Context,
        input: &Self,
        tx: &impl ReadTransaction,
    ) -> Result<ReleasePlan<ReleaseProfile>, ApiError> {
        let p = &ctx.principal;
        maps(ctx)?
            .configure(
                tx,
                &p.scope,
                &p.id,
                input.map,
                input.expected,
                &input.profile,
            )
            .map_err(diagnostic)
    }
}

impl Command for Submit {
    type Input = Self;
    type Output = Candidate;
    fn stage(
        ctx: &Context,
        input: &Self,
        tx: &impl ReadTransaction,
    ) -> Result<ReleasePlan<Candidate>, ApiError> {
        let p = &ctx.principal;
        maps(ctx)?
            .submit(
                tx,
                &p.scope,
                &p.id,
                input.map,
                &input.branch,
                input.revision,
            )
            .map_err(diagnostic)
    }
}

impl Command for CandidateKey {
    type Input = Self;
    type Output = ValidationEvidence;
    fn stage(
        ctx: &Context,
        input: &Self,
        tx: &impl ReadTransaction,
    ) -> Result<ReleasePlan<ValidationEvidence>, ApiError> {
        let p = &ctx.principal;
        maps(ctx)?
            .validate_candidate(tx, &p.scope, &p.id, *input)
            .map_err(diagnostic)
    }
}

impl Command for Review {
    type Input = Self;
    type Output = Candidate;
    fn stage(
        ctx: &Context,
        input: &Self,
        tx: &impl ReadTransaction,
    ) -> Result<ReleasePlan<Candidate>, ApiError> {
        let p = &ctx.principal;
        if p.kind() != PrincipalKind::Staff {
            return Err(ApiError::new(ErrorCode::Forbidden, "Staff review required").with_guidance("Only a staff session can record a map review. Ask a staff member with the review capability."));
        }
        maps(ctx)?
            .review(tx, &p.scope, &p.id, input.key, input.decision)
            .map_err(diagnostic)
    }
}

impl Command for Publish {
    type Input = Self;
    type Output = MapRelease;
    fn publication(output: &MapRelease) -> Option<&MapRelease> {
        Some(output)
    }
    fn stage(
        ctx: &Context,
        input: &Self,
        tx: &impl ReadTransaction,
    ) -> Result<ReleasePlan<MapRelease>, ApiError> {
        let p = &ctx.principal;
        maps(ctx)?
            .publish(tx, &p.scope, &p.id, input.key, input.evidence)
            .map_err(diagnostic)
    }
}

struct Switch<const ROLLBACK: bool>;
impl<const ROLLBACK: bool> Command for Switch<ROLLBACK> {
    type Input = ChannelChange;
    type Output = Channel;
    fn stage(
        ctx: &Context,
        input: &ChannelChange,
        tx: &impl ReadTransaction,
    ) -> Result<ReleasePlan<Channel>, ApiError> {
        let p = &ctx.principal;
        maps(ctx)?
            .move_channel(tx, &p.scope, &p.id, input, ROLLBACK)
            .map_err(diagnostic)
    }
    fn channel(input: &ChannelChange) -> Option<&ChannelChange> {
        Some(input)
    }
}

impl Inspect for MapRef {
    type Input = Self;
    type Output = ReleaseIndex;
    fn inspect(
        ctx: &Context,
        input: Self,
        tx: &impl ReadTransaction,
    ) -> Result<ReleaseIndex, ApiError> {
        let p = &ctx.principal;
        Ok(maps(ctx)?.release_index(tx, &p.scope, &p.id, input.map)?)
    }
}

impl Inspect for ReleaseRef {
    type Input = Self;
    type Output = MapRelease;
    fn inspect(
        ctx: &Context,
        input: Self,
        tx: &impl ReadTransaction,
    ) -> Result<MapRelease, ApiError> {
        let p = &ctx.principal;
        Ok(maps(ctx)?.map_release(tx, &p.scope, &p.id, input.map, input.release)?)
    }
}

impl Inspect for CandidateKey {
    type Input = Self;
    type Output = CandidateView;
    fn inspect(
        ctx: &Context,
        key: Self,
        tx: &impl ReadTransaction,
    ) -> Result<CandidateView, ApiError> {
        let p = &ctx.principal;
        let (candidate, metadata) = maps(ctx)?.candidate_view(tx, &p.scope, &p.id, key)?;
        Ok(CandidateView {
            candidate,
            metadata,
        })
    }
}

struct Playtest;
impl Inspect for Playtest {
    type Input = CandidateKey;
    type Output = PlaytestCheck;
    fn inspect(
        ctx: &Context,
        key: CandidateKey,
        _: &impl ReadTransaction,
    ) -> Result<PlaytestCheck, ApiError> {
        let p = &ctx.principal;
        p.authorize("maps.read", None)?;
        maps(ctx)?
            .check_playtest(&p.scope, &p.id, key)
            .map_err(diagnostic)
    }
}

fn authorize_sources(
    ctx: &Context,
    tx: &impl ReadTransaction,
    sources: &[MapSource],
    action: MapAction,
) -> Result<(), ApiError> {
    let p = &ctx.principal;
    let maps = maps(ctx)?;
    for source in sources {
        source.authorize(&maps, tx, &p.scope, &p.id, action)?;
    }
    Ok(())
}

impl Inspect for MapTemplateRef {
    type Input = Self;
    type Output = MapTemplate;
    fn inspect(
        ctx: &Context,
        input: Self,
        tx: &impl ReadTransaction,
    ) -> Result<MapTemplate, ApiError> {
        ctx.principal.authorize("maps.read", None)?;
        let template = input.query(tx, boundary(ctx)?)?;
        authorize_sources(ctx, tx, &template.sources, MapAction::Read)?;
        Ok(template)
    }
}

struct Resolve;
impl Inspect for Resolve {
    type Input = MapTemplateRef;
    type Output = ResolvedMap;
    fn inspect(
        ctx: &Context,
        input: MapTemplateRef,
        tx: &impl ReadTransaction,
    ) -> Result<ResolvedMap, ApiError> {
        ctx.principal.authorize("maps.read", None)?;
        let scope = boundary(ctx)?;
        let template = input.query(tx, scope)?;
        authorize_sources(ctx, tx, &template.sources, MapAction::Read)?;
        input.resolve(tx, &ctx.service::<WriteServices>()?.store, scope)
    }
}

struct Template;
struct TemplateDecision(OnceLock<atoll_control::Prepared<MapTemplate>>);

impl Operation for Template {
    type Input = PublishMapTemplate;
    type Output = MapTemplate;
    const NAME: &'static str = "map.template.publish";
    const CAPABILITY: &'static str = "network.write";
    const SUMMARY: &'static str =
        "Publish a template revision with reviewed map releases or channels";
    const DESCRIPTION: &'static str = "Requires maps.release for every selector. The roster and selectors are frozen. New allocations resolve channels independently.";
    const RISK: Risk = Risk::Write;
    const IDEMPOTENT: bool = false;
}

impl Mutation for Template {
    fn review_rules(
        ctx: &Context,
        input: &Self::Input,
        tx: &impl ReadTransaction,
    ) -> Result<crate::ReviewRules, ApiError> {
        let mut related_grants = vec!["maps.release".into()];
        if !input.secret_grants(tx, boundary(ctx)?)?.is_empty() {
            related_grants.push("secrets.manage".into());
        }
        Ok(crate::ReviewRules {
            related_grants,
            ..Default::default()
        })
    }

    fn prepare(&self, ctx: &Context, input: &Self::Input) -> Result<Context, ApiError> {
        ctx.principal.authorize("maps.release", None)?;
        let store = &ctx.service::<WriteServices>()?.store;
        let scope = boundary(ctx)?;
        store.read(|tx| {
            authorize_sources(ctx, tx, &input.sources, MapAction::Release)?;
            if !input.secret_grants(tx, scope)?.is_empty() {
                ctx.principal.authorize("secrets.manage", None)?;
            }
            Ok(())
        })?;
        input.prepare_apply(store, scope);
        Ok(ctx.clone().with_service(TemplateDecision(OnceLock::new())))
    }

    fn preview(
        &self,
        ctx: &Context,
        input: &Self::Input,
        tx: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        ctx.principal.authorize("maps.release", None)?;
        let grants_secrets = !input.secret_grants(tx, boundary(ctx)?)?.is_empty();
        if grants_secrets {
            ctx.principal.authorize("secrets.manage", None)?;
        }
        authorize_sources(ctx, tx, &input.sources, MapAction::Release)?;
        let decision = input.preview(
            tx,
            &ctx.service::<WriteServices>()?.store,
            boundary(ctx)?,
            Timestamp::now(),
        )?;
        let mut preview = Preview {
            impact: decision.impact.clone(),
            observed: decision.observed.clone(),
        };
        if input.component() || grants_secrets {
            let consent = crate::control::component_consent(ctx);
            preview.impact.approvals.extend(consent);
        }
        if let Ok(staging) = ctx.service::<TemplateDecision>() {
            staging.0.set(decision).map_err(|_| {
                ApiError::new(ErrorCode::Internal, "Repeated map template decision")
            })?;
        }
        Ok(preview)
    }

    fn apply(
        &self,
        ctx: &Context,
        input: Self::Input,
        tx: &mut WriteTx,
    ) -> Result<MapTemplate, ApiError> {
        if input.component() || !input.secret_grants(tx, boundary(ctx)?)?.is_empty() {
            crate::support::person_applies(ctx)?;
        }
        ctx.service::<TemplateDecision>()?
            .0
            .get()
            .ok_or_else(|| ApiError::new(ErrorCode::Internal, "Missing map template decision"))?
            .commit(tx)
    }
}

macro_rules! contracts {
    ($($handler:ident, $register:ident, $domain:ident, $risk:ident {
        $($input:ty => $name:literal, $grant:literal, $summary:literal;)*
    })*) => {
        $($(
            impl Operation for $handler<$input> {
                type Input = <$input as $domain>::Input;
                type Output = <$input as $domain>::Output;
                const NAME: &'static str = concat!("map.", $name);
                const CAPABILITY: &'static str = $grant;
                const SUMMARY: &'static str = $summary;
                const DESCRIPTION: &'static str = $summary;
                const RISK: Risk = Risk::$risk;
                const IDEMPOTENT: bool = matches!(Self::RISK, Risk::Read);
            }
        )*)*
        pub(super) fn register(registry: &mut Registry) -> Result<(), RegistrationError> {
            registry.register_mutation(Template)?;
            $($(registry.$register($handler::<$input>(PhantomData))?;)*)*
            Ok(())
        }
    };
}

contracts! {
    Read, register_read, Inspect, Read {
        MapRef => "release.list", "maps.read", "Inspect current review rounds, target, releases and channel generations";
        ReleaseRef => "release.get", "maps.read", "Read a retained map publication, validation inputs and approvals";
        CandidateKey => "candidate.get", "maps.read", "Read frozen candidate metadata by submission and manifest digest";
        Playtest => "candidate.playtest", "maps.release", "Verify spawn terrain and rehearse a private restore of the frozen candidate, then discard the copy";
        MapTemplateRef => "template.get", "network.read", "Read immutable map selectors and roster with map read access";
        Resolve => "template.resolve", "network.read", "Preview the compatible release that a new allocation would pin";
    }
    Write, register_mutation, Command, Write {
        Configure => "release.configure", "maps.release", "Set runtime and game validation inputs and invalidate outstanding approvals";
        Submit => "candidate.submit", "maps.write", "Freeze the observed branch revision for a new review round";
        CandidateKey => "candidate.validate", "maps.write", "Validate the frozen world against the configured runtime and game contract";
        Review => "candidate.review", "maps.release", "Record a staff decision on the exact frozen revision";
        Publish => "release.publish", "maps.release", "Publish a verified candidate with its approval and validation evidence";
        Switch<false> => "channel.promote", "maps.release", "Switch a channel to a retained release for future allocations";
        Switch<true> => "channel.rollback", "maps.release", "Restore an earlier channel release without changing running worlds";
    }
}
