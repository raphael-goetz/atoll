//! Report and case operations. The network, reporter and staff identity come
//! from authentication. Case references in input never grant evidence access.

use atoll_chat::evidence::History;
use atoll_moderation::cases::{
    self, Case, Edit, EventKind, Filed, Filing, Reporter, Resolution, Status,
};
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
    Registry, Risk, WriteServices, context::needs_network, encode,
};

const EVIDENCE: &str = "moderation.evidence";

fn denied() -> ApiError {
    ApiError::new(ErrorCode::Forbidden, "Case access denied")
}

pub(super) fn network(ctx: &Context) -> Result<NetworkId, ApiError> {
    ctx.principal
        .scope
        .strip_prefix("network:")
        .and_then(|id| id.parse().ok())
        .ok_or_else(|| needs_network(denied(), &ctx.principal))
}

pub(super) fn staff(ctx: &Context) -> Result<(NetworkId, AccountId), ApiError> {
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
pub(super) fn player(ctx: &Context) -> Result<(NetworkId, PlayerRef), ApiError> {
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
    Some(cases::audit_reference(id))
}

/// Staff view. Preserved evidence requires the separate evidence duty.
#[derive(Serialize, JsonSchema)]
struct CaseView {
    case: Case,
    /// Integrity of each preserved snapshot, in order.
    intact: Vec<bool>,
    /// True when the response omits preserved evidence.
    withheld: bool,
}

fn view(mut case: Case, include_evidence: bool) -> CaseView {
    let withheld = !include_evidence && case.has_evidence();
    if !include_evidence {
        case.evidence.clear();
        case.timeline.retain(|event| {
            !matches!(
                event.kind,
                EventKind::EvidenceAttached { .. } | EventKind::EvidenceReferenced { .. }
            )
        });
    }
    let intact = case
        .evidence
        .iter()
        .map(|snapshot| case.intact(snapshot))
        .collect();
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
    /// Public messages you received from the subject, at most 16. Omit for recent context.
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

    fn audit_target(output: &Filed, _: &Impact) -> String {
        cases::audit_reference(output.case_id)
    }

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
        let evidence = match ctx.service::<History>() {
            Ok(history) if input.messages.is_empty() => {
                history.freeze_recent_public(network, reporter, input.subject, statement, now)?
            }
            Ok(history) => history.freeze_cited_public(
                network,
                reporter,
                input.subject,
                statement,
                &input.messages,
                now,
            )?,
            // A host without a listener can still accept a statement. Never
            // silently discard an explicit request to preserve named sources.
            Err(_) if input.messages.is_empty() => Vec::new(),
            Err(error) => return Err(error),
        };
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

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Open {
    /// Player reference of the subject in this network.
    subject: PlayerRef,
    /// Why staff open the case. Plain text, at most 256 characters.
    reason: String,
    /// Evidence references such as message IDs, log lines or screenshot
    /// links, at most 16 of 256 characters each.
    #[serde(default)]
    evidence: Vec<String>,
}

struct OpenCase;

impl Operation for OpenCase {
    type Input = Open;
    type Output = Filed;
    const NAME: &'static str = "moderation.case.open";
    const SUMMARY: &'static str = "Open a case about a player as staff";
    const DESCRIPTION: &'static str = "Records your statement with its reason and evidence references and returns the case ID for sanction.issue. If the player already has an open case, the statement joins it.";
    const RISK: Risk = Risk::Write;
    const CAPABILITY: &'static str = EVIDENCE;
    const IDEMPOTENT: bool = true;
}

fn known(ctx: &Context, network: NetworkId, subject: PlayerRef) -> Result<(), ApiError> {
    if let Ok(players) = ctx.service::<std::sync::Arc<dyn crate::social::PlayerReferences>>()
        && !players.known(network, subject)?
    {
        return Err(ApiError::new(
            ErrorCode::InvalidInput,
            "subject: no player with this reference has joined this network. Copy the reference from the player's page",
        ));
    }
    Ok(())
}

impl Mutation for OpenCase {
    const PRIVATE_EVENTS: bool = true;

    fn audit_target(output: &Filed, _: &Impact) -> String {
        cases::audit_reference(output.case_id)
    }

    fn normalized_input(input: &Open, _: &Value) -> Result<Value, ApiError> {
        encode(input)
    }

    fn preview(
        &self,
        ctx: &Context,
        input: &Open,
        _: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        let (network, _) = staff(ctx)?;
        known(ctx, network, input.subject)?;
        if input.evidence.len() > cases::MAX_REFERENCES {
            return Err(ApiError::new(
                ErrorCode::InvalidInput,
                "evidence: cite at most 16 references",
            ));
        }
        Ok(Preview {
            observed: json!(input.subject),
            impact: Impact {
                changes: json!({"subject": input.subject, "evidence": input.evidence.len()}),
                resources: vec!["moderation.cases".into()],
                ..Impact::default()
            },
        })
    }

    fn apply(&self, ctx: &Context, input: Open, tx: &mut WriteTx) -> Result<Filed, ApiError> {
        let (network, account) = staff(ctx)?;
        cases::open(
            tx,
            network,
            account,
            input.subject,
            input.reason,
            &input.evidence,
            Timestamp::now(),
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
        Ok(view(case, ctx.principal.allows(EVIDENCE)))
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
        Ok(found.into_iter().map(|case| view(case, false)).collect())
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
            const PRIVATE_EVENTS: bool = true;

            fn audit_target(output: &CaseView, _: &Impact) -> String {
                cases::audit_reference(output.case.id)
            }

            fn related_grants(
                input: &Revise,
                _: &impl ReadTransaction,
            ) -> Result<Vec<String>, ApiError> {
                Ok(if matches!(input.change, Change::Resolve { .. }) {
                    vec!["moderation.read".into()]
                } else {
                    vec![]
                })
            }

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
                // Retry receipts must never retain a second copy of evidence.
                Ok(view(case, false))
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
    if !ctx.principal.allows("moderation.read") {
        return Err(denied());
    }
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

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SummaryInput {}

struct Summary;

impl Operation for Summary {
    type Input = SummaryInput;
    type Output = atoll_moderation::stats::SupportSummary;
    const NAME: &'static str = "moderation.support.summary";
    const SUMMARY: &'static str = "Count cases and appeals for the support dashboard";
    const DESCRIPTION: &'static str = "Returns counts by state, unresolved and resolution ages in seconds, case outcomes and appeal outcomes of the network. Numbers only, no text or identities.";
    const RISK: Risk = Risk::Read;
    const CAPABILITY: &'static str = "moderation.read";
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for Summary {
    async fn execute(
        &self,
        ctx: &Context,
        _: SummaryInput,
    ) -> Result<atoll_moderation::stats::SupportSummary, ApiError> {
        let (network, _) = staff(ctx)?;
        let services = ctx.service::<WriteServices>()?;
        Ok(services.store.read(|tx| {
            Ok(atoll_moderation::stats::support(
                tx,
                network,
                Timestamp::now(),
            )?)
        })?)
    }
}

pub(super) fn register(registry: &mut Registry) -> Result<(), RegistrationError> {
    registry.register_read(Summary)?;
    registry.register_mutation(FileReport)?;
    registry.register_mutation(OpenCase)?;
    registry.register_read(Get)?;
    registry.register_read(List)?;
    registry.register_mutation(CaseEdit::<0>)?;
    registry.register_mutation(CaseEdit::<1>)?;
    registry.register_mutation(CaseEdit::<2>)
}
