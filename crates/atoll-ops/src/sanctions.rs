//! Typed sanction operations. The trusted network and requester come from
//! authentication. The reviewer is available only after consent verification.

use std::marker::PhantomData;

use std::sync::Arc;

use atoll_moderation::{
    cases,
    decisions::{self, Actor, Assessment, Change, Confirmation, Managers},
};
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
    Registry, ReviewRules, Risk, WriteServices, encode, mutation::VerifiedReview,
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
        .ok_or_else(denied)?;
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

fn invalid(message: &'static str) -> ApiError {
    ApiError::new(ErrorCode::InvalidInput, message)
}

// Staff sanction only players this network knows, under a case of this
// network about that same player.
fn check_issue(
    ctx: &Context,
    tx: &impl ReadTransaction,
    network: NetworkId,
    issue: &Issue,
) -> Result<(), ApiError> {
    if let Ok(players) = ctx.service::<Arc<dyn crate::social::PlayerReferences>>()
        && !players.known(network, issue.subject)?
    {
        return Err(invalid(
            "subject: no player with this reference has joined this network. Copy the reference from the player's page or case",
        ));
    }
    let case = match cases::get(tx, network, issue.case_id) {
        Ok(case) => case,
        Err(error) if error.code == ErrorCode::NotFound => {
            return Err(invalid(
                "case_id: no case with this ID exists in this network. Open one with moderation.case.open, or use the case of a player report",
            ));
        }
        Err(error) => return Err(error),
    };
    if case.subject != issue.subject {
        return Err(invalid(
            "case_id: this case is about another player. Open a case about the subject with moderation.case.open",
        ));
    }
    Ok(())
}

fn inspect(
    ctx: &Context,
    input: &impl Proposal,
    tx: &impl ReadTransaction,
) -> Result<Assessment, ApiError> {
    let (network, account) = identity(ctx)?;
    let change = input.change();
    if let Change::Issue(issue) = change {
        check_issue(ctx, tx, network, issue)?;
    }
    let actor = Actor {
        account,
        manages: ctx.principal.allows(crate::moderation_staff::MANAGE),
    };
    let assessment = decisions::inspect_by(tx, network, actor, change, Timestamp::now())?;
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
        let manage = crate::moderation_staff::MANAGE;
        let requester_manages = ctx.principal.authorize(manage, Some(tx)).is_ok();
        // A reviewer confirming through plan.approve is not on this
        // connection. Without proof of their grant they act with an entry
        // or the role default limits.
        let reviewer_manages = if verified.reviewer == ctx.principal.id {
            requester_manages
        } else {
            ctx.approval.as_ref().is_some_and(|approval| {
                approval.reviewer.id == verified.reviewer
                    && approval.reviewer.authorize(manage, Some(tx)).is_ok()
            })
        };
        let managers = Managers {
            requester: requester_manages,
            reviewer: reviewer_manages,
        };
        let now = Timestamp::now();
        let change = input.change();
        let receipt = decisions::commit_by(tx, network, confirmation, managers, change, now)?;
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
