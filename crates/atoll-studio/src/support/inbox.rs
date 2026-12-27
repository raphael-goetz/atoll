//! The support inbox: conversations of the selected network, one thread with
//! its composer, and the private notes beside it.
//!
//! The page shows only the actions that `support.get` returned for this
//! account. Sending messages and quick state changes plan and apply from the
//! button press. Handover and closing first show the exact revision for review.
//! Changes arrive over the event socket and carry no content. The page reads
//! the list and the open thread again.

mod reply;
mod transcript;

use std::collections::BTreeMap;

use super::{
    Workload,
    accounts::{self, Account, AccountField, use_accounts},
};
use atoll_client::Client;
use atoll_types::{ApiError, ErrorCode, OperationId, TicketId, Timestamp, players::PlayerRef};
use atoll_ui::{
    Alert, AlertTone, Button, ButtonVariant, Choice, ControlSize, DropdownMenu, EmptyKind,
    EmptyState, MenuItem, Modal, ModalKind, Select, Spinner, TextArea,
    page::{Ago, CopyField, Details, Trouble},
};
use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    instances::{Proposal, read},
    live,
    player::PlayerName,
    staff::{Roster, Tab, problem as failure},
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
            Self::Unassigned => "Nobody has taken this yet",
            Self::Assigned => "Assigned",
            Self::WaitingPlayer => "Waiting for the player",
            Self::WaitingStaff => "Waiting for staff",
            Self::Escalated => "Escalated",
            Self::Resolved => "Resolved",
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
fn rescue_focus() {
    #[cfg(target_arch = "wasm32")]
    {
        let lost = web_sys::window()
            .and_then(|w| w.document())
            .is_some_and(|d| {
                d.active_element()
                    .is_none_or(|e| e.tag_name().eq_ignore_ascii_case("body"))
            });
        if lost {
            focus(TITLE);
        }
    }
}

async fn apply(client: Client, operation: &str, input: Value) -> Result<(), ApiError> {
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
        "claim" => ("Claim", "support.claim"),
        "assign" => ("Hand over", "support.assign"),
        "release" => ("Release", "support.release"),
        "wait_player" => ("Wait for the player", "support.wait"),
        "wait_staff" => ("Wait for staff", "support.wait"),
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
    let session = use_context::<Session>();
    let client = session.client;
    let roster = use_context::<Roster>();
    let mut workload = use_context::<Workload>();
    let mut changes = workload.changes;
    const FILTERS: [&str; 5] = ["open", "mine", "unassigned", "waiting_for_staff", "ended"];
    let mut show = use_signal(|| {
        let saved = atoll_ui::preferences::read("filter", "support-show").unwrap_or_default();
        FILTERS.get(saved).copied().unwrap_or("open").to_owned()
    });
    let mut page = use_signal(|| 0usize);
    let mut dirty = use_signal(|| false);
    let mut revoked = use_signal(|| false);
    let mut filtered = use_resource(move || async move {
        changes();
        let filter = show();
        if filter == "open" {
            return Ok(vec![]);
        }
        crate::control::list::<Ticket>(&client(), LIST, json!({"show":filter,"limit":200})).await
    });
    use_future(move || async move {
        let mut after = 0;
        loop {
            match client().events(LIST, after).await {
                Ok(mut stream) => loop {
                    match stream.recv().await {
                        Ok(event) => {
                            after = event.cursor;
                            dirty.set(true);
                        }
                        Err(error) if error.code == ErrorCode::Forbidden => {
                            workload.tickets.cancel();
                            workload.tickets.set(Some(Ok(vec![])));
                            revoked.set(true);
                            return;
                        }
                        Err(_) => break,
                    }
                },
                Err(error) if error.code == ErrorCode::Forbidden => {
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
        loop {
            live::wait(400).await;
            if *dirty.peek() {
                dirty.set(false);
                changes += 1;
            }
        }
    });
    // A reply belongs to the thread in which it was typed. Keep that
    // thread mounted if a new message changes the waiting order.
    let mut pinned = use_signal(|| None::<TicketId>);
    use_effect(move || {
        let list = if show() == "open" {
            workload.tickets
        } else {
            filtered
        };
        if let Some(Ok(rows)) = &*list.read()
            && let Some(row) = rows.first()
            && pinned.peek().is_none()
        {
            pinned.set(Some(row.id));
        }
    });
    let nav = use_navigator();
    if revoked() {
        return rsx! {
            Alert { title: "Support access revoked", tone: AlertTone::Danger,
                body: "Your permission to read support conversations was removed." }
        };
    }
    let filters = [
        ("open", "All open"),
        ("mine", "Mine"),
        ("unassigned", "Unassigned"),
        ("waiting_for_staff", "Waiting for staff"),
        ("ended", "Resolved and closed"),
    ]
    .map(|(id, label)| Choice::new(id, label))
    .to_vec();
    let mut list = if show() == "open" {
        workload.tickets
    } else {
        filtered
    };
    let found = list.read();
    let tickets = match &*found {
        None => return rsx! { atoll_ui::page::Waiting { what: "conversations" } },
        Some(Err(error)) => {
            return rsx! {
                Trouble { title: "Couldn’t load conversations", body: refused(error), on_retry: move |_| list.restart() }
            };
        }
        Some(Ok(tickets)) => tickets,
    };
    let selected = match initial {
        Some(id) => id.parse::<TicketId>().ok(),
        None => pinned().or_else(|| tickets.first().map(|t| t.id)),
    };
    const SIZE: usize = 8;
    let current = page().min(tickets.len().saturating_sub(1) / SIZE);
    let visible = tickets
        .iter()
        .skip(current * SIZE)
        .take(SIZE)
        .collect::<Vec<_>>();
    rsx! {
        div { class: "players-inbox",
            section { class: "ui-stack", aria_label: "Conversations",
                Select { id: "support-show", label: "Show", value: show(), options: filters,
                    on_select: move |value| {
                        if let Some(i) = FILTERS.iter().position(|v| *v == value) {
                            atoll_ui::preferences::write("filter","support-show",i);
                        }
                        page.set(0);
                        pinned.set(None);
                        filtered.clear();
                        show.set(value);
                        nav.replace(Tab::Support.href(roster.network));
                    } }
                if tickets.is_empty() {
                    EmptyState { title: "No conversations here", kind: EmptyKind::NoMatches, compact: true,
                        guidance: if show() == "open" { "Players start one with /support in the game." } else { "Choose All open to see other conversations." } }
                } else {
                    ul { class: "players-inbox-list", aria_label: "Support conversations",
                        for ticket in visible {
                            li { key: "{ticket.id}", class: "players-pick", "data-selected": "{selected == Some(ticket.id)}",
                                PlayerName { reference: ticket.player }
                                button { id: "open-{ticket.id}", r#type: "button", aria_pressed: selected == Some(ticket.id),
                                    aria_label: format!("Open conversation with {}", roster.name(ticket.player).as_deref().unwrap_or("this player")),
                                    onclick: {
                                        let id = ticket.id;
                                        move |_| { nav.push(ticket_link(roster.network, id)); focus(TITLE); }
                                    },
                                    Snippet { id: ticket.id }
                                    span { class: "ui-caption",
                                        if let Some(since) = ticket.waiting_since {
                                            "Waiting · " Ago { at: since.to_string() }
                                        } else {
                                            "{ticket.state.label()} · " Ago { at: ticket.updated_at.to_string() }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    if tickets.len() > SIZE {
                        div { class: "ui-row",
                            Button { label: "Previous", disabled: current == 0,
                                on_press: move |_| page.set(current.saturating_sub(1)) }
                            Button { label: "Next", disabled: (current + 1) * SIZE >= tickets.len(),
                                on_press: move |_| page.set(current + 1) }
                        }
                    }
                }
            }
            for id in selected {
                Conversation { key: "{id}", id: id.to_string(), changes }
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

fn status(ticket: &Ticket, accounts: &[Account]) -> String {
    let Some(owner) = ticket.assignee.as_deref() else {
        return ticket.state.label().into();
    };
    let name = accounts::name(accounts, owner);
    if ticket.state == State::Assigned {
        format!("Assigned to {name}")
    } else {
        format!("{} · {name}", ticket.state.label())
    }
}

#[component]
fn Conversation(id: String, mut changes: Signal<u64>) -> Element {
    let session = use_context::<Session>();
    let client = session.client;
    let offers = |name: &str| session.catalog.read().iter().any(|op| op.name == name);
    let accounts = use_accounts();
    let roster = use_context::<Roster>();
    let (notes, answers) = (offers(NOTES), offers(REPLY));
    let feedback = use_context::<crate::actions::Feedback>();
    let mut lines = use_signal(BTreeMap::<u64, Line>::new);
    let mut busy = use_signal(|| false);
    let mut problem = use_signal(|| None::<String>);
    let mut asking = use_signal(|| None::<Ticket>);
    let mut review = use_signal(|| None::<(Proposal, String)>);
    let mut assignee = use_signal(String::new);
    let mut loading = use_signal(|| false);
    let mut draft = use_signal(String::new);
    let mut sending = use_signal(|| false);
    let mut unsent = use_signal(|| None::<String>);
    // Kept until the server answered, so that a retry is the same message.
    let mut key = use_signal(|| None::<(OperationId, String)>);
    let target = id.clone();
    let mut thread = use_resource(move || {
        let id = target.clone();
        async move {
            changes();
            let input = json!({"id": id, "limit": PAGE});
            let found = read::<Thread>(&client(), "support.get", &input).await?;
            lines
                .write()
                .extend(found.messages.iter().map(|line| (line.seq, line.clone())));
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
            rescue_focus();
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
                assignee.set(String::new());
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
                            "claim" => "Conversation claimed.",
                            "release" => "Conversation released.",
                            "escalate" => "Conversation escalated.",
                            "resolve" => "Conversation resolved.",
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
            let kept = key.peek().clone().filter(|(_, same)| *same == body);
            let Some(chosen) = kept.map(|(id, _)| id).or_else(new_key) else {
                unsent.set(Some("Couldn’t prepare this reply. Try again.".into()));
                return;
            };
            key.set(Some((chosen, body.clone())));
            sending.set(true);
            unsent.set(None);
            let ticket = ticket.clone();
            spawn(async move {
                match reply::send(client(), &ticket, route, chosen, &body).await {
                    Ok(()) => {
                        feedback.saved("Reply queued.", ticket_link(roster.network, ticket.id));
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
            let Some(first) = lines.peek().keys().next().copied() else {
                return;
            };
            let input = json!({"id": id, "limit": PAGE, "before": first});
            loading.set(true);
            spawn(async move {
                match read::<Thread>(&client(), "support.get", &input).await {
                    Ok(page) => lines
                        .write()
                        .extend(page.messages.into_iter().map(|line| (line.seq, line))),
                    Err(error) => problem.set(Some(refused(&error))),
                }
                loading.set(false);
            });
        }
    };
    let more = lines.read().keys().next().is_some_and(|first| *first > 1);
    let blocked = route.is_none().then(|| no_reply(&current, answers));
    let player = roster
        .name(ticket.player)
        .unwrap_or_else(|| "Player".into());
    rsx! {
        section { class: "ui-stack studio-support-thread", aria_labelledby: TITLE,
            Header { ticket: ticket.clone(), accounts: accounts.clone(), actions: current.actions.clone(), busy: busy() || sending() || review.read().is_some(),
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
                    CopyField { label: "Conversation ID", value: ticket.id.to_string() }
                    CopyField { label: "Player reference", value: ticket.player.to_string() }
                    if let Some(owner) = ticket.assignee { CopyField { label: "Owner ID", value: owner } }
                }
            }
        }
        if let Some(original) = asking() {
            Modal { id: "support-confirm", title: "Hand over the conversation", kind: ModalKind::Form,
                on_dismiss: move |_| asking.set(None),
                actions: rsx! {
                    Button { label: "Review handover", variant: ButtonVariant::Primary, disabled: assignee().trim().is_empty(),
                        on_press: {
                            let accounts = accounts.clone();
                            move |_| {
                                let mut scope = session.scope();
                                scope.target.clone_from(&player);
                                let next = accounts::name(&accounts,assignee().trim());
                                let proposal = Proposal { title:"Hand over".into(), operation:"support.assign",
                                    input:input(&original,"assign",&assignee()), scope, destructive:false };
                                asking.set(None);
                                review.set(Some((proposal,format!("Pass the conversation to {next}."))));
                            }
                        } }
                },
                AccountField { id: "support-assignee", value: assignee(), accounts, disabled: busy(),
                    on_edit: move |text| assignee.set(text) }
                p { "Choose someone who can answer support conversations in this network." }
            }
        }
        if let Some((proposal, explanation)) = review() {
            crate::staff::Change { proposal, explanation,
                on_applied: move |_| changes += 1,
                on_close: move |_| { review.set(None); thread.restart(); } }
        }
    }
}

/// Title, state and the actions the server offers. Pure.
#[component]
pub(crate) fn Header(
    ticket: Ticket,
    accounts: Vec<Account>,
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
        .filter_map(|name| Some((name, control(name)?.0)));
    let (visible, extra): (Vec<_>, Vec<_>) = offered.partition(|(action, _)| {
        matches!(*action, "claim" | "reopen")
            || (*action == "resolve" && ticket.first_reply_at.is_some())
    });
    let items = extra
        .iter()
        .map(|(name, label)| MenuItem::new(*name, *label))
        .collect::<Vec<_>>();
    rsx! {
        header { class: "ui-stack",
            div { class: "ui-row",
                h2 { id: TITLE, tabindex: "-1", PlayerName { reference: ticket.player } }
                span { class: "ui-caption", "{status(&ticket, &accounts)}" }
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
    let mut notes = use_resource(move || {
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
        section { class: "ui-stack studio-support-notes", aria_labelledby: "{prefix}-notes-title",
            div { class: "ui-row",
                h3 { id: "{prefix}-notes-title", if profile { "Support notes" } else { "Staff notes" } }
                span { class: "players-mask", "Staff only" }
            }
            p { "Players never see these notes." }
            if notes.is_empty() {
                p { class: "ui-caption", "No notes yet." }
            } else {
                ul { class: "ui-stack", role: "list", aria_label: "Notes",
                    for note in notes {
                        li { key: "{note.id}",
                            p { class: "ui-caption", "{accounts::name(&accounts, &note.by)} · " Ago { at: note.at.to_string() } }
                            p { "{note.body}" }
                        }
                    }
                }
            }
            TextArea { id: "{prefix}-note", label: "New staff note", value: draft, rows: 2,
                max_length: 2000, counter: text.encode_utf16().count() >= 900, read_only: busy, on_edit, error: problem,
                hint: "Stays with staff. To answer the player, use the reply field." }
            Button { id: "{prefix}-note-add", label: "Save note for staff", disabled: empty || busy,
                pending: busy.then(|| "Saving".to_owned()),
                on_press: move |_| on_add.call(text.clone()) }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn thread() -> Thread {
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
        assert_eq!(status(&view.ticket, &[]), "Nobody has taken this yet");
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
        assert_eq!(transcript::delivery(shown[0].delivery), "Delivered");
        assert_eq!(transcript::author(shown[1], &[], "Diver"), "Staff member");
        assert_eq!(transcript::delivery(shown[1].delivery), "Queued");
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
