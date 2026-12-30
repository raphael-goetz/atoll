//! Typed sanction operations. The trusted network and requester come from
//! authentication. The reviewer is available only after consent verification.

use std::{marker::PhantomData, sync::Arc, time::Duration};

use atoll_moderation::{
    cases::{self, Status},
    decisions::{self, Assessment, Change, Confirmation},
};
use atoll_store::{ReadTransaction, Storage, WriteTx};
use atoll_types::{
    AccountId, ApiError, CaseId, ErrorCode, NetworkId, Timestamp,
    moderation::{
        AddressRange, CheckContext, Explanation, PolicyDecision, SanctionId, SanctionKind,
        SanctionScope,
    },
    players::PlayerRef,
    sanctions::{
        Details, Explain, Issue, List, OwnLimits, PreviewPolicy, Receipt, Reduce, Revoke,
        SanctionPage, Search,
    },
};
use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

use crate::{
    Context, Impact, Mutation, Operation, Preview, PrincipalKind, ReadOperation, RegistrationError,
    Registry, ReviewRules, Risk, WriteServices, context::needs_network, encode,
    mutation::VerifiedReview,
};

const PERMANENT: &str = "moderation.permanent";
const OWN_DECISION: &str =
    "You take back a decision of your own. The history and the audit log say so.";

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

/// Propose a sanction in the authenticated network. Say how long it lasts with
/// `duration_seconds`. It then starts at the moment of the confirmation.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "IssueSanction")]
struct IssueInput {
    /// Opaque, network-local reference.
    subject: PlayerRef,
    /// Last observed subject revision, initially zero.
    expected_revision: u64,
    /// Owning moderation case.
    case_id: CaseId,
    /// Staff rationale, never sent to players or the outbox.
    reason: String,
    /// Optional additional address or network prefix selector.
    address: Option<AddressRange>,
    /// Action and any session, channel or destination parameters.
    kind: SanctionKind,
    /// Where this action applies.
    scope: SanctionScope,
    /// Reviewed, localized snapshot.
    explanation: Explanation,
    /// Length in seconds, counted from the confirmation. Null means without an
    /// end. More than ten years count as no end and need the same grant. A
    /// warning or a kick needs none.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "given"
    )]
    #[schemars(with = "Option<u64>")]
    duration_seconds: Option<Option<u64>>,
    /// Inclusive start at a fixed time. Leave it out with `duration_seconds`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    starts_at: Option<Timestamp>,
    /// Exclusive end at a fixed time, only together with `starts_at`.
    #[serde(default)]
    expires_at: Option<Timestamp>,
}

/// Shorten one restriction without changing its original terms. Supply either
/// `duration_seconds` or `expires_at`.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "ReduceSanction")]
struct ReduceInput {
    /// Opaque player reference.
    subject: PlayerRef,
    /// Decision being shortened.
    id: SanctionId,
    /// Last observed subject revision.
    expected_revision: u64,
    /// Remaining length in seconds, counted from the confirmation. It must end
    /// before the current end, if one exists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    duration_seconds: Option<u64>,
    /// New exclusive end at a fixed time, before the current end.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    expires_at: Option<Timestamp>,
    /// Staff rationale for the reduction.
    reason: String,
}

// Tell a null, which asks for no end, from a field that was forgotten.
fn given<'de, D: Deserializer<'de>>(input: D) -> Result<Option<Option<u64>>, D::Error> {
    Option::deserialize(input).map(Some)
}

fn after(now: Timestamp, seconds: u64) -> Result<Timestamp, ApiError> {
    if seconds == 0 {
        return Err(invalid(
            "duration_seconds: supply a length of at least one second",
        ));
    }
    now.checked_add(Duration::from_secs(seconds)).ok_or_else(|| {
        invalid("duration_seconds: this length ends after the last date Atoll can store. Supply a shorter one")
    })
}

/// The end a reduction asks for, as a length from `now` or as a fixed time.
pub(crate) fn reduced_end(
    duration_seconds: Option<u64>,
    expires_at: Option<Timestamp>,
    now: Timestamp,
) -> Result<Timestamp, ApiError> {
    match (duration_seconds, expires_at) {
        (Some(seconds), None) => after(now, seconds),
        (None, Some(end)) => Ok(end),
        _ => Err(invalid("Supply either duration_seconds or expires_at")),
    }
}

/// A proposal with its times fixed at one instant.
enum Terms {
    Issue(Box<Issue>),
    Revoke(Revoke),
    Reduce(Reduce),
}

impl Terms {
    fn change(&self) -> Change<'_> {
        match self {
            Self::Issue(issue) => Change::Issue(issue),
            Self::Revoke(revoke) => Change::Revoke(revoke),
            Self::Reduce(reduce) => Change::Reduce(reduce),
        }
    }
}

trait Proposal: Serialize + DeserializeOwned + JsonSchema + Send + 'static {
    const NAME: &'static str;
    const SUMMARY: &'static str;
    /// The terms as they stand if they are confirmed at `now`.
    fn terms(&self, now: Timestamp) -> Result<Terms, ApiError>;
}

impl Proposal for IssueInput {
    const NAME: &'static str = "sanction.issue";
    const SUMMARY: &'static str =
        "Warn, kick, mute, ban or confine a player after staff confirmation";

    fn terms(&self, now: Timestamp) -> Result<Terms, ApiError> {
        let once = matches!(self.kind, SanctionKind::Warn | SanctionKind::Kick { .. });
        let (starts_at, expires_at) = match (self.duration_seconds, self.starts_at) {
            (Some(length), None) if self.expires_at.is_none() => {
                (now, length.map(|seconds| after(now, seconds)).transpose()?)
            }
            (Some(_), _) => {
                return Err(invalid(
                    "duration_seconds: leave out starts_at and expires_at. The sanction starts when it is confirmed",
                ));
            }
            (None, Some(start)) => (start, self.expires_at),
            (None, None) if self.expires_at.is_some() => {
                return Err(invalid(
                    "starts_at: a fixed end needs a fixed start. Or use duration_seconds alone",
                ));
            }
            (None, None) if once => (now, None),
            (None, None) => {
                return Err(invalid(
                    "duration_seconds: say how many seconds the restriction lasts, or null for no end",
                ));
            }
        };
        Ok(Terms::Issue(Box::new(Issue {
            subject: self.subject,
            expected_revision: self.expected_revision,
            case_id: self.case_id,
            reason: self.reason.clone(),
            address: self.address,
            kind: self.kind.clone(),
            scope: self.scope.clone(),
            explanation: self.explanation.clone(),
            starts_at,
            expires_at,
        })))
    }
}

impl Proposal for Revoke {
    const NAME: &'static str = "sanction.revoke";
    const SUMMARY: &'static str = "Withdraw a sanction after staff review";

    fn terms(&self, _: Timestamp) -> Result<Terms, ApiError> {
        Ok(Terms::Revoke(self.clone()))
    }
}

impl Proposal for ReduceInput {
    const NAME: &'static str = "sanction.reduce";
    const SUMMARY: &'static str = "Shorten a restriction after staff review";

    fn terms(&self, now: Timestamp) -> Result<Terms, ApiError> {
        Ok(Terms::Reduce(Reduce {
            subject: self.subject,
            id: self.id,
            expected_revision: self.expected_revision,
            expires_at: reduced_end(self.duration_seconds, self.expires_at, now)?,
            reason: self.reason.clone(),
        }))
    }
}

struct Decide<I>(PhantomData<fn() -> I>);

impl<I: Proposal> Operation for Decide<I> {
    type Input = I;
    type Output = Receipt;
    const NAME: &'static str = I::NAME;
    const SUMMARY: &'static str = I::SUMMARY;
    const DESCRIPTION: &'static str = "Supply the current subject revision and exact effects in network scope. A length in duration_seconds counts from the confirmation, not from the plan. Apply requires a staff-confirmed plan. Only a reviewer independent of the original decision can confirm a reduction or revocation. One exception: a person with moderation.staff and moderation.permanent, such as an owner, may take back a decision of their own while no appeal against it waits. The history and the audit log mark it.";
    const RISK: Risk = Risk::Write;
    const CAPABILITY: &'static str = "moderation.sanction";
    const IDEMPOTENT: bool = true;
}

fn invalid(message: &'static str) -> ApiError {
    ApiError::new(ErrorCode::InvalidInput, message)
}

// A change of server gives the player's connection a new session. A kick that
// was reviewed just before must still reach that player. A kick of a player
// who left would be recorded without any effect, so it is refused.
fn follow_kick(ctx: &Context, network: NetworkId, terms: &mut Terms) -> Result<(), ApiError> {
    let Terms::Issue(issue) = terms else {
        return Ok(());
    };
    let SanctionKind::Kick { epoch } = &mut issue.kind else {
        return Ok(());
    };
    if let Ok(players) = ctx.service::<Arc<dyn crate::social::PlayerReferences>>() {
        *epoch = players
            .live_session(network, issue.subject, *epoch)?
            .ok_or_else(|| {
                ApiError::new(
                    ErrorCode::Conflict,
                    "This player has left or has a new connection. Look the player up again before you kick them",
                )
            })?;
    }
    Ok(())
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
    if case.status == Status::Resolved {
        return Err(ApiError::new(
            ErrorCode::Conflict,
            format!(
                "case_id: {} is resolved. Open a new case about the subject with moderation.case.open",
                case.id
            ),
        ));
    }
    Ok(())
}

// The requester, when this takes back a decision of their own and they may.
fn takes_back(ctx: &Context, assessment: &Assessment) -> Option<AccountId> {
    let (_, account) = identity(ctx).ok()?;
    (assessment.takes_back(account) && crate::moderation_staff::owner(ctx)).then_some(account)
}

fn inspect(
    ctx: &Context,
    input: &impl Proposal,
    tx: &impl ReadTransaction,
) -> Result<(Assessment, Terms), ApiError> {
    let (network, account) = identity(ctx)?;
    let now = Timestamp::now();
    let mut terms = input.terms(now)?;
    if let Terms::Issue(issue) = &terms {
        check_issue(ctx, tx, network, issue)?;
    }
    follow_kick(ctx, network, &mut terms)?;
    let actor = crate::moderation_staff::requester(ctx, account);
    let assessment = decisions::inspect_by(tx, network, actor, terms.change(), now)?;
    if assessment.permanent && !ctx.principal.allows(PERMANENT) {
        return Err(denied());
    }
    Ok((assessment, terms))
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
        let (assessment, _) = inspect(ctx, input, tx)?;
        let own = takes_back(ctx, &assessment);
        Ok(ReviewRules {
            related_grants: if assessment.permanent {
                vec![PERMANENT.into()]
            } else {
                vec![]
            },
            excluded_reviewers: assessment
                .excluded_reviewers
                .iter()
                .filter(|account| Some(**account) != own)
                .map(ToString::to_string)
                .collect(),
            own_decision: own.map(|account| account.to_string()),
        })
    }

    fn preview(
        &self,
        ctx: &Context,
        input: &I,
        tx: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        let (assessment, terms) = inspect(ctx, input, tx)?;
        let mut warnings = vec![];
        if assessment.permanent {
            warnings.push("Both parties need the permanent sanction grant.".into());
        }
        let own = takes_back(ctx, &assessment);
        if own.is_some() {
            warnings.push(OWN_DECISION.into());
        } else if !assessment.excluded_reviewers.is_empty() {
            warnings.push("An independent staff reviewer must confirm this change.".into());
        }
        let additional = match terms.change() {
            Change::Issue(i) => i.address.is_some(),
            _ => assessment
                .before
                .as_ref()
                .is_some_and(|terms| terms.address.is_some()),
        };
        if additional {
            warnings.push("This address selector can affect other players. Bound staff characters are exempt from indirect matches.".into());
        }
        if assessment.ban_partner.is_some() {
            warnings.push("This ban also applies to a linked game account.".into());
        }
        Ok(Preview {
            observed: json!([
                assessment.policy_revision,
                assessment.excluded_reviewers,
                assessment.ban_partner,
                own
            ]),
            impact: Impact {
                changes: json!({"before": assessment.before, "proposal": input, "policy_revision":assessment.policy_revision}),
                resources: vec![terms.change().subject().to_string()],
                affected_players: (!additional).then_some(if assessment.ban_partner.is_some() {
                    2
                } else {
                    1
                }),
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
        let managers = crate::moderation_staff::managers(ctx, tx, &verified.reviewer);
        let now = Timestamp::now();
        let mut terms = input.terms(now)?;
        follow_kick(ctx, network, &mut terms)?;
        let change = terms.change();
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

// The limits belong to the reader and are read with the page, so that both
// describe the same moment.
fn own_limits(
    ctx: &Context,
    tx: &impl ReadTransaction,
    network: NetworkId,
    account: AccountId,
) -> Result<Option<OwnLimits>, ApiError> {
    if !ctx.principal.allows("moderation.sanction") {
        return Ok(None);
    }
    let actor = crate::moderation_staff::requester(ctx, account);
    let (actions, max_duration_seconds) = decisions::own_limits(tx, network, actor)?;
    Ok(Some(OwnLimits {
        account,
        actions: actions.into_iter().map(Into::into).collect(),
        max_duration_seconds,
        permanent: ctx.principal.allows(PERMANENT),
        own_decisions: crate::moderation_staff::owner(ctx),
    }))
}

macro_rules! query {
    ($name:ident, $input:ty, $output:ty, $method:ident, $operation:literal, $summary:literal, $limits:expr) => {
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
                let (network, account) = identity(ctx)?;
                let store = ctx.service::<WriteServices>()?.store.clone();
                let ctx = ctx.clone();
                tokio::task::spawn_blocking(move || {
                    let add: fn(&mut $output, Option<OwnLimits>) = $limits;
                    store
                        .read(|tx| {
                            let mut found = decisions::$method(tx, network, input)?;
                            add(&mut found, own_limits(&ctx, tx, network, account)?);
                            Ok(found)
                        })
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
    "Read a player's sanction history and revision",
    |page, limits| page.limits = limits
);
query!(
    Find,
    Search,
    SanctionPage,
    search,
    "sanction.search",
    "Search network decisions by case, issuer, scope and effective time",
    |page, limits| page.limits = limits
);
query!(
    ExplainDecision,
    Explain,
    Details,
    explain,
    "sanction.explain",
    "Inspect original terms, reviews and current restrictions",
    |_, _| {}
);
/// Simulate final enforcement using the current projection without consuming kicks.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "PreviewSanctionPolicy")]
struct PreviewInput {
    /// Final resolved action, session and destination.
    context: CheckContext,
    /// Evaluate this many seconds from now, for example to see whether a
    /// restriction still applies then. Leave out `at`.
    duration_seconds: Option<u64>,
    /// Evaluate at a fixed time. Defaults to now.
    at: Option<Timestamp>,
}

struct Simulate;

impl Operation for Simulate {
    type Input = PreviewInput;
    type Output = PolicyDecision;
    const NAME: &'static str = "sanction.preview";
    const SUMMARY: &'static str = "Evaluate the final action without consuming a kick or warning";
    const DESCRIPTION: &'static str = Self::SUMMARY;
    const RISK: Risk = Risk::Read;
    const CAPABILITY: &'static str = "moderation.read";
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for Simulate {
    async fn execute(
        &self,
        ctx: &Context,
        input: PreviewInput,
    ) -> Result<PolicyDecision, ApiError> {
        let (network, _) = identity(ctx)?;
        let at = match (input.duration_seconds, input.at) {
            (Some(_), Some(_)) => {
                return Err(invalid("Supply either duration_seconds or at"));
            }
            (Some(seconds), None) => Some(
                Timestamp::now()
                    .checked_add(Duration::from_secs(seconds))
                    .ok_or_else(|| invalid("duration_seconds: too long"))?,
            ),
            (None, at) => at,
        };
        let query = PreviewPolicy {
            context: input.context,
            at,
        };
        let store = ctx.service::<WriteServices>()?.store.clone();
        tokio::task::spawn_blocking(move || {
            store
                .read(|tx| Ok(decisions::preview(tx, network, query)?))
                .map_err(ApiError::from)
        })
        .await
        .map_err(|_| ApiError::new(ErrorCode::Internal, "Sanction worker stopped"))?
    }
}

pub(super) fn register(registry: &mut Registry) -> Result<(), RegistrationError> {
    registry.register_mutation(Decide::<IssueInput>(PhantomData))?;
    registry.register_mutation(Decide::<Revoke>(PhantomData))?;
    registry.register_mutation(Decide::<ReduceInput>(PhantomData))?;
    registry.register_read(History)?;
    registry.register_read(Find)?;
    registry.register_read(ExplainDecision)?;
    registry.register_read(Simulate)
}
