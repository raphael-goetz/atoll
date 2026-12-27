//! Compare game servers with retained activity. A peak belongs to one
//! server and period. Adding the peaks would overcount concurrent players.

use std::collections::BTreeSet;

use atoll_types::{GroupId, Timestamp, insights::Activity};
use atoll_ui::{
    Button, format_number,
    page::{Trouble, Waiting},
};
use dioxus::prelude::*;
use futures_util::{StreamExt, stream};
use serde::Deserialize;
use serde_json::json;

use super::{ACTIVITY, Group, Period, Session, board, query};

const PAGE_SIZE: usize = 6;
type Game = (GroupId, String);

fn games(directory: &[Group], history: &[GroupId]) -> Vec<Game> {
    let observed: BTreeSet<_> = history.iter().copied().collect();
    let mut games: Vec<_> = directory
        .iter()
        .filter(|g| matches!(g.kind.as_str(), "arena" | "game") && observed.contains(&g.id))
        .map(|g| (g.id, g.name.clone()))
        .collect();
    games.sort_by(|a, b| a.1.cmp(&b.1));
    games
}

pub(super) fn comparison(
    directory: &[Group],
    activity: &Activity,
    period: Period,
    numbers: bool,
) -> Element {
    let targets = games(directory, &activity.groups);
    if targets.is_empty() {
        return rsx! {};
    }
    rsx! { Comparison { targets, period, numbers, updated: activity.coverage.as_of } }
}

#[derive(Deserialize)]
struct Peak {
    peak: u64,
}

#[component]
fn Comparison(targets: Vec<Game>, period: Period, updated: Timestamp, numbers: bool) -> Element {
    let session = use_context::<Session>();
    let mut page = use_signal(|| 0usize);
    let last = targets.len().saturating_sub(1) / PAGE_SIZE;
    let current = page().min(last);
    let visible: Vec<_> = targets
        .into_iter()
        .skip(current * PAGE_SIZE)
        .take(PAGE_SIZE)
        .collect();
    // Refresh when the network snapshot changes, even with the same filters.
    // Keep successful comparisons if one server cannot be read.
    let mut results = use_resource(use_reactive(
        (&visible, &period, &updated),
        move |(visible, period, updated)| async move {
            let rows = stream::iter(visible.iter())
                .map(|(id, name)| async move {
                    let input = json!({"range":period.range,"group":id});
                    let result = query::<Peak>(session, ACTIVITY, input).await;
                    (name.clone(), result.ok().map(|p| p.peak))
                })
                .buffered(2)
                .collect::<Vec<_>>()
                .await;
            (visible, period, updated, rows)
        },
    ));
    let data = results.read();
    let matching = data
        .as_ref()
        .filter(|(games, range, at, _)| *games == visible && *range == period && *at == updated);
    rsx! {
        section { class: "trends-section",
            h2 { "Which games do they like?" }
            p { class: "ui-caption", "Peak players by game" }
            if let Some((_, _, _, rows)) = matching {
                {peaks(rows, numbers)}
                if rows.iter().any(|(_, peak)| peak.is_none()) {
                    Trouble { title: "Some game figures are missing", body: "Try loading these servers again.",
                        on_retry: move |_| results.restart() }
                }
            } else {
                Waiting { what: "game activity" }
            }
            if last > 0 {
                div { class: "ui-row",
                    Button { label: "Previous games", disabled: current == 0,
                        on_press: move |_| page.set(current.saturating_sub(1)) }
                    span { "Page {current + 1} of {last + 1}" }
                    Button { label: "Next games", disabled: current >= last,
                        on_press: move |_| page.set((current + 1).min(last)) }
                }
            }
        }
    }
}

fn peaks(rows: &[(String, Option<u64>)], numbers: bool) -> Element {
    let Some(max) = rows.iter().filter_map(|(_, peak)| *peak).max() else {
        return rsx! {};
    };
    rsx! {
        div { class: "trends-measure",
            for (name, peak) in rows {
                if let Some(peak) = *peak {
                    {board::bar(name, peak, max, format_number(peak))}
                }
            }
        }
        if numbers {
            table { class: "ui-samples",
                caption { "Most players online at once" }
                thead { tr { th { scope: "col", "Game server" } th { scope: "col", "Peak players" } } }
                tbody {
                    for (name, peak) in rows {
                        tr {
                            th { scope: "row", "{name}" }
                            td { {peak.map_or_else(|| "Unavailable".to_owned(), format_number)} }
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
    fn one_player_fills_a_quarter_of_the_track_next_to_four() {
        let html = dioxus::ssr::render_element(peaks(
            &[("Manor".into(), Some(1)), ("Maze".into(), Some(4))],
            false,
        ));
        assert!(html.contains(r#"<rect width="25""#));
        assert!(html.contains(r#"<rect width="100""#));
        assert!(!html.contains("style=") && !html.contains("<table"));
    }

    #[test]
    fn only_observed_game_servers_are_compared_and_a_failed_read_is_not_zero() {
        let group = |name: &str, kind: &str| Group {
            id: GroupId::generate(),
            name: name.into(),
            kind: kind.into(),
        };
        let list = [
            group("Manor", "arena"),
            group("Road", "lobby"),
            group("Maze", "game"),
            group("Unused", "game"),
        ];
        let visible = games(&list, &[list[0].id, list[1].id, list[2].id]);
        assert_eq!(
            visible,
            vec![(list[0].id, "Manor".into()), (list[2].id, "Maze".into())]
        );
        let html = dioxus::ssr::render_element(peaks(
            &[
                ("Manor".into(), Some(8)),
                ("Maze".into(), None),
                ("Ruins".into(), Some(0)),
            ],
            true,
        ));
        assert!(html.contains("Most players online at once"));
        assert!(
            html.contains(">8</td>")
                && html.contains(">0</td>")
                && html.contains(">Unavailable</td>")
        );
        assert!(!html.contains("NaN"));
    }
}
