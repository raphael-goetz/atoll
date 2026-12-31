//! One directory for current and past players. The live feed supplies
//! destinations and session actions, the retained index supplies visits.
mod activity;
mod visits;

use std::collections::BTreeSet;

use atoll_client::Client;
use atoll_types::{ApiError, CallRequest, Cursor, ErrorCode, Page, Timestamp, players::PlayerRef};
use atoll_ui::{
    Button, ButtonVariant,
    page::{Details, Trouble, Waiting},
};
use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::json;

use crate::{
    player::PlayerName,
    staff::{Desk, Entry, Listing, Roster, Tab, history::When, listing, takeback::StoppedPlayers},
    workspace::Session,
};

use activity::{Activity, Sort};
use visits::CachedVisits;
pub(crate) use visits::{VisitInfo, cached_visit, lookup_visit};

#[component]
pub(crate) fn PlayerStats(network: Option<String>) -> Element {
    rsx! { Players {} }
}

#[component]
pub(crate) fn Players() -> Element {
    let cache = use_signal(Vec::new);
    use_context_provider(|| CachedVisits(cache));
    rsx! { Desk { tab: Tab::Players, Directory {} } }
}

#[derive(Clone, PartialEq, Deserialize)]
pub(crate) struct KnownPlayer {
    pub reference: PlayerRef,
    pub name: String,
    pub online: bool,
    pub last_seen: Option<Timestamp>,
    first_seen: Option<Timestamp>,
    pub(crate) visits: Option<u64>,
    seconds: Option<u64>,
}

#[component]
fn Directory() -> Element {
    let roster = use_context::<Roster>();
    let prefix = roster.query.read().trim().to_ascii_lowercase();
    let server = (roster.server_filter)();
    let sort = use_signal(|| {
        atoll_ui::preferences::read("sort", "player-directory")
            .filter(|value| *value < 6)
            .unwrap_or_default()
    });
    // Changing either filter discards the old cursor stack and cancels any
    // pending read. Keep these mounted while the side panel opens and closes.
    rsx! {
        StoppedPlayers {}
        for key in [format!("{server}:{prefix}")] {
            Rows { key: "{key}", prefix: prefix.clone(), server: server.clone(), sort: sort() }
        }
        if roster.selected().is_none() {
            Details { label: "Technical details", remember: "players-figures",
                Sort { order: sort }
                Activity {}
            }
        }
    }
}

fn matches(entry: &Entry, prefix: &str, server: &str) -> bool {
    (server.is_empty() || entry.server.to_string() == server)
        && entry.name.to_ascii_lowercase().starts_with(prefix)
}

fn edition_counts(live: &Listing) -> Element {
    let bedrock = live.bedrock;
    let java = live.total.saturating_sub(bedrock);
    rsx! { p { class: "players-muted", "Online across the network · {java} Java · {bedrock} Bedrock" } }
}

fn live_location(location: String, entry: &Entry) -> Element {
    let edition = match entry.edition {
        atoll_types::players::Edition::Java => "Java",
        atoll_types::players::Edition::Bedrock => "Bedrock",
    };
    rsx! { td { "{location} · {edition}" } }
}

fn capped(live: &Listing) -> bool {
    live.total as usize > live.players.len()
}

#[derive(Clone, PartialEq)]
struct Continuation {
    cursor: Cursor,
    limit: u16,
}

fn page_request(known: usize, page: Option<Continuation>) -> (u16, Option<Cursor>) {
    match page {
        // The signed cursor is bound to the exact input. A join can change
        // the size chosen on page one while we browse subsequent pages.
        Some(page) => (page.limit, Some(page.cursor)),
        None => (if known >= 25 { 100 } else { 25 }, None),
    }
}

fn refused_cursor(pages: &[Continuation], error: ErrorCode) -> bool {
    // A restart changes the signing key (Forbidden). Only retry without a
    // cursor once. A real permission failure on page one stays visible.
    !pages.is_empty()
        && matches!(
            error,
            ErrorCode::Conflict | ErrorCode::InvalidInput | ErrorCode::Forbidden
        )
}

#[derive(Clone, Default)]
struct Retained {
    // When the live roster was capped, narrow at the source as well.
    narrowed: Option<Listing>,
    rows: Vec<KnownPlayer>,
    next: Option<Continuation>,
}

// The HTTP adapter binds the continuation to the caller, scope and input.
// Keep the input stable and pass its signed cursor in the call envelope.
pub(crate) async fn visit_page(
    client: &Client,
    prefix: &str,
    limit: u16,
    cursor: Option<Cursor>,
) -> Result<Page<KnownPlayer>, ApiError> {
    let request = CallRequest {
        input: json!({"prefix":prefix,"limit":limit}),
        cursor,
        ..CallRequest::default()
    };
    crate::live::wait_until_visible().await;
    let response = crate::live::reads::patient(async || {
        client
            .invoke::<Page<KnownPlayer>>("player.list", &request)
            .await
    })
    .await?;
    if response.next_cursor.is_some() && response.next_cursor == request.cursor {
        return Err(ApiError::new(
            ErrorCode::Conflict,
            "The player list changed. Start the search again.",
        ));
    }
    Ok(Page {
        items: response.output.items,
        next_cursor: response.next_cursor,
    })
}

async fn retained(
    client: &Client,
    live: &Listing,
    prefix: &str,
    server: &str,
    continuation: Option<Continuation>,
    can_list: bool,
) -> Result<Retained, ApiError> {
    let mut result = Retained::default();
    if capped(live) && (!prefix.is_empty() || !server.is_empty()) {
        result.narrowed = Some(listing(client, prefix, server).await?);
    }
    if !server.is_empty() || !can_list {
        return Ok(result);
    }
    let live = result.narrowed.as_ref().unwrap_or(live);
    let known: BTreeSet<_> = live.players.iter().map(|entry| entry.reference).collect();
    // A long run of live players must not make the user page through empty
    // tables. Skip at most the directory's 500 already displayed references.
    let (limit, mut cursor) = page_request(known.len(), continuation);
    loop {
        let page = visit_page(client, prefix, limit, cursor).await?;
        let visible = page.items.iter().any(|row| !known.contains(&row.reference));
        result.rows.extend(page.items);
        cursor = page.next_cursor;
        result.next = cursor.clone().map(|cursor| Continuation { cursor, limit });
        if visible || result.next.is_none() || result.rows.len() > known.len() {
            return Ok(result);
        }
    }
}

enum Row<'a> {
    Here(&'a Entry),
    Visit(&'a KnownPlayer),
}

impl Row<'_> {
    fn reference(&self) -> PlayerRef {
        match self {
            Self::Here(entry) => entry.reference,
            Self::Visit(row) => row.reference,
        }
    }

    fn name(&self) -> &str {
        match self {
            Self::Here(entry) => &entry.name,
            Self::Visit(row) => &row.name,
        }
    }
}

fn merge<'a>(
    live: &'a Listing,
    retained: &'a [KnownPlayer],
    prefix: &str,
    server: &str,
    first: bool,
    sort: usize,
    location: impl Fn(&Entry) -> String,
) -> Vec<Row<'a>> {
    let mut rows = Vec::new();
    if first {
        let mut current: Vec<_> = live
            .players
            .iter()
            .filter(|e| matches(e, prefix, server))
            .collect();
        current.sort_by(|a, b| {
            let comparison = match sort / 2 {
                1 => location(a).cmp(&location(b)),
                2 => a.online_since.cmp(&b.online_since),
                _ => a
                    .name
                    .to_ascii_lowercase()
                    .cmp(&b.name.to_ascii_lowercase()),
            };
            if sort % 2 == 1 {
                comparison.reverse()
            } else {
                comparison
            }
        });
        rows.extend(current.into_iter().map(Row::Here));
    }
    // A reference appearing in both reads is shown on page one only, with
    // the live destination. Keep online overflow even without a destination.
    if server.is_empty() {
        let mut seen: BTreeSet<_> = live.players.iter().map(|e| e.reference).collect();
        for online in [true, false] {
            rows.extend(
                retained
                    .iter()
                    .filter(|row| row.online == online && seen.insert(row.reference))
                    .map(Row::Visit),
            );
        }
    }
    rows
}

/// Subscribe to readiness, then snapshot current locations without tracking
/// changes to the individuals. The table still follows every live event.
fn use_snapshot(
    entries: Resource<Result<Listing, ApiError>>,
) -> impl Fn() -> Option<Listing> + Copy + 'static {
    let ready = use_memo(move || matches!(&*entries.read(), Some(Ok(_))));
    move || {
        if !ready() {
            return None;
        }
        entries.peek().as_ref()?.as_ref().ok().cloned()
    }
}

#[component]
fn Rows(prefix: String, server: String, sort: usize) -> Element {
    let session = use_context::<Session>();
    let mut roster = use_context::<Roster>();
    let CachedVisits(mut cache) = use_context();
    let mut cursors = use_signal(Vec::<Continuation>::new);
    let mut reset = use_signal(|| false);
    // Start once after the live list arrives. Joining, leaving and changing
    // servers only change the merge below. A scan already running can finish.
    let snapshot = use_snapshot(roster.entries);
    let allowed = crate::staff::use_allowed("player.list");
    let search = (prefix.clone(), server.clone());
    let unfiltered = prefix.is_empty() && server.is_empty();
    let selection = use_memo(move || {
        let cursor = cursors.read().last().cloned();
        let query = (unfiltered && cursor.is_none() && allowed())
            .then(|| {
                let live = snapshot()?;
                let players = &live.players;
                let known: BTreeSet<_> = players.iter().map(|row| row.reference).collect();
                let (limit, _) = page_request(known.len(), None);
                Some(session.query(
                    "player.list",
                    json!({"prefix":"","limit":limit,"online":known}),
                ))
            })
            .flatten();
        (cursor, query)
    });
    let (mut page, delay) = crate::live::reads::use_read(
        move || selection.read().clone(),
        |(_, query)| query.as_ref().map(|q| q.last()).unwrap_or_default(),
        move |(cursor, query)| {
            let cursor = cursor.clone();
            let query = query.clone();
            let (prefix, server) = search.clone();
            let live = snapshot();
            async move {
                let Some(live) = live else {
                    cache.write().clear();
                    return Ok(Retained::default());
                };
                #[cfg(target_arch = "wasm32")]
                if cursor.is_none() && !prefix.is_empty() {
                    crate::live::wait(225).await;
                }
                let can_list = allowed();
                let client = (session.client)();
                let request = retained(&client, &live, &prefix, &server, cursor, can_list);
                let result = match query {
                    Some(query) => {
                        query
                            .run_projected(request, |mut data| {
                                data.next = None;
                                data
                            })
                            .await
                    }
                    None => {
                        let answer = request.await;
                        session.checked("player.list.filtered", &answer);
                        answer
                    }
                };
                if result
                    .as_ref()
                    .is_err_and(|e| refused_cursor(&cursors.peek(), e.code))
                {
                    // Changing this dependency starts a fresh read without
                    // ever resubmitting the refused continuation.
                    cache.write().clear();
                    reset.set(true);
                    cursors.write().clear();
                    return Ok(Retained::default());
                }
                match &result {
                    Ok(data) => cache.set(data.rows.clone()),
                    Err(error)
                        if matches!(
                            error.code,
                            ErrorCode::Unauthorized | ErrorCode::Forbidden | ErrorCode::NotFound
                        ) =>
                    {
                        cache.write().clear()
                    }
                    Err(_) => {}
                }
                result
            }
        },
    );
    use_future(move || async move {
        loop {
            crate::staff::minute().await;
            if cursors.peek().is_empty() && !page.pending() {
                page.restart();
            }
        }
    });
    let selected = roster.selected();
    let pages = cursors.read().len();
    let entries = roster.entries.read();
    let live = match &*entries {
        None => return rsx! { Waiting { what: "players" } },
        Some(Err(error)) => {
            return rsx! {
                Trouble { title: "Couldn’t load players", body: crate::instances::failure(error),
                    on_retry: move |_| roster.entries.restart() }
            };
        }
        Some(Ok(live)) => live,
    };
    let result = page.read();
    let data = result.as_ref().and_then(|r| r.as_ref().ok());
    let counts = edition_counts(live);
    let live = data.and_then(|d| d.narrowed.as_ref()).unwrap_or(live);
    let rows = merge(
        live,
        data.map_or(&[], |d| d.rows.as_slice()),
        &prefix,
        &server,
        pages == 0,
        sort,
        |entry| roster.location(entry),
    );
    let next = data.and_then(|d| d.next.clone());
    let busy = page.pending();
    rsx! {
        section { class: "players-directory", aria_label: "Players", aria_busy: "{busy}",
            {crate::live::reads::warning(delay, "past players")}
            {counts}
            if reset() && !busy && data.is_some() {
                p { role: "status", "That page is no longer available. Showing the first page." }
            }
            if !rows.is_empty() {
                table { id: "player-directory", class: "players-table", aria_label: "Players",
                    thead { tr {
                        th { scope: "col", "Name" }
                        th { scope: "col", "Where" }
                    } }
                    tbody {
                        for row in rows {
                            tr { key: "{row.reference()}", class: if selected.as_deref() == Some(&row.reference().to_string()) { "players-selected" },
                                th { scope: "row", PlayerName { reference: row.reference(), name: row.name().to_owned() } }
                                match row {
                                    Row::Here(entry) => live_location(roster.location(entry), entry),
                                    Row::Visit(player) if player.online => rsx! { td { "Online" } },
                                    Row::Visit(player) => rsx! { td { class: "players-muted",
                                        if let Some(at) = player.last_seen {
                                            "Last here " When { at: at.to_string() }
                                        } else { "No visits on record" }
                                    } },
                                }
                            }
                        }
                    }
                }
                if capped(live) && pages == 0 {
                    p { class: "ui-caption", "Showing up to 500 live locations. Search by name to narrow the list." }
                }
            } else if busy && data.is_none() {
                Waiting { what: "players" }
            } else if matches!(&*result, Some(Ok(_))) {
                if pages > 0 {
                    p { role: "status", "No more players here. Return to the previous page." }
                } else if prefix.is_empty() && server.is_empty() {
                    p { role: "status", "Players appear here after their first visit." }
                } else {
                    p { role: "status", "No players match these filters." }
                    Button { label: "Clear filters", variant: ButtonVariant::Ghost, on_press: move |_| {
                        roster.query.set(String::new());
                        roster.server_filter.set(String::new());
                    } }
                }
            }
            if let Some(Err(error)) = &*result {
                Trouble { title: "Couldn’t load all players", body: crate::instances::failure(error),
                    on_retry: move |_| page.restart() }
            }
            if pages > 0 || next.is_some() {
                nav { class: "ui-row players-pages", aria_label: "Player pages",
                    Button { id: "players-previous", label: "Previous", disabled: busy || pages == 0,
                        on_press: move |_| {
                            if !page.pending() { cursors.write().pop(); }
                        } }
                    span { class: "ui-caption", "Page {pages + 1}" }
                    Button { id: "players-next", label: "Next", disabled: busy || next.is_none(),
                        on_press: move |_| {
                            if !page.pending() && let Some(cursor) = &next && !cursors.peek().contains(cursor) {
                                reset.set(false);
                                cursors.write().push(cursor.clone());
                            }
                        } }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use atoll_types::InstanceId;

    #[test]
    fn later_pages_keep_the_query_size_and_only_refused_cursors_return_to_page_one() {
        let page = Continuation {
            limit: 25,
            cursor: Cursor::new("next"),
        };
        let pages = [page.clone()];
        assert_eq!(page_request(26, Some(page)).0, 25);
        assert_eq!(page_request(26, None).0, 100);
        for code in [
            ErrorCode::Conflict,
            ErrorCode::InvalidInput,
            ErrorCode::Forbidden,
        ] {
            assert!(refused_cursor(&pages, code));
            assert!(!refused_cursor(&[], code));
        }
        for code in [
            ErrorCode::Unauthorized,
            ErrorCode::Unavailable,
            ErrorCode::RateLimited,
        ] {
            assert!(!refused_cursor(&pages, code));
        }
    }

    fn here(name: &str) -> Entry {
        Entry {
            edition: Default::default(),
            reference: PlayerRef::generate(),
            name: name.into(),
            server: InstanceId::generate(),
            online_since: Timestamp::now(),
            session: None,
            actions: Vec::new(),
        }
    }

    fn visit(entry: &Entry, online: bool) -> KnownPlayer {
        KnownPlayer {
            reference: entry.reference,
            name: entry.name.clone(),
            online,
            first_seen: Some(entry.online_since),
            last_seen: Some(entry.online_since),
            visits: Some(1),
            seconds: Some(60),
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn studio_shows_the_live_edition_and_totals_beyond_the_visible_page() {
        let java = here("Visitor");
        let mut phone = here(".Visitor");
        phone.edition = atoll_types::players::Edition::Bedrock;
        let render = dioxus::ssr::render_element;
        assert!(render(live_location("Lobby".into(), &java)).contains("Lobby · Java"));
        assert!(render(live_location("Lobby".into(), &phone)).contains("Lobby · Bedrock"));
        let mut page = Listing {
            players: vec![java],
            total: 3,
            bedrock: 2,
        };
        assert!(render(edition_counts(&page)).contains("1 Java · 2 Bedrock"));
        page.total = 1;
        page.bedrock = 0;
        assert!(render(edition_counts(&page)).contains("1 Java · 0 Bedrock"));
    }

    fn names(rows: Vec<Row<'_>>) -> Vec<String> {
        rows.into_iter().map(|row| row.name().to_owned()).collect()
    }

    #[test]
    fn current_locations_win_and_only_appear_once_across_pages() {
        let first = here("Reef");
        let later = here("Bay");
        let live = Listing {
            players: vec![first.clone(), later.clone()],
            total: 2,
            bedrock: 0,
        };
        let records = [
            visit(&here("Pier"), false),
            visit(&first, false), // returned just before the latest join
            visit(&later, true),
            visit(&here("Shoal"), false),
        ];
        let rows = merge(&live, &records, "", "", true, 0, |_| String::new());
        assert!(matches!(rows[0], Row::Here(_)));
        assert_eq!(names(rows), ["Bay", "Reef", "Pier", "Shoal"]);
        let next = merge(&live, &records, "", "", false, 0, |_| String::new());
        assert_eq!(names(next), ["Pier", "Shoal"]);
    }

    #[test]
    fn prefix_and_server_narrow_live_rows_and_a_server_excludes_old_visits() {
        let wanted = here("Sand");
        let mut other = here("Island");
        other.server = wanted.server;
        let server = wanted.server.to_string();
        let live = Listing {
            players: vec![wanted, other, here("Sail")],
            total: 3,
            bedrock: 0,
        };
        let records = [visit(&here("Salmon"), false)];
        let rows = merge(&live, &records, "sa", &server, true, 0, |_| String::new());
        assert_eq!(names(rows), ["Sand"]);
        let rows = merge(&live, &records, "sa", "", true, 1, |_| String::new());
        assert_eq!(names(rows), ["Sand", "Sail", "Salmon"]);
    }

    #[test]
    fn the_live_cap_never_hides_an_online_player_from_the_retained_list() {
        let live = Listing {
            players: (0..500).map(|i| here(&format!("Diver{i}"))).collect(),
            total: 501,
            bedrock: 0,
        };
        assert!(capped(&live));
        let extra = visit(&here("Whale"), true);
        let visits = [
            visit(&here("Eel"), false),
            extra.clone(),
            extra,
            visit(&live.players[0], true),
        ];
        let rows = merge(&live, &visits, "", "", true, 0, |_| String::new());
        assert_eq!(rows.len(), 502);
        assert_eq!(rows[500].name(), "Whale");
        assert_eq!(rows[501].name(), "Eel");
    }
}

#[cfg(test)]
#[cfg(not(target_arch = "wasm32"))]
mod polling_tests {
    use super::*;
    use crate::route_tests::{interact, settle};

    fn directory() -> Element {
        let mut count = use_signal(|| 1u32);
        let entries = use_resource(move || async move {
            Ok(Listing {
                total: count(),
                ..Listing::default()
            })
        });
        let snapshot = use_snapshot(entries);
        let scan = use_resource(move || {
            let at_start = snapshot().map(|listing| listing.total);
            async move { at_start }
        });
        let rendered = entries
            .read()
            .as_ref()
            .and_then(|r| r.as_ref().ok())
            .map_or(0, |row| row.total);
        let seen = scan().flatten().unwrap_or_default();
        rsx! {
            button { id: "join", onclick: move |_| count += 1, "Join" }
            p { "Live {rendered}, scan started with {seen}" }
        }
    }

    #[tokio::test]
    async fn a_join_updates_live_rows_without_restarting_the_retained_scan() {
        let mut dom = VirtualDom::new(directory);
        dom.rebuild_in_place();
        settle(&mut dom, "the first retained scan", |s| {
            s.contains("Live 1, scan started with 1")
        })
        .await;
        interact(&mut dom, "join", None);
        settle(&mut dom, "two players", |s| s.contains("Live 2,")).await;
        interact(&mut dom, "join", None);
        let html = settle(&mut dom, "three players", |s| s.contains("Live 3,")).await;
        assert!(html.contains("scan started with 1"));
    }
}
