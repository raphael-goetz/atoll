//! Live support operations. Staff read, own and answer conversations. Players
//! follow and continue their own one from a linked web session, which works
//! while banned.
//!
//! A reply is something a person says to a player. `support.reply` therefore
//! accepts a staff session only: no API token, no agent and no Tern surface.
//! It is not offered to models at all.

use std::sync::Arc;

use atoll_moderation::support::{
    self, Action, Actor, Filter, MAX_MESSAGE, Note, PlayerTicket, Sent, State, Step, Thread,
    Ticket, Via,
};
pub use atoll_moderation::support::{Changed, TOPIC};
use atoll_store::{ReadTransaction, Storage, WriteTx};
use atoll_types::{AccountId, ApiError, ErrorCode, OperationId, TicketId, Timestamp};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

use crate::{
    Context, Impact, Mutation, Operation, Preview, PrincipalKind, ReadOperation, RegistrationError,
    Registry, Risk, WriteServices,
    cases::{player, staff},
    moderation_staff::StaffAccounts,
};

const READ: &str = "support.read";
const RESPOND: &str = "support.respond";
/// Give conversations to others, and escalate or act on those of others.
const ASSIGN: &str = "support.assign";
/// Read and write private staff notes.
const NOTES: &str = "support.notes";
/// Stands in for message text that the caller may not read.
const WITHHELD: &str = "[Message text needs a staff session]";
/// Inbox query. A live subscription to it reports every change to a
/// conversation of the network, without saying which.
pub const LIST: &str = "support.list";

pub(super) fn audit_target(name: &str, input: &Value) -> Option<String> {
    if !name.starts_with("support.") {
        return None;
    }
    let id = input.get("id")?.as_str()?.parse::<TicketId>().ok()?;
    Some(support::audit_reference(id))
}

fn actor(ctx: &Context, account: AccountId) -> Actor {
    Actor {
        account,
        assigns: ctx.principal.allows(ASSIGN),
    }
}

// Never put a message or a note into an impact: plans are stored and listed.
fn impact(id: TicketId, changes: Value) -> Impact {
    Impact {
        changes,
        resources: vec![format!("support.ticket:{id}")],
        affected_players: Some(1),
        ..Impact::default()
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "SupportFilter")]
enum Show {
    /// Every conversation that has not ended.
    #[default]
    Open,
    /// Open ones you own.
    Mine,
    /// Those nobody owns, escalated ones included.
    Unassigned,
    /// Those in which a player waits for an answer.
    WaitingForStaff,
    /// Resolved and closed ones.
    Ended,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Inbox {
    /// Which conversations to return.
    #[serde(default)]
    show: Show,
    #[schemars(range(min = 1, max = 200))]
    limit: u16,
}

struct List;

impl Operation for List {
    type Input = Inbox;
    type Output = Vec<Ticket>;
    const NAME: &'static str = LIST;
    const SUMMARY: &'static str = "List support conversations";
    const DESCRIPTION: &'static str = "Those with a waiting player come first, the longest wait on top. Returns states and owners, no messages. Subscribe to it to hear about every change.";
    const RISK: Risk = Risk::Read;
    const CAPABILITY: &'static str = READ;
    const IDEMPOTENT: bool = true;
}

fn page(limit: u16, max: u16) -> Result<u16, ApiError> {
    if (1..=max).contains(&limit) {
        return Ok(limit);
    }
    Err(ApiError::new(
        ErrorCode::InvalidInput,
        format!("limit must be 1 to {max}"),
    ))
}

impl ReadOperation for List {
    async fn execute(&self, ctx: &Context, input: Inbox) -> Result<Vec<Ticket>, ApiError> {
        let (network, account) = staff(ctx)?;
        let limit = page(input.limit, 200)?;
        let filter = match input.show {
            Show::Open => Filter::Open,
            Show::Mine => Filter::Mine(account),
            Show::Unassigned => Filter::Unassigned,
            Show::WaitingForStaff => Filter::WaitingForStaff,
            Show::Ended => Filter::Ended,
        };
        let store = ctx.service::<WriteServices>()?.store.clone();
        Ok(store.read(|tx| Ok(support::list(tx, network, filter, limit.into())?))?)
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Lookup {
    id: TicketId,
    /// Return messages before this sequence number instead of the newest.
    #[serde(default)]
    before: Option<u64>,
    #[schemars(range(min = 1, max = 100))]
    limit: u16,
}

struct Get;

impl Operation for Get {
    type Input = Lookup;
    type Output = Thread;
    const NAME: &'static str = "support.get";
    const SUMMARY: &'static str = "Read one support conversation";
    const DESCRIPTION: &'static str = "Returns the state, its history and a page of messages in order. A staff session marks player messages as delivered through the newest message on the page. API tokens, agents and the assistant get messages without their text, which needs a staff session. Staff notes are not included.";
    const RISK: Risk = Risk::Read;
    const CAPABILITY: &'static str = READ;
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for Get {
    async fn execute(&self, ctx: &Context, input: Lookup) -> Result<Thread, ApiError> {
        let (network, account) = staff(ctx)?;
        let viewer = actor(ctx, account);
        let limit = page(input.limit, 100)?;
        let store = ctx.service::<WriteServices>()?.store.clone();
        let mut thread = store.read(|tx| {
            Ok(support::thread(
                tx,
                network,
                input.id,
                viewer,
                input.before,
                limit.into(),
            )?)
        })?;
        thread.actions.retain(|action| match action {
            Action::Assign => viewer.assigns,
            Action::Escalate => viewer.assigns || ctx.principal.allows(RESPOND),
            Action::Reply => ctx.principal.allows(RESPOND) && person(ctx),
            _ => ctx.principal.allows(RESPOND),
        });
        // What a player wrote to staff is not for machines, and a machine that
        // fetches it is not staff reading it.
        if !person(ctx) {
            for message in &mut thread.messages {
                WITHHELD.clone_into(&mut message.body);
            }
        } else if let Some(newest) = thread.messages.last()
            && newest.seq > thread.ticket.staff_delivered
        {
            let seq = newest.seq;
            store.write(|tx| Ok(support::fetched(tx, network, input.id, seq)?))?;
        }
        Ok(thread)
    }
}

/// A staff member at a session of their own, not something acting for them.
pub(crate) fn person(ctx: &Context) -> bool {
    ctx.principal.kind() == PrincipalKind::Staff && ctx.agent_surface().is_none()
}

/// The approval that a plan needs if only a person may decide about it. It does
/// not name the surface: Tern plans for a staff member who then applies the
/// plan in Studio, and a plan whose approvals change is never applied.
/// [`person_applies`] refuses the agent surface instead.
pub(crate) fn person_consent(ctx: &Context) -> Option<String> {
    (ctx.principal.kind() != PrincipalKind::Staff).then(|| "Human confirmation".into())
}

/// Refuse an apply by something that acts for a member of staff.
pub(crate) fn person_applies(ctx: &Context) -> Result<(), ApiError> {
    if ctx.principal.kind() == PrincipalKind::Staff && !person(ctx) {
        return Err(
            ApiError::new(ErrorCode::Forbidden, "A person has to apply this plan")
                .with_guidance("Apply it in Studio or from a staff session."),
        );
    }
    Ok(())
}

/// What a change left behind.
#[derive(Serialize, JsonSchema)]
#[schemars(rename = "SupportReceipt")]
struct Receipt {
    id: TicketId,
    revision: u64,
    state: State,
    assignee: Option<AccountId>,
}

// The input of a step: which conversation, at which revision, and what.
trait StepInput: Serialize + DeserializeOwned + JsonSchema + Send + 'static {
    fn target(&self) -> (TicketId, u64);
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "SupportChangeInput")]
struct Change {
    id: TicketId,
    /// The revision you read. A newer one refuses the change.
    expected_revision: u64,
}

impl StepInput for Change {
    fn target(&self) -> (TicketId, u64) {
        (self.id, self.expected_revision)
    }
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "SupportAssignInput")]
struct Assign {
    id: TicketId,
    /// The revision you read. A newer one refuses the change.
    expected_revision: u64,
    /// Active staff account with support.respond in this network.
    assignee: AccountId,
}

impl StepInput for Assign {
    fn target(&self) -> (TicketId, u64) {
        (self.id, self.expected_revision)
    }
}

#[derive(Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "SupportWaitFor")]
enum WaitFor {
    /// The player has to act.
    Player,
    /// Staff have to act.
    Staff,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "SupportWaitInput")]
struct Wait {
    id: TicketId,
    /// The revision you read. A newer one refuses the change.
    expected_revision: u64,
    /// Who has to act.
    waiting_for: WaitFor,
}

impl StepInput for Wait {
    fn target(&self) -> (TicketId, u64) {
        (self.id, self.expected_revision)
    }
}

// Two duties can escalate: the owner who answers, and whoever assigns. One
// capability cannot name both. Whose conversation it is, the domain checks.
fn escalates(ctx: &Context, step: Step) -> Result<(), ApiError> {
    if step == Step::Escalate && !ctx.principal.allows(RESPOND) && !ctx.principal.allows(ASSIGN) {
        return Err(ApiError::new(
            ErrorCode::Forbidden,
            "Escalating needs support.respond or support.assign",
        ));
    }
    Ok(())
}

fn plan_step(
    ctx: &Context,
    input: &impl StepInput,
    step: Step,
    tx: &impl ReadTransaction,
) -> Result<Preview, ApiError> {
    let (network, account) = staff(ctx)?;
    escalates(ctx, step)?;
    let (id, revision) = input.target();
    let ticket = support::inspect(tx, network, id, revision, actor(ctx, account), step)?;
    if let Step::Assign(assignee) = step
        && !ctx
            .service::<Arc<dyn StaffAccounts>>()?
            .supports(network, assignee)?
    {
        return Err(ApiError::new(
            ErrorCode::InvalidInput,
            "This account cannot answer support conversations here",
        )
        .with_guidance("Choose an active staff account with support.respond in this network. Whoever has a temporary password must choose their own first."));
    }
    let mut changes = json!({"ticket": id, "action": step.action(), "from": ticket.state});
    if let Step::Assign(assignee) = step {
        changes["assignee"] = json!(assignee);
    }
    Ok(Preview {
        observed: json!(ticket.revision),
        impact: impact(id, changes),
    })
}

fn apply_step(
    ctx: &Context,
    input: &impl StepInput,
    step: Step,
    tx: &mut WriteTx,
) -> Result<Receipt, ApiError> {
    let (network, account) = staff(ctx)?;
    escalates(ctx, step)?;
    let (id, revision) = input.target();
    let actor = actor(ctx, account);
    let ticket = support::change(tx, network, id, revision, actor, step, Timestamp::now())?;
    Ok(Receipt {
        id,
        revision: ticket.revision,
        state: ticket.state,
        assignee: ticket.assignee,
    })
}

macro_rules! step {
    ($op:ident, $name:literal, $capability:expr, $input:ty, $step:expr, $summary:literal, $description:literal) => {
        struct $op;

        impl Operation for $op {
            type Input = $input;
            type Output = Receipt;
            const NAME: &'static str = $name;
            const SUMMARY: &'static str = $summary;
            const DESCRIPTION: &'static str = $description;
            const RISK: Risk = Risk::Write;
            const CAPABILITY: &'static str = $capability;
            const IDEMPOTENT: bool = false;
        }

        impl Mutation for $op {
            const HUMAN_CONFIRMATION: bool = true;

            fn audit_target(output: &Receipt, _: &Impact) -> String {
                support::audit_reference(output.id)
            }

            fn preview(
                &self,
                ctx: &Context,
                input: &$input,
                tx: &impl ReadTransaction,
            ) -> Result<Preview, ApiError> {
                let step: fn(&$input) -> Step = $step;
                plan_step(ctx, input, step(input), tx)
            }

            fn apply(
                &self,
                ctx: &Context,
                input: $input,
                tx: &mut WriteTx,
            ) -> Result<Receipt, ApiError> {
                let step: fn(&$input) -> Step = $step;
                apply_step(ctx, &input, step(&input), tx)
            }
        }
    };
}

step!(
    Claim,
    "support.claim",
    RESPOND,
    Change,
    |_| Step::Claim,
    "Take an unassigned support conversation",
    "Of two staff members who claim at once, one wins. The other gets a conflict that names the winner. An escalated conversation needs support.assign."
);
step!(
    AssignTo,
    "support.assign",
    ASSIGN,
    Assign,
    |input| Step::Assign(input.assignee),
    "Give a support conversation to a staff member",
    "Works on unassigned, owned and escalated conversations. The new owner needs support.respond in this network."
);
step!(
    Release,
    "support.release",
    RESPOND,
    Change,
    |_| Step::Release,
    "Give a support conversation back",
    "The conversation becomes unassigned. Only its owner or someone with support.assign can do this."
);
step!(
    SetWaiting,
    "support.wait",
    RESPOND,
    Wait,
    |input| match input.waiting_for {
        WaitFor::Player => Step::WaitPlayer,
        WaitFor::Staff => Step::WaitStaff,
    },
    "Set who has to act in a support conversation",
    "A reply and a player's message set this on their own. Use it when something else decides, for example a check you still have to do."
);
step!(
    Escalate,
    "support.escalate",
    READ,
    Change,
    |_| Step::Escalate,
    "Escalate a support conversation",
    "Removes the owner. The owner needs support.respond for this, everyone else support.assign. Only someone with support.assign can take or assign an escalated conversation."
);
step!(
    Resolve,
    "support.resolve",
    RESPOND,
    Change,
    |_| Step::Resolve,
    "Mark a support conversation as solved",
    "For up to 14 days, or until deletion if earlier, the player's next message brings it back to its owner unless 30 messages are unanswered. The Support conversations period in Data retention runs from resolution."
);
step!(
    Close,
    "support.close",
    RESPOND,
    Change,
    |_| Step::Close,
    "Close a support conversation",
    "The Support conversations period in Data retention runs from closing. The player's next message reopens the conversation unassigned for up to 14 days, or until deletion if earlier. After 30 unanswered messages only staff can reopen it."
);
step!(
    Reopen,
    "support.reopen",
    RESPOND,
    Change,
    |_| Step::Reopen,
    "Open an ended support conversation again",
    "It becomes unassigned. Refused while the player has a newer open conversation."
);

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "SupportReplyInput")]
struct ReplyInput {
    id: TicketId,
    /// Chosen by you, new for every message. The same key again returns the
    /// first result and sends nothing.
    key: OperationId,
    /// Plain text without line breaks, at most 1024 characters.
    body: String,
}

struct Reply;

impl Operation for Reply {
    type Input = ReplyInput;
    type Output = Sent;
    const NAME: &'static str = "support.reply";
    const SUMMARY: &'static str = "Answer the player";
    const DESCRIPTION: &'static str = "Needs a staff session: API tokens, agents and the assistant are refused. Only the owner of the conversation can answer. The reply waits until the player is online on any proxy or opens the conversation on the web.";
    const RISK: Risk = Risk::Write;
    const CAPABILITY: &'static str = RESPOND;
    const IDEMPOTENT: bool = true;
}

// Replies and notes belong to people, at both ends.
fn human(ctx: &Context) -> Result<(atoll_types::NetworkId, AccountId), ApiError> {
    if !person(ctx) {
        return Err(ApiError::new(
            ErrorCode::Forbidden,
            "Only a staff member in a session of their own can do this",
        )
        .with_guidance("Do it yourself from a staff session, for example in Studio."));
    }
    staff(ctx)
}

impl Mutation for Reply {
    // Keeps the text out of stored plans and away from every model surface.
    const SENSITIVE_INPUT: bool = true;
    const HUMAN_CONFIRMATION: bool = true;

    fn audit_target(output: &Sent, _: &Impact) -> String {
        support::audit_reference(output.ticket)
    }

    fn preview(
        &self,
        ctx: &Context,
        input: &ReplyInput,
        tx: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        let (network, account) = human(ctx)?;
        // Not bound to the revision: a player who writes meanwhile must not
        // block the answer. Ownership is checked again on commit.
        support::inspect_reply(tx, network, input.id, account, input.key, &input.body)?;
        Ok(Preview {
            observed: json!(input.id),
            impact: impact(input.id, json!({"ticket": input.id, "action": "reply"})),
        })
    }

    fn apply(&self, ctx: &Context, input: ReplyInput, tx: &mut WriteTx) -> Result<Sent, ApiError> {
        let (network, account) = human(ctx)?;
        support::reply(
            tx,
            network,
            input.id,
            account,
            input.key,
            &input.body,
            Timestamp::now(),
        )
    }
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "SupportNoteInput")]
struct NoteInput {
    id: TicketId,
    /// Chosen by you, new for every note. The same key again changes nothing.
    key: OperationId,
    /// Plain text without line breaks, at most 2000 characters.
    body: String,
}

/// Receipt of a stored note.
#[derive(Serialize, JsonSchema)]
#[schemars(rename = "SupportNoteReceipt")]
struct NoteReceipt {
    id: TicketId,
    note: OperationId,
}

struct AddNote;

impl Operation for AddNote {
    type Input = NoteInput;
    type Output = NoteReceipt;
    const NAME: &'static str = "support.note.add";
    const SUMMARY: &'static str = "Add a private staff note to a support conversation";
    const DESCRIPTION: &'static str = "Needs a staff session. Players never see notes. They are stored apart from the messages and no player operation can read them.";
    const RISK: Risk = Risk::Write;
    const CAPABILITY: &'static str = NOTES;
    const IDEMPOTENT: bool = true;
}

impl Mutation for AddNote {
    const SENSITIVE_INPUT: bool = true;

    fn audit_target(output: &NoteReceipt, _: &Impact) -> String {
        support::audit_reference(output.id)
    }

    fn preview(
        &self,
        ctx: &Context,
        input: &NoteInput,
        tx: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        let (network, _) = human(ctx)?;
        support::inspect_note(tx, network, input.id, &input.body)?;
        Ok(Preview {
            observed: json!(input.id),
            impact: Impact {
                affected_players: None,
                ..impact(input.id, json!({"ticket": input.id, "action": "note"}))
            },
        })
    }

    fn apply(
        &self,
        ctx: &Context,
        input: NoteInput,
        tx: &mut WriteTx,
    ) -> Result<NoteReceipt, ApiError> {
        let (network, account) = human(ctx)?;
        let note = support::note(
            tx,
            network,
            input.id,
            account,
            input.key,
            &input.body,
            Timestamp::now(),
        )?;
        Ok(NoteReceipt {
            id: input.id,
            note: note.id,
        })
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct NoteLookup {
    id: TicketId,
}

struct ListNotes;

impl Operation for ListNotes {
    type Input = NoteLookup;
    type Output = Vec<Note>;
    const NAME: &'static str = "support.note.list";
    const SUMMARY: &'static str = "Read the staff notes of a support conversation";
    const DESCRIPTION: &'static str =
        "Needs a staff session. Private to staff, oldest first. Never repeat a note to the player.";
    const RISK: Risk = Risk::Read;
    const CAPABILITY: &'static str = NOTES;
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for ListNotes {
    async fn execute(&self, ctx: &Context, input: NoteLookup) -> Result<Vec<Note>, ApiError> {
        let (network, _) = human(ctx)?;
        let store = ctx.service::<WriteServices>()?.store.clone();
        Ok(store.read(|tx| Ok(support::notes(tx, network, input.id)?))?)
    }
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "SupportSendInput")]
struct SendInput {
    /// Chosen by you, new for every message. The same key again returns the
    /// first result and sends nothing.
    key: OperationId,
    /// Plain text without line breaks, at most 512 characters.
    body: String,
}

struct SendMessage;

impl Operation for SendMessage {
    type Input = SendInput;
    type Output = Sent;
    const NAME: &'static str = "support.send";
    const SUMMARY: &'static str = "Write to the network's staff";
    const DESCRIPTION: &'static str = "Linked players only, including while banned. Continues your conversation, reopens it for up to 14 days while it is still stored, or starts a new one. One message per 3 seconds, 20 in 10 minutes. After 30 without an answer the next is refused until staff answer, also if the conversation ended. Then staff have to open it first, or a new one starts after 14 days or earlier deletion.";
    const RISK: Risk = Risk::Write;
    const CAPABILITY: &'static str = "social.write";
    const IDEMPOTENT: bool = true;
}

impl Mutation for SendMessage {
    const SENSITIVE_INPUT: bool = true;
    const PRIVATE_EVENTS: bool = true;

    fn audit_target(output: &Sent, _: &Impact) -> String {
        support::audit_reference(output.ticket)
    }

    fn preview(
        &self,
        ctx: &Context,
        input: &SendInput,
        _: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        player(ctx)?;
        support::text(&input.body, MAX_MESSAGE)?;
        Ok(Preview {
            observed: json!(input.key),
            impact: Impact {
                changes: json!({"action": "message"}),
                resources: vec!["support.tickets".into()],
                ..Impact::default()
            },
        })
    }

    fn apply(&self, ctx: &Context, input: SendInput, tx: &mut WriteTx) -> Result<Sent, ApiError> {
        let (network, player) = player(ctx)?;
        support::send(
            tx,
            network,
            player,
            input.key,
            &input.body,
            Via::Web,
            Timestamp::now(),
        )
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct MineInput {}

struct Mine;

impl Operation for Mine {
    type Input = MineInput;
    type Output = Option<PlayerTicket>;
    const NAME: &'static str = "support.mine";
    const SUMMARY: &'static str = "Read your own support conversation";
    const DESCRIPTION: &'static str = "Linked players only, including while banned. Returns the state and the newest messages, at most 50, and marks them as read. If older staff replies are unread it starts at the oldest of them and says whether more follow. Never shows staff identities or notes.";
    const RISK: Risk = Risk::Read;
    const CAPABILITY: &'static str = "social.read";
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for Mine {
    async fn execute(&self, ctx: &Context, _: MineInput) -> Result<Option<PlayerTicket>, ApiError> {
        let (network, player) = player(ctx)?;
        let store = ctx.service::<WriteServices>()?.store.clone();
        support::open(&store, network, player, 50)
    }
}

pub(super) fn register(registry: &mut Registry) -> Result<(), RegistrationError> {
    registry.register_read(List)?;
    registry.register_read(Get)?;
    registry.register_mutation(Claim)?;
    registry.register_mutation(AssignTo)?;
    registry.register_mutation(Release)?;
    registry.register_mutation(SetWaiting)?;
    registry.register_mutation(Escalate)?;
    registry.register_mutation(Resolve)?;
    registry.register_mutation(Close)?;
    registry.register_mutation(Reopen)?;
    registry.register_mutation(Reply)?;
    registry.register_mutation(AddNote)?;
    registry.register_read(ListNotes)?;
    registry.hide_from_models(ListNotes::NAME);
    registry.register_mutation(SendMessage)?;
    registry.register_read(Mine)
}
