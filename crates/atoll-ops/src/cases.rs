//! Report and case operations. The network, reporter and staff identity come
//! from authentication. Case references in input never grant evidence access.

use atoll_chat::evidence::History;
use atoll_moderation::cases::{self, Case, Edit, Filed, Filing, Reporter, Resolution, Status};
use atoll_store::{ReadTransaction, Storage, WriteTx};
use atoll_types::{
    AccountId, ApiError, CaseId, ErrorCode, NetworkId, Timestamp, chat::MessageId,
    players::PlayerRef,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    Context, Impact, Mutation, Operation, Preview, PrincipalKind, ReadOperation, RegistrationError,
    Registry, Risk, WriteServices, encode,
};

const EVIDENCE: &str = "moderation.evidence";

fn denied() -> ApiError {
    ApiError::new(ErrorCode::Forbidden, "Case access denied")
}

fn network(ctx: &Context) -> Result<NetworkId, ApiError> {
    ctx.principal
        .scope
        .strip_prefix("network:")
        .and_then(|id| id.parse().ok())
        .ok_or_else(denied)
}

fn staff(ctx: &Context) -> Result<(NetworkId, AccountId), ApiError> {
    if !matches!(
        ctx.principal.kind(),
        PrincipalKind::Staff | PrincipalKind::Api | PrincipalKind::Agent
    ) {
        return Err(denied());
    }
    Ok((
        network(ctx)?,
        ctx.principal.id.parse().map_err(|_| denied())?,
    ))
}

// A linked web session of the reporting player, never a staff account.
fn player(ctx: &Context) -> Result<(NetworkId, PlayerRef), ApiError> {
    let principal = &ctx.principal;
    if principal.kind() != PrincipalKind::Local
        || principal.credential().is_none()
        || !principal.policy_revision().starts_with("link-v1/")
    {
        return Err(denied());
    }
    Ok((network(ctx)?, principal.id.parse().map_err(|_| denied())?))
}

pub(super) fn audit_target(name: &str, input: &Value) -> Option<String> {
    let id = match name {
        "moderation.case.get"
        | "moderation.case.claim"
        | "moderation.case.comment"
        | "moderation.case.resolve" => input.get("id")?.as_str()?.parse::<CaseId>().ok()?,
        _ => return None,
    };
    Some(
        blake3::hash(&id.into_ulid().to_bytes())
            .to_hex()
            .to_string(),
    )
}

/// Staff view. Preserved evidence requires the separate evidence duty.
#[derive(Serialize, JsonSchema)]
struct CaseView {
    case: Case,
    /// Integrity of each preserved snapshot, in order.
    intact: Vec<bool>,
    /// True when evidence was removed for lack of `moderation.evidence`.
    withheld: bool,
}

fn view(ctx: &Context, mut case: Case) -> CaseView {
    let intact = case.evidence.iter().map(cases::verify).collect();
    let withheld = !ctx.principal.allows(EVIDENCE) && !case.evidence.is_empty();
    if withheld {
        case.evidence.clear();
    }
    CaseView {
        case,
        intact,
        withheld,
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Report {
    subject: PlayerRef,
    reason: String,
    /// Public messages you received from the subject, at most 16.
    #[serde(default)]
    messages: Vec<MessageId>,
}

struct FileReport;

impl Operation for FileReport {
    type Input = Report;
    type Output = Filed;
    const NAME: &'static str = "moderation.case.report";
    const SUMMARY: &'static str = "Report a player and preserve messages you received";
    const DESCRIPTION: &'static str = "Linked players only. Preserves still-buffered public messages from the subject that were delivered to you and returns the case reference. Expired messages leave an evidence-unavailable status. Reports are rate limited and never sanction on their own.";
    const RISK: Risk = Risk::Write;
    const CAPABILITY: &'static str = "social.write";
    const IDEMPOTENT: bool = false;
}

impl Mutation for FileReport {
    const PRIVATE_EVENTS: bool = true;

    fn preview(
        &self,
        ctx: &Context,
        input: &Report,
        _: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        let (_, reporter) = player(ctx)?;
        if reporter == input.subject || input.messages.len() > cases::MAX_EVIDENCE {
            return Err(ApiError::new(ErrorCode::InvalidInput, "Invalid report"));
        }
        Ok(Preview {
            observed: json!(input.subject),
            impact: Impact {
                changes: json!({"subject": input.subject, "messages": input.messages.len()}),
                resources: vec!["moderation.cases".into()],
                ..Impact::default()
            },
        })
    }

    fn apply(&self, ctx: &Context, input: Report, tx: &mut WriteTx) -> Result<Filed, ApiError> {
        let (network, reporter) = player(ctx)?;
        let statement = CaseId::generate();
        let now = Timestamp::now();
        let history = ctx.service::<History>().ok();
        let evidence = input
            .messages
            .iter()
            .filter_map(|id| {
                let snapshot = history?.freeze_public(network, reporter, statement, *id, now);
                snapshot
                    .ok()
                    .filter(|s| s.evidence.dispatch.record.sender == input.subject)
            })
            .collect();
        cases::report(
            tx,
            network,
            Filing {
                statement,
                reporter: Reporter::Player(reporter),
                subject: input.subject,
                reason: input.reason,
                evidence,
                at: now,
            },
        )
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Lookup {
    id: CaseId,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ListCases {
    #[serde(default)]
    status: Option<Status>,
    #[schemars(range(min = 1, max = 100))]
    limit: u16,
}

struct Get;

impl Operation for Get {
    type Input = Lookup;
    type Output = CaseView;
    const NAME: &'static str = "moderation.case.get";
    const SUMMARY: &'static str = "Inspect a case timeline";
    const DESCRIPTION: &'static str = "Returns the timeline in revision order. Preserved evidence and its integrity require moderation.evidence.";
    const RISK: Risk = Risk::Read;
    const CAPABILITY: &'static str = "moderation.read";
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for Get {
    async fn execute(&self, ctx: &Context, input: Lookup) -> Result<CaseView, ApiError> {
        let (network, _) = staff(ctx)?;
        let services = ctx.service::<WriteServices>()?;
        let case = services
            .store
            .read(|tx| Ok(cases::get(tx, network, input.id)?))?;
        Ok(view(ctx, case))
    }
}

struct List;

impl Operation for List {
    type Input = ListCases;
    type Output = Vec<CaseView>;
    const NAME: &'static str = "moderation.case.list";
    const SUMMARY: &'static str = "List the newest cases";
    const DESCRIPTION: &'static str =
        "Optionally filter by status. Evidence is always withheld from listings.";
    const RISK: Risk = Risk::Read;
    const CAPABILITY: &'static str = "moderation.read";
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for List {
    async fn execute(&self, ctx: &Context, input: ListCases) -> Result<Vec<CaseView>, ApiError> {
        let (network, _) = staff(ctx)?;
        let services = ctx.service::<WriteServices>()?;
        let found = services
            .store
            .read(|tx| Ok(cases::list(tx, network, input.status, input.limit)?))?;
        Ok(found
            .into_iter()
            .map(|mut case| {
                let intact = case.evidence.iter().map(cases::verify).collect();
                let withheld = !case.evidence.is_empty();
                case.evidence.clear();
                CaseView {
                    case,
                    intact,
                    withheld,
                }
            })
            .collect())
    }
}

#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum Change {
    /// Take ownership of an open case.
    Claim,
    /// Add a staff note.
    Comment(String),
    /// Close the case as its assignee.
    Resolve {
        resolution: Resolution,
        note: String,
    },
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Revise {
    id: CaseId,
    /// Revision you last observed. A stale value returns a conflict.
    expected_revision: u64,
    change: Change,
}

struct CaseEdit<const KIND: u8>;

macro_rules! edit {
    ($op:ty, $name:literal, $grant:literal, $summary:literal, $description:literal, $accept:pat) => {
        impl Operation for $op {
            type Input = Revise;
            type Output = CaseView;
            const NAME: &'static str = $name;
            const SUMMARY: &'static str = $summary;
            const DESCRIPTION: &'static str = $description;
            const RISK: Risk = Risk::Write;
            const CAPABILITY: &'static str = $grant;
            const IDEMPOTENT: bool = true;
        }

        impl Mutation for $op {
            fn normalized_input(input: &Revise, _: &Value) -> Result<Value, ApiError> {
                encode(input)
            }

            fn preview(
                &self,
                ctx: &Context,
                input: &Revise,
                tx: &impl ReadTransaction,
            ) -> Result<Preview, ApiError> {
                revise::<$op>(ctx, input, tx)
            }

            fn apply(
                &self,
                ctx: &Context,
                input: Revise,
                tx: &mut WriteTx,
            ) -> Result<CaseView, ApiError> {
                let (network, actor) = staff(ctx)?;
                let change = match input.change {
                    Change::Claim => Edit::Claim,
                    Change::Comment(text) => Edit::Comment(text),
                    Change::Resolve { resolution, note } => Edit::Resolve(resolution, note),
                };
                let case = cases::edit(
                    tx,
                    network,
                    input.id,
                    input.expected_revision,
                    actor,
                    change,
                    Timestamp::now(),
                )?;
                Ok(view(ctx, case))
            }
        }

        impl Accepts for $op {
            fn accepts(change: &Change) -> bool {
                matches!(change, $accept)
            }
        }
    };
}

trait Accepts {
    fn accepts(change: &Change) -> bool;
}

fn revise<O: Mutation + Accepts>(
    ctx: &Context,
    input: &Revise,
    tx: &impl ReadTransaction,
) -> Result<Preview, ApiError> {
    let (network, _) = staff(ctx)?;
    if !O::accepts(&input.change) {
        return Err(ApiError::new(
            ErrorCode::InvalidInput,
            "Use the operation matching this change",
        ));
    }
    let case = cases::get(tx, network, input.id)?;
    // The plan pins the observed revision. A concurrent edit invalidates it.
    Ok(Preview {
        observed: json!(case.revision),
        impact: Impact {
            changes: json!({"case": input.id, "revision": case.revision, "change": input.change}),
            resources: vec![format!("moderation.case:{}", input.id)],
            ..Impact::default()
        },
    })
}

edit!(
    CaseEdit<0>,
    "moderation.case.claim",
    "moderation.read",
    "Claim an open case",
    "Supply the observed revision and change claim. Exactly one concurrent claim wins. The loser receives a conflict and must refresh.",
    Change::Claim
);
edit!(
    CaseEdit<1>,
    "moderation.case.comment",
    "moderation.read",
    "Add a staff note to a case",
    "Supply the observed revision and change comment. Notes are never shown to players.",
    Change::Comment(_)
);
edit!(
    CaseEdit<2>,
    "moderation.case.resolve",
    "moderation.sanction",
    "Resolve a claimed case",
    "Only the assignee can resolve. Record no_action or the sanction decided through sanction.issue.",
    Change::Resolve { .. }
);

pub(super) fn register(registry: &mut Registry) -> Result<(), RegistrationError> {
    registry.register_mutation(FileReport)?;
    registry.register_read(Get)?;
    registry.register_read(List)?;
    registry.register_mutation(CaseEdit::<0>)?;
    registry.register_mutation(CaseEdit::<1>)?;
    registry.register_mutation(CaseEdit::<2>)
}
