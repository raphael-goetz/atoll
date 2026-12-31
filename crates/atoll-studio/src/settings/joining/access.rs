//! Who can join: one line that says how it is, one button that changes it,
//! and the names while only invited people get in.
use std::time::Duration;

use atoll_client::Client;
use atoll_types::{
    ApiError, ErrorCode, OperationDescriptor, Timestamp,
    access::{Access, AccessView, GUEST_BATCH, Guest, Guests, MESSAGE_LENGTH, SetAccess},
};
use atoll_ui::{
    Button, ButtonVariant, Choice, Modal, ModalKind, RadioGroup, SearchField, Select, TextArea,
    TextField,
    page::{Row, Waiting, relative_time},
};
use dioxus::prelude::*;
use serde_json::{Value, json};

use super::super::{
    kept::{RefreshNotice, use_kept},
    offers,
};
use crate::{
    instances::{failure, read},
    workspace::{JoinAddress, Session},
};

const GET: &str = "network.access.get";
const SET: &str = "network.access.set";
const ADD: &str = "network.guest.add";
const HOUR: u64 = 3600;
/// How long a network can stay closed, in hours. Empty is until somebody opens it.
const CLOSED_FOR: [(&str, &str); 7] = [
    ("", "Until I open it"),
    ("1", "For 1 hour"),
    ("2", "For 2 hours"),
    ("6", "For 6 hours"),
    ("24", "For 1 day"),
    ("72", "For 3 days"),
    ("168", "For 1 week"),
];
/// Keep the time that is set already.
const KEEP: &str = "keep";

pub(super) fn available(catalog: &[OperationDescriptor]) -> bool {
    offers(catalog, GET)
}

/// The state in one line, also for the list of settings.
pub(in crate::integrations::settings) fn words(view: &AccessView, now: Timestamp) -> String {
    match (view.access, view.guests) {
        (Access::Everyone, _) => "Everyone with the address".into(),
        (Access::Invited, 0) => "Only the team, nobody is invited yet".into(),
        (Access::Invited, 1) => "Only the 1 person you invited".into(),
        (Access::Invited, n) => format!("Only the {n} people you invited"),
        (Access::Team, _) => match view.reopens_at {
            Some(at) => format!("Only the team, until {}", moment(at, now)),
            None => "Only the team".into(),
        },
    }
}

/// The hint beside the address. A network for everyone needs none.
pub(crate) fn door(access: Access) -> Option<String> {
    match access {
        Access::Everyone => None,
        Access::Invited => Some("Only people you invited.".into()),
        Access::Team => Some("Closed for players.".into()),
    }
}

/// The local time, with the date unless it is today.
fn moment(at: Timestamp, now: Timestamp) -> String {
    let (day, time) = local(at);
    if day == local(now).0 {
        time
    } else {
        format!("{day}, {time}")
    }
}

#[cfg(target_arch = "wasm32")]
fn local(at: Timestamp) -> (String, String) {
    let date = js_sys::Date::new(&js_sys::JsString::from(at.to_string()).into());
    (
        format!(
            "{:04}-{:02}-{:02}",
            date.get_full_year(),
            date.get_month() + 1,
            date.get_date()
        ),
        format!("{:02}:{:02}", date.get_hours(), date.get_minutes()),
    )
}

#[cfg(not(target_arch = "wasm32"))]
fn local(at: Timestamp) -> (String, String) {
    let at = at.into_jiff();
    (
        at.strftime("%Y-%m-%d").to_string(),
        at.strftime("%H:%M").to_string(),
    )
}

fn seen(guest: &Guest, now: Timestamp) -> String {
    if guest.online {
        return "Here now".into();
    }
    guest.joined_at.map_or_else(
        || "Not here yet".into(),
        |at| {
            let age = now.duration_since(at).unwrap_or_default().as_secs();
            format!(
                "Joined {}",
                relative_time(i64::try_from(age).unwrap_or(i64::MAX))
            )
        },
    )
}

/// Names as people paste them, apart into the possible and the impossible.
fn split(text: &str) -> (Vec<String>, Vec<String>) {
    text.split(|c: char| c.is_whitespace() || matches!(c, ',' | ';'))
        .filter(|name| !name.is_empty())
        .map(String::from)
        .partition(|name| {
            atoll_types::access::is_player_name(name)
                || atoll_types::access::marked_name(name, false)
        })
}

pub(in crate::integrations::settings) async fn apply(
    client: Client,
    op: &str,
    input: &Value,
) -> Result<Value, ApiError> {
    let plan = client.plan(op, input).await?;
    let receipt = client
        .clone()
        .confirm(&plan.digest)
        .apply::<Value>(op, input, plan.plan_id, None)
        .await?;
    Ok(receipt.output)
}

/// Add the good names. What could not be added stays in the field, with the reason.
async fn invite(
    client: Client,
    mut text: Signal<String>,
    mut error: Signal<Option<String>>,
) -> Result<(), ApiError> {
    let (mut good, wrong) = split(&text.peek());
    error.set(None);
    while !good.is_empty() {
        let rest = good.split_off(good.len().min(GUEST_BATCH));
        if let Err(problem) = apply(client.clone(), ADD, &json!({ "names": good })).await {
            good.extend(rest);
            good.extend(wrong);
            text.set(good.join(" "));
            // "Full" is a conflict that a second look does not solve.
            error.set(Some(match problem.code {
                ErrorCode::Conflict => format!("{}.", problem.message.trim_end_matches('.')),
                _ => failure(&problem),
            }));
            return Err(problem);
        }
        good = rest;
    }
    text.set(wrong.join(" "));
    if !wrong.is_empty() {
        error.set(Some(format!(
            "These are no Minecraft names: {}",
            wrong.join(", ")
        )));
    }
    Ok(())
}

#[component]
pub(super) fn WhoCanJoin() -> Element {
    let session = use_context::<Session>();
    let client = session.client;
    let offers = |name: &str| session.catalog.read().iter().any(|op| op.name == name);
    let may_change = offers(SET);
    let may_list = offers("network.guest.list");
    let mut address = try_consume_context::<Signal<JoinAddress>>();
    let (mut setting, since) =
        use_kept(move || async move { read::<AccessView>(&client(), GET, &json!({})).await });
    let (mut list, _) = use_kept(use_reactive((&may_list,), move |(may_list,)| async move {
        if !may_list {
            return Ok(Guests::default());
        }
        read::<Guests>(&client(), "network.guest.list", &json!({})).await
    }));
    // The frame reads the setting once a minute. This page knows it earlier.
    use_effect(move || {
        if let Some(Ok(view)) = &*setting.read()
            && let Some(address) = &mut address
            && address.peek().access != view.access
        {
            address.write().access = view.access;
        }
    });
    let mut changing = use_signal(|| false);
    let refresh = use_callback(move |()| {
        setting.restart();
        list.restart();
    });
    let current = setting.read();
    let view = match current.as_ref() {
        None => return rsx! { Waiting { what: "Who can join" } },
        Some(Err(error)) => {
            return rsx! {
                p { role: "alert", {failure(error)} }
                Button { label: "Try again", on_press: move |_| setting.restart() }
            };
        }
        Some(Ok(view)) => view.clone(),
    };
    let guests = list.read();
    rsx! {
        section { class: "ui-stack", aria_labelledby: "joining-access",
            h2 { id: "joining-access", "Who can join" }
            RefreshNotice { since }
            Row { title: words(&view, Timestamp::now()),
                detail: view.message.as_ref().map(|text| format!("Others read: {text}")),
                actions: may_change.then(|| rsx! {
                    Button { id: "joining-change", label: "Change", disabled: !session.connected(),
                        on_press: move |_| changing.set(true) }
                }) }
            if view.accounts_checked == Some(false) {
                p { "Anybody can use any name here, because this network does not check accounts. Names prove nothing." }
            }
            if view.access == Access::Invited && may_list {
                match guests.as_ref() {
                    Some(Ok(guests)) => rsx! {
                        Invited { guests: guests.clone(), may_change, on_changed: refresh }
                    },
                    Some(Err(error)) => rsx! {
                        p { role: "alert", {failure(error)} }
                        Button { label: "Try again", on_press: move |_| list.restart() }
                    },
                    None => rsx! { Waiting { what: "The invited people" } },
                }
            }
        }
        if changing() {
            Change { view, on_close: move |()| { changing.set(false); refresh.call(()); } }
        }
    }
}

#[component]
fn Invited(guests: Guests, may_change: bool, on_changed: EventHandler<()>) -> Element {
    let session = use_context::<Session>();
    let client = session.client;
    let names = use_signal(String::new);
    let error = use_signal(|| None::<String>);
    let mut find = use_signal(String::new);
    let mut busy = use_signal(|| false);
    let mut refused = use_signal(|| None::<String>);
    let now = Timestamp::now();
    let wanted = find.read().trim().to_ascii_lowercase();
    let searchable = guests.guests.len() >= 10;
    let ready = session.connected() && !busy();
    let add = move |_| {
        if *busy.peek() || names.peek().trim().is_empty() {
            return;
        }
        busy.set(true);
        spawn(async move {
            let result = invite(client(), names, error).await;
            busy.set(false);
            match result {
                Err(e) if e.code == ErrorCode::Unauthorized => session.expired.call(()),
                _ => on_changed.call(()),
            }
        });
    };
    let remove = use_callback(move |name: String| {
        if *busy.peek() {
            return;
        }
        busy.set(true);
        refused.set(None);
        spawn(async move {
            let input = json!({ "name": name });
            let result = apply(client(), "network.guest.remove", &input).await;
            busy.set(false);
            match result {
                Err(e) if e.code == ErrorCode::Unauthorized => session.expired.call(()),
                // Somebody else was faster. The list shows it.
                Err(e) if e.code != ErrorCode::NotFound => refused.set(Some(failure(&e))),
                _ => on_changed.call(()),
            }
        });
    });
    rsx! {
        if may_change {
            Names { value: names, error }
            Button { id: "joining-invite", label: "Invite", disabled: !ready || names.read().trim().is_empty(), on_press: add }
        }
        if let Some(message) = refused() { p { role: "alert", "{message}" } }
        if searchable {
            SearchField { id: "joining-find", label: "Find a name", value: find(), on_edit: move |text| find.set(text) }
        }
        div {
            for guest in guests.guests.iter().filter(|g| !searchable || g.name.to_ascii_lowercase().contains(&wanted)) {
                Row { key: "{guest.name}-{guest.invited_at}", title: guest.name.clone(),
                    detail: guests.visits_shown.then(|| seen(guest, now)),
                    actions: may_change.then(|| {
                        let name = guest.name.clone();
                        rsx! {
                            Button { id: "joining-remove-{guest.name}", label: "Remove {guest.name}", icon: atoll_ui::Glyph::Close, icon_only: true,
                                variant: ButtonVariant::Quiet, disabled: !ready,
                                on_press: move |_| remove.call(name.clone()) }
                        }
                    }) }
            }
        }
    }
}

#[component]
fn Names(mut value: Signal<String>, error: Signal<Option<String>>) -> Element {
    rsx! {
        TextArea { id: "joining-names", label: "Minecraft names", rows: 2, value: value(),
            hint: "Separate names with spaces, commas or lines. For Bedrock, include the name mark and replace spaces with underscores.".to_owned(),
            error: error(), on_edit: move |text| value.set(text) }
    }
}

/// What the owner has to know before a change that shuts somebody out.
#[derive(Clone, PartialEq)]
struct Question {
    input: SetAccess,
    /// People who are online and could not come back.
    outside: u64,
    /// The person who asks could not join, as far as Atoll can tell.
    you: bool,
}

impl Question {
    fn of(input: SetAccess, changes: &Value) -> Option<Self> {
        let question = Self {
            outside: changes["online_refused"].as_u64().unwrap_or_default(),
            you: changes["you_can_join"] == false,
            input,
        };
        (question.outside > 0 || question.you).then_some(question)
    }

    fn sentences(&self) -> Vec<String> {
        let mut text = Vec::new();
        match self.outside {
            0 => {}
            1 => text.push("1 person who is online now could not join again.".into()),
            n => text.push(format!(
                "{n} people who are online now could not join again."
            )),
        }
        if self.you {
            // Without a linked account nobody knows which invited name is theirs.
            let sentence = if self.input.access == Access::Invited {
                "No Minecraft account is linked to your Studio account. If you play here, your own name has to be on the list."
            } else {
                "You could not join yourself, because no Minecraft account is linked to your Studio account."
            };
            text.push(sentence.into());
        }
        text
    }
}

#[component]
fn Change(view: AccessView, on_close: EventHandler<()>) -> Element {
    let session = use_context::<Session>();
    let client = session.client;
    let mut access = use_signal(|| view.access);
    let mut message = use_signal(|| view.message.clone().unwrap_or_default());
    let mut closed_for =
        use_signal(|| if view.reopens_at.is_some() { KEEP } else { "" }.to_owned());
    let names = use_signal(String::new);
    let names_error = use_signal(|| None::<String>);
    let mut question = use_signal(|| None::<Question>);
    let mut send_home = use_signal(|| false);
    let mut pending = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let reopens_at = view.reopens_at;

    let save = use_callback(move |confirmed: Option<SetAccess>| {
        if *pending.peek() || !session.connected() {
            return;
        }
        pending.set(true);
        error.set(None);
        spawn(async move {
            let result = async {
                let input = match confirmed {
                    Some(input) => input,
                    None => {
                        let access = *access.peek();
                        if access == Access::Invited && !names.peek().trim().is_empty() {
                            // The field shows its own problem.
                            if let Err(e) = invite(client(), names, names_error).await {
                                return if e.code == ErrorCode::Unauthorized {
                                    Err(e)
                                } else {
                                    Ok(false)
                                };
                            }
                            if names_error.peek().is_some() {
                                return Ok(false);
                            }
                        }
                        let input =
                            request(access, &message.peek(), &closed_for.peek(), reopens_at);
                        let plan = client().plan(SET, &json!(input)).await?;
                        if let Some(ask) = Question::of(input.clone(), &plan.impact.changes) {
                            question.set(Some(ask));
                            return Ok(false);
                        }
                        input
                    }
                };
                apply(client(), SET, &json!(input)).await.map(|_| true)
            }
            .await;
            pending.set(false);
            match result {
                Ok(true) => on_close.call(()),
                Ok(false) => {}
                Err(e) if e.code == ErrorCode::Unauthorized => session.expired.call(()),
                Err(e) => error.set(Some(failure(&e))),
            }
        });
    });

    if let Some(ask) = question() {
        let input = ask.input.clone();
        return rsx! {
            Modal { id: "joining-question", title: "Change who can join?", kind: ModalKind::Confirmation, pending: pending(),
                on_dismiss: move |()| question.set(None),
                actions: rsx! {
                    Button { id: "joining-confirm", label: "Change", variant: ButtonVariant::Game, pending: pending().then(|| "Saving".to_owned()),
                        disabled: !session.connected(),
                        on_press: move |_| save.call(Some(SetAccess { send_home: send_home(), ..input.clone() })) }
                },
                for sentence in ask.sentences() { p { "{sentence}" } }
                if ask.outside > 0 {
                    RadioGroup { id: "joining-home", label: "What happens to them?", value: if send_home() { "now" } else { "stay" },
                        options: vec![Choice::new("stay", "They can stay until they leave"), Choice::new("now", "Send them home now")],
                        on_select: move |value: String| send_home.set(value == "now") }
                }
                if let Some(message) = error() { p { role: "alert", "{message}" } }
            }
        };
    }
    let mut times = CLOSED_FOR
        .iter()
        .map(|(id, label)| Choice::new(*id, *label))
        .collect::<Vec<_>>();
    if let Some(at) = reopens_at {
        times.insert(
            0,
            Choice::new(KEEP, format!("Until {}", moment(at, Timestamp::now()))),
        );
    }
    rsx! {
        Modal { id: "joining-dialog", title: "Who can join?", kind: ModalKind::Form, pending: pending(),
            on_dismiss: move |()| on_close.call(()),
            actions: rsx! {
                Button { id: "joining-save", label: "Save", variant: ButtonVariant::Game, pending: pending().then(|| "Saving".to_owned()),
                    disabled: !session.connected(), on_press: move |_| save.call(None) }
            },
            RadioGroup { id: "joining-who", label: "Who can join?", value: key(access()),
                options: vec![
                    Choice::new("everyone", "Everyone with the address"),
                    Choice::new("invited", "Only people I invite"),
                    Choice::new("team", "Only the team"),
                ],
                on_select: move |value: String| access.set(match value.as_str() {
                    "invited" => Access::Invited,
                    "team" => Access::Team,
                    _ => Access::Everyone,
                }) }
            if access() == Access::Invited {
                p { "The team can always join." }
                Names { value: names, error: names_error }
            }
            if access() == Access::Team {
                p { "The team is everybody who has a role here and has linked their Minecraft account." }
                Select { id: "joining-until", label: "How long?", value: closed_for(), options: times,
                    on_select: move |value| closed_for.set(value) }
            }
            if access() != Access::Everyone {
                TextField { id: "joining-message", label: "Your own sentence for others (optional)", value: message(),
                    max_length: MESSAGE_LENGTH, on_edit: move |text| message.set(text) }
            }
            if let Some(message) = error() { p { role: "alert", "{message}" } }
        }
    }
}

fn key(access: Access) -> &'static str {
    match access {
        Access::Everyone => "everyone",
        Access::Invited => "invited",
        Access::Team => "team",
    }
}

fn request(
    access: Access,
    message: &str,
    closed_for: &str,
    reopens_at: Option<Timestamp>,
) -> SetAccess {
    let message = message.trim();
    SetAccess {
        access,
        reopens_at: match closed_for {
            _ if access != Access::Team => None,
            KEEP => reopens_at,
            hours => hours
                .parse::<u64>()
                .ok()
                .and_then(|n| Timestamp::now().checked_add(Duration::from_secs(n * HOUR))),
        },
        message: (access != Access::Everyone && !message.is_empty()).then(|| message.to_owned()),
        send_home: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(access: Access, guests: u32) -> AccessView {
        AccessView {
            access,
            reopens_at: None,
            reopens_for: None,
            message: None,
            guests,
            accounts_checked: Some(true),
        }
    }

    #[test]
    fn one_line_says_who_can_join() {
        let now: Timestamp = "2026-05-04T09:30:00Z".parse().unwrap();
        for (state, expected) in [
            (view(Access::Everyone, 3), "Everyone with the address"),
            (view(Access::Invited, 1), "Only the 1 person you invited"),
            (view(Access::Invited, 12), "Only the 12 people you invited"),
            (view(Access::Team, 12), "Only the team"),
        ] {
            assert_eq!(words(&state, now), expected);
        }
        for (at, expected) in [
            ("2026-05-04T18:00:00Z", "Only the team, until 18:00"),
            (
                "2026-05-05T08:00:00Z",
                "Only the team, until 2026-05-05, 08:00",
            ),
        ] {
            let mut state = view(Access::Team, 0);
            state.reopens_at = Some(at.parse().unwrap());
            assert_eq!(words(&state, now), expected);
        }
    }

    #[test]
    fn pasted_names_are_split_at_spaces_commas_and_lines() {
        let (good, wrong) =
            split("TestBot_1, testbot_2\n\nNot-a-name  TestBot_3;tëstbot .Sea_Otter !島#2 ~");
        assert_eq!(
            good,
            ["TestBot_1", "testbot_2", "TestBot_3", ".Sea_Otter", "!島#2"]
        );
        assert_eq!(wrong, ["Not-a-name", "tëstbot", "~"]);
    }

    #[test]
    fn a_question_is_asked_only_if_somebody_is_shut_out() {
        let question = |access: Access, outside: u64, you: Value| {
            Question::of(
                SetAccess {
                    access,
                    ..SetAccess::default()
                },
                &json!({"online_refused": outside, "you_can_join": you}),
            )
        };
        let ask = |outside, you| question(Access::Team, outside, you);
        assert!(ask(0, json!(true)).is_none() && ask(0, Value::Null).is_none());
        let both = ask(4, json!(false)).unwrap().sentences();
        assert_eq!(both[0], "4 people who are online now could not join again.");
        assert!(both[1].starts_with("You could not join yourself"));
        assert_eq!(ask(1, json!(true)).unwrap().sentences().len(), 1);
        // Their own name may be on the list. The host can't tell.
        let invited = question(Access::Invited, 0, json!(false)).unwrap();
        let [sentence] = &invited.sentences()[..] else {
            panic!("one sentence");
        };
        assert!(!sentence.contains("could not join"), "{sentence}");
        assert!(sentence.contains("your own name has to be on the list"));
    }

    #[test]
    fn a_change_sends_only_what_belongs_to_the_choice() {
        let at = Timestamp::now().checked_add(Duration::from_secs(60));
        let open = request(Access::Everyone, "We build", "2", at);
        assert!(open.message.is_none() && open.reopens_at.is_none());
        assert_eq!(request(Access::Invited, " Hi ", KEEP, at).reopens_at, None);
        assert_eq!(request(Access::Team, "", KEEP, at).reopens_at, at);
        assert!(request(Access::Team, "", "2", None).reopens_at > at);
        assert!(request(Access::Team, "", "", at).reopens_at.is_none());
    }
}
