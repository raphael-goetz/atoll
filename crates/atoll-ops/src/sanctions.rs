//! Typed sanction operations. The trusted network and requester come from
//! authentication. The reviewer is available only after consent verification.

use std::marker::PhantomData;

use atoll_moderation::decisions::{self, Assessment, Change, Confirmation};
use atoll_store::{ReadTransaction, Storage, WriteTx};
use atoll_types::{
    AccountId, ApiError, ErrorCode, NetworkId, Timestamp,
    moderation::{PolicyDecision, SanctionId},
    players::PlayerRef,
    sanctions::{
        Details, Explain, Issue, List, PreviewPolicy, Receipt, Reduce, Revoke, SanctionPage, Search,
    },
};
use schemars::JsonSchema;
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

use crate::{
    Context, Impact, Mutation, Operation, Preview, PrincipalKind, ReadOperation, RegistrationError,
    Registry, ReviewRules, Risk, WriteServices, context::needs_network, encode,
    mutation::VerifiedReview,
};

const PERMANENT: &str = "moderation.permanent";

fn denied() -> ApiError {
    ApiError::new(ErrorCode::Forbidden, "Insufficient sanction authority")
}

fn identity(ctx: &Context) -> Result<(NetworkId, AccountId), ApiError> {
    let principal = &ctx.principal;
    if !matches!(
        principal.kind(),
        PrincipalKind::Staff | PrincipalKind::Agent | PrincipalKind::Api
    ) {
        return Err(denied());
    }
    let network = principal
        .scope
        .strip_prefix("network:")
        .and_then(|id| id.parse().ok())
        .ok_or_else(|| needs_network(denied(), principal))?;
    Ok((network, principal.id.parse().map_err(|_| denied())?))
}

// Even malformed or rejected requests must not put arbitrary text in audit.
pub(super) fn audit_target(name: &str, input: &Value) -> Option<String> {
    let id = match name {
        "sanction.explain" | "sanction.revoke" | "sanction.reduce" => input
            .get("id")?
            .as_str()?
            .parse::<SanctionId>()
            .ok()?
            .to_string(),
        "sanction.list" | "sanction.issue" | "sanction.preview" => {
            let input = if name == "sanction.preview" {
                input.get("context")?
            } else {
                input
            };
            input
                .get("subject")?
                .as_str()?
                .parse::<PlayerRef>()
                .ok()?
                .to_string()
        }
        "sanction.search" => input
            .get("case_id")?
            .as_str()?
            .parse::<atoll_types::CaseId>()
            .ok()?
            .to_string(),
        _ => return None,
    };
    Some(blake3::hash(id.as_bytes()).to_hex().to_string())
}

trait Proposal: Serialize + DeserializeOwned + JsonSchema + Send + 'static {
    const NAME: &'static str;
    const SUMMARY: &'static str;
    fn change(&self) -> Change<'_>;
}

macro_rules! proposal {
    ($name:ident, $operation:literal, $summary:literal) => {
        impl Proposal for $name {
            const NAME: &'static str = $operation;
            const SUMMARY: &'static str = $summary;
            fn change(&self) -> Change<'_> {
                Change::$name(self)
            }
        }
    };
}

proposal!(
    Issue,
    "sanction.issue",
    "Warn, kick, mute, ban or confine a player after staff confirmation"
);
proposal!(
    Revoke,
    "sanction.revoke",
    "Withdraw a sanction after independent staff review"
);
proposal!(
    Reduce,
    "sanction.reduce",
    "Shorten a restriction after independent staff review"
);

struct Decide<I>(PhantomData<fn() -> I>);

impl<I: Proposal> Operation for Decide<I> {
    type Input = I;
    type Output = Receipt;
    const NAME: &'static str = I::NAME;
    const SUMMARY: &'static str = I::SUMMARY;
    const DESCRIPTION: &'static str = "Supply the current subject revision and exact effects in network scope. Apply requires a staff-confirmed plan. Only a reviewer independent of the original decision can confirm a reduction or revocation.";
    const RISK: Risk = Risk::Write;
    const CAPABILITY: &'static str = "moderation.sanction";
    const IDEMPOTENT: bool = true;
}

fn inspect(
    ctx: &Context,
    input: &impl Proposal,
    tx: &impl ReadTransaction,
) -> Result<Assessment, ApiError> {
    let (network, actor) = identity(ctx)?;
    let assessment = decisions::inspect(tx, network, actor, input.change(), Timestamp::now())?;
    if assessment.permanent && !ctx.principal.allows(PERMANENT) {
        return Err(denied());
    }
    Ok(assessment)
}

impl<I: Proposal> Mutation for Decide<I> {
    const HUMAN_CONFIRMATION: bool = true;

    fn normalized_input(input: &I, _: &Value) -> Result<Value, ApiError> {
        encode(input)
    }

    fn review_rules(
        ctx: &Context,
        input: &I,
        tx: &impl ReadTransaction,
    ) -> Result<ReviewRules, ApiError> {
        let assessment = inspect(ctx, input, tx)?;
        Ok(ReviewRules {
            related_grants: if assessment.permanent {
                vec![PERMANENT.into()]
            } else {
                vec![]
            },
            excluded_reviewers: assessment
                .excluded_reviewers
                .iter()
                .map(ToString::to_string)
                .collect(),
        })
    }

    fn preview(
        &self,
        ctx: &Context,
        input: &I,
        tx: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        let assessment = inspect(ctx, input, tx)?;
        let mut warnings = vec![];
        if assessment.permanent {
            warnings.push("Both parties need the permanent sanction grant.".into());
        }
        if !assessment.excluded_reviewers.is_empty() {
            warnings.push("An independent staff reviewer must confirm this change.".into());
        }
        let additional = match input.change() {
            Change::Issue(i) => i.address.is_some(),
            _ => assessment
                .before
                .as_ref()
                .is_some_and(|terms| terms.address.is_some()),
        };
        if additional {
            warnings.push("This address selector can affect other players. Bound staff characters are exempt from indirect matches.".into());
        }
        Ok(Preview {
            observed: json!([assessment.policy_revision, assessment.excluded_reviewers]),
            impact: Impact {
                changes: json!({"before": assessment.before, "proposal": input, "policy_revision":assessment.policy_revision}),
                resources: vec![input.change().subject().to_string()],
                affected_players: (!additional).then_some(1),
                warnings,
                recovery: vec![
                    "Review a separate corrective decision. History is preserved.".into(),
                ],
                ..Impact::default()
            },
        })
    }

    fn apply(&self, ctx: &Context, input: I, tx: &mut WriteTx) -> Result<Receipt, ApiError> {
        let (network, requester) = identity(ctx)?;
        let verified = ctx.service::<VerifiedReview>()?;
        let confirmation = Confirmation {
            requester,
            reviewer: verified.reviewer.parse().map_err(|_| denied())?,
            permanent: verified.grants.iter().any(|g| g == PERMANENT),
        };
        let now = Timestamp::now();
        let change = input.change();
        let receipt = decisions::commit(tx, network, confirmation, change, now)?;
        crate::hooks::events::sanction_decided(tx, network, receipt.id, change, now)?;
        Ok(receipt)
    }

    fn audit_target(output: &Receipt, _: &Impact) -> String {
        blake3::hash(output.id.to_string().as_bytes())
            .to_hex()
            .to_string()
    }
}

macro_rules! query {
    ($name:ident, $input:ty, $output:ty, $method:ident, $operation:literal, $summary:literal) => {
        struct $name;

        impl Operation for $name {
            type Input = $input;
            type Output = $output;
            const NAME: &'static str = $operation;
            const SUMMARY: &'static str = $summary;
            const DESCRIPTION: &'static str = $summary;
            const RISK: Risk = Risk::Read;
            const CAPABILITY: &'static str = "moderation.read";
            const IDEMPOTENT: bool = true;
        }

        impl ReadOperation for $name {
            async fn execute(&self, ctx: &Context, input: $input) -> Result<$output, ApiError> {
                let (network, _) = identity(ctx)?;
                let store = ctx.service::<WriteServices>()?.store.clone();
                tokio::task::spawn_blocking(move || {
                    store
                        .read(|tx| Ok(decisions::$method(tx, network, input)?))
                        .map_err(ApiError::from)
                })
                .await
                .map_err(|_| ApiError::new(ErrorCode::Internal, "Sanction worker stopped"))?
            }
        }
    };
}

query!(
    History,
    List,
    SanctionPage,
    list,
    "sanction.list",
    "Read a player's sanction history and revision"
);
query!(
    Find,
    Search,
    SanctionPage,
    search,
    "sanction.search",
    "Search network decisions by case, issuer, scope and effective time"
);
query!(
    ExplainDecision,
    Explain,
    Details,
    explain,
    "sanction.explain",
    "Inspect original terms, reviews and current restrictions"
);
query!(
    Simulate,
    PreviewPolicy,
    PolicyDecision,
    preview,
    "sanction.preview",
    "Evaluate the final action without consuming a kick or warning"
);

pub(super) fn register(registry: &mut Registry) -> Result<(), RegistrationError> {
    registry.register_mutation(Decide::<Issue>(PhantomData))?;
    registry.register_mutation(Decide::<Revoke>(PhantomData))?;
    registry.register_mutation(Decide::<Reduce>(PhantomData))?;
    registry.register_read(History)?;
    registry.register_read(Find)?;
    registry.register_read(ExplainDecision)?;
    registry.register_read(Simulate)
}
