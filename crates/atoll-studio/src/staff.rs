//! Live staff console: the player directory and the public chat stream.
//! Both follow the same ticketed event sockets as the overview and re-read
//! through the registry, so every row and line passes the server's checks.
//! An action from a row carries the exact session epoch that row showed.

use std::collections::{BTreeMap, VecDeque};

use atoll_client::Client;
use atoll_types::{
    ApiError, ErrorCode, InstanceId, NetworkId, OperationDescriptor, Timestamp,
    players::{PlayerRef, Session, SessionTarget},
};
use atoll_ui::{
    Alert, AlertTone, Banner, Button, ButtonVariant, Card, Choice, DataTable, EmptyKind,
    EmptyState, ReadState, Review, ReviewDialog, RowAction, Select, TableCell, TableColumn,
    TableIntent, TableRow, TextField, WriteState,
};
use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{instances::short, live, workspace::Session as Workspace};

#[cfg(test)]
mod tests;

/// Directory listing and its live subscription.
pub(crate) const DIRECTORY: &str = "player.directory";
/// Chat stream page and its live subscription.
pub(crate) const STREAM: &str = "chat.stream";
const OBSERVE: &str = "observe.start";
const KEEP: usize = 300;

fn offers(catalog: &[OperationDescriptor], name: &str) -> bool {
    catalog.iter().any(|op| op.name == name)
}

/// The directory page appears in navigation only with its operation.
pub(crate) fn directory_available(catalog: &[OperationDescriptor]) -> bool {
    offers(catalog, DIRECTORY)
}

/// The chat page appears in navigation only with its operation.
pub(crate) fn chat_available(catalog: &[OperationDescriptor]) -> bool {
    offers(catalog, STREAM)
}

#[derive(Clone, Deserialize, PartialEq)]
pub(crate) struct Entry {
    pub reference: PlayerRef,
    pub name: String,
    pub server: InstanceId,
    pub online_since: Timestamp,
    pub session: Option<Session>,
    pub actions: Vec<String>,
}

#[derive(Clone, Deserialize, PartialEq)]
pub(crate) struct Listing {
    pub players: Vec<Entry>,
    pub total: u32,
}

fn clock(time: Timestamp) -> String {
    time.into_jiff().strftime("%H:%M:%S UTC").to_string()
}

fn column(label: &str, numeric: bool, secondary: bool) -> TableColumn {
    TableColumn {
        label: label.into(),
        numeric,
        secondary,
    }
}

// The proxy confirms the server, not the world, so most sessions have none.
fn world(name: &str) -> &str {
    match name {
        "atoll:unknown" => "Not reported",
        "atoll:holding" => "Waiting room",
        name => name,
    }
}

fn action_label(action: &str) -> Option<&'static str> {
    match action {
        "observe.spectate" => Some("Spectate"),
        "observe.teleport" => Some("Teleport"),
        _ => None,
    }
}

/// Columns depend on what the caller may see: session fields need their grant.
pub(crate) fn directory_columns(sessions: bool) -> Vec<TableColumn> {
    let mut columns = vec![
        column("Server", false, false),
        column("Online since", false, true),
    ];
    if sessions {
        columns.extend([
            column("World", false, false),
            column("Proxy", false, true),
            column("Session", false, true),
            column("Last confirmed", false, false),
        ]);
    }
    columns
}

pub(crate) fn directory_rows(listing: &Listing) -> Vec<TableRow> {
    listing
        .players
        .iter()
        .map(|entry| {
            let mut cells = vec![
                TableCell::Text(short(&entry.server.to_string())),
                TableCell::Text(clock(entry.online_since)),
            ];
            if let Some(session) = &entry.session {
                let confirmed = session
                    .proxy_confirmed_at
                    .min(session.backend_confirmed_at)
                    .min(session.world_confirmed_at);
                cells.extend([
                    TableCell::Text(world(&session.destination.world).into()),
                    TableCell::Text(short(&session.destination.proxy.to_string())),
                    TableCell::Text(short(&session.epoch.to_string())),
                    TableCell::Text(clock(confirmed)),
                ]);
            }
            TableRow {
                id: entry.reference.to_string(),
                label: entry.name.clone(),
                href: String::new(),
                cells,
                selected: false,
                actions: entry
                    .actions
                    .iter()
                    .filter(|_| entry.session.is_some())
                    .filter_map(|id| {
                        action_label(id).map(|label| RowAction {
                            id: id.clone(),
                            label: label.into(),
                        })
                    })
                    .collect(),
            }
        })
        .collect()
}

/// A reviewed action bound to the exact session of the row.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Pending {
    pub review: Review,
    pub input: Value,
}

pub(crate) fn pending(entry: &Entry, action: &str, scope: atoll_ui::Scope) -> Option<Pending> {
    let session = entry.session.as_ref()?;
    let verb = action_label(action)?;
    let mode = if action == "observe.spectate" {
        "spectate"
    } else {
        "teleport"
    };
    let target = SessionTarget {
        reference: entry.reference,
        epoch: session.epoch,
        destination: session.destination.clone(),
    };
    let route = &session.destination;
    let review = Review {
        scope: atoll_ui::Scope {
            target: format!(
                "{} on {} · {} · session {}",
                entry.name,
                short(&route.backend.to_string()),
                world(&route.world),
                short(&session.epoch.to_string())
            ),
            ..scope
        },
        action: format!("{verb} {}", entry.name),
        effect: "Your linked staff character is saved, then moved to this exact session. The camera changes only after the destination server confirms. If the player moved or anything fails, nothing is applied and your character is restored.".into(),
    };
    Some(Pending {
        review,
        input: json!({"target": target, "mode": mode}),
    })
}

/// Explain a refused action without implying that anything happened.
pub(crate) fn refusal(error: &ApiError) -> String {
    match error.code {
        ErrorCode::Conflict if error.message.contains("session") => {
            "The player's session changed since this row was shown. Nothing was changed. Review the refreshed row.".into()
        }
        ErrorCode::Conflict => format!("{} Nothing was changed.", error.message),
        ErrorCode::Forbidden => "You no longer have permission for this action.".into(),
        _ => "The request could not be sent. Nothing was changed.".into(),
    }
}

#[component]
pub(super) fn PlayersScreen() -> Element {
    let session = use_context::<Workspace>();
    let Some(network) = session.network else {
        return rsx! {
            EmptyState { title: "Choose a network", kind: EmptyKind::FirstUse,
                guidance: "Select a network to see who is online.",
                action: rsx! { Button { label: "Choose network", on_press: session.switch_network } } }
        };
    };
    if !directory_available(&session.catalog.read()) {
        return rsx! {
            EmptyState { title: "Player directory unavailable", kind: EmptyKind::MissingAccess,
                guidance: "Ask an administrator for the players.read permission in this network." }
        };
    }
    rsx! { Directory { key: "{network}", network } }
}

async fn listing(client: &Client, query: &str, server: &str) -> Result<Listing, ApiError> {
    let mut input = json!({"limit": 500});
    if !query.trim().is_empty() {
        input["query"] = json!(query.trim());
    }
    if let Ok(server) = server.parse::<InstanceId>() {
        input["server"] = json!(server);
    }
    Ok(client.read::<Listing>(DIRECTORY, &input).await?.output)
}

#[component]
fn Directory(network: NetworkId) -> Element {
    let workspace = use_context::<Workspace>();
    let client = workspace.client;
    let expired = workspace.expired;
    let mut query = use_signal(String::new);
    let mut server = use_signal(String::new);
    let mut data = use_signal(|| ReadState::<Listing>::Loading);
    let mut updated = use_signal(String::new);
    let mut paused = use_signal(|| false);
    let mut missed = use_signal(|| 0usize);
    let mut review = use_signal(|| None::<Pending>);
    let mut write = use_signal(WriteState::default);
    let mut requests = use_signal(|| 0u64);
    let mut notice = use_signal(|| None::<(AlertTone, String)>);
    let mut reload = use_future(move || async move {
        if paused() {
            return;
        }
        match listing(&client(), &query.peek(), &server.peek()).await {
            Ok(found) => {
                data.set(ReadState::Ready(found));
                updated.set(live::now());
            }
            Err(error) if error.code == ErrorCode::Unauthorized => expired.call(()),
            Err(error) if error.code == ErrorCode::Forbidden => data.set(ReadState::Failed {
                message: "You no longer have permission to view the directory.".into(),
            }),
            Err(_) => {
                let last = updated.peek().clone();
                let next = match &*data.peek() {
                    ReadState::Ready(found) | ReadState::Stale { data: found, .. } => {
                        ReadState::Stale {
                            data: found.clone(),
                            last_updated: last,
                        }
                    }
                    _ => ReadState::Failed {
                        message: "Could not read the directory. Check your connection.".into(),
                    },
                };
                data.set(next);
            }
        }
    });
    // Join, transfer and leave arrive as network-only notifications. A
    // paused view counts them and keeps the rows it shows.
    use_future(move || async move {
        let mut after = 0;
        loop {
            match client().events(DIRECTORY, after).await {
                Ok(mut stream) => loop {
                    match stream.recv().await {
                        Ok(event) => {
                            after = event.cursor;
                            if paused() {
                                missed += 1;
                            } else {
                                reload.restart();
                            }
                        }
                        Err(error) => {
                            if error.code == ErrorCode::Forbidden {
                                data.set(ReadState::Failed {
                                    message: "You no longer have permission to view the directory."
                                        .into(),
                                });
                                return;
                            }
                            break;
                        }
                    }
                },
                Err(error) if error.code == ErrorCode::Forbidden => return,
                Err(_) => {}
            }
            live::interval().await;
            if !paused() {
                reload.restart();
            }
        }
    });
    let view = data.read().clone();
    let entries: BTreeMap<String, Entry> = match &view {
        ReadState::Ready(found) | ReadState::Stale { data: found, .. } => found
            .players
            .iter()
            .map(|e| (e.reference.to_string(), e.clone()))
            .collect(),
        _ => BTreeMap::new(),
    };
    let sessions = entries.values().any(|e| e.session.is_some());
    let servers: Vec<Choice> = std::iter::once(Choice {
        id: String::new(),
        label: "All servers".into(),
        disabled: false,
    })
    .chain(
        entries
            .values()
            .map(|e| e.server)
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .chain(server().parse().ok())
            .collect::<std::collections::BTreeSet<InstanceId>>()
            .into_iter()
            .map(|id| Choice {
                id: id.to_string(),
                label: short(&id.to_string()),
                disabled: false,
            }),
    )
    .collect();
    let rows = match &view {
        ReadState::Ready(found) if found.players.is_empty() => ReadState::Empty,
        ReadState::Ready(found) => ReadState::Ready(directory_rows(found)),
        ReadState::Stale {
            data: found,
            last_updated,
        } => ReadState::Stale {
            data: directory_rows(found),
            last_updated: last_updated.clone(),
        },
        ReadState::Loading => ReadState::Loading,
        ReadState::Empty => ReadState::Empty,
        ReadState::Failed { message } => ReadState::Failed {
            message: message.clone(),
        },
    };
    let total = match &view {
        ReadState::Ready(found) | ReadState::Stale { data: found, .. } => found.total,
        _ => 0,
    };
    let scope = workspace.scope();
    let connected = workspace.connected();
    let permitted = offers(&workspace.catalog.read(), OBSERVE);
    let filtered = !query().is_empty() || !server().is_empty();
    rsx! {
        div { class: "ui-stack studio-staff",
            div { class: "ui-row",
                Button { id: "directory-pause", label: if paused() { "Resume updates" } else { "Pause updates" },
                    on_press: move |_| {
                        paused.toggle();
                        if !paused() { missed.set(0); reload.restart(); }
                    } }
                span { class: "ui-caption", role: "status",
                    if paused() { "Paused · {missed} changes since" } else { "Live · {total} online" }
                }
                if !updated().is_empty() { span { class: "ui-caption", "Last updated {updated}" } }
            }
            if let Some((tone, message)) = notice() {
                Banner { tone, title: "Staff action", body: message }
            }
            DataTable { id: "player-directory", title: "Online players", primary: "Player",
                columns: directory_columns(sessions), rows, filtered,
                filters: rsx! {
                    div { class: "ui-row",
                        TextField { id: "directory-search", label: "Search by name", value: query(),
                            clearable: true, on_edit: move |text| { query.set(text); reload.restart(); } }
                        Select { id: "directory-server", label: "Server", value: server(), options: servers,
                            on_select: move |id| { server.set(id); reload.restart(); } }
                    }
                },
                on_intent: move |intent| match intent {
                    TableIntent::Action { row, action } => {
                        if let Some(entry) = entries.get(&row) {
                            write.set(WriteState::Idle);
                            review.set(pending(entry, &action, scope.clone()));
                        }
                    }
                    TableIntent::ClearFilters => { query.set(String::new()); server.set(String::new()); reload.restart(); }
                    TableIntent::Retry => reload.restart(),
                    _ => {}
                },
                empty: rsx! { EmptyState { kind: EmptyKind::FirstUse, compact: true, title: "Nobody online",
                    guidance: "Players appear here as soon as they join a server of this network." } }
            }
            if let Some(open) = review() {
                ReviewDialog { id: "directory-review", review: open.review.clone(), active: open.review.scope.clone(),
                    connection: if connected { atoll_ui::Connection::Connected } else {
                        atoll_ui::Connection::Reconnecting { last_updated: updated() } },
                    permitted, state: write(),
                    on_dismiss: move |_| review.set(None),
                    on_compare: move |_| {},
                    on_confirm: move |_| {
                        let input = open.input.clone();
                        requests += 1;
                        write.set(WriteState::Pending { request_id: requests() });
                        spawn(async move {
                            let client = client();
                            let result = async {
                                let plan = client.plan(OBSERVE, &input).await?;
                                client.clone().confirm(&plan.digest)
                                    .apply::<Value>(OBSERVE, &input, plan.plan_id, None).await
                            }.await;
                            match result {
                                Ok(_) => {
                                    review.set(None);
                                    notice.set(Some((AlertTone::Info,
                                        "Observation requested. Waiting for the destination server to confirm; your camera has not changed yet.".into())));
                                }
                                Err(error) => {
                                    write.set(WriteState::Failed { message: refusal(&error) });
                                    reload.restart();
                                }
                            }
                        });
                    }
                }
            }
            if permitted { Observation {} LinkCharacter {} }
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct View {
    stage: Value,
    applied: bool,
}

pub(crate) fn stage_label(stage: &Value) -> &'static str {
    match stage.as_str() {
        Some("snapshotting") => "Saving your character's state",
        Some("transferring") => "Moving your character to the player's server",
        Some("awaiting_ready") => "Waiting for the destination server to confirm",
        Some("active") => "Observing",
        _ if stage.get("restoring").is_some() => "Restoring your character",
        _ if stage.get("closed").is_some() => finished_label(&stage["closed"]),
        _ => "Unknown",
    }
}

// Say why it ended. Never claim a restore that did not happen.
fn finished_label(closed: &Value) -> &'static str {
    let restored = closed["restored"] == true;
    match (closed["outcome"].as_str(), restored) {
        (Some("ended"), true) => "Finished. Your character was restored",
        (Some("target_moved"), true) => {
            "The player changed servers or left. Your character was restored"
        }
        (Some("rejected"), true) => "The destination server refused. Your character was restored",
        (Some("timed_out"), true) => {
            "The destination server did not confirm in time. Your character was restored"
        }
        (Some("disconnected"), true) => "You disconnected. Your character was restored",
        (_, true) => "The transfer failed. Your character was restored",
        (_, false) => {
            "Not started, or your previous place is not available. Your character stays on its server"
        }
    }
}

#[component]
fn Observation() -> Element {
    let workspace = use_context::<Workspace>();
    let client = workspace.client;
    let mut current = use_signal(|| None::<View>);
    let mut stopping = use_signal(|| false);
    use_future(move || async move {
        loop {
            if let Ok(found) = client()
                .read::<Option<View>>("observe.get", &json!({}))
                .await
            {
                current.set(found.output);
            }
            live::wait(2_000).await;
        }
    });
    let Some(view) = current() else {
        return rsx! {};
    };
    let label = stage_label(&view.stage);
    let finished = view.stage.get("closed").is_some();
    rsx! {
        Card { title: "Your observation",
            p { role: "status", "{label}" }
            if !view.applied && !finished {
                p { class: "ui-caption", "Your camera changes only after the destination server confirms." }
            }
            if !finished {
                Button { id: "observation-stop", label: "Stop and restore", variant: ButtonVariant::Secondary,
                    pending: stopping().then(|| "Stopping".to_string()),
                    on_press: move |_| {
                        stopping.set(true);
                        spawn(async move {
                            let client = client();
                            let input = json!({});
                            if let Ok(plan) = client.plan("observe.stop", &input).await {
                                let _ = client.clone().confirm(&plan.digest)
                                    .apply::<Value>("observe.stop", &input, plan.plan_id, None).await;
                            }
                            stopping.set(false);
                        });
                    } }
            }
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct LinkCode {
    command: String,
    expires_at: Timestamp,
}

/// Spectate and teleport move the staff member's own character. This card
/// creates the one-time command that links it from inside the game.
#[component]
fn LinkCharacter() -> Element {
    let client = use_context::<Workspace>().client;
    let mut code = use_signal(|| None::<LinkCode>);
    let mut problem = use_signal(|| None::<String>);
    let mut pending = use_signal(|| false);
    rsx! {
        Card { title: "Your staff character",
            p { "Spectate and Teleport use the Minecraft character linked to your account. Create a code, type the command in the game with that character, then confirm with /link confirm." }
            p { "Spectate shows what the player sees. Teleport puts you next to the player and lets you fly freely. Both ways you are a hidden spectator and cannot touch anything." }
            Button { id: "staff-link", label: "Create link code", variant: ButtonVariant::Secondary,
                pending: pending().then(|| "Creating".to_string()),
                on_press: move |_| {
                    pending.set(true);
                    problem.set(None);
                    spawn(async move {
                        let client = client();
                        let input = json!({});
                        let result = async {
                            let plan = client.plan("observe.link", &input).await?;
                            client.clone().confirm(&plan.digest)
                                .apply::<LinkCode>("observe.link", &input, plan.plan_id, None).await
                        }.await;
                        match result {
                            Ok(found) => code.set(Some(found.output)),
                            Err(error) => {
                                code.set(None);
                                problem.set(Some(match error.code {
                                    ErrorCode::Conflict => "Your account already has a linked character.".into(),
                                    _ => "Could not create a code. Try again.".into(),
                                }));
                            }
                        }
                        pending.set(false);
                    });
                } }
            div { role: "status",
                if let Some(code) = code() {
                    p { code { id: "staff-link-command", "{code.command}" } }
                    p { class: "ui-caption", "Works once, until {clock(code.expires_at)}. Do not share it." }
                }
                if let Some(problem) = problem() { p { "{problem}" } }
            }
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub(crate) struct Line {
    pub cursor: u64,
    pub at: Timestamp,
    pub sender: PlayerRef,
    pub channel: String,
    pub texts: Vec<String>,
    pub server: Option<InstanceId>,
}

#[derive(Debug, Deserialize)]
struct Page {
    messages: Vec<Line>,
    next: u64,
    gap: bool,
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
}

impl Reader {
    /// Add the page read after `after`. A paused view keeps its position.
    fn take(&mut self, after: u64, page: Page) {
        if self.paused {
            return;
        }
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
    fn restarted(&mut self) -> bool {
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

// Read every page after the saved cursor. Stop at a short page.
async fn catch_up(
    client: &Client,
    filter: &Filter,
    mut reader: Signal<Reader>,
) -> Result<(), ApiError> {
    loop {
        if reader.peek().paused {
            return Ok(());
        }
        let after = reader.peek().cursor;
        let page = client
            .read::<Page>(STREAM, &filter.input(after))
            .await?
            .output;
        let more = page.messages.len() >= 100 && page.next != after;
        reader.write().take(after, page);
        if !more {
            return Ok(());
        }
    }
}

#[component]
pub(super) fn ChatScreen() -> Element {
    let session = use_context::<Workspace>();
    let Some(network) = session.network else {
        return rsx! {
            EmptyState { title: "Choose a network", kind: EmptyKind::FirstUse,
                guidance: "Select a network to follow its public chat.",
                action: rsx! { Button { label: "Choose network", on_press: session.switch_network } } }
        };
    };
    if !chat_available(&session.catalog.read()) {
        return rsx! {
            EmptyState { title: "Chat stream unavailable", kind: EmptyKind::MissingAccess,
                guidance: "Ask an administrator for the moderation.chat permission in this network." }
        };
    }
    let mut filter = use_signal(Filter::default);
    let mut draft = use_signal(Filter::default);
    let generation = use_memo(move || {
        let f = filter();
        format!("{}|{}|{}", f.channel, f.server, f.player)
    });
    rsx! {
        div { class: "ui-stack studio-staff",
            form { class: "ui-row", aria_label: "Chat filters",
                onsubmit: move |event| { event.prevent_default(); filter.set(draft()); },
                TextField { id: "chat-channel", label: "Channel", value: draft().channel,
                    hint: "Public channels only, for example public", on_edit: move |text| draft.write().channel = text }
                TextField { id: "chat-server", label: "Server ID", value: draft().server,
                    on_edit: move |text| draft.write().server = text }
                TextField { id: "chat-player", label: "Player reference", value: draft().player,
                    on_edit: move |text| draft.write().player = text }
                Button { id: "chat-apply", label: "Apply filters", submit: true }
            }
            // Only a list compares keys. Another filter must start another stream.
            for filter in [filter()] {
                Stream { key: "{network}/{generation}", filter }
            }
        }
    }
}

#[component]
fn Stream(filter: Filter) -> Element {
    let workspace = use_context::<Workspace>();
    let client = workspace.client;
    let expired = workspace.expired;
    let mut reader = use_signal(Reader::default);
    let mut problem = use_signal(|| None::<String>);
    let names = use_signal(BTreeMap::<PlayerRef, String>::new);
    let directory = directory_available(&workspace.catalog.read());
    let filter_copy = filter.clone();
    let mut names_copy = names;
    use_future(move || async move {
        if !directory {
            return;
        }
        loop {
            if let Ok(found) = listing(&client(), "", "").await {
                names_copy.set(
                    found
                        .players
                        .into_iter()
                        .map(|e| (e.reference, e.name))
                        .collect(),
                );
            }
            live::interval().await;
        }
    });
    let mut follow = use_future(move || {
        let filter = filter_copy.clone();
        async move {
            let fail = move |error: ApiError,
                             mut reader: Signal<Reader>,
                             mut problem: Signal<Option<String>>| {
                match error.code {
                    ErrorCode::Unauthorized => {
                        expired.call(());
                        true
                    }
                    ErrorCode::Forbidden => {
                        reader.write().revoke();
                        true
                    }
                    ErrorCode::Conflict if reader.write().restarted() => {
                        problem.set(None);
                        true
                    }
                    ErrorCode::InvalidInput => {
                        problem.set(Some(
                            "Check the filters: the channel must be public and IDs complete."
                                .into(),
                        ));
                        true
                    }
                    _ => {
                        problem.set(Some("The chat stream is reconnecting.".into()));
                        false
                    }
                }
            };
            loop {
                if let Err(error) = catch_up(&client(), &filter, reader).await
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
                                Ok(_) if reader.peek().paused => reader.write().waiting += 1,
                                Ok(_) => {
                                    if let Err(error) = catch_up(&client(), &filter, reader).await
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
    let names = names.read();
    let label = |sender: &PlayerRef| {
        names
            .get(sender)
            .cloned()
            .unwrap_or_else(|| short(&sender.to_string()))
    };
    rsx! {
        div { class: "ui-row",
            Button { id: "chat-pause", label: if state.paused { "Resume" } else { "Pause" },
                on_press: move |_| {
                    let resume = reader.peek().paused;
                    {
                        let mut r = reader.write();
                        r.paused = !resume;
                        r.waiting = 0;
                    }
                    if resume { follow.restart(); }
                } }
            Button { id: "chat-clear", label: "Clear view", variant: ButtonVariant::Ghost,
                on_press: move |_| { reader.write().reset(); follow.restart(); } }
            // Grouped announcements: one status update per page, never per line.
            span { class: "ui-caption", role: "status", aria_live: "polite",
                if state.paused { "Paused · {state.waiting} updates waiting · position kept" }
                else { "Live · {state.lines.len()} messages" }
            }
        }
        if let Some(message) = problem() {
            Alert { title: "Chat stream", tone: AlertTone::Warning, body: message }
        }
        if state.gap {
            p { class: "ui-caption", "Some messages are missing here: they expired, or the network restarted." }
        }
        if state.lines.is_empty() {
            EmptyState { kind: EmptyKind::FirstUse, compact: true, title: "No public messages yet",
                guidance: "Approved public chat appears here as players write." }
        } else {
            ol { id: "chat-log", class: "studio-chat-log", role: "log", aria_live: "off", tabindex: "0",
                aria_label: "Public chat",
                for line in state.lines.iter() {
                    li { key: "{line.at}-{line.cursor}", class: "studio-chat-line",
                        time { class: "ui-caption", "{clock(line.at)}" }
                        " "
                        span { class: "ui-tag", "{line.channel}" }
                        " "
                        strong { "{label(&line.sender)}" }
                        if let Some(server) = line.server {
                            span { class: "ui-caption", " · {short(&server.to_string())}" }
                        }
                        ": "
                        span { "{line.texts.join(\" / \")}" }
                    }
                }
            }
        }
    }
}
