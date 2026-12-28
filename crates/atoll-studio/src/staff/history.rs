//! A player's own recent activity. Results use UUIDs, so only join them
//! after the identity operation has authorized the exact reference.
use std::collections::BTreeMap;

use atoll_types::{CaseId, PlayerId, Timestamp, players::Session};
use atoll_ui::{Button, ButtonVariant};
use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::json;

use super::{Roster, Workspace};
use crate::{control, support::age};

#[derive(Clone, PartialEq, Deserialize)]
struct ResultRow {
    recorded_at: Timestamp,
    record: Round,
}

#[derive(Clone, PartialEq, Deserialize)]
struct Round {
    game: String,
    result_at: Option<Timestamp>,
    winner_player: Option<PlayerId>,
    placements: Vec<Participant>,
    stats: Vec<Participant>,
}

#[derive(Clone, PartialEq, Deserialize)]
struct Participant {
    player: PlayerId,
}

impl Round {
    fn includes(&self, player: PlayerId) -> bool {
        self.winner_player == Some(player)
            || self
                .placements
                .iter()
                .chain(&self.stats)
                .any(|p| p.player == player)
    }
}

/// Compare calendar days, including across daylight saving changes.
pub(crate) fn day(at: Timestamp) -> String {
    #[cfg(target_arch = "wasm32")]
    {
        let local = js_sys::Date::new(&js_sys::JsString::from(at.to_string()).into());
        format!(
            "{:04}-{:02}-{:02}",
            local.get_full_year(),
            local.get_month() + 1,
            local.get_date()
        )
    }
    #[cfg(not(target_arch = "wasm32"))]
    at.into_jiff().strftime("%Y-%m-%d").to_string()
}

fn clock(at: Timestamp) -> String {
    #[cfg(target_arch = "wasm32")]
    {
        let local = js_sys::Date::new(&js_sys::JsString::from(at.to_string()).into());
        format!("{:02}:{:02}", local.get_hours(), local.get_minutes())
    }
    #[cfg(not(target_arch = "wasm32"))]
    at.into_jiff().strftime("%H:%M").to_string()
}

/// A moment that somebody waits for: the time today, else also the date.
pub(crate) fn moment(at: Timestamp, now: Timestamp) -> String {
    let (then, today) = (day(at), day(now));
    if then == today {
        clock(at)
    } else {
        format!("{}, {}", date(&then, &today), clock(at))
    }
}

/// The time on the visitor's clock. A chat is read line by line, and six
/// lines from "just now" say nothing about their order.
#[component]
pub(crate) fn TimeOfDay(at: Timestamp) -> Element {
    let text = clock(at);
    #[cfg(target_arch = "wasm32")]
    let full =
        String::from(js_sys::Date::new(&js_sys::JsString::from(at.to_string()).into()).to_string());
    #[cfg(not(target_arch = "wasm32"))]
    let full = at.to_string();
    rsx! { time { class: "ui-caption", datetime: at.to_string(), title: full, "{text}" } }
}

pub(crate) fn label(day: &str, today: &str) -> String {
    if day == today {
        return "Today".into();
    }
    let midnight = format!("{today}T00:00:00Z").parse::<Timestamp>().ok();
    if let Some(at) = midnight.and_then(|t| t.checked_sub(std::time::Duration::from_secs(86400)))
        && at.into_jiff().strftime("%Y-%m-%d").to_string() == day
    {
        return "Yesterday".into();
    }
    date(day, today)
}

fn date(day: &str, today: &str) -> String {
    format!("{day}T00:00:00Z").parse::<Timestamp>().map_or_else(
        |_| day.into(),
        |at| {
            let pattern = if today.get(..4) == day.get(..4) {
                "%-d %B"
            } else {
                "%-d %B %Y"
            };
            at.into_jiff().strftime(pattern).to_string()
        },
    )
}

#[derive(Clone, Copy)]
struct Clock(Signal<Timestamp>);

/// One local clock for the whole desk. Reading time never starts a request.
pub(super) fn use_clock() {
    let mut now = use_signal(Timestamp::now);
    use_context_provider(|| Clock(now));
    use_future(move || async move {
        loop {
            super::minute().await;
            now.set(Timestamp::now());
        }
    });
}

/// The time now, for texts about something that ends. Read again each minute.
pub(crate) fn use_now() -> Timestamp {
    if let Some(Clock(minute)) = try_consume_context::<Clock>() {
        minute();
    }
    Timestamp::now()
}

fn elapsed(at: Timestamp, now: Timestamp) -> String {
    let seconds = now.duration_since(at).map_or(0, |d| d.as_secs());
    if seconds < 86_400 {
        atoll_ui::page::relative_time(seconds as i64)
    } else {
        date(&day(at), &day(now))
    }
}

#[component]
pub(crate) fn When(at: String) -> Element {
    let now = try_consume_context::<Clock>().map_or_else(Timestamp::now, |Clock(now)| now());
    let text = at
        .parse::<Timestamp>()
        .map_or_else(|_| at.clone(), |value| elapsed(value, now));
    #[cfg(target_arch = "wasm32")]
    let full =
        String::from(js_sys::Date::new(&js_sys::JsString::from(at.clone()).into()).to_string());
    #[cfg(not(target_arch = "wasm32"))]
    let full = at.clone();
    rsx! { time { datetime: at, title: full.clone(), aria_label: "{text}, {full}", "{text}" } }
}

fn rounds(rows: &[ResultRow], player: PlayerId) -> Vec<(Timestamp, String)> {
    let mut groups = BTreeMap::new();
    for row in rows.iter().filter(|row| row.record.includes(player)) {
        let time = row.record.result_at.unwrap_or(row.recorded_at);
        let key = (day(time), &row.record.game);
        let (at, count) = groups.entry(key).or_insert((time, 0usize));
        *at = (*at).max(time);
        *count += 1;
    }
    groups
        .into_iter()
        .map(|((_, game), (at, count))| {
            let title = game
                .rsplit(':')
                .next()
                .unwrap_or(game)
                .replace(['-', '_'], " ");
            (
                at,
                format!(
                    "Played {count} {} of {title}.",
                    if count == 1 { "round" } else { "rounds" }
                ),
            )
        })
        .collect()
}

/// Combine brief connections before applying the six-line history limit.
fn stays(
    sessions: impl IntoIterator<Item = (Timestamp, Option<Timestamp>, Option<String>)>,
) -> Vec<Activity> {
    let mut visits = Vec::new();
    let mut short = BTreeMap::new();
    for (at, end, server) in sessions {
        let text = if let Some(end) = end {
            let seconds = end.duration_since(at).map_or(0, |length| length.as_secs());
            match seconds {
                0 => continue,
                1..60 => {
                    let (latest, count) = short.entry(day(at)).or_insert((at, 0usize));
                    *latest = (*latest).max(at);
                    *count += 1;
                    continue;
                }
                _ => match server {
                    Some(name) => format!("Was on {name} for {}.", age(seconds)),
                    None => format!("Was here for {}.", age(seconds)),
                },
            }
        } else {
            format!("Joined {}.", server.as_deref().unwrap_or("the network"))
        };
        visits.push(Activity {
            at,
            text,
            report: None,
        });
    }
    visits.extend(short.into_values().map(|(at, count)| Activity {
        at,
        text: format!(
            "{count} short {}.",
            if count == 1 { "visit" } else { "visits" }
        ),
        report: None,
    }));
    visits
}

#[derive(Clone, PartialEq)]
pub(crate) struct Activity {
    pub at: Timestamp,
    pub text: String,
    pub report: Option<CaseId>,
}

#[component]
pub(crate) fn History(
    sessions: Vec<Session>,
    player: Option<PlayerId>,
    activity: Vec<Activity>,
) -> Element {
    let roster = use_context::<Roster>();
    let workspace = use_context::<Workspace>();
    let client = workspace.client;
    let mut all = use_signal(|| false);
    let mut visits = use_signal(|| false);
    let allowed = super::use_allowed("game.results.list");
    let (mut results, delay) = crate::live::reads::use_kept(use_reactive!(|player| async move {
        if player.is_none() || !allowed() {
            return Ok(vec![]);
        }
        control::list::<ResultRow>(
            &client(),
            "game.results.list",
            json!({"network_id": roster.network}),
        )
        .await
    }));
    let mut history = activity;
    if let (Some(id), Some(Ok(rows))) = (player, &*results.read()) {
        history.extend(rounds(rows, id).into_iter().map(|(at, text)| Activity {
            at,
            text,
            report: None,
        }));
    }
    // Where somebody was says least, and it is most of the lines.
    let stays = stays(sessions.into_iter().map(|session| {
        let server = roster.server(session.destination.backend).map(|s| s.name);
        (session.started_at, session.ended_at, server)
    }));
    let visited = !stays.is_empty();
    if visits() {
        history.extend(stays);
    }
    history.sort_by_key(|entry| std::cmp::Reverse(entry.at));
    let total = history.len();
    let today = day(Timestamp::now());
    let mut days = Vec::<(String, Vec<Activity>)>::new();
    for entry in history.into_iter().take(if all() { total } else { 6 }) {
        let date = day(entry.at);
        if days.last().is_none_or(|(last, _)| *last != date) {
            days.push((date, vec![]));
        }
        if let Some((_, lines)) = days.last_mut() {
            lines.push(entry);
        }
    }
    rsx! {
        {crate::live::reads::warning(delay, "rounds")}
        if !days.is_empty() || visited {
            section { class: "players-history",
                h3 { "History" }
                for (date, lines) in days {
                    div { key: "{date}", class: "players-day",
                        span { class: "players-muted", "{label(&date, &today)}" }
                        div {
                            for entry in lines {
                                p {
                                    if let Some(case) = entry.report {
                                        Link { to: crate::support::timeline::link(roster.network,case), "{entry.text}" }
                                    } else {
                                        "{entry.text}"
                                    }
                                    " " span { class: "ui-caption", When { at: entry.at.to_string() } }
                                }
                            }
                        }
                    }
                }
                div { class: "ui-row",
                    if total > 6 {
                        Button { label: if all() { "Show less" } else { "Show earlier activity" },
                            variant: ButtonVariant::Ghost, on_press: move |_| all.toggle() }
                    }
                    if visited {
                        Button { id: "profile-visits", label: if visits() { "Hide visits" } else { "Show visits" },
                            expanded: visits(), variant: ButtonVariant::Ghost, on_press: move |_| visits.toggle() }
                    }
                }
            }
        }
        if matches!(&*results.read(), Some(Err(_))) {
            Button { label: "Try loading rounds again", variant: ButtonVariant::Ghost,
                on_press: move |_| results.restart() }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visits_skip_zeroes_group_short_stays_per_day_and_preserve_long_and_live_ones() {
        let start = "2026-01-02T09:00:00Z".parse::<Timestamp>().unwrap();
        let at = |seconds| {
            start
                .checked_add(std::time::Duration::from_secs(seconds))
                .unwrap()
        };
        let rows = stays([
            (start, Some(start), None),
            (
                start,
                start.checked_add(std::time::Duration::from_millis(999)),
                None,
            ),
            (start, Some(at(1)), None),
            (at(90), Some(at(149)), Some("lobby".into())),
            (at(60), Some(at(62)), None),
            (at(86400), Some(at(86403)), None),
            (start, Some(at(60)), Some("lobby".into())),
            (start, Some(at(3600)), None),
            (start, None, Some("lobby".into())),
        ]);
        assert_eq!(rows.len(), 5);
        assert_eq!(rows[0].text, "Was on lobby for 1 minute.");
        assert_eq!(rows[1].text, "Was here for 1 hour.");
        assert_eq!(rows[2].text, "Joined lobby.");
        assert_eq!(rows[3].at, at(90));
        assert_eq!(rows[3].text, "3 short visits.");
        assert_eq!(rows[4].text, "1 short visit.");
    }

    #[test]
    fn recent_visits_use_elapsed_time_even_across_midnight() {
        let now: Timestamp = "2026-12-27T00:05:00Z".parse().unwrap();
        assert_eq!(
            elapsed("2026-12-26T23:44:00Z".parse().unwrap(), now),
            "21 minutes ago"
        );
        assert_eq!(
            elapsed("2026-12-26T00:05:00Z".parse().unwrap(), now),
            "26 December"
        );
        assert_eq!(elapsed(now, now), "just now");
    }

    #[test]
    fn an_end_later_than_today_names_its_day() {
        let now: Timestamp = "2026-12-27T14:10:00Z".parse().unwrap();
        let at = |text: &str| moment(text.parse().unwrap(), now);
        assert_eq!(at("2026-12-27T14:20:00Z"), "14:20");
        assert_eq!(at("2026-12-28T00:05:00Z"), "28 December, 00:05");
        assert_eq!(at("2027-01-03T14:10:00Z"), "3 January 2027, 14:10");
    }

    #[test]
    fn dates_use_local_days_and_unambiguous_month_names() {
        let today = "2026-01-01";
        assert_eq!(label(today, today), "Today");
        assert_eq!(label("2025-12-31", today), "Yesterday");
        assert_eq!(label("2025-12-27", today), "27 December 2025");
        assert_eq!(label("2026-01-03", "2026-01-06"), "3 January");
    }

    #[test]
    fn groups_once_per_round_for_the_selected_identity_and_local_day() {
        let player = "00000000-0000-4000-8000-000000000001";
        let other = "00000000-0000-4000-8000-000000000002";
        let row = |id, at| {
            serde_json::from_value::<ResultRow>(json!({
                "recorded_at":at, "record":{"game":"test:reef_race",
                    "placements":[{"player":id}],"stats":[{"player":id}]}
            }))
            .unwrap()
        };
        let rows = [
            row(player, "2026-02-01T10:00:00Z"),
            row(other, "2026-02-01T10:00:00Z"),
            row(player, "2026-02-01T11:00:00Z"),
        ];
        let entries = rounds(&rows, player.parse().unwrap());
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].1, "Played 2 rounds of reef race.");
        assert_eq!(label("2025-12-31", "2026-01-01"), "Yesterday");
    }
}
