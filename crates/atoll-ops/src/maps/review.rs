//! Live authorization for review data and pinned map comparisons.
use atoll_store::{ReadTransaction, Storage, WriteTx};
use atoll_types::{ApiError, ErrorCode};
use atoll_world::{Compare, Comparison, ReviewAction, ReviewEdit, ReviewTarget, ReviewThread};
use serde_json::json;

use super::maps;
use crate::{
    Context, Impact, Mutation, Operation, Preview, ReadOperation, RegistrationError, Registry,
    Risk, WriteServices, encode,
};

struct CompareMaps;
struct ReadThreads;
struct Comment;

fn stopped(_: tokio::task::JoinError) -> ApiError {
    ApiError::new(ErrorCode::Internal, "Map review worker stopped")
}

impl Operation for CompareMaps {
    type Input = Compare;
    type Output = Comparison;
    const NAME: &'static str = "map.compare";
    const SUMMARY: &'static str =
        "Compare a map revision with its parent or another branch revision";
    const DESCRIPTION: &'static str = "Counts cover this page. Continue with next until null. Positions sample up to 32 blocks per category and chunk.";
    const CAPABILITY: &'static str = "maps.read";
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for CompareMaps {
    async fn execute(&self, ctx: &Context, input: Compare) -> Result<Comparison, ApiError> {
        let maps = maps(ctx)?;
        let p = ctx.principal.clone();
        tokio::task::spawn_blocking(move || Ok(maps.compare(&p.scope, &p.id, input)?))
            .await
            .map_err(stopped)?
    }
}

impl Operation for ReadThreads {
    type Input = ReviewTarget;
    type Output = Vec<ReviewThread>;
    const NAME: &'static str = "map.comments";
    const SUMMARY: &'static str = "Read review threads at positions in a map revision";
    const DESCRIPTION: &'static str = "Includes resolved conversations. Requires current access to the pinned branch and revision.";
    const CAPABILITY: &'static str = "maps.read";
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for ReadThreads {
    async fn execute(
        &self,
        ctx: &Context,
        input: ReviewTarget,
    ) -> Result<Vec<ReviewThread>, ApiError> {
        let maps = maps(ctx)?;
        let store = ctx.service::<WriteServices>()?.store.clone();
        let p = ctx.principal.clone();
        tokio::task::spawn_blocking(move || {
            Ok(store.read(|tx| Ok(maps.threads(tx, &p.scope, &p.id, &input)?))?)
        })
        .await
        .map_err(stopped)?
    }
}

#[derive(serde::Serialize, schemars::JsonSchema)]
struct CommentReceipt {
    id: atoll_world::MapId,
    thread: u32,
}

impl Operation for Comment {
    type Input = ReviewEdit;
    type Output = CommentReceipt;
    const NAME: &'static str = "map.comment";
    const SUMMARY: &'static str = "Start, reply to or resolve a revision review thread";
    const DESCRIPTION: &'static str =
        "Requires map read and review access. Discussion is separate from the gameplay artifact.";
    const CAPABILITY: &'static str = "maps.release";
    const RISK: Risk = Risk::Write;
    const IDEMPOTENT: bool = false;
}

impl Mutation for Comment {
    const PRIVATE_EVENTS: bool = true;
    const SENSITIVE_INPUT: bool = true;

    fn related_grants(_: &ReviewEdit, _: &impl ReadTransaction) -> Result<Vec<String>, ApiError> {
        Ok(vec!["maps.read".into()])
    }

    fn prepare(&self, ctx: &Context, input: &ReviewEdit) -> Result<Context, ApiError> {
        ctx.principal.authorize("maps.read", None)?;
        let maps = maps(ctx)?;
        let p = &ctx.principal;
        ctx.service::<WriteServices>()?
            .store
            .read(|tx| Ok(maps.authorize_review(tx, &p.scope, &p.id, &input.target)?))?;
        Ok(ctx.clone())
    }

    fn preview(
        &self,
        ctx: &Context,
        input: &ReviewEdit,
        tx: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        let p = &ctx.principal;
        p.authorize("maps.read", None)?;
        let observed = input.observe(&maps(ctx)?, tx, &p.scope, &p.id)?;
        let action = match input.change {
            ReviewAction::Start { .. } => "start",
            ReviewAction::Reply { .. } => "reply",
            ReviewAction::Resolve { .. } => "resolve",
        };
        Ok(Preview {
            observed: encode(observed)?,
            impact: Impact {
                changes: json!({"action":action,"revision":input.target.revision}),
                resources: vec![input.target.map.to_string()],
                ..Impact::default()
            },
        })
    }

    fn apply(
        &self,
        ctx: &Context,
        input: ReviewEdit,
        tx: &mut WriteTx,
    ) -> Result<CommentReceipt, ApiError> {
        let p = &ctx.principal;
        Ok(CommentReceipt {
            id: input.target.map,
            thread: input.commit(&maps(ctx)?, tx, &p.scope, &p.id)?,
        })
    }

    fn audit_target(output: &CommentReceipt, _: &Impact) -> String {
        output.id.to_string()
    }
}

pub(super) fn register(registry: &mut Registry) -> Result<(), RegistrationError> {
    registry.register_read(CompareMaps)?;
    registry.register_read(ReadThreads)?;
    registry.register_mutation(Comment)
}
