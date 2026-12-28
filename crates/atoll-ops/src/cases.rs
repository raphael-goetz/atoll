//! Report and case operations. The network, reporter and staff identity come
//! from authentication. Case references in input never grant evidence access.

use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, LazyLock, Mutex, PoisonError},
};

use atoll_chat::evidence::History;
use atoll_moderation::{
    cases::{self, Case, Edit, EventKind, Filed, Filing, Reporter, Resolution, Status},
    stats,
};
use atoll_store::{ReadTransaction, Snapshot, Storage, WriteTx};
use atoll_types::{
    AccountId, ApiError, CaseId, ErrorCode, NetworkId, Timestamp, chat::MessageId,
    players::PlayerRef,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    Context, Impact, Mutation, Operation, Preview, PrincipalKind, ReadOperation, RegistrationError,
    Registry, Risk, WriteServices,
    context::needs_network,
    encode,
    moderation_staff::{MANAGE, StaffAccounts},
    scan::{self, scan},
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
        "moderation.assist.get"
        | "moderation.assist.review"
        | "moderation.assist.triage"
        | "moderation.case.get"
        | "moderation.case.claim"
        | "moderation.case.comment"
        | "moderation.case.reassign"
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
        if let Ok(history) = ctx.service::<History>() {
            history.forget(network, &atoll_chat::privacy::erased(tx, network)?)?;
        }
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
    if let Ok(players) = ctx.service::<Arc<dyn crate::social::PlayerReferences>>()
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
    /// Only cases assigned to the authenticated account.
    #[serde(default)]
    mine: bool,
    /// Only cases about this player.
    #[serde(default)]
    subject: Option<PlayerRef>,
    /// Start with the longest wait. An appeal starts a new wait.
    #[serde(default)]
    oldest_first: bool,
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
    fn read_grants(output: &CaseView) -> &'static [&'static str] {
        if !output.case.evidence.is_empty()
            || output.case.timeline.iter().any(|event| {
                matches!(
                    event.kind,
                    EventKind::EvidenceAttached { .. } | EventKind::EvidenceReferenced { .. }
                )
            })
        {
            &[EVIDENCE]
        } else {
            &[]
        }
    }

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
    const SUMMARY: &'static str = "List moderation cases";
    const DESCRIPTION: &'static str = "Filter by status, by player or by assignment to yourself. Newest first by default. Use oldest_first for the longest wait, counting from the appeal when reopened. Listings withhold evidence.";
    const RISK: Risk = Risk::Read;
    const CAPABILITY: &'static str = "moderation.read";
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for List {
    async fn execute(&self, ctx: &Context, input: ListCases) -> Result<Vec<CaseView>, ApiError> {
        let (network, actor) = staff(ctx)?;
        if !(1..=100).contains(&input.limit) {
            return Err(ApiError::new(
                ErrorCode::InvalidInput,
                "Choose a limit from 1 to 100.",
            ));
        }
        let limit = usize::from(input.limit);
        let store = ctx.service::<WriteServices>()?.store.clone();
        scan(store, move |tx, open| {
            select(tx, network, actor, &input, limit, open)
        })
        .await
    }
}

fn select(
    tx: &Snapshot,
    network: NetworkId,
    actor: AccountId,
    input: &ListCases,
    limit: usize,
    open: &scan::Open,
) -> Result<Vec<CaseView>, ApiError> {
    // Select before limiting. A busy network must not crowd the oldest
    // report or the reader's own cases out of the result. Keep only the
    // bounded set of keys while scanning, never a copy of every snapshot.
    let mut selected = std::collections::BTreeSet::new();
    let mut consider = |case: &Case| {
        if input.status.is_some_and(|s| s != case.status)
            || (input.mine && case.assignee != Some(actor))
            || input.subject.is_some_and(|subject| subject != case.subject)
        {
            return;
        }
        let since = if input.oldest_first {
            case.timeline
                .iter()
                .rev()
                .find_map(|event| {
                    matches!(event.kind, EventKind::AppealFiled { .. }).then_some(event.at)
                })
                .unwrap_or(case.created_at)
        } else {
            case.created_at
        };
        selected.insert((since, case.id));
        if selected.len() > limit {
            if input.oldest_first {
                selected.pop_last();
            } else {
                selected.pop_first();
            }
        }
    };
    match input.status {
        Some(Status::Open | Status::Claimed) => {
            cases::visit_unresolved(tx, network, &mut consider)?;
        }
        Some(Status::Resolved) | None => cases::visit(tx, network, |case| {
            open.check()?;
            consider(case);
            Ok(())
        })?,
    }
    let mut rows = Vec::with_capacity(selected.len());
    for (_, id) in selected {
        rows.push(view(cases::get(tx, network, id)?, false));
    }
    if !input.oldest_first {
        rows.reverse();
    }
    Ok(rows)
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

fn edit_receipt(output: &Value) -> Value {
    json!({"case_id": output["case"]["id"], "revision": output["case"]["revision"]})
}

// Older edit receipts held the entire case timeline. Recognize only the
// CaseView shape so an unrelated operation's retry result is untouched.
pub(crate) fn scrub_receipt(output: &Value) -> Value {
    if let Some(case) = output.get("case")
        && case
            .get("id")
            .and_then(Value::as_str)
            .is_some_and(|id| id.parse::<CaseId>().is_ok())
        && case.get("revision").is_some_and(Value::is_u64)
        && case.get("timeline").is_some_and(Value::is_array)
        && case.get("evidence").is_some_and(Value::is_array)
        && output.get("intact").is_some_and(Value::is_array)
        && output.get("withheld").is_some_and(Value::is_boolean)
    {
        return edit_receipt(output);
    }
    output.clone()
}

fn replay_edit(
    ctx: &Context,
    input: &Revise,
    tx: &WriteTx,
    receipt: Value,
) -> Result<Value, ApiError> {
    let (network, _) = staff(ctx)?;
    ctx.principal.authorize("moderation.read", Some(tx))?;
    let case = cases::get(tx, network, input.id)?;
    if scrub_receipt(&receipt) != json!({"case_id":case.id, "revision":case.revision}) {
        return Err(ApiError::new(
            ErrorCode::Conflict,
            "The case changed. Read the current case",
        ));
    }
    // Retention can clear text without changing the timeline revision.
    // Only the current, authorized view can be returned.
    encode(view(case, false))
}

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

            fn receipt(output: &Value) -> Value {
                edit_receipt(output)
            }

            fn replay(
                ctx: &Context,
                input: &Revise,
                tx: &WriteTx,
                receipt: Value,
            ) -> Result<Value, ApiError> {
                replay_edit(ctx, input, tx, receipt)
            }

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
                    Change::Claim => {
                        let case = cases::get(tx, network, input.id)?;
                        departed(ctx, network, &case)?.map_or(Edit::Claim, Edit::TakeOver)
                    }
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

/// The assignee of a claimed case who can no longer moderate this network.
/// Without the identity service every claim counts as live.
fn departed(ctx: &Context, network: NetworkId, case: &Case) -> Result<Option<AccountId>, ApiError> {
    let Some(assignee) = case.assignee.filter(|_| case.status == Status::Claimed) else {
        return Ok(None);
    };
    let Ok(accounts) = ctx.service::<Arc<dyn StaffAccounts>>() else {
        return Ok(None);
    };
    Ok((!accounts.moderates(network, assignee)?).then_some(assignee))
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
    let mut changes = json!({"case": input.id, "revision": case.revision, "change": input.change});
    if matches!(input.change, Change::Claim)
        && let Some(from) = departed(ctx, network, &case)?
    {
        changes["takes_over_from"] = json!(from);
    }
    // The plan pins the observed revision. A concurrent edit invalidates it.
    Ok(Preview {
        observed: json!(case.revision),
        impact: Impact {
            changes,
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
    "Supply the observed revision and change claim. Exactly one concurrent claim wins. The loser receives a conflict and must refresh. A case whose assignee can no longer moderate this network can be claimed too.",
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

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ReassignInput {
    id: CaseId,
    /// Revision you last observed. A stale value returns a conflict.
    expected_revision: u64,
    /// Moderator who takes the case. Omit to release it to the open cases.
    #[serde(default)]
    assignee: Option<AccountId>,
}

/// Ownership after the change, without case content.
#[derive(Serialize, JsonSchema)]
struct Ownership {
    id: CaseId,
    revision: u64,
    status: Status,
    assignee: Option<AccountId>,
}

struct Reassign;

impl Operation for Reassign {
    type Input = ReassignInput;
    type Output = Ownership;
    const NAME: &'static str = "moderation.case.reassign";
    const SUMMARY: &'static str = "Give an unresolved case to another moderator or release it";
    const DESCRIPTION: &'static str = "For staff directory managers, also while the current assignee is still on the team. The new assignee needs moderation.read and moderation.sanction in this network and must not have issued a sanction whose appeal is pending. The timeline records who moved the case, from whom and to whom.";
    const RISK: Risk = Risk::Write;
    const CAPABILITY: &'static str = MANAGE;
    const IDEMPOTENT: bool = true;
}

impl Mutation for Reassign {
    const PRIVATE_EVENTS: bool = true;

    fn audit_target(output: &Ownership, _: &Impact) -> String {
        cases::audit_reference(output.id)
    }

    fn normalized_input(input: &ReassignInput, _: &Value) -> Result<Value, ApiError> {
        encode(input)
    }

    // Apply recomputes this, so the new assignee's rights are checked live.
    fn preview(
        &self,
        ctx: &Context,
        input: &ReassignInput,
        tx: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        let (network, _) = staff(ctx)?;
        let case = cases::get(tx, network, input.id)?;
        cases::check_reassign(tx, network, &case, input.assignee)?;
        if let Some(assignee) = input.assignee
            && !ctx
                .service::<Arc<dyn StaffAccounts>>()?
                .moderates(network, assignee)?
        {
            return Err(ApiError::new(
                ErrorCode::InvalidInput,
                "assignee: this account cannot moderate this network. It needs a role with both moderation.read and moderation.sanction, such as moderator. Assign one first, or name another moderator",
            ));
        }
        let from = case.assignee.filter(|_| case.status == Status::Claimed);
        Ok(Preview {
            observed: json!(case.revision),
            impact: Impact {
                changes: json!({"case": input.id, "revision": case.revision,
                    "from": from, "to": input.assignee}),
                resources: vec![format!("moderation.case:{}", input.id)],
                ..Impact::default()
            },
        })
    }

    fn apply(
        &self,
        ctx: &Context,
        input: ReassignInput,
        tx: &mut WriteTx,
    ) -> Result<Ownership, ApiError> {
        let (network, by) = staff(ctx)?;
        let case = cases::reassign(
            tx,
            network,
            input.id,
            input.expected_revision,
            by,
            input.assignee,
            Timestamp::now(),
        )?;
        Ok(Ownership {
            id: case.id,
            revision: case.revision,
            status: case.status,
            assignee: case.assignee,
        })
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SummaryInput {}

// Every open Studio page asks for the summary several times a minute. Requests
// share no service that outlives them, so keep the closed figures here.
type Summaries = HashMap<(PathBuf, NetworkId), Arc<stats::Cache>>;
static SUMMARIES: LazyLock<Mutex<Summaries>> = LazyLock::new(Mutex::default);

/// The network comes from the caller, who may name one that does not exist.
const MAX_SUMMARIES: usize = 256;

fn kept(summaries: &mut Summaries, key: (PathBuf, NetworkId)) -> Arc<stats::Cache> {
    if summaries.len() >= MAX_SUMMARIES
        && !summaries.contains_key(&key)
        && let Some(other) = summaries.keys().next().cloned()
    {
        summaries.remove(&other);
    }
    summaries.entry(key).or_default().clone()
}

struct Summary;

impl Operation for Summary {
    type Input = SummaryInput;
    type Output = stats::SupportSummary;
    const NAME: &'static str = "moderation.support.summary";
    const SUMMARY: &'static str = "Count cases, appeals and support conversations";
    const DESCRIPTION: &'static str = "Returns counts by state, unresolved and resolution ages in seconds, case outcomes and appeal outcomes of the network, and how long support conversations waited for a first reply and for their end. Numbers only, no text or identities.";
    const RISK: Risk = Risk::Read;
    const CAPABILITY: &'static str = "moderation.read";
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for Summary {
    async fn execute(
        &self,
        ctx: &Context,
        _: SummaryInput,
    ) -> Result<stats::SupportSummary, ApiError> {
        let (network, _) = staff(ctx)?;
        let data = ctx.service::<WriteServices>()?.store.data_dir().to_owned();
        let cache = kept(
            &mut SUMMARIES.lock().unwrap_or_else(PoisonError::into_inner),
            (data, network),
        );
        let store = ctx.service::<WriteServices>()?.store.clone();
        scan(store, move |tx, _| {
            stats::support(tx, network, Timestamp::now(), &cache)
        })
        .await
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
    registry.register_mutation(CaseEdit::<2>)?;
    registry.register_mutation(Reassign)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_with_closed_cases_stops_when_nobody_waits() {
        let dir = tempfile::tempdir().unwrap();
        let store = atoll_store::Store::open(dir.path()).unwrap();
        let network = NetworkId::generate();
        let filing = Filing {
            statement: CaseId::generate(),
            reporter: Reporter::Player(PlayerRef::generate()),
            subject: PlayerRef::generate(),
            reason: "Synthetic".into(),
            evidence: vec![],
            at: Timestamp::now(),
        };
        store
            .write(|tx| Ok(cases::report(tx, network, filing)?))
            .unwrap();
        let input = ListCases {
            status: None,
            mine: false,
            subject: None,
            oldest_first: false,
            limit: 5,
        };
        let list = |open| {
            let open = scan::Open::new(open);
            let actor = AccountId::generate();
            store
                .read(|tx| Ok(select(tx, network, actor, &input, 5, &open)?.len()))
                .map_err(ApiError::from)
        };
        assert_eq!(list(true).unwrap(), 1);
        assert_eq!(list(false).unwrap_err().code, ErrorCode::Unavailable);
    }

    #[test]
    fn invented_networks_take_no_room_for_ever() {
        let mut summaries = Summaries::default();
        let key = (PathBuf::from("data"), NetworkId::generate());
        for _ in 0..MAX_SUMMARIES * 2 {
            kept(&mut summaries, (key.0.clone(), NetworkId::generate()));
        }
        assert_eq!(summaries.len(), MAX_SUMMARIES);
        let first = kept(&mut summaries, key.clone());
        assert!(Arc::ptr_eq(&first, &kept(&mut summaries, key)));
        assert_eq!(summaries.len(), MAX_SUMMARIES);
    }
}
