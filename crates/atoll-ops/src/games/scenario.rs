//! The suite of a game as data: what its bots do, how the round must end, and
//! what a finished run reports. The host that plays it is behind [GameLab].
//!
//! [GameLab]: super::GameLab

use std::collections::{BTreeMap, BTreeSet};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::template::Issue;

/// Version of the checks in a report. A report of another version is no evidence.
pub const SUITE_VERSION: &str = "game-suite-v1";
/// Most entries of a report's timeline.
pub const TIMELINE: usize = 240;
/// Longest text in a timeline or a level, in characters.
pub const TEXT: usize = 160;

const MAX_STEPS: usize = 256;

/// How a component is started. The JSON form is the manifest the arena reads.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GuestManifest {
    /// Identifier under which results are stored.
    pub game: String,
    /// Build label.
    pub version: String,
    /// Host capabilities the component may call.
    pub capabilities: BTreeSet<String>,
    /// Names this game requests. A server template separately grants access.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub secrets: Vec<String>,
    /// Settings of every match.
    pub settings: BTreeMap<String, String>,
}

/// A position taken from a setting of the game.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Place {
    /// Setting with a point (`x y z`) or a box (`x1 y1 z1 x2 y2 z2`). A box
    /// means the middle of its floor.
    pub setting: String,
    /// Added to it.
    #[serde(default)]
    pub offset: [f64; 3],
}

impl Place {
    /// Resolve against the settings of the tested game.
    pub fn position(&self, settings: &BTreeMap<String, String>) -> Option<[f64; 3]> {
        let numbers: Vec<f64> = settings
            .get(&self.setting)?
            .split_whitespace()
            .map(|value| value.parse().ok().filter(|v: &f64| v.is_finite()))
            .collect::<Option<_>>()?;
        let at = match numbers.as_slice() {
            [x, y, z] => [*x, *y, *z],
            [x1, y1, z1, x2, y2, z2] => [
                f64::midpoint(*x1, *x2),
                y1.min(*y2),
                f64::midpoint(*z1, *z2),
            ],
            _ => return None,
        };
        Some(std::array::from_fn(|i| at[i] + self.offset[i]))
    }
}

/// What the chosen bots do.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "do", rename_all = "snake_case", deny_unknown_fields)]
pub enum Act {
    /// Walk in a straight line.
    Walk {
        /// Destination.
        to: Place,
    },
    /// Wait for a message that contains this text and came after the last one
    /// waited for.
    Hear {
        /// Part of the message.
        text: String,
    },
    /// Let time pass.
    Wait {
        /// Ticks, 20 per second.
        ticks: u32,
    },
}

/// One step of a scenario. The next step starts when all chosen bots are done.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Step {
    /// Only the bots that were sent a message with this text, for example
    /// their team. Every bot if absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub told: Option<String>,
    /// What they do.
    pub act: Act,
}

/// How the round must end.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "end", rename_all = "snake_case", deny_unknown_fields)]
pub enum Expect {
    /// Somebody wins.
    Winner {
        /// The exact winner, or anybody.
        #[serde(default)]
        name: Option<String>,
    },
    /// Two opposing sides. Each has to win its own script.
    Opponents {
        /// Winner when the bots complete the objective.
        winner: String,
        /// Winner when the bots prevent it.
        opponent: String,
    },
}

/// The round ends by itself after each script. Unless an opponent is named,
/// the failure path must end without a winner. Both runs are repeated with
/// the same seed and must give the same effects.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Scenario {
    /// Number of bots.
    #[schemars(range(min = 1, max = 8))]
    pub players: u8,
    /// How the objective is reached.
    pub steps: Vec<Step>,
    /// How the round must end then.
    pub expect: Expect,
    /// What the bots do instead when the objective must not be reached.
    #[serde(default)]
    pub failure: Vec<Step>,
}

impl Scenario {
    /// Check the size and that every place exists in these settings.
    pub fn check(&self, settings: &BTreeMap<String, String>) -> Result<(), Vec<Issue>> {
        let mut issues = Vec::new();
        if !(1..=8).contains(&self.players) {
            issues.push(Issue::new("/scenario/players", "use 1 to 8 bots"));
        }
        if self.steps.is_empty() {
            issues.push(Issue::new(
                "/scenario/steps",
                "tell the bots how the objective is reached",
            ));
        }
        if let Expect::Opponents { winner, opponent } = &self.expect
            && (winner == opponent
                || [winner, opponent].iter().any(|name| {
                    name.trim().is_empty() || name.len() > 32 || name.chars().any(char::is_control)
                }))
        {
            issues.push(Issue::new(
                "/scenario/expect",
                "name two different sides of 1 to 32 bytes",
            ));
        }
        for (part, steps) in [("steps", &self.steps), ("failure", &self.failure)] {
            if steps.len() > MAX_STEPS {
                issues.push(Issue::new(
                    format!("/scenario/{part}"),
                    "use at most 256 steps",
                ));
            }
            for (i, step) in steps.iter().enumerate().take(MAX_STEPS) {
                let path = format!("/scenario/{part}/{i}");
                if let Some(text) = &step.told
                    && (text.is_empty() || text.len() > TEXT)
                {
                    issues.push(Issue::new(format!("{path}/told"), "name 1 to 160 bytes"));
                }
                match &step.act {
                    Act::Walk { to } if to.position(settings).is_none() => {
                        issues.push(Issue::new(
                            format!("{path}/act/to/setting"),
                            "name a setting with a point or a box",
                        ));
                    }
                    Act::Hear { text } if text.is_empty() || text.len() > TEXT => {
                        issues.push(Issue::new(
                            format!("{path}/act/text"),
                            "name 1 to 160 bytes",
                        ));
                    }
                    Act::Wait { ticks } if !(1..=12_000).contains(ticks) => {
                        issues.push(Issue::new(
                            format!("{path}/act/ticks"),
                            "wait 1 to 12000 ticks",
                        ));
                    }
                    _ => {}
                }
            }
        }
        if issues.is_empty() {
            Ok(())
        } else {
            Err(issues)
        }
    }
}

/// The part of a run that a timeline entry belongs to.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Part {
    /// The objective, simulated tick by tick.
    Objective,
    /// The failure path, simulated tick by tick.
    Failure,
    /// The objective, played by bots on a real server.
    Server,
}

/// What a timeline entry reports.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MomentKind {
    /// The round started or ended, or the scenario went on.
    Transition,
    /// A message to players.
    Message,
    /// A player was moved.
    Teleport,
    /// A player got a kit.
    Kit,
    /// A score changed.
    Score,
    /// A block changed.
    Block,
    /// An NPC or hologram was shown or removed.
    Figure,
}

/// One transition or effect of a run.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Moment {
    /// Where it happened.
    pub part: Part,
    /// Match tick, or the ticks since the start of a run on a server.
    pub tick: u64,
    /// Kind.
    pub kind: MomentKind,
    /// Description.
    pub text: String,
}

/// Result of one check.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Check {
    /// Whether it held.
    pub passed: bool,
    /// What was seen.
    pub detail: String,
}

impl Check {
    /// A check that held.
    pub fn pass(detail: impl Into<String>) -> Self {
        Self {
            passed: true,
            detail: clip(detail),
        }
    }

    /// A check that did not hold, or did not run.
    pub fn fail(detail: impl Into<String>) -> Self {
        Self {
            passed: false,
            detail: clip(detail),
        }
    }
}

/// Keep foreign text short and on one line.
pub fn clip(text: impl Into<String>) -> String {
    let text = text.into();
    let mut line: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(TEXT)
        .collect();
    if text.chars().nth(TEXT).is_some() {
        line.push('…');
    }
    line
}

/// What the lab saw of one run.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Finding {
    /// The component loaded, and a server started a round with it.
    pub startup: Check,
    /// Objective, failure path and replay.
    pub playability: Check,
    /// The limit that ended the run, if one did.
    pub limit: Option<String>,
    /// Transitions and effects, oldest first.
    pub timeline: Vec<Moment>,
}

impl Finding {
    /// A run that did not get past its start.
    pub fn failed(detail: impl Into<String>, limit: Option<String>) -> Self {
        Self {
            startup: Check::fail(detail),
            playability: Check::fail("did not run"),
            limit,
            timeline: Vec::new(),
        }
    }

    /// Cut foreign output to the size a report may have.
    pub fn bounded(mut self) -> Self {
        for check in [&mut self.startup, &mut self.playability] {
            check.detail = clip(std::mem::take(&mut check.detail));
        }
        self.limit = self.limit.map(clip);
        self.timeline.truncate(TIMELINE);
        for moment in &mut self.timeline {
            moment.text = clip(std::mem::take(&mut moment.text));
        }
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_read_like_a_script_and_name_their_place() {
        let step: Step = serde_json::from_value(serde_json::json!({
            "told": "team red",
            "act": {"do": "walk", "to": {"setting": "zone", "offset": [0, 0, 1]}}
        }))
        .unwrap();
        let Act::Walk { to } = &step.act else {
            panic!("{step:?}")
        };
        let settings = BTreeMap::from([("zone".to_owned(), "0 64 0 4 70 8".to_owned())]);
        assert_eq!(to.position(&settings), Some([2.0, 64.0, 5.0]));
        assert_eq!(to.position(&BTreeMap::new()), None);
    }
}
