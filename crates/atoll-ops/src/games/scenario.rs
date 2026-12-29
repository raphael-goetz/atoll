//! The suite of a game as data: what its bots do, how the round must end, and
//! what a finished run reports. The host that plays it is behind [GameLab].
//!
//! [GameLab]: super::GameLab

use std::collections::{BTreeMap, BTreeSet};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::template::Issue;

/// Version of the checks in a report. A report of another version is no evidence.
pub const SUITE_VERSION: &str = "game-suite-v2";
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
        let point = std::array::from_fn(|i| at[i] + self.offset[i]);
        point.iter().all(|v| v.is_finite()).then_some(point)
    }

    /// The block containing this point, if inside the match world.
    pub fn block(&self, settings: &BTreeMap<String, String>) -> Option<[i32; 3]> {
        let [x, y, z] = self.position(settings)?.map(f64::floor);
        (x.abs() <= 29_999_984.0 && z.abs() <= 29_999_984.0 && (-64.0..320.0).contains(&y))
            .then_some([x as i32, y as i32, z as i32])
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
    /// Wait for a message, screen text or sound name containing this text
    /// that came after the last one waited for.
    Hear {
        /// Part of the message.
        text: String,
    },
    /// Let time pass.
    Wait {
        /// Ticks, 20 per second.
        ticks: u32,
    },
    /// Use the item in this slot without a block target.
    UseItem {
        /// Hotbar slot 0 to 8, or 40 for the off hand.
        slot: u8,
    },
    /// Use the block containing a point from the settings.
    UseBlock {
        /// Block under the crosshair.
        at: Place,
    },
    /// Attack another bot once. The target never attacks itself.
    Hit {
        /// Bot number, from 1 to the number of bots in this scenario.
        #[schemars(range(min = 1, max = 8))]
        target: u8,
    },
    /// Wait for a prop or an empty slot.
    SeeProp {
        /// Match display slot.
        #[schemars(range(min = 0, max = 31))]
        slot: u8,
        /// Vanilla item or content ID. Omit for an empty slot.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        item: Option<String>,
        /// Optional destination, including the target of an unfinished glide.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<Place>,
    },
}

/// One step of a scenario. The next step starts when all chosen bots are done.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Step {
    /// Only bots that received this text in a message, on screen or in a
    /// sound name, for example their team. Every bot if absent.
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

fn valid_prop_item(item: &str) -> bool {
    item.len() <= 128
        && (item.parse::<atoll_types::ContentId>().is_ok()
            || (item != "minecraft:air"
                && item
                    .parse::<atoll_content::Key>()
                    .is_ok_and(|key| key.namespace() == "minecraft")))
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
                    Act::UseItem { slot } if !matches!(slot, 0..=8 | 40) => {
                        issues.push(Issue::new(
                            format!("{path}/act/slot"),
                            "use hotbar slot 0 to 8 or off hand 40",
                        ));
                    }
                    Act::UseBlock { at } if at.block(settings).is_none() => {
                        issues.push(Issue::new(
                            format!("{path}/act/at/setting"),
                            "name a point or box inside the match world",
                        ));
                    }
                    Act::SeeProp { slot, item, at } => {
                        if *slot >= 32 {
                            issues.push(Issue::new(
                                format!("{path}/act/slot"),
                                "use a prop slot from 0 to 31",
                            ));
                        }
                        if let Some(item) = item
                            && !valid_prop_item(item)
                        {
                            issues.push(Issue::new(
                                format!("{path}/act/item"),
                                "name a vanilla item or a content ID",
                            ));
                        }
                        if let Some(at) = at
                            && (item.is_none() || at.block(settings).is_none())
                        {
                            issues.push(Issue::new(
                                format!("{path}/act/at"),
                                "give an item and a destination in the match world",
                            ));
                        }
                    }
                    Act::Hit { target }
                        if self.players < 2 || !(1..=self.players).contains(target) =>
                    {
                        issues.push(Issue::new(
                            format!("{path}/act/target"),
                            "use at least two bots and name a bot number starting at 1",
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
    /// A sound started or stopped.
    Sound,
    /// A title, action bar or boss bar changed.
    Screen,
    /// A viewer saw particles.
    Particles,
    /// A player's condition, kit controls, side or visibility changed.
    Player,
    /// The match rules or environment changed.
    Rules,
    /// The game received an item, block or combat event.
    Input,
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
    fn prop_checks_accept_an_empty_slot_or_an_item_at_a_destination() {
        let settings = BTreeMap::from([("gate".to_owned(), "0 65 1".to_owned())]);
        let mut suite: Scenario = serde_json::from_value(serde_json::json!({
            "players": 1,
            "steps": [
                {"act": {"do": "see_prop", "slot": 31, "item": "minecraft:lantern", "at": {"setting": "gate"}}},
                {"act": {"do": "see_prop", "slot": 31}}
            ],
            "expect": {"end": "winner"}
        })).unwrap();
        assert!(suite.check(&settings).is_ok());
        suite.steps[1].act = Act::SeeProp {
            slot: 32,
            item: Some("lamp".into()),
            at: None,
        };
        assert_eq!(suite.check(&settings).unwrap_err().len(), 2);
        let Act::SeeProp { item, .. } = &mut suite.steps[0].act else {
            panic!("expected a prop")
        };
        *item = None;
        assert_eq!(suite.check(&settings).unwrap_err().len(), 3);
    }

    #[test]
    fn interactions_validate_hands_blocks_and_target_membership() {
        let settings = BTreeMap::from([("gate".to_owned(), "-0.1 64 1.8".to_owned())]);
        let mut suite: Scenario = serde_json::from_value(serde_json::json!({
            "players": 2,
            "steps": [
                {"act": {"do": "use_item", "slot": 8}},
                {"act": {"do": "use_item", "slot": 40}},
                {"act": {"do": "use_block", "at": {"setting": "gate"}}},
                {"act": {"do": "hit", "target": 2}}
            ],
            "expect": {"end": "winner"}
        }))
        .unwrap();
        assert!(suite.check(&settings).is_ok());
        let Act::UseBlock { at } = &mut suite.steps[2].act else {
            panic!("expected use_block");
        };
        assert_eq!(at.block(&settings), Some([-1, 64, 1]));
        at.offset[1] = 256.0;
        suite.steps[0].act = Act::UseItem { slot: 9 };
        suite.steps[1].act = Act::UseItem { slot: 41 };
        suite.steps[3].act = Act::Hit { target: 3 };
        let issues = suite.check(&settings).unwrap_err();
        let paths: Vec<_> = issues.iter().map(|issue| issue.path.as_str()).collect();
        assert_eq!(
            paths,
            [
                "/scenario/steps/0/act/slot",
                "/scenario/steps/1/act/slot",
                "/scenario/steps/2/act/at/setting",
                "/scenario/steps/3/act/target",
            ]
        );
    }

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
