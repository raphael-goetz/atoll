//! The transaction driver takes its identity from the selected registry entry.
//! Compiled handlers keep their typed inputs and opt-in storage policies.

use atoll_store::{View, WriteTx};
use atoll_types::{ApiError, Impact, Risk};
use serde::Serialize;
use serde_json::Value;

use super::{Context, Mutation, Preview, Response, ReviewRules};

#[derive(Clone, Copy)]
pub(crate) struct Identity<'a> {
    pub name: &'a str,
    pub version: u32,
    pub capability: &'a str,
    pub risk: Risk,
    pub private_review: bool,
}

pub(crate) trait Action {
    type Input;
    type Output: Serialize;

    const CHECK_BEFORE_PREPARE: bool = false;
    const SENSITIVE_INPUT: bool = false;
    const KEYED_FINGERPRINT: bool = false;
    const ONE_TIME_OUTPUT: bool = false;
    const HUMAN_CONFIRMATION: bool = false;
    const PRIVATE_EVENTS: bool = false;
    const DOMAIN_EVENT_ONLY: bool = false;
    const REPORTED: &'static [&'static str] = &[];

    fn identity(&self) -> Identity<'_>;
    fn normalized_input(&self, input: &Self::Input, wire: &Value) -> Response;
    fn rules(
        &self,
        ctx: &Context,
        input: &Self::Input,
        state: View<'_>,
    ) -> Result<ReviewRules, ApiError>;
    fn inspect(
        &self,
        ctx: &Context,
        input: &Self::Input,
        state: View<'_>,
    ) -> Result<Preview, ApiError>;
    fn apply(
        &self,
        ctx: &Context,
        input: Self::Input,
        tx: &mut WriteTx,
    ) -> Result<Self::Output, ApiError>;
    fn target(&self, output: &Self::Output, impact: &Impact) -> String;

    fn authorize(&self, _: &Context, _: &Self::Input, _: &WriteTx) -> Result<(), ApiError> {
        Ok(())
    }
    fn prepare(&self, ctx: &Context, _: &Self::Input) -> Result<Context, ApiError> {
        Ok(ctx.clone())
    }
    fn committed(&self, _: &Context) {}
    fn receipt(output: &Value) -> Value {
        output.clone()
    }
    fn replay(_: &Context, _: &Self::Input, _: &WriteTx, receipt: Value) -> Response {
        Ok(receipt)
    }
}

impl<O: Mutation> Action for O {
    type Input = O::Input;
    type Output = O::Output;
    const CHECK_BEFORE_PREPARE: bool = <O as Mutation>::CHECK_BEFORE_PREPARE;
    const SENSITIVE_INPUT: bool = <O as Mutation>::SENSITIVE_INPUT;
    const KEYED_FINGERPRINT: bool = <O as Mutation>::KEYED_FINGERPRINT;
    const ONE_TIME_OUTPUT: bool = <O as Mutation>::ONE_TIME_OUTPUT;
    const HUMAN_CONFIRMATION: bool = <O as Mutation>::HUMAN_CONFIRMATION;
    const PRIVATE_EVENTS: bool = <O as Mutation>::PRIVATE_EVENTS;
    const DOMAIN_EVENT_ONLY: bool = <O as Mutation>::DOMAIN_EVENT_ONLY;
    const REPORTED: &'static [&'static str] = <O as Mutation>::REPORTED;

    fn identity(&self) -> Identity<'_> {
        Identity {
            name: O::NAME,
            version: O::VERSION,
            capability: O::CAPABILITY,
            risk: O::RISK,
            private_review: O::PRIVATE_REVIEW,
        }
    }

    fn normalized_input(&self, input: &Self::Input, wire: &Value) -> Response {
        <O as Mutation>::normalized_input(input, wire)
    }

    fn rules(
        &self,
        ctx: &Context,
        input: &Self::Input,
        state: View<'_>,
    ) -> Result<ReviewRules, ApiError> {
        O::review_rules(ctx, input, &state)
    }

    fn inspect(
        &self,
        ctx: &Context,
        input: &Self::Input,
        state: View<'_>,
    ) -> Result<Preview, ApiError> {
        super::inspect(self, ctx, input, &state)
    }

    fn prepare(&self, ctx: &Context, input: &Self::Input) -> Result<Context, ApiError> {
        Mutation::prepare(self, ctx, input)
    }

    fn apply(
        &self,
        ctx: &Context,
        input: Self::Input,
        tx: &mut WriteTx,
    ) -> Result<Self::Output, ApiError> {
        Mutation::apply(self, ctx, input, tx)
    }

    fn target(&self, output: &Self::Output, impact: &Impact) -> String {
        O::audit_target(output, impact)
    }

    fn committed(&self, ctx: &Context) {
        Mutation::committed(self, ctx);
    }

    fn receipt(output: &Value) -> Value {
        <O as Mutation>::receipt(output)
    }

    fn replay(ctx: &Context, input: &Self::Input, tx: &WriteTx, receipt: Value) -> Response {
        <O as Mutation>::replay(ctx, input, tx, receipt)
    }
}
