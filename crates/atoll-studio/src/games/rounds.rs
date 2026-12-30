//! Durable player rounds. The control plane keeps development results apart
//! from public bests and caps each list at the newest 256 rows.
use std::collections::{BTreeMap, BTreeSet};

use atoll_types::Timestamp;
use atoll_ui::{
    Button, ButtonVariant, Choice, Select,
    page::{Ago, Details, Trouble, Waiting},
};
use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::{Value, json};

use super::allowed;
use crate::{control, instances::read, workspace::Session};

async fn results(
    session: Session,
    game: String,
) -> Result<(String, std::rc::Rc<Vec<ResultRow>>), atoll_types::ApiError> {
    let input = json!({"network_id":session.network,"game":game});
    let rows = control::list(&(session.client)(), "game.results.list", input).await?;
    Ok((game, std::rc::Rc::new(rows)))
}

pub(super) async fn prefetch(session: Session, game: String) {
    session
        .query(
            "game.results.list",
            json!({"network_id":session.network,"game":game}),
        )
        .warm(results(session, game))
        .await;
}

pub(super) fn clock(seconds: u64) -> String {
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

#[derive(Deserialize)]
struct ResultRow {
    #[serde(default)]
    development: bool,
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

#[derive(Clone, Deserialize, PartialEq)]
struct Best {
    player: String,
    value: i64,
    recorded_at: String,
}

fn lowest(stat: &str) -> bool {
    matches!(stat, "best_ticks" | "deaths" | "falls" | "outs")
}

fn stat_label(stat: &str, low: bool) -> String {
    let subject = match stat {
        "best_ticks" => return if low { "Fastest run" } else { "Slowest run" }.into(),
        "seconds_survived" => {
            return if low {
                "Shortest survival"
            } else {
                "Longest survival"
            }
            .into();
        }
        "keys" => "keys collected",
        "outs" => "times knocked out",
        "ghost_rounds" => "rounds as a ghost",
        "haunted_rounds" => "rounds as a haunted player",
        "ghost_wins" => "wins as a ghost",
        "haunted_wins" => "wins as a haunted player",
        _ => stat,
    };
    let direction = if low { "Fewest" } else { "Most" };
    format!("{direction} {}", subject.replace('_', " "))
}

fn order(low: bool) -> &'static str {
    if low { "lowest" } else { "highest" }
}

#[derive(Clone, PartialEq)]
enum Score {
    FastestEscape(Vec<Best>),
    Recorded { stat: String, low: bool },
}

impl Score {
    fn choice(&self) -> Choice {
        match self {
            Self::FastestEscape(_) => Choice::new("escape", "Fastest escape"),
            Self::Recorded { stat, low } => {
                Choice::new(format!("{}-{stat}", order(*low)), stat_label(stat, *low))
            }
        }
    }
}

/// Ghost House stops counting survival seconds when a player escapes. A
/// low survival time alone can also mean a death, so join the two counters
/// for the same player in the same finished round. The bests operation
/// handles individual counters across the entire retained history.
fn scores(rows: &[ResultRow], ghost_house: bool) -> Vec<Score> {
    let mut stats = BTreeSet::new();
    let mut fastest = BTreeMap::<String, Best>::new();
    for row in rows
        .iter()
        .rev()
        .filter(|r| !r.development && r.record.outcome == "finished")
    {
        let mut totals = BTreeMap::<String, (i64, i64)>::new();
        for stat in &row.record.stats {
            stats.insert(stat.stat.as_str());
            if ghost_house && matches!(stat.stat.as_str(), "escapes" | "seconds_survived") {
                let (escapes, seconds) =
                    totals.entry(stat.player.to_ascii_lowercase()).or_default();
                let counter = if stat.stat == "escapes" {
                    escapes
                } else {
                    seconds
                };
                *counter = counter.saturating_add(stat.delta);
            }
        }
        for (player, (escapes, seconds)) in totals {
            if escapes > 0 && seconds > 0 && fastest.get(&player).is_none_or(|b| seconds < b.value)
            {
                fastest.insert(
                    player.clone(),
                    Best {
                        player,
                        value: seconds,
                        recorded_at: row.recorded_at.clone(),
                    },
                );
            }
        }
    }
    let mut choices = Vec::new();
    if !fastest.is_empty() {
        let mut bests = fastest.into_values().collect::<Vec<_>>();
        bests.sort_by(|a, b| {
            a.value
                .cmp(&b.value)
                .then_with(|| a.recorded_at.cmp(&b.recorded_at))
        });
        choices.push(Score::FastestEscape(bests));
    }
    let mut stats = stats.into_iter().collect::<Vec<_>>();
    stats.sort_by_key(|stat| match *stat {
        "best_ticks" | "kills" | "captures" | "rounds_won" => 0,
        "ghost_rounds" | "haunted_rounds" => 2,
        name if lowest(name) => 3,
        _ => 1,
    });
    // Keep every previous ranking in one field, with each game's usual
    // personal bests first and the opposite ends of the rankings last.
    for reverse in [false, true] {
        choices.extend(stats.iter().map(|&stat| Score::Recorded {
            stat: stat.into(),
            low: lowest(stat) != reverse,
        }));
    }
    choices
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
fn PlayerName(player: String, rank: usize, minute: Memo<u64>) -> Element {
    let session = use_context::<Session>();
    let permitted = use_memo(move || allowed(session, "player.resolve"));
    let key = player.clone();
    let (name, _) = super::refresh::use_display(
        "player names",
        move || session.query("player.resolve", json!({"player":key})),
        move || {
            let input = json!({"player":player});
            async move {
                minute();
                if !permitted() {
                    return Ok(None);
                }
                let identity = read::<Value>(&(session.client)(), "player.resolve", &input).await;
                identity.map(|data| data["profile"]["name"].as_str().map(str::to_owned))
            }
        },
    );
    let label = name
        .read()
        .as_ref()
        .map(|answer| {
            answer
                .as_ref()
                .ok()
                .and_then(Clone::clone)
                .unwrap_or_else(|| format!("Player {rank}"))
        })
        .unwrap_or_default();
    rsx! { "{label}" }
}

#[component]
fn Standings(game_key: String, stat: String, low: bool, refresh: Signal<u64>) -> Element {
    let session = use_context::<Session>();
    let key = json!({"network_id":session.network,"game":game_key,"stat":stat,"order":order(low)});
    let (mut result, _) = super::refresh::use_display(
        "personal bests",
        move || session.query("game.results.best", key.clone()),
        use_reactive(
            (&stat, &game_key, &low),
            move |(stat, game, low)| async move {
                refresh();
                let input = json!({"network_id":session.network,"game":game,"stat":stat,
            "order":order(low)});
                let rows =
                    control::list::<Best>(&(session.client)(), "game.results.best", input).await;
                rows.map(|rows| ((stat, low), rows))
            },
        ),
    );
    rsx! {
        match &*result.read() {
            Some(Ok(((name, ascending), _))) if name!=&stat || *ascending!=low => rsx! { Waiting { what:"the best scores" } },
            Some(Err(error)) => rsx! { Trouble { title:"Couldn’t load the best scores", body:error.message.clone(), on_retry:move |_| result.restart() } },
            Some(Ok((_,rows))) if rows.is_empty() => rsx! { p { "No finished round has this score yet." } },
            Some(Ok((_,rows))) => rsx! { BestRows { stat, rows:rows.clone(),refresh } },
            None => rsx! { Waiting { what:"the best scores" } },
        }
    }
}

#[component]
fn BestRows(stat: String, rows: Vec<Best>, refresh: Signal<u64>) -> Element {
    let mut limit = use_signal(|| 5_usize);
    let minute = super::use_minute(refresh);
    rsx! {
        ol { class:"games-bests",
            for (i, row) in rows.iter().take(limit()).enumerate() {
                li { key:"{row.player}",
                    strong { PlayerName { player:row.player.clone(), rank:i+1,minute } }
                    span { class:"games-note", Ago { at:row.recorded_at.clone() } }
                    span { "{best_value(&stat, row.value)}" }
                }
            }
        }
        if rows.len() > limit() {
            Button { label:"Show more players", variant:ButtonVariant::Quiet, on_press:move |_| limit += 10 }
        }
    }
}

// A single recorded statistic has two ranking directions, but it is still
// just one score. Keep the reverse ranking available under Show all.
#[component]
fn ScoreChoice(
    choices: Vec<Choice>,
    index: usize,
    full: bool,
    on_select: EventHandler<String>,
) -> Element {
    let Some(current) = choices.get(index) else {
        return rsx! {};
    };
    if choices.len() <= 2 {
        let other = choices.iter().find(|c| c.id != current.id).cloned();
        return rsx! {
            div { class:"games-split",
                p { class:"games-note", "{current.label}" }
                if full {
                    if let Some(other) = other {
                        Button { label:format!("Show {}",other.label.to_lowercase()),variant:ButtonVariant::Link,
                            on_press:move |_| on_select.call(other.id.clone()) }
                    }
                }
            }
        };
    }
    let value = current.id.clone();
    rsx! {
        div { class:"games-fields",
            Select { id:"game-stat-kind", label:"Score", value, options:choices,on_select }
        }
    }
}

#[component]
fn BestLists(game_key: String, scores: Vec<Score>, refresh: Signal<u64>, full: bool) -> Element {
    let mut selected = use_signal(String::new);
    let choices = scores.iter().map(Score::choice).collect::<Vec<_>>();
    let index = choices
        .iter()
        .position(|choice| choice.id == *selected.read())
        .unwrap_or_default();
    let Some(score) = scores.get(index) else {
        return rsx! {};
    };
    rsx! {
        section { class:"games-section",
            h2 { "Personal bests" }
            ScoreChoice { choices,index,full,on_select:move |value| selected.set(value) }
            match score {
                Score::FastestEscape(rows) => rsx! {
                    p { class:"games-note", "Escape times come from the latest 256 rounds." }
                    BestRows { stat:"seconds_survived", rows:rows.clone(),refresh }
                },
                Score::Recorded { stat, low } => rsx! { Standings { key:"{stat}/{low}", game_key, stat:stat.clone(),low:*low,refresh } },
            }
        }
    }
}

#[component]
pub(super) fn Rounds(
    game_key: String,
    ghost_house: bool,
    show_all: bool,
    has_private: bool,
    refresh: Signal<u64>,
) -> Element {
    let session = use_context::<Session>();
    let mut expanded = use_signal(|| show_all);
    let mut dev = use_signal(|| false);
    use_effect(use_reactive((&show_all,), move |(show_all,)| {
        expanded.set(show_all);
        if show_all {
            crate::maps::focus("game-rounds");
        }
    }));
    let (mut result, _) = super::refresh::use_display(
        "the rounds",
        {
            let key = game_key.clone();
            move || {
                let game = if dev() {
                    format!("dev.{key}")
                } else {
                    key.clone()
                };
                session.query(
                    "game.results.list",
                    json!({"network_id":session.network,"game":game}),
                )
            }
        },
        {
            let game_key = game_key.clone();
            move || {
                refresh();
                let game = if dev() {
                    format!("dev.{game_key}")
                } else {
                    game_key.clone()
                };
                results(session, game)
            }
        },
    );
    let key = if dev() {
        format!("dev.{game_key}")
    } else {
        game_key.clone()
    };
    let full = expanded();
    let data = result.read();
    let can_expand = has_private || matches!(&*data,Some(Ok((_, rows))) if !rows.is_empty());
    rsx! {
        section { class:"games-section",id:"game-rounds",tabindex:-1,
            div { class:"games-split",
                h2 { if dev() { "Rounds in your private copy" } else if full { "All rounds" } else { "Last rounds" } }
                div { class:"ui-row",
                    if full {
                        Button { label:if dev() { "Show player rounds" } else { "Show rounds in your private copy" },
                            variant:ButtonVariant::Quiet, on_press:move |_| dev.toggle() }
                    }
                    if can_expand || full {
                        Button { id:"game-more-rounds",label:if full { "Show fewer" } else { "Show all" },
                            variant:ButtonVariant::Link,expanded:full,
                            on_press:move |_| { dev.set(false); expanded.toggle(); } }
                    }
                }
            }
            match &*data {
                Some(Ok((game, rows))) if game == &key => {
                    let shown = if full { rows.len() } else { 5 };
                    let players = rows.iter().take(shown).any(|r| r.record.players().is_some());
                    let lengths = rows.iter().take(shown).any(|r| r.record.duration().is_some());
                    rsx! {
                        if rows.is_empty() {
                            p { class:"games-note", if dev() { "No one has played your private copy yet." }
                                else { "No player rounds yet. Bot tests stay private." } }
                        } else {
                            if dev() { p { class:"games-note", "These rounds don’t count toward personal bests." } }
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
                                                if lengths { td { class:"games-number", {row.record.duration().unwrap_or_else(|| "Unknown".into())} } }
                                            }
                                        }
                                    }
                                }
                            }
                            if full {
                                Details { label:"About these results", open:false,
                                    p { "Atoll shows up to 256 recent rounds. Counts include players with a recorded place or score. Length is estimated from the earliest recorded player session to the result." }
                                }
                            }
                            if !dev() && allowed(session,"game.results.best") {
                                BestLists { game_key:game_key.clone(), scores:scores(rows,ghost_house), refresh,full }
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

    fn result(stats: Value) -> ResultRow {
        serde_json::from_value(json!({
            "recorded_at":"2026-01-02T03:04:05Z",
            "record":{"outcome":"finished","placements":[],"stats":stats}
        }))
        .unwrap()
    }

    #[test]
    fn fastest_escape_counts_only_the_player_who_got_out_in_that_public_round() {
        let public = result(json!([
            {"player":"A","stat":"escapes","delta":1},
            {"player":"a","stat":"seconds_survived","delta":42},
            {"player":"a","stat":"seconds_survived","delta":30},
            {"player":"b","stat":"seconds_survived","delta":4},
            {"player":"b","stat":"deaths","delta":1},
            {"player":"c","stat":"escapes","delta":1}
        ]));
        let mut private = result(json!([
            {"player":"a","stat":"escapes","delta":1},
            {"player":"a","stat":"seconds_survived","delta":10}
        ]));
        private.development = true;
        let mut stopped = result(json!([
            {"player":"b","stat":"escapes","delta":1},
            {"player":"b","stat":"seconds_survived","delta":20}
        ]));
        stopped.record.outcome = "aborted".into();
        let other = result(json!([
            {"player":"c","stat":"seconds_survived","delta":7},
            {"player":"a","stat":"escapes","delta":1},
            {"player":"a","stat":"seconds_survived","delta":90}
        ]));
        let rows = [public, private, stopped, other];
        let choices = scores(&rows, true);
        assert_eq!(choices[0].choice().label, "Fastest escape");
        let Score::FastestEscape(bests) = &choices[0] else {
            panic!("missing escape ranking")
        };
        assert_eq!(bests.len(), 1);
        assert_eq!(bests[0].player, "a");
        assert_eq!(best_value("seconds_survived", bests[0].value), "1:12");
        assert!(!matches!(
            scores(&rows, false).first(),
            Some(Score::FastestEscape(_))
        ));
    }

    #[test]
    fn a_single_score_is_a_label_even_when_more_than_one_player_recorded_it() {
        let mut rows = vec![result(json!([
            {"player":"a","stat":"kills","delta":3},
            {"player":"b","stat":"kills","delta":1}
        ]))];
        #[component]
        fn ScoreFixture(choices: Vec<Choice>, full: bool) -> Element {
            rsx! { ScoreChoice { choices,index:0,full,on_select:|_|{} } }
        }
        let render = |rows: &[ResultRow], full| {
            let choices: Vec<Choice> = scores(rows, false).iter().map(Score::choice).collect();
            dioxus::ssr::render_element(rsx! { ScoreFixture {choices,full} })
        };
        let ordinary = render(&rows, false);
        assert!(ordinary.contains("Most kills"));
        assert!(!ordinary.contains("<select") && !ordinary.contains("Fewest kills"));
        let all = render(&rows, true);
        assert!(!all.contains("<select") && all.contains("Show fewest kills"));
        rows.push(result(json!([{"player":"a","stat":"deaths","delta":1}])));
        assert!(render(&rows, false).contains("game-stat-kind"));
    }

    #[test]
    fn the_score_choice_also_decides_which_end_wins() {
        let rows = [result(json!([
            {"player":"a","stat":"deaths","delta":1},
            {"player":"b","stat":"kills","delta":1}
        ]))];
        let choices = scores(&rows, true);
        assert_eq!(choices[0].choice().label, "Most kills");
        assert!(!lowest("kills"));
        assert_eq!(choices[1].choice().label, "Fewest deaths");
        assert_eq!(choices[2].choice().label, "Fewest kills");
        assert_eq!(choices[3].choice().label, "Most deaths");
        assert_ne!(choices[1].choice().id, choices[3].choice().id);
        assert_eq!(stat_label("best_ticks", true), "Fastest run");
        assert_eq!(stat_label("best_ticks", false), "Slowest run");
        assert!(lowest("deaths"));
        assert!(lowest("best_ticks"));
        let first = scores(
            &[result(json!([
                {"player":"a","stat":"deaths","delta":1},
                {"player":"a","stat":"haunted_rounds","delta":1},
                {"player":"a","stat":"seconds_survived","delta":218}
            ]))],
            true,
        );
        assert_eq!(first[0].choice().label, "Longest survival");
        assert_eq!(best_value("seconds_survived", 218), "3:38");
    }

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
