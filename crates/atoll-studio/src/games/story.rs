//! Translate only outcomes the report actually records. A check is not a
//! round, a simulation is not live play, and author suites can have any goal.
use atoll_ui::page::{Ago, Details, Trouble, Waiting};
use dioxus::prelude::*;
use serde_json::json;

use super::{
    model::{Level, Moment, Report, Tested},
    read_message,
    rounds::clock,
};
use crate::{instances::read, workspace::Session};

pub(super) fn failure(template: &str, level: &Level, author: bool) -> String {
    let expected = match level.level.as_str() {
        "definition" => "the rules, map and items to fit together",
        "build" => "the saved game files to load",
        "startup" => "a server to start the round",
        "release" => "the tested game to be ready to publish",
        _ if author => "the result set by the game’s author",
        _ if level.detail.contains("replay") => "the same actions to give the same result",
        _ if level.detail.contains("failure path") || level.detail.contains("failure/") => {
            if template == "ghost-house" {
                "the ghost side to win the second round"
            } else {
                "a draw in the second round"
            }
        }
        _ => match template {
            "ghost-house" => "the bot to escape the house",
            "capture" => "the red team to hold the hill and win",
            "ring" => "the red team to win the match",
            "parkour" => "the bot to finish the course",
            _ => "the bots to finish the round as planned",
        },
    };
    let detail = level.detail.trim_end_matches('.');
    let happened = if let Some((winner, _)) = detail
        .split_once(" won on the failure path, expected ")
        .or_else(|| detail.split_once(" won instead of the expected winner"))
    {
        match winner {
            "haunted" => "the haunted won".into(),
            "ghost" => "the ghost won".into(),
            "red" | "blue" => format!("the {winner} team won"),
            _ => format!("{winner} won"),
        }
    } else if let Some((result, _)) = detail.split_once(", and the bots were stuck at ") {
        format!("the bots got stuck and {result}")
    } else if detail.starts_with("the round ended with the bots at ") {
        "the round ended before the bots finished their moves".into()
    } else if level.level == "definition" {
        format!("the game files need repair ({detail})")
    } else {
        detail.to_string()
    };
    format!("Expected {expected}. Instead, {happened}.")
}

fn ending<'a>(events: &'a [Moment], part: &str) -> Option<(&'a str, u64)> {
    events.iter().find_map(|m| {
        if m.part != part || m.kind != "transition" {
            return None;
        }
        let winner = if m.text == "round ended without a winner" {
            "nobody"
        } else {
            m.text.strip_prefix("round ended, ")?.strip_suffix(" won")?
        };
        Some((winner, m.tick))
    })
}

fn stories(template: &str, tested: &Tested) -> Vec<String> {
    let author = tested.report.suite == "author";
    let mut lines = Vec::new();
    if let Some(level) = tested
        .report
        .levels
        .iter()
        .find(|l| !l.passed && !l.skipped())
    {
        lines.push(failure(template, level, author));
    }
    if let Some(limit) = &tested.report.limit {
        lines.push(format!("The test reached its limit ({limit})."));
    }
    let events = &tested.timeline;
    if let Some((winner, ticks)) = ending(events, "objective") {
        let duration = clock(ticks / 20);
        let story = match (template, winner) {
            ("ghost-house", "haunted") if !author => {
                let keys = events
                    .iter()
                    .filter(|m| m.part == "objective" && m.kind == "message")
                    .find_map(|m| {
                        ["one", "two", "three", "four"]
                            .into_iter()
                            .find(|n| m.text.contains(&format!("Turn {n} key")))
                    });
                match keys {
                    Some("one") => format!("The bot turned one key and escaped after {duration}."),
                    Some(n) => format!("The bot turned {n} keys and escaped after {duration}."),
                    None => format!("The bot escaped the house after {duration}."),
                }
            }
            ("capture", "red" | "blue") if !author => {
                format!("The {winner} team took the hill and won after {duration}.")
            }
            ("ring", "red" | "blue") if !author => {
                format!("The {winner} team won the match after {duration}.")
            }
            ("parkour", name) if !author && name != "nobody" => {
                format!("The bot finished the course. The round lasted {duration}.")
            }
            (_, "nobody") => format!("The round ended in a draw after {duration}."),
            _ => format!("{winner} won after {duration}."),
        };
        lines.push(story);
    }
    if let Some((winner, _)) = ending(events, "failure") {
        let house = events
            .iter()
            .any(|m| m.part == "failure" && m.text.contains("The house wins"));
        let second = match (template, winner) {
            ("ghost-house", "ghost") if house && !author => "Nobody moved and the house won".into(),
            ("ghost-house", "ghost") if !author => {
                "The ghost caught the bot in the second round".into()
            }
            ("capture" | "ring", "nobody") if !author => {
                "Neither team moved and the round ended in a draw".into()
            }
            ("parkour", "nobody")
                if !author
                    && events.iter().any(|m| {
                        m.part == "failure" && m.text.contains("back to checkpoint 0")
                    }) =>
            {
                "The bot fell off the course and went back to the start".into()
            }
            (_, "nobody") => "Nobody won the second round".into(),
            _ => format!("{winner} won the second round"),
        };
        let as_planned = if tested.passed { ", as expected" } else { "" };
        lines.push(format!("{second}{as_planned}."));
    }
    if tested.passed {
        let detail = if ending(events, "server").is_some() {
            "The bots also won on a test server. The replays agreed."
        } else {
            "The game passed all five checks, including play on a test server."
        };
        lines.push(detail.into());
    }
    lines
}

#[component]
pub(super) fn Outcome(
    game_key: String,
    template: String,
    report: Report,
    previous: bool,
    before_update: bool,
    children: Element,
) -> Element {
    let session = use_context::<Session>();
    let input = json!({"key": game_key, "id": report.id});
    let key = input.clone();
    let (mut result, _) = super::refresh::use_display(
        "the bot report",
        move || session.query("game.report", key.clone()),
        move || {
            let input = input.clone();
            async move { read::<Tested>(&(session.client)(), "game.report", &input).await }
        },
    );
    let label = if previous {
        "Test of an earlier version"
    } else if report.passed() {
        "How the bots played"
    } else {
        "What went wrong"
    };
    let failed = !report.passed() && !previous;
    let result_read = result.read();
    let story = rsx! {
        section { id:"game-test-result", class:"games-story",
            Details { label, open:failed,
                if before_update {
                    p { class:"games-note", "Passed " Ago { at:report.finished_at.clone() } ", before the last Atoll update" }
                }
                match &*result_read {
                    None => rsx! { Waiting { what:"the bot report" } },
                    Some(Err(error)) => rsx! {
                        Trouble { title:"Couldn’t load the bot report", body:read_message(error), on_retry:move |_| result.restart() }
                    },
                    Some(Ok(tested)) => rsx! {
                        div { class:"games-story-body",
                            for line in stories(&template, tested) {
                                p { "{line}" }
                            }
                            if report.suite == "author" {
                                p { "The author chose these tests. They cover only the goals the author set." }
                            }
                            if !before_update {
                                p { class:"games-note", "Test finished " Ago { at:report.finished_at.clone() } }
                            }
                        }
                    },
                }
            }
        }
    };
    rsx! {
        if failed { {story.clone()} }
        {children}
        if !failed { {story} }
        Details { label:if failed { "Test error details" } else { "Technical details" },
            ol { id:"game-levels",
                for level in &report.levels {
                    li { strong { if level.passed { "Passed" } else if level.skipped() { "Skipped" } else { "Failed" } }
                        " {level.level} · {level.detail}" }
                }
            }
            for issue in &report.problems { p { "{issue.path} · {issue.message}" } }
            if let Some(Ok(tested))=&*result_read {
                if !tested.timeline.is_empty() {
                    ol { id:"game-timeline", class:"games-timeline", tabindex:0, aria_label:"Bot actions in order",
                        for m in &tested.timeline { li { "{m.part}, tick {m.tick}, {m.kind} · {m.text}" } }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn story(passed: bool) -> Tested {
        serde_json::from_value(json!({
            "report":{"id":"fixture","suite":"template","finished_at":"2026-01-02T03:04:05Z",
                "levels":[{"level":"playability","passed":passed,"detail":"ghost won instead of the expected winner"}],
                "problems":[]},
            "passed":passed,
            "timeline":[
                {"part":"objective","kind":"message","tick":0,"text":"to Bot1: Turn three keys"},
                {"part":"objective","kind":"transition","tick":1440,"text":"round ended, haunted won"},
                {"part":"failure","kind":"screen","tick":2050,"text":"The house wins"},
                {"part":"failure","kind":"transition","tick":2100,"text":"round ended, ghost won"}
            ]
        })).unwrap()
    }

    #[test]
    fn separate_rounds_have_their_own_winner_and_time() {
        let lines = stories("ghost-house", &story(true));
        assert_eq!(
            lines[0],
            "The bot turned three keys and escaped after 1:12."
        );
        assert_eq!(lines[1], "Nobody moved and the house won, as expected.");
    }

    #[test]
    fn failure_leads_and_custom_tests_do_not_borrow_the_template_story() {
        let mut tested = story(false);
        let lines = stories("ghost-house", &tested);
        assert!(lines[0].starts_with("Expected the bot to escape"));
        assert!(lines[0].contains("ghost won"));
        assert!(!lines.join(" ").contains("as expected"));
        tested.report.suite = "author".into();
        assert!(
            !stories("ghost-house", &tested)
                .join(" ")
                .contains("escaped")
        );
    }
}
