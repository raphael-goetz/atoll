//! The support inbox: conversations of the selected network, one thread with
//! its composer, and the private notes beside it.
//!
//! The page shows only the actions that `support.get` returned for this
//! account. A press or Enter is the confirmation the server asks for, so
//! every action plans and applies in one go. Handing over and closing ask
//! first. Changes arrive over the event socket and carry no content. The page
//! reads the list and the open thread again.

use std::collections::BTreeMap;

use atoll_client::Client;
use atoll_types::{ApiError, ErrorCode, OperationId, Timestamp};
use atoll_ui::{
    Alert, AlertTone, Button, ButtonVariant, Card, ChatMessage, ChatThread, Choice, Composer,
    Delivery, EmptyKind, EmptyState, Modal, ModalKind, Select, Spinner, Status, StatusPill, Tag,
    TagTone, TextArea, TextField,
};
use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    instances::{failure, read, short},
    live,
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
    fn pill(self) -> (&'static str, Status) {
        match self {
            Self::Unassigned => ("Unassigned", Status::Unknown),
            Self::Assigned => ("Assigned", Status::Starting),
            Self::WaitingPlayer => ("Waiting for the player", Status::Syncing),
            Self::WaitingStaff => ("Waiting for staff", Status::Degraded),
            Self::Escalated => ("Escalated", Status::Blocked),
            Self::Resolved => ("Resolved", Status::Saved),
            Self::Closed => ("Closed", Status::Offline),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub(crate) struct Ticket {
    id: String,
    player: String,
    revision: u64,
    state: State,
    assignee: Option<String>,
    waiting_since: Option<Timestamp>,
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
    at.into_jiff().strftime("%H:%M UTC").to_string()
}

fn day(at: Timestamp) -> String {
    at.into_jiff().strftime("%Y-%m-%d").to_string()
}

/// The server explains conflicts and refusals itself, for example who won a
/// claim.
fn refused(error: &ApiError) -> String {
    match error.code {
        ErrorCode::Conflict | ErrorCode::Forbidden => error.message.clone(),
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
        "assign" => ("Assign", "support.assign"),
        "release" => ("Release", "support.release"),
        "wait_player" => ("Wait for the player", "support.wait"),
        "wait_staff" => ("Wait for staff", "support.wait"),
        "escalate" => ("Escalate", "support.escalate"),
        "resolve" => ("Resolve", "support.resolve"),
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
    if can("claim") {
        return "Claim the conversation to answer it.".into();
    }
    match (thread.ticket.state, &thread.ticket.assignee) {
        (State::Resolved | State::Closed, _) if can("reopen") => {
            "This conversation has ended. To answer, reopen and claim it.".into()
        }
        (State::Resolved | State::Closed, _) => "This conversation has ended.".into(),
        (State::Unassigned | State::Escalated, _) | (_, None) => {
            "You cannot take this conversation. Someone with support.assign can give it to you."
                .into()
        }
        (_, Some(owner)) if can("assign") => format!(
            "{} owns this conversation, and only the owner answers. Assign it to yourself to answer.",
            short(owner)
        ),
        (_, Some(owner)) => format!(
            "{} owns this conversation, and only the owner answers. Someone with support.assign can give it to you.",
            short(owner)
        ),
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
pub(super) fn Inbox() -> Element {
    let client = use_context::<Session>().client;
    let mut show = use_signal(|| "open".to_owned());
    let mut selected = use_signal(|| None::<String>);
    let mut changes = use_signal(|| 0u64);
    let mut dirty = use_signal(|| false);
    let mut revoked = use_signal(|| false);
    let list = use_resource(move || async move {
        changes();
        let input = json!({"show": show(), "limit": 100});
        read::<Vec<Ticket>>(&client(), LIST, &input).await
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
                            revoked.set(true);
                            return;
                        }
                        Err(_) => break,
                    }
                },
                Err(error) if error.code == ErrorCode::Forbidden => {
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
    rsx! {
        div { class: "studio-support-inbox",
            Card { title: "Conversations",
                div { class: "ui-stack",
                    Select { id: "support-show", label: "Show", value: show(), options: filters,
                        on_select: move |value| show.set(value) }
                    match &*list.read() {
                        None => rsx! { Spinner { label: "Loading conversations…" } },
                        Some(Err(error)) => rsx! {
                            Alert { title: "Conversations unavailable", tone: AlertTone::Warning, body: refused(error) }
                        },
                        Some(Ok(tickets)) => rsx! {
                            Tickets { tickets: tickets.clone(), selected: selected(),
                                on_open: move |id| selected.set(Some(id)) }
                        },
                    }
                }
            }
            // Only a list compares keys. Another conversation is another draft.
            for id in selected() {
                Conversation { key: "{id}", id, changes }
            }
        }
    }
}

/// The list. Pure, so it renders on the server in tests.
#[component]
pub(crate) fn Tickets(
    tickets: Vec<Ticket>,
    selected: Option<String>,
    on_open: EventHandler<String>,
) -> Element {
    if tickets.is_empty() {
        return rsx! {
            EmptyState { title: "No conversations here", kind: EmptyKind::NoMatches, compact: true,
                guidance: "Players start one with /support in the game." }
        };
    }
    rsx! {
        ul { class: "ui-stack studio-support-list", role: "list", aria_label: "Support conversations",
            for ticket in tickets {
                li { key: "{ticket.id}", class: "ui-row",
                    Button { id: "open-{ticket.id}", label: "Player {short(&ticket.player)}",
                        variant: ButtonVariant::Secondary,
                        pressed: selected.as_ref() == Some(&ticket.id),
                        on_press: {
                            let id = ticket.id.clone();
                            move |_| on_open.call(id.clone())
                        } }
                    {pill(ticket.state)}
                    span { class: "ui-caption",
                        if let Some(since) = ticket.waiting_since {
                            "Waiting since {day(since)} {time(since)}"
                        } else {
                            "Last change {day(ticket.updated_at)} {time(ticket.updated_at)}"
                        }
                    }
                    span { class: "ui-caption", {owner(&ticket)} }
                }
            }
        }
    }
}

fn pill(state: State) -> Element {
    let (label, status) = state.pill();
    rsx! { StatusPill { status, label } }
}

fn owner(ticket: &Ticket) -> String {
    match &ticket.assignee {
        Some(account) => format!("Owner {}", short(account)),
        None => "No owner".into(),
    }
}

pub(crate) fn entries(lines: &BTreeMap<u64, Line>) -> Vec<ChatMessage> {
    lines
        .values()
        .map(|line| {
            let (author, role, tone) = match &line.from {
                Author::Player => ("Player".into(), "Player", TagTone::Green),
                Author::Staff(account) => {
                    (format!("Staff {}", short(account)), "Staff", TagTone::Blue)
                }
            };
            ChatMessage {
                id: line.seq,
                day: day(line.at),
                time: time(line.at),
                author,
                avatar: None,
                role: role.into(),
                tone,
                body: line.body.clone(),
                delivery: match line.delivery {
                    Reached::Queued => Delivery::Queued,
                    Reached::Delivered => Delivery::Delivered,
                    Reached::Read => Delivery::Read,
                },
                edited: false,
                reactions: vec![],
            }
        })
        .collect()
}

#[component]
fn Conversation(id: String, changes: Signal<u64>) -> Element {
    let session = use_context::<Session>();
    let client = session.client;
    let offers = |name: &str| session.catalog.read().iter().any(|op| op.name == name);
    let (notes, answers) = (offers(NOTES), offers(REPLY));
    let mut lines = use_signal(BTreeMap::<u64, Line>::new);
    let mut own_changes = use_signal(|| 0u64);
    let mut busy = use_signal(|| false);
    let mut problem = use_signal(|| None::<String>);
    let mut asking = use_signal(|| None::<&'static str>);
    let mut assignee = use_signal(String::new);
    let mut loading = use_signal(|| false);
    let mut draft = use_signal(String::new);
    let mut sending = use_signal(|| false);
    let mut unsent = use_signal(|| None::<String>);
    // Kept until the server answered, so that a retry is the same message.
    let mut key = use_signal(|| None::<(OperationId, String)>);
    let target = id.clone();
    let thread = use_resource(move || {
        let id = target.clone();
        async move {
            changes();
            own_changes();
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
        if !matches!(&*thread.read(), Some(Ok(_))) {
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
                Alert { title: "Conversation unavailable", tone: AlertTone::Warning, body: refused(error) }
            };
        }
        Some(Ok(thread)) => thread.clone(),
    };
    let ticket = current.ticket.clone();
    let run = {
        let ticket = ticket.clone();
        move |action: &'static str, account: String| {
            let Some((_, operation)) = control(action) else {
                return;
            };
            let input = input(&ticket, action, &account);
            busy.set(true);
            problem.set(None);
            spawn(async move {
                if let Err(error) = apply(client(), operation, input).await {
                    problem.set(Some(refused(&error)));
                }
                asking.set(None);
                busy.set(false);
                own_changes += 1;
            });
        }
    };
    let press = {
        let run = run.clone();
        move |action: &'static str| {
            if matches!(action, "assign" | "close") {
                problem.set(None);
                asking.set(Some(action));
            } else {
                run.clone()(action, String::new());
            }
        }
    };
    let send = {
        let id = id.clone();
        move |text: String| {
            let body = single_line(&text);
            let kept = key.peek().clone().filter(|(_, same)| *same == body);
            let Some(chosen) = kept.map(|(id, _)| id).or_else(new_key) else {
                return;
            };
            key.set(Some((chosen, body.clone())));
            sending.set(true);
            unsent.set(None);
            let input = json!({"id": id, "key": chosen, "body": body});
            spawn(async move {
                match apply(client(), REPLY, input).await {
                    Ok(()) => {
                        draft.set(String::new());
                        key.set(None);
                    }
                    Err(error) => {
                        unsent.set(Some(format!("Not confirmed. {}", refused(&error))));
                    }
                }
                sending.set(false);
                own_changes += 1;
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
    let can_reply = current.actions.iter().any(|a| a == "reply");
    let blocked = (!can_reply).then(|| no_reply(&current, answers));
    let confirm = run.clone();
    rsx! {
        section { class: "ui-stack studio-support-thread", aria_labelledby: TITLE,
            Header { ticket: ticket.clone(), actions: current.actions.clone(), busy: busy(),
                on_action: press }
            if let Some(message) = problem() {
                Alert { title: "The change was not confirmed", tone: AlertTone::Warning, body: message }
            }
            ChatThread { id: "support-log", label: "Conversation with player {short(&ticket.player)}",
                messages: entries(&lines.read()), loading: loading(),
                on_load_older: more.then(|| EventHandler::new(older)) }
            Composer { id: "support-reply", value: draft(), limit: 1024,
                on_edit: move |text| draft.set(text), on_send: send, pending: sending(),
                error: unsent(),
                disabled_reason: blocked }
            if notes {
                Notes { id: id.clone(), changes }
            }
        }
        if let Some(action) = asking() {
            Modal { id: "support-confirm",
                title: if action == "assign" { "Assign the conversation" } else { "Close the conversation" },
                kind: if action == "assign" { ModalKind::Form } else { ModalKind::Confirmation },
                pending: busy(),
                on_dismiss: move |_| asking.set(None),
                actions: rsx! {
                    Button { label: if action == "assign" { "Assign" } else { "Close conversation" },
                        variant: ButtonVariant::Primary,
                        disabled: action == "assign" && assignee().trim().is_empty(),
                        pending: busy().then(|| "Applying".to_owned()),
                        on_press: move |_| confirm.clone()(action, assignee()) }
                },
                if action == "assign" {
                    TextField { id: "support-assignee", label: "Staff account ID", value: assignee(),
                        hint: "It starts with acc_. The account needs support.respond in this network.",
                        on_edit: move |text| assignee.set(text) }
                } else {
                    p { "The Support conversations period in Data retention starts when you close this conversation. The player can reopen it by writing for up to 14 days, or until deletion if earlier. After 30 unanswered messages, staff must reopen it and reply." }
                }
            }
        }
    }
}

/// Title, state and the actions the server offers. Pure.
#[component]
pub(crate) fn Header(
    ticket: Ticket,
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
    rsx! {
        header { class: "ui-stack",
            div { class: "ui-row",
                h2 { id: TITLE, tabindex: "-1", "Player {short(&ticket.player)}" }
                {pill(ticket.state)}
                span { class: "ui-caption", {owner(&ticket)} }
            }
            p { class: "ui-caption", "Conversation " code { "{ticket.id}" } " · player " code { "{ticket.player}" } }
            div { class: "ui-row", role: "group", aria_label: "Conversation actions",
                for (action, label) in offered {
                    Button { key: "{action}", id: "support-{action}", label, disabled: busy,
                        variant: if action == "claim" { ButtonVariant::Primary } else { ButtonVariant::Secondary },
                        on_press: move |_| on_action.call(action) }
                }
            }
        }
    }
}

#[component]
fn Notes(id: String, changes: Signal<u64>) -> Element {
    let client = use_context::<Session>().client;
    let mut own_changes = use_signal(|| 0u64);
    let mut draft = use_signal(String::new);
    let mut busy = use_signal(|| false);
    let mut problem = use_signal(|| None::<String>);
    let mut key = use_signal(|| None::<(OperationId, String)>);
    let target = id.clone();
    let notes = use_resource(move || {
        let id = target.clone();
        async move {
            changes();
            own_changes();
            read::<Vec<Note>>(&client(), NOTES, &json!({"id": id})).await
        }
    });
    let add = move |text: String| {
        let body = single_line(&text);
        let kept = key.peek().clone().filter(|(_, same)| *same == body);
        let Some(chosen) = kept.map(|(id, _)| id).or_else(new_key) else {
            return;
        };
        key.set(Some((chosen, body.clone())));
        busy.set(true);
        problem.set(None);
        let input = json!({"id": id, "key": chosen, "body": body});
        spawn(async move {
            match apply(client(), "support.note.add", input).await {
                Ok(()) => {
                    draft.set(String::new());
                    key.set(None);
                }
                Err(error) => problem.set(Some(refused(&error))),
            }
            busy.set(false);
            own_changes += 1;
        });
    };
    let found = match &*notes.read() {
        Some(Ok(found)) => found.clone(),
        Some(Err(error)) => {
            return rsx! {
                Alert { title: "Notes unavailable", tone: AlertTone::Warning, body: refused(error) }
            };
        }
        None => vec![],
    };
    rsx! {
        NotesPanel { notes: found, draft: draft(), busy: busy(), problem: problem(),
            on_edit: move |text| draft.set(text), on_add: add }
    }
}

/// Private notes, set apart from the replies in look and words. Pure.
#[component]
pub(crate) fn NotesPanel(
    notes: Vec<Note>,
    draft: String,
    busy: bool,
    problem: Option<String>,
    on_edit: EventHandler<String>,
    on_add: EventHandler<String>,
) -> Element {
    let text = draft.clone();
    let empty = draft.trim().is_empty();
    rsx! {
        section { class: "ui-stack studio-support-notes", aria_labelledby: "support-notes-title",
            div { class: "ui-row",
                h3 { id: "support-notes-title", "Staff notes" }
                Tag { label: "Staff only", tone: TagTone::Amber }
            }
            p { "Players never see these notes." }
            if notes.is_empty() {
                p { class: "ui-caption", "No notes yet." }
            } else {
                ul { class: "ui-stack", role: "list", aria_label: "Notes",
                    for note in notes {
                        li { key: "{note.id}",
                            p { class: "ui-caption", "Staff {short(&note.by)} · {day(note.at)} {time(note.at)}" }
                            p { "{note.body}" }
                        }
                    }
                }
            }
            TextArea { id: "support-note", label: "New staff note", value: draft, rows: 2,
                max_length: 2000, read_only: busy, on_edit, error: problem,
                hint: "Stays with staff. To answer the player, use the reply field." }
            Button { id: "support-note-add", label: "Save note for staff", disabled: empty && !busy,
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
                "id": "tkt_01J00000000000000000000001", "player": "pref_01J000000000000000000PLAY1",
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
    fn the_header_offers_exactly_what_the_server_allows() {
        let html = html(|| {
            let thread = thread();
            rsx! {
                Header { ticket: thread.ticket, actions: thread.actions, busy: false, on_action: |_| {} }
            }
        });
        for part in [
            "Waiting for staff",
            "Owner 0STAFF",
            "support-assign",
            "support-close",
        ] {
            assert!(html.contains(part), "{part} missing in {html}");
        }
        for part in ["support-claim", "support-escalate", "support-reopen"] {
            assert!(!html.contains(part), "{part} in {html}");
        }
        assert!(html.contains("tabindex=\"-1\""));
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
            State::Unassigned,
            None,
            &["claim"],
            true,
            "Claim the conversation to answer it.",
        );
        check(
            State::Closed,
            owner,
            &["reopen"],
            true,
            "This conversation has ended. To answer, reopen and claim it.",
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
            "You cannot take this conversation. Someone with support.assign can give it to you.",
        );
        check(
            State::WaitingStaff,
            owner,
            &[],
            true,
            "0STAFF owns this conversation, and only the owner answers. Someone with support.assign can give it to you.",
        );
        check(
            State::WaitingStaff,
            owner,
            &["assign"],
            true,
            "0STAFF owns this conversation, and only the owner answers. Assign it to yourself to answer.",
        );
    }

    #[test]
    fn messages_keep_their_order_and_delivery() {
        let lines = thread().messages.into_iter().map(|l| (l.seq, l)).collect();
        let shown = entries(&lines);
        assert_eq!(shown[0].role, "Player");
        assert_eq!(shown[0].body, "<b>Help</b>");
        assert_eq!(shown[1].author, "Staff 0STAFF");
        assert_eq!(shown[1].delivery, Delivery::Queued);
        assert_eq!(shown[1].time, "15:31 UTC");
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

    #[test]
    fn the_list_shows_who_waits() {
        let html = html(|| {
            rsx! { Tickets { tickets: vec![thread().ticket], on_open: |_| {} } }
        });
        for part in [
            "Waiting since 2026-12-23 15:31 UTC",
            "aria-pressed=\"false\"",
            "Player ",
        ] {
            assert!(html.contains(part), "{part} missing in {html}");
        }
    }
}
