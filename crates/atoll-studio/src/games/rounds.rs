//! Durable player rounds. The control plane keeps development results apart
//! from public bests and caps each list at the newest 256 rows.
use std::collections::BTreeSet;

use atoll_types::Timestamp;
use atoll_ui::{
    Button, ButtonVariant, Choice, Select,
    page::{Ago, Details, Trouble, Waiting},
};
use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{allowed, form::title};
use crate::{control, instances::read, workspace::Session};

pub(super) fn clock(seconds: u64) -> String {
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

#[derive(Deserialize)]
struct ResultRow {
    recorded_at: String,
    record: Round,
}

#[derive(Deserialize)]
struct Round {
    outcome: String,
    winner: Option<String>,
    result_at: Option<Timestamp>,
    sealed_at: Option<Timestamp>,
    placements: Vec<Place>,
    stats: Vec<Stat>,
}

#[derive(Deserialize)]
struct Place {
    player: String,
}

#[derive(Deserialize)]
struct Stat {
    player: String,
    stat: String,
    since: Option<Timestamp>,
    delta: i64,
}

impl Round {
    fn players(&self) -> Option<usize> {
        let n = self
            .placements
            .iter()
            .map(|p| &p.player)
            .chain(self.stats.iter().map(|s| &s.player))
            .map(|p| p.to_ascii_lowercase())
            .collect::<BTreeSet<_>>()
            .len();
        (n > 0).then_some(n)
    }

    fn duration(&self) -> Option<String> {
        let start = self.stats.iter().filter_map(|s| s.since).min()?;
        let end = self.result_at.or(self.sealed_at)?;
        Some(clock(end.duration_since(start)?.as_secs()))
    }

    fn winner(&self) -> String {
        if self.outcome == "aborted" {
            return "Round stopped early".into();
        }
        match self.winner.as_deref() {
            None => "Draw".into(),
            Some("haunted") => {
                let escaped: i64 = self
                    .stats
                    .iter()
                    .filter(|s| s.stat == "escapes")
                    .fold(0_i64, |sum, s| sum.saturating_add(s.delta));
                if escaped > 0 {
                    format!("The haunted, {escaped} got out")
                } else {
                    "The haunted".into()
                }
            }
            Some("ghost") => "The ghost".into(),
            Some("red") => "Red team".into(),
            Some("blue") => "Blue team".into(),
            Some(name) => name.into(),
        }
    }
}

#[derive(Deserialize)]
struct Best {
    player: String,
    value: i64,
    recorded_at: String,
}

fn stat_label(stat: &str) -> String {
    match stat {
        "best_ticks" => "Fastest run".into(),
        "seconds_survived" => "Longest survival".into(),
        "keys" => "Keys collected".into(),
        _ => title(stat),
    }
}

fn best_value(stat: &str, value: i64) -> String {
    match stat {
        "best_ticks" if value >= 0 => {
            format!("{}.{:02}", clock(value as u64 / 20), (value % 20) * 5)
        }
        "seconds_survived" if value >= 0 => clock(value as u64),
        _ => value.to_string(),
    }
}

#[component]
fn PlayerName(player: String, rank: usize) -> Element {
    let session = use_context::<Session>();
    let name = use_resource(move || {
        let input = json!({"player":player});
        async move {
            if !allowed(session, "player.resolve") {
                return None;
            }
            let identity: Value = read(&(session.client)(), "player.resolve", &input)
                .await
                .ok()?;
            identity["profile"]["name"].as_str().map(str::to_owned)
        }
    });
    let label = name
        .read()
        .as_ref()
        .and_then(Clone::clone)
        .unwrap_or_else(|| format!("Player {rank}"));
    rsx! { "{label}" }
}

#[component]
fn Standings(game_key: String, stat: String, lowest: bool) -> Element {
    let session = use_context::<Session>();
    let input = json!({"network_id":session.network,"game":game_key,"stat":stat,
        "order":if lowest { "lowest" } else { "highest" }});
    let mut result = use_resource(move || {
        let input = input.clone();
        async move { control::list::<Best>(&(session.client)(), "game.results.best", input).await }
    });
    let mut limit = use_signal(|| 5_usize);
    rsx! {
        match &*result.read() {
            None => rsx! { Waiting { what:"the best scores" } },
            Some(Err(error)) => rsx! { Trouble { title:"Couldn’t load the best scores", body:error.message.clone(), on_retry:move |_| result.restart() } },
            Some(Ok(rows)) if rows.is_empty() => rsx! { p { "No finished round has this score yet." } },
            Some(Ok(rows)) => rsx! {
                ol { class:"games-bests",
                    for (i, row) in rows.iter().take(limit()).enumerate() {
                        li { key:"{row.player}",
                            strong { PlayerName { player:row.player.clone(), rank:i+1 } }
                            span { class:"games-note", Ago { at:row.recorded_at.clone() } }
                            span { "{best_value(&stat, row.value)}" }
                        }
                    }
                }
                if rows.len() > limit() {
                    Button { label:"Show more players", variant:ButtonVariant::Quiet, on_press:move |_| limit += 10 }
                }
            },
        }
    }
}

#[component]
fn BestLists(game_key: String, stats: Vec<String>) -> Element {
    let mut stat = use_signal(|| stats.first().cloned().unwrap_or_default());
    let mut lowest = use_signal(|| matches!(stat().as_str(), "best_ticks" | "deaths" | "falls"));
    let choices = stats
        .iter()
        .map(|s| Choice::new(s.clone(), stat_label(s)))
        .collect::<Vec<_>>();
    rsx! {
        section { class:"games-section",
            h2 { "Personal bests" }
            div { class:"games-fields",
                Select { id:"game-stat-kind", label:"Score", value:stat(), options:choices,
                    on_select:move |value: String| {
                        lowest.set(matches!(value.as_str(),"best_ticks" | "deaths" | "falls"));
                        stat.set(value);
                    }
                }
                Select { id:"game-order-kind", label:"Best score", value:if lowest() { "low" } else { "high" },
                    options:vec![Choice::new("low","Lowest"),Choice::new("high","Highest")],
                    on_select:move |value:String| lowest.set(value == "low") }
            }
            Standings { key:"{stat}/{lowest}", game_key, stat:stat(), lowest:lowest() }
        }
    }
}

#[component]
pub(super) fn Rounds(game_key: String, full: bool, refresh: Signal<u64>) -> Element {
    let session = use_context::<Session>();
    let mut limit = use_signal(|| 20_usize);
    let mut dev = use_signal(|| false);
    let mut result = use_resource({
        let game_key = game_key.clone();
        move || {
            refresh();
            let game = if dev() {
                format!("dev.{game_key}")
            } else {
                game_key.clone()
            };
            async move {
                let input = json!({"network_id":session.network,"game":game});
                control::list::<ResultRow>(&(session.client)(), "game.results.list", input)
                    .await
                    .map(|rows| (game, rows))
            }
        }
    });
    let key = if dev() {
        format!("dev.{game_key}")
    } else {
        game_key.clone()
    };
    rsx! {
        section { class:"games-section",
            div { class:"games-split",
                h2 { if full { "Rounds" } else { "Last rounds" } }
                if full {
                    Button { label:if dev() { "Show player rounds" } else { "Show development rounds" },
                        variant:ButtonVariant::Quiet, on_press:move |_| { dev.toggle(); limit.set(20); } }
                }
            }
            match &*result.read() {
                Some(Ok((game, rows))) if game == &key => {
                    let shown = if full { limit() } else { 3 };
                    let players = rows.iter().take(shown).any(|r| r.record.players().is_some());
                    let lengths = rows.iter().take(shown).any(|r| r.record.duration().is_some());
                    let stats = rows.iter().flat_map(|r| &r.record.stats)
                        .map(|s| s.stat.clone()).collect::<BTreeSet<_>>();
                    rsx! {
                        if rows.is_empty() {
                            p { class:"games-note", if dev() { "No one has played on a development server yet." }
                                else { "Finished rounds will appear here when players join. Bot tests stay private." } }
                        } else {
                            if dev() { p { class:"games-note", "Development rounds don’t count toward personal bests." } }
                            div { class:"games-results", tabindex:0, role:"region", aria_label:"Round results",
                                table {
                                    thead { tr {
                                        th { scope:"col", "When" }
                                        th { scope:"col", "Who won" }
                                        if players { th { scope:"col", class:"games-number", "Players" } }
                                        if lengths { th { scope:"col", class:"games-number", "Length" } }
                                    } }
                                    tbody {
                                        for row in rows.iter().take(shown) {
                                            tr {
                                                td { Ago { at:row.record.recorded_time(&row.recorded_at) } }
                                                td { "{row.record.winner()}" }
                                                if players { td { class:"games-number", {row.record.players().map_or_else(|| "Unknown".into(), |n| n.to_string())} } }
                                                if lengths { td { class:"games-number", {row.record.duration().map_or_else(|| "Unknown".into(), |time| format!("≈{time}"))} } }
                                            }
                                        }
                                    }
                                }
                            }
                            if full {
                                if rows.len() > shown {
                                    Button { label:"Show more rounds", variant:ButtonVariant::Quiet, on_press:move |_| limit += 20 }
                                }
                                Details { label:"About these results", open:false,
                                    p { "Atoll shows up to 256 recent rounds. Counts include players with a recorded place or score. Length is estimated from the earliest recorded player session to the result." }
                                }
                                if !dev() && !stats.is_empty() && allowed(session,"game.results.best") {
                                    BestLists { game_key:game_key.clone(), stats:stats.into_iter().collect::<Vec<_>>() }
                                }
                            }
                        }
                    }
                },
                Some(Err(error)) => rsx! {
                    Trouble { title:"Couldn’t load rounds", body:error.message.clone(), on_retry:move |_| result.restart() }
                },
                _ => rsx! { Waiting { what:"rounds" } },
            }
        }
    }
}

impl Round {
    fn recorded_time(&self, recorded: &str) -> String {
        self.result_at
            .or(self.sealed_at)
            .map_or_else(|| recorded.to_owned(), |t| t.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_and_scores_count_each_player_once_and_legacy_results_keep_unknown_lengths() {
        let mut round: Round = serde_json::from_value(json!({
            "winner":"haunted","outcome":"finished","result_at":"2026-01-02T03:04:05Z",
            "placements":[{"player":"a"}],
            "stats":[{"player":"a","stat":"escapes","delta":1,"since":"2026-01-02T02:56:23Z"},
                     {"player":"b","stat":"escapes","delta":1}]
        }))
        .unwrap();
        assert_eq!(round.winner(), "The haunted, 2 got out");
        assert_eq!(round.players(), Some(2));
        assert_eq!(round.duration().as_deref(), Some("7:42"));
        round.stats.clear();
        assert_eq!(round.duration(), None);
        round.outcome = "aborted".into();
        assert_eq!(round.winner(), "Round stopped early");
        assert_eq!(best_value("best_ticks", 109), "0:05.45");
    }
}
