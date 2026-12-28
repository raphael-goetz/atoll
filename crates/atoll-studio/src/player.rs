//! An inspector pinned to a network-local player reference. Resolve names
//! through authorized reads only. Never fetch an external skin or persist names.
use crate::staff::history::When;
use std::collections::{BTreeMap, VecDeque};

use atoll_client::Client;
use atoll_types::{
    ApiError, ErrorCode, Timestamp,
    players::{Identity, PlayerRef, Session},
};
use atoll_ui::{
    Button, ButtonVariant,
    page::{CopyField, Details, Mood, StateText, Waiting},
};
use dioxus::prelude::*;
use serde_json::json;

use crate::{
    control,
    instances::read,
    live::reads::{use_kept, warning},
    players_board::{KnownPlayer, cached_visit, lookup_visit},
    staff::{
        Privacy, Roster, Tab, Watch,
        history::{Activity, History},
        offers,
        sanctions::{self, SanctionForm, Under},
        takeback::Active,
    },
    support::{
        Workload, accounts,
        inbox::{Snippet, ticket_link},
        timeline::{self, NoteEditor},
    },
    workspace::Session as Workspace,
};

/// Dioxus canonicalizes undeclared fragments on a fresh page load. The
/// existing typed Players selection accepts tickets, cases and references.
/// In-place navigation uses a fragment so the mounted list keeps its draft.
pub(crate) fn permalink(network: atoll_types::NetworkId, reference: PlayerRef) -> String {
    crate::Route::Support {
        network: Some(network.to_string()),
        case: Some(reference.to_string()),
    }
    .to_string()
}

fn absolute_link(path: String) -> String {
    #[cfg(target_arch = "wasm32")]
    if let Some(origin) = web_sys::window().and_then(|w| w.location().origin().ok()) {
        return format!("{origin}{path}");
    }
    path
}

/// One lookup per offline author, even when the name occurs in several
/// chat lines and an open profile. Keep the queue local to this desk.
#[derive(Clone, Copy)]
pub(crate) struct Names {
    loaded: Signal<BTreeMap<PlayerRef, Option<Label>>>,
    pending: Signal<VecDeque<Lookup>>,
    deferred: Signal<BTreeMap<PlayerRef, Option<String>>>,
    access: Memo<(bool, bool)>,
}

#[derive(Clone, PartialEq)]
struct Lookup {
    reference: PlayerRef,
    hint: Option<String>,
}

#[derive(Clone)]
struct Label {
    name: String,
    visit: Option<KnownPlayer>,
}

impl Names {
    pub(crate) fn get(self, reference: PlayerRef) -> Option<String> {
        self.loaded
            .read()
            .get(&reference)?
            .as_ref()
            .map(|label| label.name.clone())
    }

    fn visit(self, reference: PlayerRef) -> Option<KnownPlayer> {
        self.loaded.read().get(&reference)?.as_ref()?.visit.clone()
    }

    fn request(mut self, reference: PlayerRef, hint: Option<String>) {
        if (self.access)() != (false, false)
            && !self.loaded.peek().contains_key(&reference)
            && !self.deferred.peek().contains_key(&reference)
            && !self.pending.peek().iter().any(|q| q.reference == reference)
        {
            self.pending.write().push_back(Lookup { reference, hint });
        }
    }
}

async fn resolve(client: &Client, reference: PlayerRef) -> Result<Identity, ApiError> {
    read(client, "player.resolve", &json!({"reference":reference})).await
}

async fn lookup(
    client: &Client,
    request: &Lookup,
    access: (bool, bool),
) -> Result<Label, ApiError> {
    if access.0 {
        match lookup_visit(client, request.reference, request.hint.as_deref()).await {
            Ok(visit) => {
                return Ok(Label {
                    name: visit.name.clone(),
                    visit: Some(visit),
                });
            }
            Err(error) if error.code == ErrorCode::InvalidInput && access.1 => {}
            Err(error) => return Err(error),
        }
    }
    let identity = resolve(client, request.reference).await?;
    Ok(Label {
        name: identity.profile.name,
        visit: None,
    })
}

pub(crate) fn use_names() -> Names {
    let workspace = use_context::<Workspace>();
    let mut loaded = use_signal(BTreeMap::new);
    let mut pending = use_signal(VecDeque::<Lookup>::new);
    let mut deferred = use_signal(BTreeMap::new);
    let access = use_memo(move || {
        let catalog = workspace.catalog.read();
        (
            offers(&catalog, "player.list"),
            offers(&catalog, "player.resolve"),
        )
    });
    let mut previous = use_signal(|| access.cloned());
    use_effect(move || {
        let allowed = access();
        if allowed != *previous.peek() {
            previous.set(allowed);
            loaded.write().clear();
            pending.write().clear();
            deferred.write().clear();
        }
    });
    let next = use_memo(move || pending.read().front().cloned());
    use_resource(move || async move {
        let Some(request) = next() else { return };
        let allowed = access();
        if allowed == (false, false) {
            return;
        }
        let reference = request.reference;
        let result = lookup(&(workspace.client)(), &request, allowed).await;
        let label = match result {
            Ok(label) => Some(label),
            Err(error) if error.code == ErrorCode::NotFound => None,
            Err(error) if error.code == ErrorCode::Unauthorized => {
                workspace.expired.call(());
                return;
            }
            Err(error) => {
                // A failed read is not proof of absence. Do not retry on
                // every render or catalog heartbeat while the host is busy.
                deferred.write().insert(reference, request.hint);
                pending.write().pop_front();
                if error.code == ErrorCode::Forbidden {
                    loaded.write().clear();
                    pending.write().clear();
                }
                return;
            }
        };
        let mut names = loaded.write();
        if names.len() >= 512 {
            names.pop_first();
        }
        names.insert(reference, label);
        pending.write().pop_front();
    });
    use_future(move || async move {
        loop {
            crate::staff::minute().await;
            if !deferred.peek().is_empty() {
                let retry = std::mem::take(&mut *deferred.write());
                pending.write().extend(
                    retry
                        .into_iter()
                        .map(|(reference, hint)| Lookup { reference, hint }),
                );
            }
        }
    });
    Names {
        loaded,
        pending,
        deferred,
        access,
    }
}

#[component]
pub(crate) fn NameText(reference: PlayerRef) -> Element {
    let roster = use_context::<Roster>();
    use_effect(use_reactive!(|reference| {
        if roster.entries.read().is_some() && roster.name(reference).is_none() {
            roster.names.request(reference, None);
        }
    }));
    let name = roster.name(reference).unwrap_or_else(|| "Player".into());
    rsx! { "{name}" }
}

#[component]
pub(crate) fn PlayerName(reference: PlayerRef, name: Option<String>) -> Element {
    let mut roster = use_context::<Roster>();
    let nav = use_navigator();
    let scope = dioxus::core::current_scope_id().0;
    let label = name.clone();
    // Keep navigation local. A typed router link normalizes away fragments
    // that are not declared on all five tabs.
    rsx! {
        button { id: "open-player-{scope}", class: "players-name", r#type: "button",
            onclick: move |_| {
                if let Some(name) = &label {
                    roster.searched.set(Some((reference, name.clone())));
                }
                if roster.selected().as_deref() != Some(&reference.to_string()) {
                    nav.push(roster.profile(reference));
                }
            },
            if let Some(name) = name { "{name}" } else { NameText { reference } }
        }
    }
}

/// A local, decorative pixel portrait for profiles without a served image.
#[component]
fn Head(name: String) -> Element {
    let shade = name.bytes().fold(0usize, |n, b| (n + usize::from(b)) % 4);
    let color = [
        "var(--series-1)",
        "var(--series-2)",
        "var(--series-3)",
        "var(--series-4)",
    ][shade];
    rsx! {
        svg { view_box: "0 0 8 8", width: "56", height: "56", "aria-hidden": "true",
            shape_rendering: "crispEdges", class: "players-head",
            rect { width: "8", height: "8", fill: color }
            path { d: "M0 0h8v3H7V2H5v1H3V2H1v2H0zM0 7h8v1H0z", fill: "var(--canvas)", opacity: ".4" }
            path { d: "M1 4h2v1H1zM5 4h2v1H5z", fill: "white" }
            path { d: "M2 4h1v1H2zM5 4h1v1H5zM3 6h2v1H3z", fill: "black" }
        }
    }
}

fn use_sessions(reference: PlayerRef) -> crate::live::reads::Read<Vec<Session>> {
    let workspace = use_context::<Workspace>();
    let changes = use_context::<Workload>().changes;
    let allowed = crate::staff::use_allowed("player.sessions");
    use_kept(move || async move {
        changes();
        if !allowed() {
            return Ok(Vec::new());
        }
        let result = control::list(
            &(workspace.client)(),
            "player.sessions",
            json!({"reference":reference}),
        )
        .await;
        if result
            .as_ref()
            .is_err_and(|e| e.code == ErrorCode::Unauthorized)
        {
            workspace.expired.call(());
        }
        result
    })
}

#[component]
pub(crate) fn Profile(reference: PlayerRef) -> Element {
    let roster = use_context::<Roster>();
    let workspace = use_context::<Workspace>();
    let workload = use_context::<Workload>();
    let can = |op| offers(&workspace.catalog.read(), op);
    let client = workspace.client;
    let mut active = use_signal(|| "");
    let privacy_job = use_signal(|| None::<serde_json::Value>);
    let can_resolve = crate::staff::use_allowed("player.resolve");
    let can_list = crate::staff::use_allowed(timeline::LIST);
    let can_reply = crate::staff::use_allowed("support.reply");
    let (mut identity, identity_delay) = use_kept(move || async move {
        if !can_resolve() {
            return Ok(None);
        }
        resolve(&client(), reference).await.map(Some)
    });
    use_future(move || async move {
        loop {
            crate::staff::minute().await;
            if !identity.pending() {
                identity.restart();
            }
        }
    });
    let (mut sessions, sessions_delay) = use_sessions(reference);
    let mut earlier = use_signal(|| None::<(u64, timeline::PlayerReports)>);
    let (mut reports, reports_delay) = use_kept(move || async move {
        (workload.changes)();
        let own = (workload.own)();
        if !can_list() {
            return Ok(timeline::PlayerReports::default());
        }
        let last = earlier.peek().clone();
        let last = last.filter(|(at, _)| *at == own).map(|(_, page)| page);
        let page = timeline::for_player(&client(), reference, last).await?;
        earlier.set(Some((own, page.clone())));
        Ok(page)
    });
    let (mut sanctions, sanction_delay) = sanctions::use_record(reference);
    let accounts = accounts::use_accounts();
    let identity_view = identity.read();
    let person = identity_view
        .as_ref()
        .and_then(|r| r.as_ref().ok())
        .and_then(Option::as_ref);
    // A reviewer can read a retained name without the separate identity
    // grant. Use this same reference for both last-seen and visit figures.
    let can_read_names = crate::staff::use_allowed("player.list");
    let cached = use_hook(move || cached_visit(reference));
    let visit = can_read_names()
        .then(|| cached.or_else(|| roster.names.visit(reference)))
        .flatten();
    let hint = roster.name(reference);
    let needs_visit = visit.is_none() && can_read_names();
    use_effect(use_reactive!(|needs_visit, hint| {
        if needs_visit {
            roster.names.request(reference, hint);
        }
    }));
    let known = person
        .map(|p| p.profile.name.clone())
        .or_else(|| visit.as_ref().map(|row| row.name.clone()))
        .or_else(|| roster.name(reference));
    let name = known.clone().unwrap_or_else(|| "Player".into());
    let entry = roster.entry(reference);
    let data = sessions.read();
    let history = data.as_ref().and_then(|r| r.as_ref().ok());
    let last = history.and_then(|rows| rows.last());
    let latest = entry.as_ref().and_then(|e| e.session.as_ref()).or(last);
    // Without an open conversation, the button leads to the last one.
    let none = use_memo(move || match &*workload.tickets.read() {
        Some(Ok(list)) => !list.iter().any(|ticket| ticket.player == reference),
        _ => false,
    });
    let mut ended = use_resource(move || async move {
        if !none() || !can_reply() {
            return Ok(None);
        }
        let rows = crate::support::inbox::tickets(&client(), "ended").await?;
        Ok::<_, ApiError>(
            rows.into_iter()
                .find(|ticket| ticket.player == reference)
                .map(|ticket| ticket.id),
        )
    });
    let tickets = workload.tickets.read();
    let ticket = tickets
        .as_ref()
        .and_then(|r| r.as_ref().ok())
        .and_then(|list| list.iter().find(|t| t.player == reference));
    let found = reports.read();
    let cases = found
        .as_ref()
        .and_then(|r| r.as_ref().ok())
        .map(|page| page.rows.as_slice())
        .unwrap_or_default();
    let waiting: Vec<_> = cases
        .iter()
        .filter(|view| view.case.status != "resolved")
        .collect();
    let records = sanctions.read();
    let record = records
        .as_ref()
        .and_then(|r| r.as_ref().ok())
        .and_then(Option::as_ref);
    let mut events = cases
        .iter()
        .flat_map(|view| {
            view.case.history().map(move |(at, text)| Activity {
                at,
                text,
                report: Some(view.case.id),
            })
        })
        .collect::<Vec<_>>();
    if let Some(record) = record {
        let now = Timestamp::now();
        events.extend(record.past.iter().flat_map(|past| {
            let decided = (past.at, format!("{}. {}", past.line(now), past.reason));
            std::iter::once(decided)
                .chain(past.changes())
                .map(|(at, text)| Activity {
                    at,
                    text,
                    report: None,
                })
        }));
    }
    let visit_known = visit.as_ref().is_some_and(|row| row.visits.is_some());
    let nav = use_navigator();
    let toggle = move |action| active.set(if active() == action { "" } else { action });
    let can_watch = entry
        .as_ref()
        .is_some_and(|p| p.session.is_some() && !p.actions.is_empty())
        && can("observe.start");
    // Only a player can start a conversation, so without one there is no
    // button. The one that ended last can be opened again.
    let can_message = can("support.reply") && can("support.list");
    let talk = ticket.map(|ticket| ticket.id).or_else(|| {
        let ended = ended.read();
        ended.as_ref()?.as_ref().ok().copied().flatten()
    });
    let unread = matches!(&*tickets, Some(Err(_))) || matches!(&*ended.read(), Some(Err(_)));
    let own = record.and_then(|record| record.limits.as_ref());
    let under = waiting.first().map_or(Under::Nothing, |view| {
        view.case.under(own.map(|own| own.account), &accounts)
    });
    let can_issue = known.is_some()
        && can("sanction.issue")
        && can("sanction.list")
        && record.is_none_or(sanctions::Record::decides);
    let mut sanction = use_signal(|| "mute".to_owned());
    let start_ban = use_callback(move |()| {
        sanction.set("ban".to_owned());
        active.set("sanction");
    });
    crate::actions::use_actions(if can_issue {
        vec![crate::actions::Action::callback(
            "Ban a player",
            format!("Review a ban for {name}"),
            atoll_ui::Glyph::Shield,
            start_ban,
        )]
    } else {
        Vec::new()
    });
    rsx! {
        div { class: "players-profile",
            {warning(sessions_delay, "sessions")}
            {warning(identity_delay, "the profile")}
            {warning(reports_delay, "reports")}
            if matches!(&*found, Some(Ok(page)) if page.limited) {
                p { role: "status", "This server only searches the latest 100 reports. Check the Inbox for older reports." }
            }
            {warning(sanction_delay, "earlier decisions")}
            header { class: "ui-row",
                Head { name: name.clone() }
                div {
                    h2 { id: "player-heading", tabindex: "-1", "{name}" }
                    if let Some(row) = &entry {
                        StateText { mood: Mood::Good, text: roster.location(row) }
                    } else if let Some(end) = last.and_then(|s| s.ended_at) {
                        span { class: "players-muted", "Last here " When { at: end.to_string() } }
                    } else if let Some(live) = last {
                        span { class: "players-muted", "Last confirmed on {roster.where_now(live.destination.backend)} " When { at: live.backend_confirmed_at.to_string() } }
                    } else if let Some(row) = &visit {
                        if row.online { span { class: "players-muted", "Online" } }
                        else if let Some(at) = row.last_seen {
                            span { class: "players-muted", "Last here " When { at: at.to_string() } }
                        } else { span { class: "players-muted", "No visits on record" } }
                    } else if data.is_none() {
                        Waiting { what: "sessions" }
                    } else if can("player.sessions") && history.is_some() {
                        p { class: "ui-caption", "No visits on record." }
                    }
                }
            }
            if let Some(record) = record {
                Active { name: name.clone(), past: record.past.clone(), limits: record.limits.clone(),
                    appealed: waiting.iter().filter(|view| view.case.pending().is_some()).map(|view| view.case.id).collect::<Vec<_>>() }
            }
            if matches!(&*identity_view, Some(Err(_))) {
                Button { label: "Try loading the profile again", variant: ButtonVariant::Ghost, on_press: move |_| identity.restart() }
            }
            if matches!(&*data, Some(Err(_))) {
                p { role: "alert", "Couldn’t load sessions." }
                Button { label: "Try again", on_press: move |_| sessions.restart() }
            }
            div { class: "ui-row players-actions",
                if let Some(id) = talk.filter(|_| can_message) {
                    Button { id: "profile-message", label: "Message",
                        on_press: move |_| { nav.push(ticket_link(roster.network, id)); } }
                } else if can_message && unread {
                    Button { label: "Try loading conversations again", variant: ButtonVariant::Ghost, on_press: move |_| {
                        let mut tickets = workload.tickets;
                        tickets.restart();
                        ended.restart();
                    } }
                }
                if can_watch {
                    Button { id: "profile-watch", label: "Watch", expanded: active() == "watch",
                        on_press: { let mut toggle = toggle; move |_| toggle("watch") } }
                }
                if can_issue {
                    Button { id: "profile-sanction", label: "Kick, mute or ban", expanded: active() == "sanction", on_press: { let mut toggle = toggle; move |_| {
                            sanction.set("mute".into());
                            toggle("sanction");
                        } } }
                }
            }
            if active() == "watch" && can_watch {
                if let Some(row) = entry.clone() { Watch { entry: row } }
            }
            if active() == "sanction" && can_issue {
                if let Some(record) = record {
                    SanctionForm { action: sanction, subject: reference, name: name.clone(), under, record: record.clone(), prefix: "profile" }
                } else if records.is_none() {
                    Waiting { what: "earlier decisions" }
                }
            }
            if matches!(&*records, Some(Err(_))) {
                Button { label: "Try loading earlier decisions again", on_press: move |_| sanctions.restart() }
            }
            if let Some(ticket) = ticket {
                if let Some(since) = ticket.waiting_since {
                    section { class: "ui-stack",
                        h3 { "Waiting for an answer" }
                        Snippet { id: ticket.id }
                        span { class: "ui-caption", When { at: since.to_string() } }
                        Link { class: "players-link", to: ticket_link(roster.network,ticket.id), "Open conversation" }
                    }
                }
            }
            if !waiting.is_empty() {
                section { class: "ui-stack",
                    h3 { "Open reports" }
                    for view in &waiting {
                        p { key: "{view.case.id}",
                            Link { to: timeline::link(roster.network, view.case.id),
                                if view.case.is_appeal() { "Appeal" } else { "{view.case.reason()}" }
                            }
                            " " span { class: "ui-caption", When { at: view.case.waiting_since().to_string() } }
                        }
                    }
                }
            }
            crate::players_board::VisitInfo { reference, row: visit }
            History { sessions: history.cloned().unwrap_or_default(),
                player: person.map(|p| p.player), activity: events }
            if matches!(&*found, Some(Err(_))) {
                Button { label: "Try loading reports again", on_press: move |_| reports.restart() }
            }
            if let Some(latest) = cases.first() {
                section { class: "ui-stack",
                    if cases.iter().any(|row| row.case.notes().next().is_some()) { h3 { "Staff notes" } }
                    for row in cases {
                        for (at, by, text) in row.case.notes() {
                            p { "{text}" br {} span { class: "ui-caption", "{accounts::name(&accounts, by)} · " When { at: at.to_string() } } }
                        }
                    }
                    NoteEditor { key: "{latest.case.id}", id: latest.case.id, revision: latest.case.revision, prefix: "profile" }
                }
            }
            if let Some(t) = ticket {
                if can("support.note.list") {
                    Details { label: "Conversation notes",
                        crate::support::inbox::Notes { key: "{t.id}", id: t.id.to_string(), changes: workload.changes,
                            profile: true, accounts: accounts.clone() }
                    }
                }
            }
            if let Some(person) = person {
                if !person.links.is_empty() {
                    section { class: "ui-stack",
                        h3 { "Linked accounts" }
                        for link in &person.links {
                            p { "{link.account.provider} · " When { at: link.linked_at.to_string() }
                                if link.acts { " (staff character)" } }
                        }
                    }
                }
            }
            if known.is_some() { Privacy { reference, name, job: privacy_job } }
            Details { label: "Technical details",
                div { class: "ui-stack",
                    CopyField { label: "Player link", value: absolute_link(permalink(roster.network,reference)) }
                    CopyField { label: "Player reference", value: reference.to_string() }
                    if let Some(id) = privacy_job().and_then(|job| job["job_id"].as_str().map(str::to_owned)) {
                        CopyField { label: "Job ID", value: id }
                    }
                    if visit_known { p { "Visits and hours count what Atoll still keeps. Older visits may have been removed." } }
                    if let Some(person) = person {
                        CopyField { label: "Player UUID", value: person.player.to_string() }
                        for link in &person.links {
                            CopyField { label: "{link.account.provider} account", value: link.account.subject.clone() }
                        }
                    }
                    if let Some(session) = latest {
                        CopyField { label: "Session", value: session.epoch.to_string() }
                        CopyField { label: "Proxy", value: session.destination.proxy.to_string() }
                        CopyField { label: "Server", value: session.destination.backend.to_string() }
                        CopyField { label: "World", value: session.destination.world.clone() }
                        p { "Proxy confirmed " When { at: session.proxy_confirmed_at.to_string() } }
                        p { "Server confirmed " When { at: session.backend_confirmed_at.to_string() } }
                        p { "World confirmed " When { at: session.world_confirmed_at.to_string() } }
                    } else if let Some(row) = entry {
                        CopyField { label: "Server", value: row.server.to_string() }
                    }
                }
            }
        }
    }
}

/// Kept for the overview until its hand-off to the new Home shell.
#[component]
pub(super) fn PlayerLookup(
    client: Signal<Client>,
    paused: bool,
    on_expired: EventHandler<()>,
) -> Element {
    let workspace = use_context::<Workspace>();
    rsx! {
        if let Some(network) = workspace.network {
            Link { to: Tab::Players.href(network), "Find a player" }
        }
    }
}
