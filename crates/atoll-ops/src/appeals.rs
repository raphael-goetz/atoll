//! Appeal operations. Players file and follow their own appeals from a
//! linked web session. The same staff operations handle appeals sent with
//! a ban code and appeals from the game. Staff claim the appeal's
//! case with `moderation.case.claim` and decide it through a confirmed plan.
//! Neither the requester nor the confirming reviewer may be an issuer.

use atoll_moderation::{
    appeals::{self, Appeal, Decide, Outcome, PlayerAppeal, Standing, Via},
    cases::Case,
    decisions::Confirmation,
};
use atoll_store::{ReadTransaction, Storage, WriteTx};
use atoll_types::{
    ApiError, AppealId, ErrorCode, Timestamp, moderation::SanctionId, sanctions::Receipt,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    Context, Impact, Mutation, Operation, Preview, ReadOperation, RegistrationError, Registry,
    ReviewRules, Risk, WriteServices,
    cases::{player, staff},
    encode,
    mutation::VerifiedReview,
};

const PERMANENT: &str = "moderation.permanent";

pub(super) fn audit_target(name: &str, input: &Value) -> Option<String> {
    let text = match name {
        "moderation.appeal.get" | "moderation.appeal.decide" => {
            let id = input.get("id")?.as_str()?.parse::<AppealId>().ok()?;
            return Some(appeals::audit_reference(id));
        }
        "moderation.appeal.file" => input
            .get("sanction")?
            .as_str()?
            .parse::<SanctionId>()
            .ok()?
            .to_string(),
        _ => return None,
    };
    Some(blake3::hash(text.as_bytes()).to_hex().to_string())
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct File {
    /// One of your own sanctions, as listed by moderation.appeal.mine.
    sanction: SanctionId,
    /// Why the decision should change. Plain text.
    statement: String,
}

struct FileAppeal;

// Older receipts stored the entire player view, including the statement.
// Only this operation returns this combination of fields.
pub(crate) fn scrub_receipt(output: &Value) -> Value {
    if output
        .get("id")
        .and_then(Value::as_str)
        .is_some_and(|id| id.parse::<AppealId>().is_ok())
        && output
            .get("sanction")
            .and_then(Value::as_str)
            .is_some_and(|id| id.parse::<SanctionId>().is_ok())
        && output.get("statement").is_some_and(Value::is_string)
        && output.get("filed_at").is_some()
        && output.get("decided_at").is_some()
        && output.get("outcome").is_some()
        && output.get("response").is_some()
    {
        return json!({"appeal_id": output["id"]});
    }
    output.clone()
}

impl Operation for FileAppeal {
    type Input = File;
    type Output = PlayerAppeal;
    const NAME: &'static str = "moderation.appeal.file";
    const SUMMARY: &'static str = "Appeal one of your own sanctions";
    const DESCRIPTION: &'static str = "Linked players only, including while banned. One pending appeal per sanction, at most three per sanction, and a new one only fourteen days after the previous decision.";
    const RISK: Risk = Risk::Write;
    const CAPABILITY: &'static str = "social.write";
    const IDEMPOTENT: bool = false;
}

impl Mutation for FileAppeal {
    const PRIVATE_EVENTS: bool = true;

    fn receipt(output: &Value) -> Value {
        json!({"appeal_id":output["id"]})
    }

    fn replay(
        ctx: &Context,
        input: &File,
        tx: &WriteTx,
        receipt: Value,
    ) -> Result<Value, ApiError> {
        let (network, subject) = player(ctx)?;
        let changed = || {
            ApiError::new(
                ErrorCode::Conflict,
                "The appeal changed. Check your current appeals",
            )
        };
        let receipt = scrub_receipt(&receipt);
        let id = receipt["appeal_id"]
            .as_str()
            .and_then(|id| id.parse().ok())
            .ok_or_else(changed)?;
        let appeal = appeals::get(tx, network, id)?;
        if appeal.subject != subject
            || appeal.sanction != input.sanction
            || appeal.statement != input.statement.trim()
            || !appeal.pending()
        {
            return Err(changed());
        }
        encode(PlayerAppeal::from(&appeal))
    }

    fn audit_target(output: &PlayerAppeal, _: &Impact) -> String {
        appeals::audit_reference(output.id)
    }

    fn preview(
        &self,
        ctx: &Context,
        input: &File,
        tx: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        let (network, subject) = player(ctx)?;
        appeals::eligible(
            tx,
            network,
            subject,
            input.sanction,
            &input.statement,
            Timestamp::now(),
        )?;
        Ok(Preview {
            observed: json!(input.sanction),
            impact: Impact {
                changes: json!({"sanction": input.sanction}),
                resources: vec!["moderation.appeals".into()],
                ..Impact::default()
            },
        })
    }

    fn apply(
        &self,
        ctx: &Context,
        input: File,
        tx: &mut WriteTx,
    ) -> Result<PlayerAppeal, ApiError> {
        let (network, subject) = player(ctx)?;
        appeals::file(
            tx,
            network,
            subject,
            input.sanction,
            &input.statement,
            Via::Web,
            Timestamp::now(),
        )
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Mine {}

struct OwnStanding;

impl Operation for OwnStanding {
    type Input = Mine;
    type Output = Vec<Standing>;
    const NAME: &'static str = "moderation.appeal.mine";
    const SUMMARY: &'static str = "List your sanctions with appeal status and outcomes";
    const DESCRIPTION: &'static str = "Linked players only, including while banned. Shows the player-facing explanation, current terms, whether an appeal is accepted now and each appeal's reasoned outcome. Never shows staff identities or notes.";
    const RISK: Risk = Risk::Read;
    const CAPABILITY: &'static str = "social.read";
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for OwnStanding {
    async fn execute(&self, ctx: &Context, _: Mine) -> Result<Vec<Standing>, ApiError> {
        let (network, subject) = player(ctx)?;
        let store = ctx.service::<WriteServices>()?.store.clone();
        Ok(store.read(|tx| Ok(appeals::standing(tx, network, subject, Timestamp::now())?))?)
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ListAppeals {
    /// Only undecided appeals.
    #[serde(default)]
    pending: bool,
    #[schemars(range(min = 1, max = 100))]
    limit: u16,
}

struct List;

impl Operation for List {
    type Input = ListAppeals;
    type Output = Vec<Appeal>;
    const NAME: &'static str = "moderation.appeal.list";
    const SUMMARY: &'static str = "List the newest appeals";
    const DESCRIPTION: &'static str = "Optionally only pending ones. Claim an appeal's case with moderation.case.claim before deciding it.";
    const RISK: Risk = Risk::Read;
    const CAPABILITY: &'static str = "moderation.read";
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for List {
    async fn execute(&self, ctx: &Context, input: ListAppeals) -> Result<Vec<Appeal>, ApiError> {
        let (network, _) = staff(ctx)?;
        let store = ctx.service::<WriteServices>()?.store.clone();
        Ok(store.read(|tx| Ok(appeals::list(tx, network, input.pending, input.limit)?))?)
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Lookup {
    id: AppealId,
}

struct Get;

impl Operation for Get {
    type Input = Lookup;
    type Output = Appeal;
    const NAME: &'static str = "moderation.appeal.get";
    const SUMMARY: &'static str = "Inspect one appeal";
    const DESCRIPTION: &'static str = "Returns the statement, the excluded issuers and any verdict. The case timeline holds the history.";
    const RISK: Risk = Risk::Read;
    const CAPABILITY: &'static str = "moderation.read";
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for Get {
    async fn execute(&self, ctx: &Context, input: Lookup) -> Result<Appeal, ApiError> {
        let (network, _) = staff(ctx)?;
        let store = ctx.service::<WriteServices>()?.store.clone();
        Ok(store.read(|tx| Ok(appeals::get(tx, network, input.id)?))?)
    }
}

/// Decision receipt. The case revision lets the reviewer continue editing.
#[derive(Serialize, JsonSchema)]
struct Decision {
    appeal: AppealId,
    outcome: Outcome,
    case_revision: u64,
    /// The sanction change, absent for an uphold.
    sanction: Option<Receipt>,
}

/// What the reviewer decides for the sanction.
#[derive(Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
#[schemars(rename = "AppealRuling")]
enum Ruling {
    /// The sanction stays unchanged.
    Uphold,
    /// The restriction ends earlier. Supply one of the two fields.
    Reduce {
        /// Remaining length in seconds, counted from the confirmation.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        duration_seconds: Option<u64>,
        /// New end at a fixed time, earlier than the current end.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expires_at: Option<Timestamp>,
    },
    /// The sanction is withdrawn.
    Lift,
}

/// A reviewer's decision on one appeal.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "DecideAppeal")]
struct DecideInput {
    /// Appeal to decide.
    id: AppealId,
    /// Case revision you last observed. A stale value returns a conflict.
    expected_revision: u64,
    /// Outcome for the sanction.
    outcome: Ruling,
    /// Staff rationale recorded with any sanction change.
    reason: String,
    /// Reasoned outcome shown to the player.
    response: String,
    /// Let the code holder appeal once more after keeping or shortening the ban.
    /// Only available on the first appeal sent with a code. Off by default.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    allow_another: bool,
}

impl DecideInput {
    /// The decision as it stands if it is confirmed at `now`.
    fn at(&self, now: Timestamp) -> Result<Decide, ApiError> {
        Ok(Decide {
            id: self.id,
            expected_revision: self.expected_revision,
            outcome: match self.outcome {
                Ruling::Uphold => Outcome::Uphold,
                Ruling::Lift => Outcome::Lift,
                Ruling::Reduce {
                    duration_seconds,
                    expires_at,
                } => Outcome::Reduce {
                    expires_at: crate::sanctions::reduced_end(duration_seconds, expires_at, now)?,
                },
            },
            reason: self.reason.clone(),
            response: self.response.clone(),
        })
    }
}

struct DecideAppeal;

impl Operation for DecideAppeal {
    type Input = DecideInput;
    type Output = Decision;
    const NAME: &'static str = "moderation.appeal.decide";
    const SUMMARY: &'static str = "Uphold, reduce or lift an appealed sanction";
    const DESCRIPTION: &'static str = "Claim the appeal's case first and supply its revision. Apply requires a staff-confirmed plan. Neither the requester nor the reviewer may have issued the sanction. A reduction or lift reaches every proxy through the sanction journal. The case closes after the last pending appeal is decided.";
    const RISK: Risk = Risk::Write;
    const CAPABILITY: &'static str = "moderation.sanction";
    const IDEMPOTENT: bool = true;
}

fn inspect(
    ctx: &Context,
    input: &DecideInput,
    tx: &impl ReadTransaction,
) -> Result<appeals::Review, ApiError> {
    let (network, requester) = staff(ctx)?;
    let actor = crate::moderation_staff::requester(ctx, requester);
    let now = Timestamp::now();
    let decision = input.at(now)?;
    let review = appeals::inspect_by(tx, network, actor, &decision, now)?;
    if review.permanent && !ctx.principal.allows(PERMANENT) {
        return Err(ApiError::new(
            ErrorCode::Forbidden,
            "Insufficient sanction authority",
        ));
    }
    if input.allow_another {
        review.appeal.check_retry(decision.outcome)?;
    }
    Ok(review)
}

impl Mutation for DecideAppeal {
    const HUMAN_CONFIRMATION: bool = true;

    fn normalized_input(input: &DecideInput, _: &Value) -> Result<Value, ApiError> {
        encode(input)
    }

    fn review_rules(
        ctx: &Context,
        input: &DecideInput,
        tx: &impl ReadTransaction,
    ) -> Result<ReviewRules, ApiError> {
        let review = inspect(ctx, input, tx)?;
        Ok(ReviewRules {
            related_grants: if review.permanent {
                vec![PERMANENT.into()]
            } else {
                vec![]
            },
            excluded_reviewers: review
                .appeal
                .excluded
                .iter()
                .map(ToString::to_string)
                .collect(),
            ..Default::default()
        })
    }

    fn preview(
        &self,
        ctx: &Context,
        input: &DecideInput,
        tx: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        let review = inspect(ctx, input, tx)?;
        let mut warnings = vec!["An independent staff reviewer must confirm this decision.".into()];
        if review.permanent {
            warnings.push("Both parties need the permanent sanction grant.".into());
        }
        let mut changes = json!({"appeal": input.id, "sanction": review.appeal.sanction,
            "outcome": input.outcome});
        if input.allow_another {
            changes["allow_another"] = json!(true);
        }
        Ok(Preview {
            observed: json!([
                review.case_revision,
                review.subject_revision,
                review.appeal.excluded
            ]),
            impact: Impact {
                changes,
                resources: vec![format!("moderation.appeal:{}", input.id)],
                affected_players: Some(1),
                warnings,
                recovery: vec![
                    "Review a separate corrective sanction decision. History is preserved.".into(),
                ],
                ..Impact::default()
            },
        })
    }

    fn apply(
        &self,
        ctx: &Context,
        input: DecideInput,
        tx: &mut WriteTx,
    ) -> Result<Decision, ApiError> {
        let (network, requester) = staff(ctx)?;
        let verified = ctx.service::<VerifiedReview>()?;
        let denied = || {
            ApiError::new(ErrorCode::Forbidden, "Independent reviewer required")
                .with_guidance(atoll_moderation::decisions::INDEPENDENT_ADVICE)
        };
        let confirmation = Confirmation {
            requester,
            reviewer: verified.reviewer.parse().map_err(|_| denied())?,
            permanent: verified.grants.iter().any(|g| g == PERMANENT),
        };
        let managers = crate::moderation_staff::managers(ctx, tx, &verified.reviewer);
        let now = Timestamp::now();
        let allow_another = input.allow_another;
        let input = input.at(now)?;
        let decided = appeals::decide_by_with_retry(
            tx,
            network,
            confirmation,
            managers,
            &input,
            now,
            allow_another,
        )?;
        let mut sanction = None;
        if let Some((amendment, receipt)) = decided.amendment {
            crate::hooks::events::sanction_decided(
                tx,
                network,
                receipt.id,
                amendment.change(),
                now,
            )?;
            sanction = Some(receipt);
        }
        let Case { revision, .. } = decided.case;
        Ok(Decision {
            appeal: decided.appeal.id,
            outcome: input.outcome,
            case_revision: revision,
            sanction,
        })
    }

    fn audit_target(output: &Decision, _: &Impact) -> String {
        appeals::audit_reference(output.appeal)
    }
}

pub(super) fn register(registry: &mut Registry) -> Result<(), RegistrationError> {
    registry.register_mutation(FileAppeal)?;
    registry.register_read(OwnStanding)?;
    registry.register_read(List)?;
    registry.register_read(Get)?;
    registry.register_mutation(DecideAppeal)
}
