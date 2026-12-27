//! The retained directory and a disclosure for network-wide figures.
use atoll_types::{Cursor, Page, Timestamp, players::PlayerRef};
use atoll_ui::{
    Button, ButtonVariant, Chart, ChartKind, ChartSeries, SeriesSlot, format_number,
    page::{Details, Mood, StateText, Trouble, Waiting},
};
use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::json;

use crate::{
    instances::read,
    player::PlayerName,
    staff::{
        Desk, Roster, Tab,
        history::{day, label},
        offers,
    },
    workspace::Session,
};

const SUMMARY: &str = "player.summary";

/// Totals as returned by `player.summary`.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub(crate) struct Summary {
    known: u64,
    online: u64,
    sessions_24h: u64,
    active_24h: u64,
    hourly_starts: Vec<u64>,
}

#[component]
pub(crate) fn PlayerStats(network: Option<String>) -> Element {
    rsx! {
        Desk { tab: Tab::Everyone,
            Everyone {}
            Activity {}
        }
    }
}

#[derive(Deserialize)]
struct KnownPlayer {
    reference: PlayerRef,
    name: String,
    online: bool,
    last_seen: Option<Timestamp>,
    first_seen: Option<Timestamp>,
    visits: u64,
    seconds: u64,
}

fn visit_date(at: Option<Timestamp>, today: &str) -> Element {
    let Some(at) = at else {
        return rsx! { span { class: "players-muted", "Not retained" } };
    };
    let text = label(&day(at), today);
    #[cfg(target_arch = "wasm32")]
    let full =
        String::from(js_sys::Date::new(&js_sys::JsString::from(at.to_string()).into()).to_string());
    #[cfg(not(target_arch = "wasm32"))]
    let full = at.to_string();
    rsx! { time { datetime: at.to_string(), title: full.clone(), aria_label: "{text}, {full}", "{text}" } }
}

fn duration(seconds: u64) -> String {
    if seconds < 3600 {
        return crate::support::age(seconds);
    }
    let hours = seconds / 3600;
    let unit = if hours == 1 { "hour" } else { "hours" };
    format!("{} {unit}", format_number(hours))
}

#[component]
fn Everyone() -> Element {
    let roster = use_context::<Roster>();
    let prefix = roster.query.read().trim().to_ascii_lowercase();
    // A changed prefix owns a fresh cursor stack and cancels outstanding
    // reads for the previous one. Never render results for another query.
    rsx! {
        for query in [prefix] {
            KnownPlayers { key: "{query}", prefix: query }
        }
    }
}

#[component]
fn KnownPlayers(prefix: String) -> Element {
    let session = use_context::<Session>();
    let mut roster = use_context::<Roster>();
    let mut cursors = use_signal(Vec::<Cursor>::new);
    let search = prefix.clone();
    let mut page = use_resource(move || {
        let prefix = search.clone();
        async move {
            (roster.presence_changes)();
            let cursor = cursors.read().last().cloned();
            #[cfg(target_arch = "wasm32")]
            if cursor.is_none() && !prefix.is_empty() {
                crate::live::wait(225).await;
            }
            read::<Page<KnownPlayer>>(
                &(session.client)(),
                "player.list",
                &json!({"prefix":prefix,"limit":25,"cursor":cursor}),
            )
            .await
        }
    });
    let selected = roster.selected();
    let today = day(Timestamp::now());
    let pages = cursors.read().len();
    let result = page.read();
    let data = match &*result {
        None => return rsx! { Waiting { what: "players" } },
        Some(Err(error)) => {
            return rsx! {
                Trouble { title: "Couldn’t load players", body: crate::instances::failure(error),
                    on_retry: move |_| page.restart() }
                if pages > 0 {
                    Button { label: "First page", on_press: move |_| cursors.write().clear() }
                }
            };
        }
        Some(Ok(data)) => data,
    };
    let next = data.next_cursor.clone();
    let busy = page.pending();
    rsx! {
        section { class: "players-directory", aria_label: "Everyone", aria_busy: "{busy}",
            if !data.items.is_empty() {
                table { id: "known-players", class: "players-table players-known",
                    thead { tr {
                        for heading in ["Name","Last here","First here","Visits"] {
                            th { scope: "col", "{heading}" }
                        }
                    } }
                    tbody {
                        for row in &data.items {
                            tr { key: "{row.reference}", class: if selected.as_deref() == Some(&row.reference.to_string()) { "players-selected" },
                                th { scope: "row", PlayerName { reference: row.reference, name: row.name.clone() } }
                                if row.first_seen.is_none() && row.last_seen.is_none() && !row.online {
                                    td { class: "players-muted", colspan: "2", "No visits retained" }
                                } else {
                                    td {
                                        if row.online { StateText { mood: Mood::Good, text: "Online" } }
                                        else { {visit_date(row.last_seen, &today)} }
                                    }
                                    td { class: "players-muted", {visit_date(row.first_seen, &today)} }
                                }
                                td {
                                    "{format_number(row.visits)}"
                                    if row.seconds > 0 {
                                        span { class: "ui-caption", " · {duration(row.seconds)}" }
                                    }
                                }
                            }
                        }
                    }
                }
            } else if pages > 0 {
                p { role: "status", "No more players here. Return to the previous page." }
            } else if prefix.is_empty() {
                p { role: "status", "Players appear here after their first visit." }
            } else {
                p { role: "status", "No player names start with “{prefix}”." }
                Button { label: "Clear search", variant: ButtonVariant::Ghost, on_press: move |_| roster.query.set(String::new()) }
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
                                cursors.write().push(cursor.clone());
                            }
                        } }
                }
            }
        }
    }
}

#[component]
fn Activity() -> Element {
    let session = use_context::<Session>();
    let client = session.client;
    let mut summary = use_resource(move || async move {
        if !offers(&session.catalog.read(), SUMMARY) {
            return Ok(Summary::default());
        }
        read::<Summary>(&client(), SUMMARY, &json!({})).await
    });
    match &*summary.read() {
        Some(Err(_)) => {
            rsx! { Button { label: "Try loading figures again", variant: ButtonVariant::Ghost,
            on_press: move |_| summary.restart() } }
        }
        Some(Ok(data)) if data.known > 0 => board(data),
        _ => rsx! {},
    }
}

/// The board for known totals. Pure, so it renders on the server in tests.
pub(crate) fn board(s: &Summary) -> Element {
    let hours = s.hourly_starts.len();
    let timestamps: Vec<String> = (0..hours)
        .map(|i| match hours - i {
            1 => "This hour".to_owned(),
            n => format!("{} h ago", n - 1),
        })
        .collect();
    let series = vec![ChartSeries {
        slot: SeriesSlot::Circle,
        name: "Session starts".into(),
        values: s.hourly_starts.iter().map(|&n| Some(n as f64)).collect(),
    }];
    rsx! {
        Details { label: "Figures", remember: "players-figures", open: false,
            dl { class: "players-figures",
                for (title, count) in [("Known players", s.known), ("Online now", s.online),
                    ("Active in 24 hours", s.active_24h), ("Sessions in 24 hours", s.sessions_24h)] {
                    div { dt { "{title}" } dd { "{format_number(count)}" } }
                }
            }
            if s.sessions_24h > 0 {
            Chart { title: "Session starts per hour", period: "Last 24 hours".to_string(),
                unit: "sessions".to_string(), time_zone: "Local time".to_string(), kind: ChartKind::Bar,
                show_data: true, timestamps, series }
            }
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn board_renders_known_totals() {
        let mut hourly = vec![0; 24];
        hourly[23] = 4;
        hourly[0] = 2;
        let summary: Summary = serde_json::from_value(json!({
            "known": 1250, "online": 37, "sessions_24h": 6, "active_24h": 5,
            "hourly_starts": hourly
        }))
        .unwrap();
        let html = dioxus::ssr::render_element(board(&summary));
        for expected in [
            "Online now",
            ">37<",
            "Active in 24 hours",
            ">5<",
            ">6<",
            "1,250",
            "Session starts per hour",
            "This hour",
            "23 h ago",
        ] {
            assert!(html.contains(expected), "{expected} missing in {html}");
        }
    }
}
