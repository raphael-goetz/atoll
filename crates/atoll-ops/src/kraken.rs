//! Registry wiring for Kraken. Authority always comes from the authenticated
//! context. The domain owns version checks, projection, review and publication.

use std::{marker::PhantomData, sync::OnceLock};

use atoll_kraken::{
    Kraken,
    distribution::Grant,
    operations::{self as cms, Actor, Change, Prepared, Query},
};
use atoll_store::{ReadTransaction, Storage, WriteTx};
use atoll_types::{ApiError, ErrorCode};
use serde_json::Value;

use crate::{
    Context, Mutation, Operation, Preview, PrincipalKind, ReadOperation, RegistrationError,
    Registry, Risk, WriteServices,
};

const READ: &str = "content.read";
const EDIT: &str = "cms.write";
const REVIEW: &str = "cms.review";
const PUBLISH: &str = "content.publish";

fn denied() -> ApiError {
    ApiError::new(
        ErrorCode::Forbidden,
        "Kraken requires an authorized network scope",
    )
}

fn service(ctx: &Context) -> Result<Kraken, ApiError> {
    let principal = &ctx.principal;
    if !matches!(
        principal.kind(),
        PrincipalKind::Agent | PrincipalKind::Staff | PrincipalKind::Api
    ) {
        return Err(denied());
    }
    let network = principal
        .scope
        .strip_prefix("network:")
        .ok_or_else(denied)?
        .parse()
        .map_err(|_| denied())?;
    Ok(Kraken::new(
        ctx.service::<WriteServices>()?.store.clone(),
        network,
    ))
}

fn actor(ctx: &Context) -> Result<Actor, ApiError> {
    if ctx.service::<Grant>().is_ok() || !ctx.principal.allows(READ) {
        return Err(denied());
    }
    let p = &ctx.principal;
    Ok(Actor {
        account: p.id.parse().map_err(|_| denied())?,
        // Standalone MCP also accepts an API token. Never let a delegated
        // credential inherit the issuer's personal draft or solo review path.
        agent: if matches!(p.kind(), PrincipalKind::Agent | PrincipalKind::Api) {
            Some(p.credential().ok_or_else(denied)?)
        } else {
            None
        },
        staff: p.kind() == PrincipalKind::Staff,
    })
}

struct Read<I>(PhantomData<fn() -> I>);
struct Write<I>(PhantomData<fn() -> I>);

impl<I: Query> ReadOperation for Read<I>
where
    Self: Operation<Input = I, Output = I::Output>,
{
    async fn execute(&self, ctx: &Context, input: I) -> Result<I::Output, ApiError> {
        let cms = service(ctx)?;
        let store = ctx.service::<WriteServices>()?.store.clone();
        let projection = ctx.service::<Grant>().ok().cloned();
        tokio::task::spawn_blocking(move || {
            store
                .read(|tx| Ok(input.query(tx, &cms, projection.as_ref())?))
                .map_err(Into::into)
        })
        .await
        .map_err(|_| ApiError::new(ErrorCode::Internal, "Kraken reader stopped"))?
    }
}

// Use the exact state rechecked under the writer. New IDs and decision
// timestamps must not be generated a second time after consent is verified.
struct Decision<T>(OnceLock<Prepared<T>>);

impl<I: Change> Mutation for Write<I>
where
    Self: Operation<Input = I, Output = I::Output>,
{
    fn normalized_input(input: &I, _: &Value) -> Result<Value, ApiError> {
        crate::encode(input)
    }
    fn related_grants(_: &I, _: &impl ReadTransaction) -> Result<Vec<String>, ApiError> {
        Ok(vec![READ.into()])
    }
    fn prepare(&self, ctx: &Context, _: &I) -> Result<Context, ApiError> {
        // Also protect the receipt fast path from a subsequently restricted view.
        actor(ctx)?;
        Ok(ctx
            .clone()
            .with_service(Decision::<I::Output>(OnceLock::new())))
    }
    fn preview(
        &self,
        ctx: &Context,
        input: &I,
        tx: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        let prepared = input.preview(tx, &service(ctx)?, actor(ctx)?)?;
        let preview = Preview {
            observed: prepared.observed.clone(),
            impact: prepared.impact.clone(),
        };
        if let Ok(decision) = ctx.service::<Decision<I::Output>>() {
            decision
                .0
                .set(prepared)
                .map_err(|_| ApiError::new(ErrorCode::Internal, "Repeated Kraken preview"))?;
        }
        Ok(preview)
    }
    fn apply(&self, ctx: &Context, _: I, tx: &mut WriteTx) -> Result<I::Output, ApiError> {
        ctx.service::<Decision<I::Output>>()?
            .0
            .get()
            .ok_or_else(|| ApiError::new(ErrorCode::Internal, "Missing Kraken preview"))?
            .commit(tx)
    }
}

macro_rules! contracts {
    ($($handler:ident, $register:ident, $domain:ident, $risk:ident {
        $($input:ident => $name:literal, $capability:ident, $summary:literal;)*
    })*) => {
        $($(
            impl Operation for $handler<cms::$input> {
                type Input = cms::$input;
                type Output = <cms::$input as $domain>::Output;
                const NAME: &'static str = concat!("kraken.", $name);
                const CAPABILITY: &'static str = $capability;
                const SUMMARY: &'static str = $summary;
                const DESCRIPTION: &'static str = $summary;
                const RISK: Risk = Risk::$risk;
                const IDEMPOTENT: bool = matches!(Self::RISK, Risk::Read);
            }
        )*)*
        pub(super) fn register(registry:&mut Registry)->Result<(),RegistrationError>{
            $($(registry.$register($handler::<cms::$input>(PhantomData))?;)*)*
            Ok(())
        }
    };
}

contracts! {
    Read, register_read, Query, Read {
        ListSchemas => "schema.list", READ, "List schema IDs and versions in this network";
        GetSchema => "schema.get", READ, "Read an exact validation schema and editor metadata";
        DescribeSchema => "schema.describe", READ, "Describe editor fields, bindings, migrations and typed references";
        Search => "entry.search", READ, "Search visible entries by type, key, text and referenced ID";
        GetEntry => "entry.get", READ, "Read a visible entry by ID and optional exact revision";
        History => "entry.history", READ, "List an entry's revisions, newest first";
        GetDraft => "draft.get", READ, "Inspect attribution, assumptions, questions, target and review status";
        DraftEntry => "draft.entry", READ, "Inspect an entry and its dependencies in a proposed change";
        DraftDiff => "draft.diff", READ, "Page through changed keys, field paths and revision digests";
        PreviewDraft => "draft.preview", READ, "Render a proposed presentation for one locale and sample bindings";
        Submission => "draft.validate", READ, "Validate the draft graph, target and retained build outputs";
        Reviews => "review.list", READ, "Read comments and decisions across review rounds";
        GetRelease => "release.get", READ, "Read the authorized manifest of an immutable release";
    }
    Write, register_mutation, Change, Write {
        InstallBuiltins => "schema.install_builtins", REVIEW, "Install the five default presentation schemas as staff";
        CreateDraft => "draft.create", EDIT, "Open an attributed draft with optional source, assumptions and questions";
        AddEntry => "draft.add", EDIT, "Stage a new entry against a registered schema and return its ID";
        PatchDraft => "draft.patch", EDIT, "Set or remove fields by JSON Pointer and validate the resulting draft";
        RenameEntry => "draft.rename", EDIT, "Stage a key change while preserving the content ID";
        Tombstone => "draft.tombstone", EDIT, "Propose permanent retirement for confirmed publication";
        DiscardDraft => "draft.discard", EDIT, "Close your draft and retain the audit history";
        Restore => "entry.restore", EDIT, "Stage a prior payload as a forward revision in your draft";
        Submission => "review.request", EDIT, "Freeze the exact draft, dependencies and environment for review";
        Comment => "review.comment", REVIEW, "Append discussion on the current candidate without voting";
        Approve => "review.approve", REVIEW, "Record a staff vote on an exact submission";
        RequestChanges => "review.request_changes", REVIEW, "Block the submitted candidate and explain the required changes";
        Publish => "release.publish", PUBLISH, "Publish the approved candidate as staff with human confirmation for production or retirement";
        Promote => "release.promote", PUBLISH, "Submit a locked transfer for destination review as staff with confirmation for production";
    }
}
