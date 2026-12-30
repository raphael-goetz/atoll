//! The network inbox combines conversations, reports and appeals. Keep the
//! selected conversation's composer and private notes beside the shared list.
//!
//! The page shows only the actions that `support.get` returned for this
//! account. Sending messages and quick state changes plan and apply from the
//! button press. Handover and closing first show the exact revision for review.
//! Changes arrive over the event socket and carry no content. The page reads
//! the list and the open thread again.

mod queue;
mod reply;
mod transcript;

use crate::staff::history::When;
use std::collections::BTreeMap;

use super::{
    Workload,
    accounts::{self, Account, AccountField, Recipient, use_accounts},
    timeline,
};
use atoll_client::Client;
use atoll_types::{ApiError, ErrorCode, OperationId, TicketId, Timestamp, players::PlayerRef};
use atoll_ui::{
    Alert, AlertTone, Button, ButtonVariant, Choice, ControlSize, DropdownMenu, Icon, MenuItem,
    Modal, ModalKind, Select, Spinner, TextArea,
    page::{CopyField, Details, Trouble},
};
use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    instances::{Proposal, read},
    live::{
        self,
        reads::{use_kept, use_read, warning},
    },
    player::PlayerName,
    staff::{Roster, Tab, offers, problem as failure},
    workspace::Session,
};

pub(crate) const LIST: &str = "support.list";
const NOTES: &str = "support.note.list";
const REPLY: &str = "support.reply";
const PAGE: u64 = 50;
const TITLE: &str = "support-thread-title";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum State {
    Unassigned,
    Assigned,
    WaitingPlayer,
    WaitingStaff,
    Escalated,
    Resolved,
    Closed,
}

impl State {
    fn label(self) -> &'static str {
        match self {
            // Who has it is a line of its own.
            Self::Unassigned | Self::Assigned => "",
            Self::WaitingPlayer => "Waiting for the player",
            Self::WaitingStaff => "Waiting for the team",
            Self::Escalated => "Escalated",
            Self::Resolved => "Solved",
            Self::Closed => "Closed",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub(crate) struct Ticket {
    pub(crate) id: TicketId,
    pub(crate) player: PlayerRef,
    revision: u64,
    state: State,
    assignee: Option<String>,
    first_reply_at: Option<Timestamp>,
    pub(crate) waiting_since: Option<Timestamp>,
    updated_at: Timestamp,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Author {
    Player,
    Staff(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Reached {
    Queued,
    Delivered,
    Read,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub(crate) struct Line {
    seq: u64,
    at: Timestamp,
    from: Author,
    body: String,
    delivery: Reached,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub(crate) struct Thread {
    ticket: Ticket,
    actions: Vec<String>,
    messages: Vec<Line>,
    more: bool,
}

/// Load older always starts at the first visible message. Keep the range
/// contiguous so a refresh cannot strand unread messages in the middle.
#[derive(Default)]
struct Messages {
    rows: BTreeMap<u64, Line>,
    more: bool,
}

impl Messages {
    fn merge(&mut self, before: Option<u64>, page: &Thread) {
        if let Some(cursor) = before {
            if self.rows.keys().next().copied() != Some(cursor) {
                // A refresh replaced the page this request belonged to.
                return;
            }
            self.more = page.more;
        } else {
            let gap = self
                .rows
                .keys()
                .next_back()
                .zip(page.messages.first())
                .is_some_and(|(last, first)| first.seq > last.saturating_add(1));
            if self.rows.is_empty() || gap || !page.more {
                self.rows.clear();
                self.more = page.more;
            }
        }
        self.rows
            .extend(page.messages.iter().map(|line| (line.seq, line.clone())));
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub(crate) struct Note {
    id: String,
    at: Timestamp,
    by: String,
    body: String,
}

fn time(at: Timestamp) -> String {
    #[cfg(target_arch = "wasm32")]
    {
        let local = js_sys::Date::new(&js_sys::JsString::from(at.to_string()).into());
        format!("{:02}:{:02}", local.get_hours(), local.get_minutes())
    }
    #[cfg(not(target_arch = "wasm32"))]
    at.into_jiff().strftime("%H:%M").to_string()
}

/// List pages are tied to the same revision. A message between two
/// pages invalidates the first page too, so restart the entire read once.
async fn coherent_list<F: Future<Output = Result<Vec<Ticket>, ApiError>>>(
    mut read_all: impl FnMut() -> F,
) -> Result<Vec<Ticket>, ApiError> {
    match read_all().await {
        Err(error) if error.code == ErrorCode::Conflict => read_all().await,
        result => result,
    }
}

pub(crate) async fn tickets(client: &Client, filter: &str) -> Result<Vec<Ticket>, ApiError> {
    coherent_list(|| crate::control::list(client, LIST, json!({"show":filter,"limit":200}))).await
}

fn list_problem(error: &ApiError) -> String {
    if error.code == ErrorCode::Conflict {
        "The inbox changed while loading. Try again for the latest conversations.".into()
    } else {
        failure(error)
    }
}

fn refused(error: &ApiError) -> String {
    match error.code {
        ErrorCode::Conflict => {
            "Someone else changed this conversation. Check the owner and try again.".into()
        }
        ErrorCode::Forbidden => {
            "You can’t do that here. Check who owns the conversation and your support rights."
                .into()
        }
        _ => failure(error),
    }
}

/// A new key for one message or one Tern request. The server only needs it to
/// tell messages of one conversation, or running requests of one account,
/// apart, so the browser's random numbers are enough.
pub(crate) fn new_key() -> Option<OperationId> {
    #[cfg(not(target_arch = "wasm32"))]
    return Some(OperationId::generate());
    #[cfg(target_arch = "wasm32")]
    {
        const DIGITS: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
        let mut text = OperationId::PREFIX.to_owned();
        for index in 0..26 {
            // The first digit of a 128-bit value is at most 7.
            let choices = if index == 0 { 8.0 } else { 32.0 };
            let digit = (js_sys::Math::random() * choices) as usize;
            text.push(char::from(DIGITS[digit.min(31)]));
        }
        text.parse().ok()
    }
}

/// Messages are single lines in the game. A line break becomes a space.
pub(crate) fn single_line(text: &str) -> String {
    text.split(|c: char| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn focus(_id: &str) {
    #[cfg(target_arch = "wasm32")]
    {
        use web_sys::wasm_bindgen::JsCast;
        if let Some(target) = web_sys::window()
            .and_then(|w| w.document())
            .and_then(|d| d.get_element_by_id(_id))
            .and_then(|e| e.dyn_into::<web_sys::HtmlElement>().ok())
        {
            let _ = target.focus();
        }
    }
}

// The pressed button often disappears with the change it made. Then the
// browser drops the focus, and the keyboard would start at the top again.
pub(crate) fn rescue_focus(_id: &str) {
    #[cfg(target_arch = "wasm32")]
    {
        let lost = web_sys::window()
            .and_then(|w| w.document())
            .is_some_and(|d| {
                d.active_element()
                    .is_none_or(|e| e.tag_name().eq_ignore_ascii_case("body"))
            });
        if lost {
            focus(_id);
        }
    }
}

pub(crate) async fn apply(client: Client, operation: &str, input: Value) -> Result<(), ApiError> {
    let plan = client.plan(operation, &input).await?;
    client
        .confirm(&plan.digest)
        .apply::<Value>(operation, &input, plan.plan_id, None)
        .await?;
    Ok(())
}

/// Button text and operation of an action the server offers. Replying has
/// the composer.
pub(crate) fn control(action: &str) -> Option<(&'static str, &'static str)> {
    Some(match action {
        "claim" => ("I’ll take it", "support.claim"),
        "assign" => ("Hand over", "support.assign"),
        "release" => ("Release", "support.release"),
        "wait_player" => ("Wait for the player", "support.wait"),
        "wait_staff" => ("Wait for the team", "support.wait"),
        "escalate" => ("Escalate", "support.escalate"),
        "resolve" => ("Solved", "support.resolve"),
        "close" => ("Close", "support.close"),
        "reopen" => ("Reopen", "support.reopen"),
        _ => return None,
    })
}

/// Why this account cannot answer now, and what helps. `answers` says whether
/// it may answer players at all.
pub(crate) fn no_reply(thread: &Thread, answers: bool) -> String {
    let can = |name: &str| thread.actions.iter().any(|action| action == name);
    if !answers {
        return if can("assign") {
            "This account reads and assigns conversations but does not answer them. A supporter answers."
        } else {
            "This account reads conversations but does not answer them. A supporter answers."
        }
        .into();
    }
    match (thread.ticket.state, &thread.ticket.assignee) {
        (State::Resolved | State::Closed, _) if can("reopen") => {
            "Reopen this conversation to answer it.".into()
        }
        (State::Resolved | State::Closed, _) => "This conversation has ended.".into(),
        (State::Unassigned | State::Escalated, _) | (_, None) => {
            "You cannot take this conversation. Ask a moderator to hand it over.".into()
        }
        (_, Some(_)) if can("assign") => {
            "Another staff member owns this conversation. Hand it over to yourself to answer."
                .into()
        }
        (_, Some(_)) => {
            "Another staff member owns this conversation. Ask a moderator to hand it over.".into()
        }
    }
}

/// Input of an action on this conversation as it was read.
pub(crate) fn input(ticket: &Ticket, action: &str, assignee: &str) -> Value {
    let mut input = json!({"id": ticket.id, "expected_revision": ticket.revision});
    match action {
        "assign" => input["assignee"] = json!(assignee.trim()),
        "wait_player" => input["waiting_for"] = json!("player"),
        "wait_staff" => input["waiting_for"] = json!("staff"),
        _ => {}
    }
    input
}

#[component]
pub(super) fn Inbox(initial: Option<String>) -> Element {
    use queue::Target;
    let session = use_context::<Session>();
    let client = session.client;
    let catalog = session.catalog;
    let roster = use_context::<Roster>();
    let mut workload = use_context::<Workload>();
    let changes = workload.changes;
    const FILTERS: [(&str, &str); 3] = [("open", "Open"), ("mine", "Mine"), ("ended", "Done")];
    let mut show = use_signal(|| {
        let saved = atoll_ui::preferences::read("filter", "inbox-show").unwrap_or_default();
        FILTERS
            .get(saved)
            .map_or("open", |(value, _)| *value)
            .to_owned()
    });
    let mut page = use_signal(|| 0usize);
    let mut dirty = use_signal(|| false);
    let mut revoked = use_signal(|| false);
    let tickets_allowed = crate::staff::use_allowed(LIST);
    let cases_allowed = crate::staff::use_allowed(timeline::LIST);
    let (mut filtered, filter_delay) = use_read(
        move || show.cloned(),
        |_| live::Kept::default(),
        move |_| async move {
            changes();
            let filter = show();
            if filter == "open" || revoked() || !tickets_allowed() {
                return Ok(vec![]);
            }
            let answer = tickets(&client(), &filter).await;
            session.checked("support.filter", &answer);
            answer
        },
    );
    let (mut reports, reports_delay) = use_read(
        move || show.cloned(),
        |_| live::Kept::default(),
        move |_| async move {
            let filter = show();
            // Finding the closed reports makes the server read all of them.
            if filter == "ended" {
                (workload.own)();
            } else {
                changes();
            }
            if !cases_allowed() {
                return Ok(vec![]);
            }
            let answer = queue::reports(&client(), &filter).await;
            session.checked("inbox.reports", &answer);
            answer
        },
    );
    use_future(move || async move {
        if !offers(&catalog.peek(), LIST) {
            return;
        }
        let mut after = 0;
        loop {
            live::wait_until_visible().await;
            match client().events(LIST, after).await {
                Ok(mut stream) => loop {
                    match stream.recv().await {
                        Ok(event) => {
                            after = event.cursor;
                            dirty.set(true);
                        }
                        Err(error) if error.code == ErrorCode::Unauthorized => {
                            session.expired.call(());
                            return;
                        }
                        Err(error) if error.code == ErrorCode::Forbidden => {
                            session.memory.refused(LIST);
                            workload.tickets.cancel();
                            workload.tickets.set(Some(Ok(vec![])));
                            revoked.set(true);
                            return;
                        }
                        Err(error) if error.code == ErrorCode::Conflict => {
                            after = 0;
                            break;
                        }
                        Err(_) => break,
                    }
                },
                Err(error) if error.code == ErrorCode::Unauthorized => {
                    session.expired.call(());
                    return;
                }
                Err(error) if error.code == ErrorCode::Forbidden => {
                    session.memory.refused(LIST);
                    workload.tickets.cancel();
                    workload.tickets.set(Some(Ok(vec![])));
                    revoked.set(true);
                    return;
                }
                Err(_) => {}
            }
            live::interval().await;
            dirty.set(true);
        }
    });
    // The socket first replays older changes. Read once for many of them.
    use_future(move || async move {
        if !offers(&catalog.peek(), LIST) {
            return;
        }
        loop {
            live::wait(400).await;
            live::wait_until_visible().await;
            if *dirty.peek() {
                dirty.set(false);
                workload.refresh();
            }
        }
    });
    let accounts = use_accounts();
    // Pin the first result only once both permitted sources have loaded.
    // Reordering on refresh must never move a draft into another thread.
    let mut pinned = use_signal(|| None::<Target>);
    let nav = use_navigator();
    let navigate = use_context::<atoll_ui::ShellNavigation>();
    let composer = use_signal(|| (false, false));
    let (writing, sending) = composer();
    crate::kraken::use_edits(writing || sending, false);
    let mut list = if show() == "open" {
        workload.tickets
    } else {
        filtered
    };
    let tickets = list.read();
    let cases = reports.read();
    let can_read_tickets = tickets_allowed() && !revoked();
    let can_read_reports = cases_allowed();
    let tickets = tickets.as_ref().filter(|_| can_read_tickets);
    let cases = cases.as_ref().filter(|_| can_read_reports);
    let loading = (can_read_tickets && tickets.is_none()) || (can_read_reports && cases.is_none());
    let rows = queue::merge(
        tickets
            .and_then(|result| result.as_deref().ok())
            .unwrap_or_default(),
        cases
            .and_then(|result| result.as_deref().ok())
            .unwrap_or_default(),
    );
    let first = rows.first().filter(|_| !loading).map(|row| row.target);
    let permitted = |target: &Target| match target {
        Target::Conversation(_) => {
            can_read_tickets
                && !matches!(tickets, Some(Err(error)) if error.code == ErrorCode::Forbidden)
        }
        Target::Report(_) => {
            can_read_reports
                && !matches!(cases, Some(Err(error)) if error.code == ErrorCode::Forbidden)
        }
    };
    let automatic = pinned().filter(permitted).or(first);
    use_effect(use_reactive((&automatic,), move |(target,)| {
        if target != *pinned.peek() {
            pinned.set(target);
        }
    }));
    let selected = match &initial {
        Some(id) => Target::parse(id).filter(permitted),
        None => automatic,
    };
    let filters = FILTERS.map(|(id, label)| Choice::new(id, label)).to_vec();
    const SIZE: usize = 8;
    let current = page().min(rows.len().saturating_sub(1) / SIZE);
    let count = rows.len();
    let empty = match show().as_str() {
        "mine" => "Nothing assigned to you",
        "ended" => "Nothing finished yet",
        _ => "The inbox is empty. Players write to you with /support in the game.",
    };
    let visible = rows.into_iter().skip(current * SIZE).take(SIZE);
    let opened = initial.is_some();
    rsx! {
        crate::kraken::LeavePrompt { pending: sending, can_save: false, action: "", on_save: |_| {} }
        div { class: "players-inbox", "data-detail": if opened { "open" } else { "list" },
            section { class: "ui-stack players-queue", aria_label: "Inbox",
                Select { id: "inbox-show", label: "Show", value: show(), options: filters,
                    disabled: writing || sending,
                    hint: writing.then(|| "Send or clear your reply before changing filters.".to_owned()),
                    on_select: move |value| {
                        if writing || sending || show() == value { return; }
                        if let Some(i) = FILTERS.iter().position(|(id,_)| *id == value) {
                            atoll_ui::preferences::write("filter","inbox-show",i);
                        }
                        page.set(0);
                        pinned.set(None);
                        filtered.clear();
                        reports.clear();
                        show.set(value);
                        nav.replace(Tab::Inbox.href(roster.network));
                    } }
                if show() != "open" { {warning(filter_delay, "conversations")} }
                {warning(reports_delay, "reports")}
                if revoked() {
                    Alert { title: "Support access revoked", tone: AlertTone::Danger,
                        body: "Your permission to read support conversations was removed." }
                }
                if let Some(Err(error)) = tickets {
                    Trouble { title: "Couldn’t load conversations", body: list_problem(error), on_retry: move |_| list.restart() }
                }
                if let Some(Err(error)) = cases {
                    Trouble { title: "Couldn’t load reports", body: failure(error), on_retry: move |_| reports.restart() }
                }
                if loading {
                    atoll_ui::page::Waiting { what: "your inbox" }
                } else if count == 0 && !matches!(tickets, Some(Err(_))) && !matches!(cases, Some(Err(_))) {
                    p { class: "ui-caption", "{empty}" }
                } else {
                    ul { class: "players-inbox-list", aria_label: "Inbox items",
                        for entry in visible {
                            InboxRow { key: "{entry.target.id()}", selected: selected == Some(entry.target),
                                opened, owner: entry.owner(&accounts), entry }
                        }
                    }
                    if count > SIZE {
                        div { class: "ui-row",
                            Button { label: "Previous", disabled: current == 0,
                                on_press: move |_| page.set(current.saturating_sub(1)) }
                            Button { label: "Next", disabled: (current + 1) * SIZE >= count,
                                on_press: move |_| page.set(current + 1) }
                        }
                    }
                }
            }
            div { class: if selected.is_none() && !opened { "players-inbox-figures" } else { "players-inbox-detail" },
                if opened {
                    div { class: "players-inbox-back",
                        Button { id: "inbox-back", label: "Back to inbox", icon: atoll_ui::Glyph::ArrowLeft,
                            variant: ButtonVariant::Ghost, size: ControlSize::Small,
                            on_press: move |_| navigate.0.call(Tab::Inbox.href(roster.network)) }
                    }
                }
                match selected {
                // Discard must also reset the composer if Back returns to
                // the same conversation beside the list.
                Some(Target::Conversation(id)) => rsx! {
                    for ticket in [id] {
                        Conversation { key: "{ticket}/{opened}", id: ticket.to_string(), changes, composer }
                    }
                },
                Some(Target::Report(id)) => rsx! { timeline::Report { key: "{id}", id } },
                None if opened => rsx! { p { role: "alert", "This item is unavailable." } },
                None if loading => rsx! {},
                None => rsx! { super::InboxFigures {} },
                }
            }
        }
    }
}

#[component]
fn InboxRow(
    entry: queue::Entry,
    /// Shown beside the list. On a phone only what somebody opened is shown.
    selected: bool,
    opened: bool,
    owner: Option<String>,
) -> Element {
    let roster = use_context::<Roster>();
    let navigate = use_context::<atoll_ui::ShellNavigation>();
    let target = entry.target;
    let name = roster
        .name(entry.player)
        .unwrap_or_else(|| "this player".into());
    let label = match target {
        queue::Target::Conversation(_) => format!("Open conversation with {name}"),
        queue::Target::Report(_) if entry.sent_with_code => {
            format!("Open appeal about {name}. {}", timeline::CODE_NOTICE)
        }
        queue::Target::Report(_) => format!("Open {} about {name}", entry.kind.to_lowercase()),
    };
    let status = [Some(entry.status.to_owned()), owner]
        .into_iter()
        .flatten()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
    rsx! {
        li { class: "players-pick", "data-selected": "{selected}",
            PlayerName { reference: entry.player }
            button { id: "open-{target.id()}", r#type: "button", aria_pressed: selected && opened, aria_label: label,
                onclick: move |_| {
                    navigate.0.call(target.link(roster.network));
                    if matches!(target, queue::Target::Conversation(_)) { focus(TITLE); }
                },
                span { class: "players-inbox-kind ui-caption", title: entry.kind,
                    Icon { glyph: entry.icon, size: 16 }
                    if !status.is_empty() { "{status} · " }
                    When { at: entry.waiting.unwrap_or(entry.updated).to_string() }
                }
                if entry.sent_with_code {
                    span { class: "ui-caption", {timeline::CODE_NOTICE} }
                }
                if let queue::Target::Conversation(id) = target {
                    Snippet { id }
                } else if let Some(reason) = entry.reason {
                    span { class: "players-snippet", "{reason}" }
                }
            }
        }
    }
}

pub(crate) fn ticket_link(network: atoll_types::NetworkId, id: TicketId) -> String {
    crate::Route::Support {
        network: Some(network.to_string()),
        case: Some(id.to_string()),
    }
    .to_string()
}

/// Fetch just the first message of each visible conversation. The inbox
/// listing has no text. Fetching a message marks it delivered to staff.
#[component]
pub(crate) fn Snippet(id: TicketId) -> Element {
    let client = use_context::<Session>().client;
    let first = use_resource(move || async move {
        read::<Thread>(
            &client(),
            "support.get",
            &json!({"id":id,"limit":1,"before":2}),
        )
        .await
    });
    let view = first.read();
    let line = view
        .as_ref()
        .and_then(|r| r.as_ref().ok())
        .and_then(|t| t.messages.first());
    rsx! {
        if let Some(line) = line {
            span { class: "players-snippet", "{line.body}" }
        }
    }
}

fn status(ticket: &Ticket, accounts: &[Account], mine: bool) -> String {
    let ended = matches!(ticket.state, State::Resolved | State::Closed);
    let owner = ticket
        .assignee
        .as_deref()
        .filter(|_| !ended)
        .and_then(|owner| accounts::has(accounts, owner, mine));
    [Some(ticket.state.label().to_owned()), owner]
        .into_iter()
        .flatten()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
}

#[component]
fn Conversation(
    id: String,
    mut changes: Signal<u64>,
    mut composer: Signal<(bool, bool)>,
) -> Element {
    let session = use_context::<Session>();
    let client = session.client;
    let offers = |name: &str| session.catalog.read().iter().any(|op| op.name == name);
    let accounts = use_accounts();
    let roster = use_context::<Roster>();
    let (notes, answers) = (offers(NOTES), offers(REPLY));
    let feedback = use_context::<crate::actions::Feedback>();
    let mut lines = use_signal(Messages::default);
    let mut busy = use_signal(|| false);
    let mut problem = use_signal(|| None::<String>);
    let mut asking = use_signal(|| None::<Ticket>);
    let mut review = use_signal(|| None::<(Proposal, String)>);
    let mut loading = use_signal(|| false);
    let mut draft = use_signal(String::new);
    let mut sending = use_signal(|| false);
    use_effect(move || {
        let state = (!draft.read().is_empty(), sending());
        if *composer.peek() != state {
            composer.set(state);
        }
    });
    use_drop(move || {
        if let Ok(mut state) = composer.try_write() {
            *state = (false, false);
        }
    });
    let mut unsent = use_signal(|| None::<String>);
    // Kept until the server answered, so that a retry is the same message.
    let mut key = use_signal(|| None::<OperationId>);
    let target = id.clone();
    let (mut thread, delay) = use_kept(move || {
        let id = target.clone();
        async move {
            changes();
            let input = json!({"id": id, "limit": PAGE});
            let found = read::<Thread>(&client(), "support.get", &input).await?;
            lines.write().merge(None, &found);
            Ok::<_, ApiError>(found)
        }
    });
    // Opening a conversation goes to its title.
    let mut opened = use_signal(|| false);
    use_effect(move || {
        if !matches!(&*thread.read(), Some(Ok(_))) || roster.selected().is_some() {
            return;
        }
        if *opened.peek() {
            rescue_focus(TITLE);
        } else {
            opened.set(true);
            focus(TITLE);
        }
    });
    let shown = thread.read();
    let current = match &*shown {
        None => return rsx! { Spinner { label: "Loading the conversation…" } },
        Some(Err(error)) => {
            return rsx! {
                Trouble { title: "Conversation unavailable", body: refused(error), on_retry: move |_| thread.restart() }
            };
        }
        Some(Ok(thread)) => thread.clone(),
    };
    let ticket = current.ticket.clone();
    let press = {
        let ticket = ticket.clone();
        let name = roster
            .name(ticket.player)
            .unwrap_or_else(|| "this player".into());
        move |action: &'static str| {
            if *busy.peek() || *sending.peek() || review.peek().is_some() {
                return;
            }
            let Some((_, operation)) = control(action) else {
                return;
            };
            problem.set(None);
            if action == "assign" {
                asking.set(Some(ticket.clone()));
                return;
            }
            let input = input(&ticket, action, "");
            if action == "close" {
                let mut scope = session.scope();
                scope.target.clone_from(&name);
                review.set(Some((Proposal { title: "Close the conversation".into(), operation, input, scope, destructive:false },
                    "Closing starts the retention period. The player can write again for up to 14 days or until deletion, whichever comes first. After 30 unanswered messages, staff must reopen it and reply.".into())));
                return;
            }
            busy.set(true);
            let href = ticket_link(roster.network, ticket.id);
            spawn(async move {
                match apply(client(), operation, input).await {
                    Err(error) => problem.set(Some(refused(&error))),
                    Ok(()) => feedback.saved(
                        match action {
                            "claim" => "You have this conversation now.",
                            "release" => "Nobody has this conversation now.",
                            "escalate" => "Conversation escalated.",
                            "resolve" => "Conversation solved.",
                            "reopen" => "Conversation reopened.",
                            _ => "Waiting status updated.",
                        },
                        href,
                    ),
                }
                busy.set(false);
                changes += 1;
            });
        }
    };
    let route = reply::path(&current, answers);
    let send = {
        let ticket = ticket.clone();
        move |text: String| {
            let Some(route) = route else { return };
            if *sending.peek() || *busy.peek() || review.peek().is_some() {
                return;
            }
            let body = single_line(&text);
            if body.is_empty() || body.encode_utf16().count() > reply::LIMIT {
                return;
            }
            let previous = *key.peek();
            let Some(chosen) = previous.or_else(new_key) else {
                unsent.set(Some("Couldn’t prepare this reply. Try again.".into()));
                return;
            };
            key.set(Some(chosen));
            sending.set(true);
            unsent.set(None);
            let ticket = ticket.clone();
            spawn(async move {
                match reply::send(client(), &ticket, route, chosen, &body, previous.is_some()).await
                {
                    Ok(reply::Outcome::EarlierVersion) => {
                        key.set(None);
                        unsent.set(Some("The earlier reply is already in this conversation. Your edit is still here. Send again to post it separately.".into()));
                    }
                    Ok(reply::Outcome::Queued) => {
                        draft.set(String::new());
                        key.set(None);
                    }
                    Err(message) => unsent.set(Some(message)),
                }
                sending.set(false);
                changes += 1;
            });
        }
    };
    let older = {
        let id = id.clone();
        move |()| {
            let Some(first) = lines.peek().rows.keys().next().copied() else {
                return;
            };
            let input = json!({"id": id, "limit": PAGE, "before": first});
            loading.set(true);
            spawn(async move {
                match read::<Thread>(&client(), "support.get", &input).await {
                    Ok(page) => lines.write().merge(Some(first), &page),
                    Err(error) => problem.set(Some(refused(&error))),
                }
                loading.set(false);
            });
        }
    };
    let more = lines.read().more;
    let blocked = route.is_none().then(|| no_reply(&current, answers));
    let player = roster
        .name(ticket.player)
        .unwrap_or_else(|| "Player".into());
    rsx! {
        section { class: "ui-stack studio-support-thread", aria_labelledby: TITLE,
            {warning(delay, "this conversation")}
            Header { ticket: ticket.clone(), accounts: accounts.clone(), mine: route == Some(reply::Path::Owned), actions: current.actions.clone(), busy: busy() || sending() || review.read().is_some(),
                on_action: press }
            if let Some(message) = problem() {
                Alert { title: "The change was not confirmed", tone: AlertTone::Warning, body: message }
            }
            transcript::Transcript { lines, player: player.clone(), reference: ticket.player,
                accounts: accounts.clone(), loading: loading(), on_load_older: more.then(|| EventHandler::new(older)) }
            reply::Answer { value: draft(), pending: sending(), error: unsent(), blocked,
                suspended: busy() || review.read().is_some() || asking.read().is_some(),
                on_edit: move |text| {
                    unsent.set(None);
                    draft.set(text);
                }, on_send: send }
            if notes {
                Notes { id: id.clone(), changes, accounts: accounts.clone() }
            }
            if roster.selected().is_none() {
                Details { label: "Technical details",
                    super::Figures {}
                    CopyField { label: "Conversation ID", value: ticket.id.to_string() }
                    CopyField { label: "Player reference", value: ticket.player.to_string() }
                    if let Some(owner) = ticket.assignee { CopyField { label: "Owner ID", value: owner } }
                }
            }
        }
        if let Some(original) = asking() {
            Handover {
                current: original.assignee.clone().unwrap_or_default(),
                on_dismiss: move |_| asking.set(None),
                on_review: move |person: Recipient| {
                    let mut scope = session.scope();
                    scope.target.clone_from(&player);
                    let proposal = Proposal { title:"Hand over".into(), operation:"support.assign",
                        input:input(&original,"assign",&person.id), scope, destructive:false };
                    asking.set(None);
                    let explanation = if person.display_name == "You" {
                        "Take over this conversation.".into()
                    } else {
                        format!("Pass the conversation to {}.", person.display_name)
                    };
                    review.set(Some((proposal, explanation)));
                }
            }
        }
        if let Some((proposal, explanation)) = review() {
            crate::staff::Change { proposal, explanation,
                on_applied: move |_| changes += 1,
                on_close: move |_| { review.set(None); thread.restart(); } }
        }
    }
}

fn handover_choices(mut people: Vec<Recipient>, current: &str) -> Vec<Recipient> {
    people.retain(|person| person.id != current);
    people
}

#[component]
fn Handover(
    current: String,
    on_dismiss: EventHandler<()>,
    on_review: EventHandler<Recipient>,
) -> Element {
    let session = use_context::<Session>();
    let mut people = use_resource(move || {
        let current = current.clone();
        async move {
            accounts::recipients(&(session.client)(), "support.responders")
                .await
                .map(|people| handover_choices(people, &current))
        }
    });
    let mut assignee = use_signal(String::new);
    let result = people.read();
    let selected = result
        .as_ref()
        .and_then(|r| r.as_ref().ok())
        .and_then(|list| list.iter().find(|p| p.id == assignee()))
        .cloned();
    rsx! {
        Modal { id: "support-confirm", title: "Hand over the conversation", kind: ModalKind::Form,
            on_dismiss,
            actions: rsx! {
                Button { id: "support-review-handover", label: "Review handover", variant: ButtonVariant::Primary, disabled: selected.is_none(),
                    on_press: move |_| {
                        if let Some(person) = selected.clone() {
                            on_review.call(person);
                        }
                    } }
            },
            match &*result {
                None => rsx! { Spinner { label: "Finding staff who can reply…" } },
                Some(Err(_)) => rsx! {
                    p { role:"alert", "Couldn’t load staff who can reply." }
                    Button { label:"Try again", on_press:move |_| people.restart() }
                },
                Some(Ok(list)) if list.is_empty() => rsx! {
                    p { "Nobody else can take over this conversation." }
                },
                Some(Ok(list)) => rsx! {
                    AccountField { id: "support-assignee", value: assignee(), accounts:list.clone(), disabled:false,
                        on_edit: move |text| assignee.set(text) }
                },
            }
        }
    }
}

/// Title, state and the actions the server offers. Pure.
#[component]
pub(crate) fn Header(
    ticket: Ticket,
    accounts: Vec<Account>,
    /// The reader is the one who answers it.
    #[props(default)]
    mine: bool,
    actions: Vec<String>,
    busy: bool,
    on_action: EventHandler<&'static str>,
) -> Element {
    // Static names, so that a handler can keep one.
    const ORDER: [&str; 9] = [
        "claim",
        "assign",
        "release",
        "wait_player",
        "wait_staff",
        "escalate",
        "resolve",
        "close",
        "reopen",
    ];
    let offered = ORDER
        .into_iter()
        .filter(|name| actions.iter().any(|a| a == name))
        // An answer takes the conversation. Taking it first is for a team.
        .filter(|name| *name != "claim" || !accounts::alone(&accounts))
        .filter_map(|name| Some((name, control(name)?.0)));
    let (visible, extra): (Vec<_>, Vec<_>) = offered.partition(|(action, _)| {
        *action == "reopen" || (*action == "resolve" && ticket.first_reply_at.is_some())
    });
    let items = extra
        .iter()
        .map(|(name, label)| MenuItem::new(*name, *label))
        .collect::<Vec<_>>();
    rsx! {
        header { class: "ui-stack",
            div { class: "ui-row",
                h2 { id: TITLE, tabindex: "-1", PlayerName { reference: ticket.player } }
                span { class: "ui-caption", "{status(&ticket, &accounts, mine)}" }
            }
            div { class: "ui-row", role: "group", aria_label: "Conversation actions",
                for (action, label) in visible {
                    Button { key: "{action}", id: "support-{action}", label, disabled: busy,
                        variant: ButtonVariant::Secondary, size: ControlSize::Small,
                        on_press: move |_| on_action.call(action) }
                }
                if !items.is_empty() {
                    DropdownMenu { id: "support-actions", label: "More actions", disabled: busy, items,
                        on_select: move |name: String| {
                            if let Some((action, _)) = extra.iter().find(|(action, _)| *action == name) {
                                on_action.call(*action);
                            }
                        } }
                }
            }
        }
    }
}

#[component]
pub(crate) fn Notes(
    id: String,
    changes: Signal<u64>,
    accounts: Vec<Account>,
    #[props(default)] profile: bool,
) -> Element {
    let client = use_context::<Session>().client;
    let mut changes = changes;
    let feedback = use_context::<crate::actions::Feedback>();
    let router = router();
    let mut draft = use_signal(String::new);
    let mut busy = use_signal(|| false);
    let mut problem = use_signal(|| None::<String>);
    let mut key = use_signal(|| None::<(OperationId, String)>);
    let target = id.clone();
    let (mut notes, delay) = use_kept(move || {
        let id = target.clone();
        async move {
            changes();
            read::<Vec<Note>>(&client(), NOTES, &json!({"id": id})).await
        }
    });
    let add = move |text: String| {
        if *busy.peek() {
            return;
        }
        let body = single_line(&text);
        let kept = key.peek().clone().filter(|(_, same)| *same == body);
        let Some(chosen) = kept.map(|(id, _)| id).or_else(new_key) else {
            return;
        };
        key.set(Some((chosen, body.clone())));
        busy.set(true);
        problem.set(None);
        let input = json!({"id": id, "key": chosen, "body": body});
        let address = router.full_route_string();
        spawn(async move {
            match apply(client(), "support.note.add", input).await {
                Ok(()) => {
                    feedback.saved("Staff note saved.", address);
                    draft.set(String::new());
                    key.set(None);
                }
                Err(error) => problem.set(Some(refused(&error))),
            }
            busy.set(false);
            changes += 1;
        });
    };
    let found = match &*notes.read() {
        Some(Ok(found)) => found.clone(),
        Some(Err(error)) => {
            return rsx! {
                Alert { title: "Notes unavailable", tone: AlertTone::Warning, body: refused(error) }
                Button { label: "Try again", on_press: move |_| notes.restart() }
            };
        }
        None => vec![],
    };
    rsx! {
        {warning(delay, "staff notes")}
        NotesPanel { notes: found, accounts, profile, draft: draft(), busy: busy(), problem: problem(),
            on_edit: move |text| draft.set(text), on_add: add }
    }
}

/// Private notes, set apart from the replies in look and words. Pure.
#[component]
pub(crate) fn NotesPanel(
    #[props(default)] profile: bool,
    notes: Vec<Note>,
    #[props(default)] accounts: Vec<Account>,
    draft: String,
    busy: bool,
    problem: Option<String>,
    on_edit: EventHandler<String>,
    on_add: EventHandler<String>,
) -> Element {
    let text = draft.clone();
    let empty = draft.trim().is_empty();
    let prefix = if profile {
        "profile-support"
    } else {
        "support"
    };
    rsx! {
        if !notes.is_empty() {
            section { class: "ui-stack studio-support-notes", aria_label: "Staff notes",
                span { class: "players-mask", "Staff only" }
                ul { class: "ui-stack", role: "list", aria_label: "Notes",
                    for note in notes {
                        li { key: "{note.id}",
                            p { class: "ui-caption", "{accounts::name(&accounts, &note.by)} · " When { at: note.at.to_string() } }
                            p { "{note.body}" }
                        }
                    }
                }
            }
        }
        Details { label: "Add a note for the team",
            div { class: "ui-stack",
                TextArea { id: "{prefix}-note", label: "New staff note", value: draft, rows: 2,
                    max_length: 2000, counter: text.encode_utf16().count() >= 900, read_only: busy, on_edit, error: problem,
                    hint: "Players never see these notes." }
                Button { id: "{prefix}-note-add", label: "Save note for staff", disabled: empty || busy,
                    pending: busy.then(|| "Saving".to_owned()),
                    on_press: move |_| on_add.call(text.clone()) }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_handover_needs_a_different_responder() {
        let current = thread().ticket.assignee.unwrap();
        let responder = Recipient {
            id: current.clone(),
            display_name: "Desk".into(),
        };
        assert!(handover_choices(vec![responder.clone()], &current).is_empty());
        let me = Recipient {
            id: "another".into(),
            display_name: "You".into(),
        };
        let choices = handover_choices(vec![responder, me], &current);
        assert_eq!(choices.len(), 1);
        assert_eq!(choices[0].display_name, "You");
    }

    #[tokio::test]
    async fn a_changed_page_restarts_the_whole_conversation_list_once() {
        let conflict = || Err(ApiError::new(ErrorCode::Conflict, "Changed list"));
        let mut complete = vec![thread().ticket; 101];
        let last = TicketId::generate();
        complete[100].id = last;
        let mut pages = [conflict(), Ok(complete)].into_iter();
        let data = coherent_list(|| std::future::ready(pages.next().unwrap()))
            .await
            .unwrap();
        assert_eq!(data.len(), 101);
        assert_eq!(data[100].id, last);

        let mut again = [conflict(), conflict(), Ok(vec![])].into_iter();
        let error = coherent_list(|| std::future::ready(again.next().unwrap()))
            .await
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::Conflict);
        assert!(!list_problem(&error).contains("owner"));
        let mut denied = [Err(ApiError::new(ErrorCode::Forbidden, "Access removed"))].into_iter();
        let error = coherent_list(|| std::future::ready(denied.next().unwrap()))
            .await
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::Forbidden);
    }

    pub(super) fn thread() -> Thread {
        let at = "2026-12-23T15:31:00Z";
        serde_json::from_value(json!({
            "ticket": {
                "id": "tkt_01J00000000000000000000001", "player": PlayerRef::generate(),
                "revision": 4, "state": "waiting_staff", "assignee": "acc_01J000000000000000000STAFF",
                "opened_at": at, "started_at": at, "updated_at": at, "first_reply_at": null,
                "ended_at": null, "waiting_since": at, "last": 2, "player_delivered": 0,
                "player_read": 0, "staff_delivered": 1, "history": []
            },
            "actions": ["assign", "wait_player", "resolve", "close", "reply"],
            "messages": [
                {"seq": 1, "at": at, "from": "player", "body": "<b>Help</b>", "via": "game", "delivery": "delivered"},
                {"seq": 2, "at": at, "from": {"staff": "acc_01J000000000000000000STAFF"},
                 "body": "Which world?", "via": "web", "delivery": "queued"}
            ],
            "more": false
        }))
        .unwrap()
    }

    fn html(view: fn() -> Element) -> String {
        let mut dom = VirtualDom::new(view);
        dom.rebuild_in_place();
        dioxus::ssr::render(&dom)
    }

    #[test]
    fn handover_and_close_keep_the_observed_revision() {
        let ticket = thread().ticket;
        assert_eq!(control("assign"), Some(("Hand over", "support.assign")));
        assert_eq!(
            status(&ticket, &[], false),
            "Waiting for the team · Somebody from the team has this"
        );
        assert_eq!(
            status(&ticket, &[], true),
            "Waiting for the team · You have this"
        );
        assert_eq!(
            input(&ticket, "close", "")["expected_revision"],
            ticket.revision
        );
    }

    #[test]
    fn sending_claims_only_when_it_is_a_permitted_first_step() {
        let mut view = thread();
        assert_eq!(reply::path(&view, true), Some(reply::Path::Owned));
        assert_eq!(reply::path(&view, false), None);
        view.ticket.state = State::Unassigned;
        view.ticket.assignee = None;
        view.actions = vec!["claim".into(), "assign".into()];
        assert_eq!(reply::path(&view, true), Some(reply::Path::ClaimFirst));
        assert_eq!(reply::path(&view, false), None);
        assert_eq!(status(&view.ticket, &[], false), "");
        view.ticket.state = State::Escalated;
        view.actions = vec!["assign".into()];
        assert_eq!(reply::path(&view, true), None);
        view.ticket.state = State::Closed;
        view.actions = vec!["reopen".into()];
        assert_eq!(reply::path(&view, true), None);
        view.ticket = thread().ticket;
        view.actions = vec!["assign".into(), "close".into()];
        assert_eq!(reply::path(&view, true), None);
    }

    #[test]
    fn the_composer_says_what_really_helps() {
        let mut thread = thread();
        let mut check = |state, owner: Option<&str>, actions: &[&str], answers, expected: &str| {
            thread.ticket.state = state;
            thread.ticket.assignee = owner.map(Into::into);
            thread.actions = actions.iter().map(|action| (*action).into()).collect();
            assert_eq!(no_reply(&thread, answers), expected);
        };
        let owner = Some("acc_01J000000000000000000STAFF");
        // A moderator, in every state.
        let moderator = "This account reads and assigns conversations but does not answer them. A supporter answers.";
        check(
            State::WaitingStaff,
            owner,
            &["assign", "escalate"],
            false,
            moderator,
        );
        check(
            State::Unassigned,
            None,
            &["assign", "escalate"],
            false,
            moderator,
        );
        let reader =
            "This account reads conversations but does not answer them. A supporter answers.";
        check(State::Closed, owner, &[], false, reader);

        check(
            State::Closed,
            owner,
            &["reopen"],
            true,
            "Reopen this conversation to answer it.",
        );
        // A newer conversation of the player is open.
        check(
            State::Closed,
            owner,
            &[],
            true,
            "This conversation has ended.",
        );
        check(
            State::Escalated,
            None,
            &[],
            true,
            "You cannot take this conversation. Ask a moderator to hand it over.",
        );
        check(
            State::WaitingStaff,
            owner,
            &[],
            true,
            "Another staff member owns this conversation. Ask a moderator to hand it over.",
        );
        check(
            State::WaitingStaff,
            owner,
            &["assign"],
            true,
            "Another staff member owns this conversation. Hand it over to yourself to answer.",
        );
    }

    #[test]
    fn a_refresh_after_a_gap_keeps_all_earlier_messages_reachable() {
        let page = |start: u64| {
            let mut page = thread();
            page.messages[0].seq = start;
            page.messages[1].seq = start + 1;
            page.more = start > 1;
            page
        };
        let mut lines = Messages::default();
        lines.merge(None, &page(3));
        lines.merge(None, &page(7));
        // The reply to Load older at 3 arrived after 7 replaced that page.
        lines.merge(Some(3), &page(1));
        assert!(lines.more);
        assert_eq!(lines.rows.keys().copied().collect::<Vec<_>>(), [7, 8]);
        for first in [7, 5, 3] {
            assert!(lines.more);
            lines.merge(Some(first), &page(first - 2));
        }
        // An adjacent refresh keeps the loaded history back to the start.
        lines.merge(None, &page(9));
        assert!(lines.rows.keys().copied().eq(1..=10));
        assert!(!lines.more);
    }

    #[test]
    fn messages_keep_their_order_and_delivery() {
        let lines: BTreeMap<_, _> = thread()
            .messages
            .into_iter()
            .rev()
            .map(|l| (l.seq, l))
            .collect();
        let shown: Vec<_> = lines.values().collect();
        assert_eq!(shown[0].body, "<b>Help</b>");
        assert_eq!(transcript::author(shown[0], &[], "Diver"), "Diver");
        assert_eq!(transcript::delivery(shown[0]), None);
        assert_eq!(transcript::author(shown[1], &[], "Diver"), "Staff member");
        assert_eq!(transcript::delivery(shown[1]), Some("Queued"));
        assert_eq!(time(shown[1].at), "15:31");
    }

    #[test]
    fn actions_send_the_revision_that_was_read() {
        let ticket = thread().ticket;
        let sent = input(&ticket, "wait_player", "");
        assert_eq!(sent["expected_revision"], 4);
        assert_eq!(sent["waiting_for"], "player");
        assert_eq!(input(&ticket, "assign", " acc_x ")["assignee"], "acc_x");
        assert_eq!(input(&ticket, "close", "acc_x").get("assignee"), None);
        assert_eq!(control("reply"), None);
        assert_eq!(single_line(" one\n\n two\tthree "), "one two three");
    }

    #[test]
    fn notes_look_different_and_say_that_players_never_see_them() {
        let html = html(|| {
            let note = Note {
                id: "op_1".into(),
                at: "2026-12-23T15:31:00Z".parse().unwrap(),
                by: "acc_01J000000000000000000STAFF".into(),
                body: "Known problem".into(),
            };
            rsx! {
                NotesPanel { notes: vec![note], draft: "", busy: false, on_edit: |_| {}, on_add: |_| {} }
            }
        });
        for part in [
            "studio-support-notes",
            "Staff only",
            "Players never see these notes.",
            "Known problem",
            "Save note for staff",
        ] {
            assert!(html.contains(part), "{part} missing in {html}");
        }
        assert!(!html.contains("ui-composer"));
    }
}
