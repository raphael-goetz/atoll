//! Views of game operations. A publication, a draft and the version that
//! players can actually join are three different things.
use atoll_types::{GroupId, Timestamp};
use atoll_ui::page::Mood;
use serde::Deserialize;
use serde_json::Value;

use super::{
    form::{Form, Problem, Template},
    source::{Selection, Source},
    versions::History,
};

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
    pub source_map: Option<Source>,
    pub entries: Vec<Entry>,
    pub component: String,
    pub pushed: bool,
    pub draft_id: Option<String>,
    /// Whether this person wrote the draft with this session.
    #[serde(default)]
    pub draft_own: Option<bool>,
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
    /// Old games keep their deployed build. Their saved key switch cannot
    /// be edited as the new number of keys per player.
    pub(super) fn earlier_ghost_house(&self) -> bool {
        self.template == "ghost-house" && self.values["numbers"].get("hunt_minutes").is_some()
    }

    pub(super) fn has_problems(&self) -> bool {
        self.problems
            .iter()
            .any(|issue| issue.path != "/settings/hunt_minutes" || !self.earlier_ghost_house())
    }

    pub(super) fn form(&self) -> Form {
        let mut form = Form::saved(
            &self.template,
            &self.key,
            &self.name,
            self.seed,
            self.values.clone(),
        );
        if let Some(source) = &self.source_map {
            form.saved_map = Some(source.pin.clone());
            form.map = Selection::Saved(source.pin.clone());
        }
        form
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

    /// Whether new rounds use this release now.
    pub(super) fn serves(&self, release: &str) -> bool {
        self.live.as_ref().is_some_and(|live| {
            live.host.is_some()
                && live.release_id.as_deref() == Some(release)
                && matches!(live.state.as_str(), "ready" | "playing" | "waiting")
        })
    }

    /// Whether a server of this release may still be on its way.
    pub(super) fn starting(&self, release: &str) -> bool {
        self.live.as_ref().is_some_and(|live| {
            live.state == "rolling_out"
                || (live.state == "starting" && live.release_id.as_deref() == Some(release))
        })
    }

    /// Versions are only known on the page of the game. The gallery says the
    /// same without numbers.
    pub(super) fn state(
        &self,
        counts: Counts,
        can_see_servers: bool,
        versions: Option<&History>,
    ) -> (Mood, String) {
        let failed = self.current_report().is_some_and(|report| !report.passed());
        let broken =
            self.has_problems() || (self.candidate.is_none() && !self.earlier_ghost_house());
        let review = versions.is_some_and(|versions| versions.in_review);
        let Some(live) = self.live.as_ref().filter(|live| live.host.is_some()) else {
            return if broken {
                (Mood::Bad, "Game files need repair".into())
            } else if self.earlier_ghost_house() {
                (Mood::Idle, "Earlier Ghost House".into())
            } else if let Some(report) = self.current_report().filter(|report| !report.passed()) {
                (
                    Mood::Attention,
                    format!("Not open yet: {}", report.result()),
                )
            } else if review {
                (Mood::Attention, "Not open yet, waiting for approval".into())
            } else if self.draft_id.is_some() || self.release_id.is_none() {
                if self.releasable {
                    (Mood::Good, "Tests passed, ready to open".into())
                } else {
                    (Mood::Idle, "Not open yet, needs a test".into())
                }
            } else if self.live.is_some() {
                (Mood::Idle, "Closed for players".into())
            } else if can_see_servers {
                (Mood::Idle, "Published, not open yet".into())
            } else {
                (Mood::Idle, "Published".into())
            };
        };
        let playing = match counts.playing {
            Some(1) => ", 1 is playing".to_owned(),
            Some(n) if n > 1 => format!(", {n} are playing"),
            _ => String::new(),
        };
        let waiting = counts
            .waiting
            .filter(|n| *n > 0)
            .map(|n| format!(", {n} waiting"))
            .unwrap_or_default();
        let open = format!("Open{playing}{waiting}");
        let number = |id: Option<&String>| {
            versions
                .and_then(|versions| versions.version(id))
                .map(|version| version.number)
        };
        let before = number(live.release_id.as_ref()).map_or_else(
            || "players still have the one before".to_owned(),
            |n| format!("players still have version {n}"),
        );
        match live.state.as_str() {
            "rolling_out" => {
                return (
                    Mood::Attention,
                    format!("{open} · A new version is starting"),
                );
            }
            "rolling_back" => {
                return (
                    Mood::Attention,
                    format!("{open} · Going back to the earlier version"),
                );
            }
            "halted" => return (Mood::Bad, format!("{open} · The update stopped, {before}")),
            "starting" => return (Mood::Idle, "Starting".into()),
            "failed" => return (Mood::Bad, "Server failed to start".into()),
            "draining" => return (Mood::Attention, "Players are finishing".into()),
            "ready" | "playing" | "waiting" => {}
            _ => return (Mood::Idle, "Server stopped".into()),
        }
        if broken {
            return (Mood::Bad, format!("{open} · Your changes need repair"));
        }
        if self.draft_id.is_some() {
            return (
                Mood::Attention,
                if failed {
                    format!("{open} · The bots found a problem in your changes")
                } else if review {
                    format!("{open} · Your changes are waiting for approval")
                } else {
                    format!("{open} · You have changes players don’t see yet")
                },
            );
        }
        if self.needs_opening() {
            let ready = number(self.release_id.as_ref())
                .map_or_else(|| "A newer version".to_owned(), |n| format!("Version {n}"));
            return (
                Mood::Attention,
                format!("{open} · {ready} is ready, {before}"),
            );
        }
        if let Some(report) = self.current_report().filter(|report| !report.passed()) {
            return (Mood::Attention, format!("{open} · {}", report.result()));
        }
        if live.state == "waiting" {
            (
                Mood::Good,
                format!("Open, starts with the first player{waiting}"),
            )
        } else {
            let nobody = if counts.playing == Some(0) {
                ", nobody playing"
            } else {
                ""
            };
            (Mood::Good, format!("Open{nobody}{playing}{waiting}"))
        }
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

    /// The game with these published and live versions, open to players.
    pub(in crate::games) fn open(published: &str, live: &str) -> Game {
        let mut game = game();
        game.draft_id = None;
        game.release_id = Some(published.into());
        game.live = Some(
            serde_json::from_value(json!({
                "group_id":GroupId::generate(), "environment":"prod","revision":3,
                "release_id":live,"state":"ready","host":"hill.localhost"
            }))
            .unwrap(),
        );
        game
    }

    #[test]
    fn a_pinned_ghost_house_still_shows_its_players_when_the_rules_change() {
        let mut game = open("first", "first");
        game.template = "ghost-house".into();
        game.values = json!({"players":16,"numbers":{"hunt_minutes":6,"keys":1}});
        game.problems.push(Problem::new(
            "/settings/hunt_minutes",
            "Earlier Ghost House",
        ));
        game.candidate = None;
        assert!(game.earlier_ghost_house());
        let counts = Counts {
            playing: Some(3),
            ..Counts::default()
        };
        assert_eq!(game.state(counts, true, None).1, "Open, 3 are playing");
        assert_eq!(game.form().values["numbers"]["keys"], 1);
        game.values = json!({"players":16,"numbers":{"night_minutes":8,"keys":1}});
        assert!(!game.earlier_ghost_house());
    }

    #[test]
    fn a_draft_cannot_make_an_unavailable_game_open() {
        let mut game = open("six", "six");
        game.draft_id = Some("draft".into());
        for (phase, message) in [
            ("draining", "Players are finishing"),
            ("stopped", "Server stopped"),
            ("failed", "Server failed to start"),
            ("starting", "Starting"),
        ] {
            game.live.as_mut().unwrap().state = phase.into();
            assert!(!game.serves("six"));
            assert_eq!(game.state(Counts::default(), true, None).1, message);
        }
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
        assert_eq!(game.state(Counts::default(), true, None).1, "Open");
        let counts = |playing| Counts {
            playing: Some(playing),
            ..Counts::default()
        };
        assert_eq!(game.state(counts(0), true, None).1, "Open, nobody playing");
        assert_eq!(game.state(counts(1), true, None).1, "Open, 1 is playing");
        assert_eq!(game.state(counts(8), true, None).1, "Open, 8 are playing");
        assert!(!game.needs_opening());
        game.live.as_mut().unwrap().host = None;
        assert_eq!(game.state(counts(0), true, None).1, "Closed for players");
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
            game.state(Counts::default(), true, None).1,
            "Not open yet: 1 test failed"
        );
        game.candidate = Some(json!({"world":"second"}));
        assert!(game.current_report().is_none());
        assert_eq!(
            game.state(Counts::default(), true, None).1,
            "Not open yet, needs a test"
        );
        game.candidate = None;
        assert_eq!(
            game.state(Counts::default(), true, None).1,
            "Game files need repair"
        );
    }
}
