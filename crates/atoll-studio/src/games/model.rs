//! Views of game operations. A publication, a draft and the version that
//! players can actually join are three different things.
use atoll_types::{GroupId, Timestamp};
use atoll_ui::page::Mood;
use serde::Deserialize;
use serde_json::Value;

use super::form::{Form, Problem, Template};

#[derive(Clone, Deserialize, PartialEq)]
pub(super) struct Row {
    pub key: String,
    pub name: String,
    pub template: String,
    pub tested: Option<bool>,
    pub published: bool,
}

#[derive(Clone, Deserialize, PartialEq)]
pub(super) struct Entry {
    pub key: String,
    pub id: String,
    pub schema: String,
}

#[derive(Clone, Deserialize, PartialEq)]
pub(super) struct Build {
    pub component: String,
    pub candidate: String,
    pub revision: u64,
    pub deployed_at: String,
}

#[derive(Clone, Deserialize, PartialEq)]
pub(super) struct Server {
    pub instance: String,
    pub phase: String,
    pub revision: u64,
    pub component: Option<String>,
}

#[derive(Clone, Deserialize, PartialEq)]
pub(super) struct Deployment {
    pub group_id: GroupId,
    pub environment: String,
    pub state: String,
    pub revision: u64,
    pub release_id: Option<String>,
    pub host: Option<String>,
}

#[derive(Clone, Deserialize, PartialEq)]
pub(super) struct Game {
    pub key: String,
    pub name: String,
    pub template: String,
    pub values: Value,
    pub seed: u64,
    pub entries: Vec<Entry>,
    pub component: String,
    pub pushed: bool,
    pub draft_id: Option<String>,
    pub problems: Vec<Problem>,
    pub candidate: Option<Value>,
    pub reports: Vec<Report>,
    pub releasable: bool,
    pub blocked_by: Option<String>,
    pub builds: Vec<Build>,
    pub servers: Vec<Server>,
    pub release_id: Option<String>,
    pub development: Option<Deployment>,
    pub live: Option<Deployment>,
}

#[derive(Clone, Deserialize, PartialEq)]
pub(super) struct Level {
    pub level: String,
    pub passed: bool,
    pub detail: String,
}

impl Level {
    // Checks downstream of a failed prerequisite are marked unsuccessful
    // in the protocol, but they are not independent failed tests.
    pub(super) fn skipped(&self) -> bool {
        !self.passed
            && matches!(
                self.detail.as_str(),
                "did not run" | "an earlier level did not pass"
            )
    }
}

#[derive(Clone, Deserialize, PartialEq)]
pub(super) struct Report {
    pub id: String,
    pub suite: String,
    pub levels: Vec<Level>,
    pub candidate: Option<Value>,
    pub limit: Option<String>,
    pub finished_at: String,
    pub problems: Vec<Problem>,
}

impl Report {
    pub(super) fn passed(&self) -> bool {
        self.levels.len() == 5 && self.levels.iter().all(|l| l.passed) && self.limit.is_none()
    }

    pub(super) fn result(&self) -> String {
        if self.passed() {
            "All 5 checks passed".into()
        } else {
            let count = self
                .levels
                .iter()
                .filter(|l| !l.passed && !l.skipped())
                .count();
            match count {
                0 => "Test stopped early".into(),
                1 => "1 test failed".into(),
                n => format!("{n} tests failed"),
            }
        }
    }
}

#[derive(Clone, Deserialize, PartialEq)]
pub(super) struct Moment {
    pub part: String,
    pub tick: u64,
    pub kind: String,
    pub text: String,
}

#[derive(Clone, Deserialize, PartialEq)]
pub(super) struct Tested {
    pub report: Report,
    pub passed: bool,
    pub timeline: Vec<Moment>,
}

#[derive(Clone, Copy, Default, PartialEq)]
pub(super) struct Counts {
    pub playing: Option<u32>,
    pub waiting: Option<usize>,
    pub ready_since: Option<Timestamp>,
}

impl Game {
    pub(super) fn form(&self) -> Form {
        Form::saved(
            &self.template,
            &self.key,
            &self.name,
            self.seed,
            self.values.clone(),
        )
    }

    pub(super) fn template<'a>(&self, templates: &'a [Template]) -> Option<&'a Template> {
        templates.iter().find(|t| t.template == self.template)
    }

    pub(super) fn entry(&self, name: &str) -> Option<&Entry> {
        let path = format!("games:{}/{name}", self.key);
        self.entries.iter().find(|e| e.key == path)
    }

    pub(super) fn host(&self) -> Option<&str> {
        self.live.as_ref()?.host.as_deref()
    }

    pub(super) fn current_report(&self) -> Option<&Report> {
        let candidate = self.candidate.as_ref()?;
        self.reports
            .iter()
            .find(|report| report.candidate.as_ref() == Some(candidate))
    }

    /// Historical success is useful on an unchanged, deployed game. It
    /// cannot authorize a publication or replace a more recent failure.
    pub(super) fn pass_before_update(&self) -> Option<&Report> {
        if self.draft_id.is_some()
            || self.live.as_ref()?.release_id.as_ref()? != self.release_id.as_ref()?
            || self.current_report().is_some()
        {
            return None;
        }
        let report = self.reports.first().filter(|r| r.passed())?;
        let now = self.candidate.as_ref()?.as_object()?;
        let tested = report.candidate.as_ref()?.as_object()?;
        // Compare every other field, including any added by a newer server.
        let same_game = now.len() == tested.len()
            && now.iter().all(|(field, value)| match field.as_str() {
                "runtime" | "runtime_version" => tested.contains_key(field),
                _ => tested.get(field) == Some(value),
            });
        same_game.then_some(report)
    }

    pub(super) fn needs_opening(&self) -> bool {
        self.release_id.is_some()
            && (self.host().is_none()
                || self.live.as_ref().and_then(|d| d.release_id.as_ref())
                    != self.release_id.as_ref())
    }

    pub(super) fn state(&self, counts: Counts, can_see_servers: bool) -> (Mood, String) {
        let mut state = if !self.problems.is_empty() || self.candidate.is_none() {
            (Mood::Bad, "Game files need repair".into())
        } else if let Some(report) = self.current_report().filter(|r| !r.passed()) {
            let prefix = if self.host().is_some() && self.draft_id.is_none() {
                "Open"
            } else if self.host().is_some() {
                "Changes on hold"
            } else {
                "Not open yet"
            };
            (Mood::Attention, format!("{prefix}: {}", report.result()))
        } else if self.draft_id.is_some() && self.release_id.is_some() {
            (Mood::Attention, "Changed, not published".into())
        } else if let Some(live) = &self.live {
            match live.state.as_str() {
                "rolling_out" => (Mood::Attention, "Opening a new version".into()),
                "rolling_back" => (Mood::Attention, "Returning to the earlier version".into()),
                "halted" => (Mood::Bad, "Update stopped".into()),
                _ if live.host.is_none() => (Mood::Idle, "Closed for players".into()),
                "ready" | "playing" => (Mood::Good, "Open".into()),
                "waiting" => (Mood::Good, "Open, starts with the first player".into()),
                "starting" => (Mood::Idle, "Starting".into()),
                "failed" => (Mood::Bad, "Server failed to start".into()),
                "draining" => (Mood::Attention, "Players are finishing".into()),
                _ => (Mood::Idle, "Server stopped".into()),
            }
        } else if self.release_id.is_some() {
            (
                Mood::Idle,
                if can_see_servers {
                    "Published, not open yet"
                } else {
                    "Published"
                }
                .into(),
            )
        } else if self.releasable {
            (Mood::Good, "Tests passed, ready to publish".into())
        } else {
            (Mood::Idle, "Not open yet, needs a test".into())
        };
        if self.host().is_some() {
            if let Some(n) = counts.playing {
                match n {
                    0 => state.1.push_str(", nobody playing"),
                    1 => state.1.push_str(", 1 is playing"),
                    n => state.1.push_str(&format!(", {n} are playing")),
                }
            }
            if let Some(n) = counts.waiting.filter(|n| *n > 0) {
                state.1.push_str(&format!(", {n} waiting"));
            }
        }
        state
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use serde_json::json;

    pub(in crate::games) fn game() -> Game {
        serde_json::from_value(json!({
            "key":"hill", "name":"Hill", "template":"capture", "seed":1,
            "values":{
                "players":null, "teams":{"red":4,"blue":4}, "numbers":{"target":3},
                "kits":{"red":[{"item":"minecraft:bread","quantity":1,"slot":0}]},
                "rewards":{"win":10},"markers":{"red":{"kind":"point","at":[0.5,64.0,0.5]}},
                "dynamic_light":false
            },
            "entries":[], "component":"capture", "pushed":false,"draft_id":"draft",
            "candidate":{"component":"capture", "world":"first", "seed":1},
            "problems":[], "reports":[], "releasable":false,"builds":[],"servers":[]
        }))
        .unwrap()
    }

    #[test]
    fn an_open_game_only_says_nobody_is_playing_when_that_is_known() {
        let mut game = game();
        game.draft_id = None;
        game.release_id = Some("serving".into());
        game.live=Some(serde_json::from_value(json!({
        "group_id":GroupId::generate(), "environment":"prod","revision":3,"release_id":"serving",
        "state":"playing","host":"hill.localhost"
    })).unwrap());
        assert_eq!(game.state(Counts::default(), true).1, "Open");
        let counts = |playing| Counts {
            playing: Some(playing),
            ..Counts::default()
        };
        assert_eq!(game.state(counts(0), true).1, "Open, nobody playing");
        assert_eq!(game.state(counts(1), true).1, "Open, 1 is playing");
        assert_eq!(game.state(counts(8), true).1, "Open, 8 are playing");
        assert!(!game.needs_opening());
        game.live.as_mut().unwrap().host = None;
        assert_eq!(game.state(counts(0), true).1, "Closed for players");
        assert!(game.needs_opening());
    }

    #[test]
    fn the_current_candidate_alone_decides_whether_a_test_failed() {
        let mut game = game();
        game.reports.push(
        serde_json::from_value(json!({
            "id":"result","candidate":game.candidate,"suite":"bots","finished_at":"now",
        "levels":[{"level":"playability","passed":false,"detail":"No winner"},
                  {"level":"release","passed":false,"detail":"an earlier level did not pass"}],"problems":[]
        }))
        .unwrap(),
    );
        assert_eq!(
            game.state(Counts::default(), true).1,
            "Not open yet: 1 test failed"
        );
        game.candidate = Some(json!({"world":"second"}));
        assert!(game.current_report().is_none());
        assert_eq!(
            game.state(Counts::default(), true).1,
            "Not open yet, needs a test"
        );
        game.candidate = None;
        assert_eq!(
            game.state(Counts::default(), true).1,
            "Game files need repair"
        );
    }
}
