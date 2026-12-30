//! Public, delivered chat only. A mask is a delivery outcome, never an
//! inference from the player's literal message.
use crate::staff::history::{TimeOfDay, day, label};
use atoll_client::Client;
use atoll_types::{
    ApiError, ErrorCode, InstanceId, Timestamp,
    chat::{DeliveryRecord, MessageId, Outcome},
    players::PlayerRef,
};
use atoll_ui::{
    Alert, AlertTone, Button, ButtonVariant, Checkbox, Choice, Select, TextField, page::Waiting,
};
use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::VecDeque;

use super::{Desk, Roster, STREAM, Tab, Workspace, offers};
use crate::{live, player::PlayerName};

const KEEP: usize = 300;

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub(crate) struct Line {
    pub id: MessageId,
    #[serde(skip)]
    pub masked_by: Option<String>,
    pub cursor: u64,
    pub at: Timestamp,
    pub sender: PlayerRef,
    pub channel: String,
    pub texts: Vec<String>,
    pub server: Option<InstanceId>,
}

#[derive(Debug, Deserialize)]
pub(super) struct Page {
    pub messages: Vec<Line>,
    pub next: u64,
    pub gap: bool,
}

/// The reader's position and what it shows. A paused reader keeps its lines
/// and cursor; new pages wait until it resumes. Revocation clears both.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Reader {
    pub lines: VecDeque<Line>,
    pub cursor: u64,
    pub paused: bool,
    pub waiting: usize,
    pub gap: bool,
    pub revoked: bool,
    pub loaded: bool,
}

impl Reader {
    /// Add the page read after `after`. A paused view keeps its position.
    pub(super) fn take(&mut self, after: u64, page: Page) {
        if self.paused {
            return;
        }
        self.loaded = true;
        // Only a restarted host answers below the cursor it was asked for.
        self.cursor = if page.next < after {
            page.next
        } else {
            self.cursor.max(page.next)
        };
        self.gap |= page.gap;
        for line in page.messages {
            self.lines.push_back(line);
            if self.lines.len() > KEEP {
                self.lines.pop_front();
            }
        }
    }

    /// The history started over, so the saved position means nothing any more.
    /// A paused view notes that lines are missing and waits for Resume, which
    /// reads from the oldest line. Returns whether to wait.
    pub(super) fn restarted(&mut self) -> bool {
        self.gap |= self.paused;
        self.paused
    }

    pub(crate) fn revoke(&mut self) {
        *self = Self {
            revoked: true,
            ..Self::default()
        };
    }

    fn reset(&mut self) {
        *self = Self::default();
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Filter {
    pub channel: String,
    pub server: String,
    pub player: String,
}

impl Filter {
    pub(crate) fn input(&self, after: u64) -> Value {
        let mut input = json!({"after": after, "limit": 100});
        if !self.channel.trim().is_empty() {
            input["channel"] = json!(self.channel.trim());
        }
        if let Ok(server) = self.server.trim().parse::<InstanceId>() {
            input["server"] = json!(server);
        }
        if let Ok(player) = self.player.trim().parse::<PlayerRef>() {
            input["player"] = json!(player);
        }
        input
    }
}

// A modified presentation alone can also mean a relayed message. Only
// label the actual mask representation after matching its delivery record.
pub(super) fn annotate(lines: &mut [Line], records: &[DeliveryRecord]) {
    for line in lines {
        if line.texts.iter().any(|text| text == "***")
            && let Some(record) = records
                .iter()
                .find(|r| r.id == line.id && r.sender == line.sender)
            && record.outcomes.contains(&Outcome::Transformed)
        {
            line.masked_by = Some(record.filter.clone());
        }
    }
}

async fn catch_up(
    client: &Client,
    filter: &Filter,
    evidence: bool,
    mut reader: Signal<Reader>,
) -> Result<(), ApiError> {
    loop {
        live::wait_until_visible().await;
        if reader.peek().paused {
            return Ok(());
        }
        let after = reader.peek().cursor;
        let mut page = client
            .read::<Page>(STREAM, &filter.input(after))
            .await?
            .output;
        if evidence
            && page
                .messages
                .iter()
                .any(|line| line.texts.iter().any(|text| text == "***"))
            && let Ok(records) = client
                .read::<Vec<DeliveryRecord>>("chat.delivery.list", &json!({"limit":100}))
                .await
        {
            annotate(&mut page.messages, &records.output);
        }
        let more = page.messages.len() >= 100 && page.next != after;
        reader.write().take(after, page);
        if !more {
            return Ok(());
        }
    }
}

#[component]
pub(crate) fn ChatScreen() -> Element {
    rsx! { Desk { tab: Tab::Chat, Chat {} } }
}

fn hide_system_by_default(saved: Option<usize>) -> bool {
    saved != Some(0)
}

fn visible(channel: &str, hide_system: bool) -> bool {
    !hide_system || !channel.eq_ignore_ascii_case("system")
}

/// Name a day above its first line. Nothing is said about today alone.
fn with_days<'a>(lines: &[&'a Line], today: &str) -> Vec<(Option<String>, &'a Line)> {
    let mut last = today.to_owned();
    lines
        .iter()
        .map(|&line| {
            let date = day(line.at);
            let named = (date != last).then(|| label(&date, today));
            last = date;
            (named, line)
        })
        .collect()
}

#[component]
fn Chat() -> Element {
    let roster = use_context::<Roster>();
    let mut draft = use_signal(Filter::default);
    let mut filter = use_signal(Filter::default);
    let mut hide_system =
        use_signal(|| hide_system_by_default(atoll_ui::preferences::read("filter", "chat-system")));
    let mut choices = vec![Choice::new("", "All players")];
    if let Some(Ok(listing)) = &*roster.entries.read() {
        choices.extend(
            listing
                .players
                .iter()
                .map(|p| Choice::new(p.reference.to_string(), p.name.clone())),
        );
    }
    let servers = roster.server_choices();
    rsx! {
        section { class: "players-chat",
            div { class: "ui-row players-filters",
                if servers.len() > 1 {
                    Select { id: "chat-server", label: "Server", value: filter().server, options: servers,
                        on_select: move |value| { filter.write().server = value; } }
                }
                Checkbox { id: "chat-system", label: "Hide system lines", checked: hide_system(),
                    on_toggle: move |value| {
                        atoll_ui::preferences::write("filter","chat-system",usize::from(value));
                        hide_system.set(value);
                    } }
                details {
                    summary { "More filters" }
                    form { class: "ui-row", aria_label: "Chat filters",
                        onsubmit: move |event| {
                            event.prevent_default();
                            let server = filter.peek().server.clone();
                            filter.set(Filter { server, ..draft() });
                        },
                        TextField { id: "chat-channel", label: "Public channel", value: draft().channel,
                            clearable: true, on_edit: move |value| draft.write().channel = value }
                        Select { id: "chat-player", label: "Player", value: draft().player, options: choices,
                            on_select: move |value| draft.write().player = value }
                        Button { id: "chat-apply", label: "Apply filters", variant: ButtonVariant::Secondary, submit: true }
                    }
                }
                if filter() != Filter::default() {
                    Button { label: "Clear filters", variant: ButtonVariant::Ghost, on_press: move |_| {
                        draft.set(Filter::default());
                        filter.set(Filter::default());
                    } }
                }
            }
            for active in [filter()] {
                Stream { key: "{active.channel}|{active.server}|{active.player}", filter: active, hide_system: hide_system() }
            }
        }
    }
}

#[component]
fn Stream(filter: Filter, hide_system: bool) -> Element {
    let workspace = use_context::<Workspace>();
    let roster = use_context::<Roster>();
    let client = workspace.client;
    let expired = workspace.expired;
    let history = workspace.query(STREAM, filter.input(0));
    let mut reader = use_signal(|| history.last::<Reader>().value.unwrap_or_default());
    let mut problem = use_signal(|| None::<String>);
    let evidence = offers(&workspace.catalog.read(), "chat.delivery.list");
    let filter_copy = filter.clone();
    let mut follow = use_future(move || {
        let filter = filter_copy.clone();
        let history = workspace.query(STREAM, filter.input(0));
        async move {
            let read = history.clone();
            let refresh = async move || {
                history
                    .run(async {
                        catch_up(&client(), &filter, evidence, reader).await?;
                        let mut public = reader.peek().clone();
                        public.paused = false;
                        public.waiting = 0;
                        for line in &mut public.lines {
                            line.masked_by = None;
                        }
                        Ok(public)
                    })
                    .await
            };
            let fail = move |error: ApiError,
                             mut reader: Signal<Reader>,
                             mut problem: Signal<Option<String>>| {
                match error.code {
                    ErrorCode::Unauthorized => {
                        expired.call(());
                        true
                    }
                    ErrorCode::Forbidden | ErrorCode::NotFound => {
                        read.forget();
                        reader.write().revoke();
                        true
                    }
                    ErrorCode::Conflict if reader.write().restarted() => {
                        problem.set(None);
                        true
                    }
                    ErrorCode::InvalidInput => {
                        problem.set(Some("Choose a public channel on this network.".into()));
                        true
                    }
                    _ => {
                        problem.set(Some("The chat stream is reconnecting.".into()));
                        false
                    }
                }
            };
            loop {
                if let Err(error) = refresh().await
                    && fail(error, reader, problem)
                {
                    return;
                }
                let after = reader.peek().cursor;
                match client().events(STREAM, after).await {
                    Ok(mut stream) => {
                        problem.set(None);
                        loop {
                            match stream.recv().await {
                                Ok(event) if event.cursor <= reader.peek().cursor => continue,
                                Ok(_) if reader.peek().paused => reader.write().waiting += 1,
                                Ok(_) => {
                                    if let Err(error) = refresh().await
                                        && fail(error, reader, problem)
                                    {
                                        return;
                                    }
                                }
                                Err(error) => {
                                    if fail(error, reader, problem) {
                                        return;
                                    }
                                    break;
                                }
                            }
                        }
                    }
                    Err(error) => {
                        if fail(error, reader, problem) {
                            return;
                        }
                    }
                }
                live::interval().await;
            }
        }
    });
    let state = reader.read().clone();
    if state.revoked {
        return rsx! {
            Alert { title: "Chat access revoked", tone: AlertTone::Danger,
                body: "Your permission to read chat was removed. The stream stopped and cannot resume from the saved position." }
        };
    }
    let shown = state
        .lines
        .iter()
        .filter(|line| visible(&line.channel, hide_system))
        .collect::<Vec<_>>();
    rsx! {
        div { class: "ui-row players-chat-tools",
            Button { id: "chat-pause", label: if state.paused { "Resume" } else { "Pause" },
                variant: ButtonVariant::Ghost,
                on_press: move |_| {
                    let resume = reader.peek().paused;
                    { let mut r = reader.write(); r.paused = !resume; r.waiting = 0; }
                    if resume { follow.restart(); }
                } }
            Button { id: "chat-clear", label: "Clear view", variant: ButtonVariant::Ghost,
                on_press: move |_| {
                    history.forget();
                    let cursor = reader.peek().cursor;
                    reader.write().reset();
                    reader.write().cursor = cursor;
                    follow.restart();
                } }
            if state.paused {
                span { class: "ui-caption", role: "status", "Paused · {state.waiting} updates waiting" }
            }
        }
        if let Some(message) = problem() {
            p { role: "alert", "{message}" }
            Button { label: "Try again", on_press: move |_| follow.restart() }
        } else if !state.loaded {
            Waiting { what: "public chat" }
        }
        if state.gap {
            p { class: "ui-caption", "Some messages expired or the network restarted." }
        }
        if shown.is_empty() && state.loaded {
            p { role: "status",
                if filter != Filter::default() || !state.lines.is_empty() { "No public messages match these filters." }
                else { "Public messages appear here when players write in the game." }
            }
        } else if !shown.is_empty() {
            ol { id: "chat-log", class: "players-chat-log", role: "log", aria_live: "off", tabindex: "0",
                aria_label: "Public chat",
                for (date, line) in with_days(&shown, &day(Timestamp::now())) {
                    li { key: "{line.id}",
                        if let Some(date) = date { span { class: "players-chat-day ui-caption", "{date}" } }
                        TimeOfDay { at: line.at }
                        PlayerName { reference: line.sender }
                        div {
                            for text in &line.texts { p { "{text}" } }
                            if let Some(filter) = &line.masked_by {
                                span { class: "players-mask", "Masked by the {filter} chat filter" }
                            }
                        }
                        {
                            let server = line.server.and_then(|id| roster.server(id)).map(|server| server.name);
                            let channel = (line.channel != "public").then(|| line.channel.clone());
                            let place = [server, channel].into_iter().flatten().collect::<Vec<_>>().join(" · ");
                            rsx! { if !place.is_empty() { span { class: "ui-caption players-chat-place", "{place}" } } }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_between_days_leaves_a_chat_of_today_alone() {
        let line = |at: &str| Line {
            id: MessageId::generate(),
            masked_by: None,
            cursor: 1,
            at: at.parse().unwrap(),
            sender: PlayerRef::generate(),
            channel: "public".into(),
            texts: vec!["hi all".into()],
            server: None,
        };
        let lines = [
            line("2026-12-26T21:10:00Z"),
            line("2026-12-26T21:11:00Z"),
            line("2026-12-27T08:00:00Z"),
        ];
        let named = |lines: &[&Line], today| {
            with_days(lines, today)
                .into_iter()
                .map(|(date, _)| date)
                .collect::<Vec<_>>()
        };
        let all = lines.iter().collect::<Vec<_>>();
        assert_eq!(
            named(&all, "2026-12-27"),
            [Some("Yesterday".into()), None, Some("Today".into())]
        );
        assert_eq!(named(&all[2..], "2026-12-27"), [None]);
        let html = dioxus::ssr::render_element(rsx! { TimeOfDay { at: lines[0].at } });
        assert!(html.contains(">21:10</time>") && html.contains("title=\"2026-12-26T21:10:00Z\""));
    }

    #[test]
    fn chat_starts_with_player_lines_and_respects_an_explicit_choice() {
        let hidden = hide_system_by_default(None);
        assert!(visible("public", hidden));
        assert!(!visible("System", hidden));
        assert!(visible("system", hide_system_by_default(Some(0))));
        assert!(!visible("system", hide_system_by_default(Some(1))));
    }
}
