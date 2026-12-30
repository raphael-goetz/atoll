//! The game templates: the values a creator may choose, the world and
//! content made from them, and the settings a component is started with.
//! Everything here is pure, so equal input gives equal output on every surface.

mod ghost;

use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
};

use atoll_content::EquipmentSlot;
use atoll_control::DYNAMIC_LIGHT_CAPABILITY;
use atoll_kraken::builtin::{Game, Kit, KitSlot, Setting, SettingInput};
use atoll_types::{
    ApiError, ErrorCode,
    game::{PlaceKind, PlaceRequirement},
};
use atoll_world::{
    Cuboid, MapBounds, MapMetadata, Objective, Platform, PlayerLimits, Position, ProtectedRegion,
    RegionShape, Spawn, Team,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::scenario::{Act, Expect, Place, Scenario, Step};

const DIMENSION: &str = "minecraft:overworld";
/// Farthest a marker may lie from the origin, on X and Z.
const REACH: i32 = 100;
/// Longest side of the area that all markers span.
const SPAN: i32 = 160;
/// Lowest and highest marker height.
const HEIGHT: (i32, i32) = (1, 200);
const MAX_TEAM: u32 = 8;
const MAX_CHECKPOINTS: usize = 16;

/// A game that Atoll ships as a ready component with its source.
#[derive(
    Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Template {
    /// Two teams hold a hill to score points.
    Capture,
    /// Two teams push each other out of a ring, best of several rounds.
    Ring,
    /// Players run a course with checkpoints against the clock.
    Parkour,
    /// Turn keys to light the manor and fight the ghosts.
    #[serde(rename = "ghost-house")]
    GhostHouse,
}

/// One stack of a kit.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct KitItem {
    /// Vanilla item such as `minecraft:iron_sword`, or a released item ID (`cnt_…`).
    pub item: String,
    /// Number of items.
    #[serde(default = "one")]
    #[schemars(range(min = 1, max = 99))]
    pub quantity: u8,
    /// Slots 0–35 are inventory, 36–39 feet to head and 40 offhand.
    #[schemars(range(max = 40))]
    pub slot: u8,
}

fn one() -> u8 {
    1
}

/// A place on the map: where players stand, or a box of blocks.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Marker {
    /// The position of a player's feet.
    Point {
        /// X, Y and Z.
        at: [f64; 3],
    },
    /// Blocks between two corners, both included. The floor is laid one block
    /// below the lowest corner.
    Zone {
        /// Lowest X, Y and Z.
        min: [i32; 3],
        /// Highest X, Y and Z.
        max: [i32; 3],
    },
}

/// What a creator chooses. A value that is left out keeps the template's own.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Values {
    /// Follow the map's light and block changes. Only Ghost House defaults to this.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "bool")]
    pub dynamic_light: Option<bool>,
    /// Most players of a game without teams.
    pub players: Option<u32>,
    /// Seats of each team.
    pub teams: BTreeMap<String, u32>,
    /// Phase lengths and objective values, by the names the template declares.
    pub numbers: BTreeMap<String, i32>,
    /// Stacks each team starts with.
    pub kits: BTreeMap<String, Vec<KitItem>>,
    /// Tokens granted for an achievement.
    pub rewards: BTreeMap<String, u32>,
    /// Places on the map.
    pub markers: BTreeMap<String, Marker>,
}

/// Which part of the form a number belongs to.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum NumberGroup {
    /// The length of a phase in ticks, 20 per second.
    Phase,
    /// A value of the objective.
    Objective,
    /// Phase lengths, cooldowns and effect durations.
    Duration,
    /// Roster, equipment and objective counts.
    Count,
    /// Health, ranges and ability strengths.
    Strength,
}

/// One number a template declares.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, JsonSchema)]
pub struct Number {
    /// Name in [Values::numbers].
    pub name: &'static str,
    /// Part of the form.
    pub group: NumberGroup,
    /// Form label.
    pub label: &'static str,
    /// Smallest value.
    pub min: i32,
    /// Largest value.
    pub max: i32,
    /// Value of the template.
    pub default: i32,
}

/// A template with its form.
#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct TemplateInfo {
    /// Name to pass to `game.scaffold`.
    pub template: Template,
    /// Title.
    pub title: &'static str,
    /// What is played.
    pub summary: &'static str,
    /// Whether two teams play.
    pub teams: bool,
    /// Places a saved map needs. Empty when only the generated map is supported.
    pub places: Vec<PlaceRequirement>,
    /// Numbers with their bounds.
    pub numbers: Vec<Number>,
    /// Every value as the template sets it.
    pub values: Values,
}

/// A value that cannot be used, with the path of its field.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Issue {
    /// JSON Pointer into the input, or into the Kraken entry it names.
    pub path: String,
    /// What to do.
    pub message: String,
    /// Kraken key of the entry, if the field belongs to one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry: Option<String>,
}

impl Issue {
    pub(super) fn new(path: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            message: message.into(),
            entry: None,
        }
    }
}

/// One error that names every field in `details.problems`.
pub(super) fn refuse(issues: &[Issue]) -> ApiError {
    let first = issues.first();
    let mut error = ApiError::new(
        ErrorCode::InvalidInput,
        first.map_or_else(
            || "Invalid game".into(),
            |issue| format!("{}: {}", issue.path, issue.message),
        ),
    );
    error.details = json!({
        "path": first.map(|issue| &issue.path),
        "field_paths": issues.iter().map(|issue| &issue.path).collect::<Vec<_>>(),
        "problems": issues,
    });
    error
}

const fn number(
    name: &'static str,
    group: NumberGroup,
    label: &'static str,
    (min, max, default): (i32, i32, i32),
) -> Number {
    Number {
        name,
        group,
        label,
        min,
        max,
        default,
    }
}

const TEAMS: [&str; 2] = ["blue", "red"];

fn stack(item: &str, quantity: u8, slot: u8) -> KitItem {
    KitItem {
        item: item.into(),
        quantity,
        slot,
    }
}

fn point(at: [f64; 3]) -> Marker {
    Marker::Point { at }
}

fn zone(min: [i32; 3], max: [i32; 3]) -> Marker {
    Marker::Zone { min, max }
}

/// The world position of a player.
fn position(at: [f64; 3]) -> Position {
    Position {
        dimension: DIMENSION.into(),
        xyz: at,
    }
}

impl Template {
    /// Every template, in the order of the gallery.
    pub const ALL: [Self; 4] = [Self::Capture, Self::Ring, Self::Parkour, Self::GhostHouse];

    /// Name on every surface.
    pub fn name(self) -> &'static str {
        match self {
            Self::Capture => "capture",
            Self::Ring => "ring",
            Self::Parkour => "parkour",
            Self::GhostHouse => "ghost-house",
        }
    }

    /// Find a template by its name.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|t| t.name() == name)
    }

    fn numbers(self) -> Vec<Number> {
        use NumberGroup::{Objective, Phase};
        match self {
            Self::GhostHouse => ghost::numbers(),
            Self::Capture => vec![
                number("time_limit", Phase, "Round length", (200, 72_000, 2_400)),
                number("target", Objective, "Points to win", (1, 100, 3)),
                number(
                    "interval",
                    Objective,
                    "Ticks between two points of a player",
                    (1, 200, 10),
                ),
            ],
            Self::Ring => vec![
                number("countdown", Phase, "Countdown", (20, 1_200, 60)),
                number("time_limit", Phase, "Round length", (200, 24_000, 6_000)),
                number("rounds", Objective, "Best of", (1, 9, 3)),
            ],
            Self::Parkour => vec![
                number(
                    "time_limit",
                    Phase,
                    "Time on the course",
                    (200, 72_000, 12_000),
                ),
                number("runs", Objective, "Runs per player", (1, 10, 2)),
                number(
                    "progress",
                    Objective,
                    "Ticks between two time messages",
                    (0, 1_200, 20),
                ),
            ],
        }
    }

    /// Whether two teams play.
    pub fn has_teams(self) -> bool {
        matches!(self, Self::Capture | Self::Ring)
    }

    /// The map editor, game form and registry use this same contract.
    pub fn map_places(self) -> Vec<PlaceRequirement> {
        use PlaceKind::{Marker, Objective, Spawn};
        if self != Self::GhostHouse {
            return Vec::new();
        }
        [
            (
                "haunted",
                Spawn,
                4,
                16,
                "haunted start",
                "Put the haunted where they can run and hide.",
            ),
            (
                "ghost",
                Spawn,
                3,
                12,
                "ghost start",
                "Start ghosts and the house far from the haunted.",
            ),
            (
                "lock",
                Objective,
                12,
                32,
                "key block",
                "Hide a key block and mark where a player can stand beside it.",
            ),
            (
                "lamp",
                Objective,
                1,
                160,
                "lamp",
                "Choose a lamp that is off when you save the map.",
            ),
            (
                "candle",
                Objective,
                0,
                24,
                "candle",
                "Choose a candle that goes out near a ghost.",
            ),
            (
                "door",
                Objective,
                0,
                24,
                "door",
                "Choose a door that can slam shut.",
            ),
            (
                "sound_outside",
                Marker,
                0,
                8,
                "outdoor sound",
                "Choose where players hear noises outside.",
            ),
            (
                "sound_upstairs",
                Marker,
                0,
                8,
                "upstairs sound",
                "Choose where players hear noises upstairs.",
            ),
            (
                "sound_cellar",
                Marker,
                0,
                8,
                "cellar sound",
                "Choose where players hear noises in the cellar.",
            ),
        ]
        .into_iter()
        .map(
            |(name, kind, min, max, label, description)| PlaceRequirement {
                name: name.into(),
                label: label.into(),
                description: description.into(),
                kind,
                min,
                max,
                paired: name == "lock",
            },
        )
        .collect()
    }

    /// The template and its form.
    pub fn info(self) -> TemplateInfo {
        let (title, summary) = match self {
            Self::GhostHouse => (
                "Ghost House",
                "Turn keys to light the manor and fight the ghosts. Play alone against the house or let friends hunt you.",
            ),
            Self::Capture => (
                "Capture",
                "Two teams fight for a hill. Standing on it scores points, and the first team to reach the target wins.",
            ),
            Self::Ring => (
                "Ring",
                "Two teams push each other out of a ring. The last team standing wins the round, best of several.",
            ),
            Self::Parkour => (
                "Parkour",
                "Players run a course with checkpoints. The fastest run wins.",
            ),
        };
        let numbers = self.numbers();
        let mut values = Values {
            dynamic_light: Some(self == Self::GhostHouse),
            players: (!self.has_teams()).then_some(8),
            numbers: numbers.iter().map(|n| (n.name.into(), n.default)).collect(),
            rewards: [("win".to_owned(), 10)].into(),
            ..Values::default()
        };
        if self.has_teams() {
            values.teams = TEAMS.map(|team| (team.to_owned(), 4)).into();
        }
        match self {
            Self::GhostHouse => {
                values.players = Some(16);
                values.rewards.clear();
            }
            Self::Capture => {
                values.kits = [
                    (
                        "blue".to_owned(),
                        vec![
                            stack("minecraft:iron_sword", 1, 0),
                            stack("minecraft:bread", 4, 8),
                        ],
                    ),
                    (
                        "red".to_owned(),
                        vec![
                            stack("minecraft:iron_sword", 1, 0),
                            stack("minecraft:bread", 4, 8),
                        ],
                    ),
                ]
                .into();
                values.markers = [
                    ("blue".to_owned(), point([20.5, 64.0, 0.5])),
                    ("hill".to_owned(), zone([9, 64, -2], [13, 70, 3])),
                    ("red".to_owned(), point([0.5, 64.0, 0.5])),
                ]
                .into();
            }
            Self::Ring => {
                values.kits = TEAMS
                    .map(|team| (team.to_owned(), vec![stack("minecraft:stone_sword", 1, 0)]))
                    .into();
                values.markers = [
                    ("blue".to_owned(), point([8.5, 64.0, 8.5])),
                    ("red".to_owned(), point([0.5, 64.0, 0.5])),
                    ("ring".to_owned(), zone([-6, 64, -6], [16, 72, 16])),
                    ("spectate".to_owned(), point([4.5, 80.0, 4.5])),
                ]
                .into();
            }
            Self::Parkour => {
                values.markers = [
                    ("checkpoint_1".to_owned(), zone([10, 64, 0], [12, 68, 2])),
                    ("checkpoint_2".to_owned(), zone([18, 65, 0], [20, 69, 2])),
                    ("finish".to_owned(), zone([26, 66, 0], [29, 70, 3])),
                    ("spawn".to_owned(), point([0.5, 64.0, 0.5])),
                    ("start".to_owned(), zone([-2, 64, -2], [5, 68, 5])),
                ]
                .into();
            }
        }
        TemplateInfo {
            template: self,
            title,
            summary,
            teams: self.has_teams(),
            places: self.map_places(),
            numbers,
            values,
        }
    }

    /// Host capabilities of the shipped component.
    pub fn capabilities(self) -> BTreeSet<String> {
        let names: &[&str] = match self {
            Self::GhostHouse => &[
                "messages",
                "teleport",
                "blocks",
                "timers",
                "scores",
                "kits",
                "stats",
                "results",
                "positions",
                "sounds",
                "screen",
                "particles",
                "condition",
                "visibility",
                "combat",
                "events",
                "watching",
                "world-view",
                "items",
                "props",
                "rules",
            ],
            Self::Capture => &[
                "messages",
                "teleport",
                "scores",
                "kits",
                "stats",
                "results",
                "positions",
            ],
            Self::Ring => &[
                "messages",
                "teleport",
                "kits",
                "stats",
                "results",
                "positions",
            ],
            Self::Parkour => &["messages", "teleport", "stats", "results", "positions"],
        };
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    /// Points and zones the template needs besides its checkpoints.
    fn places(self) -> (&'static [&'static str], &'static [&'static str]) {
        match self {
            Self::Capture => (&["blue", "red"], &["hill"]),
            Self::Ring => (&["blue", "red", "spectate"], &["ring"]),
            Self::Parkour => (&["spawn"], &["start", "finish"]),
            Self::GhostHouse => (&[], &[]),
        }
    }

    /// Fill in the template's own values and check every field.
    pub fn resolve(self, input: &Values) -> Result<Values, Vec<Issue>> {
        // The first edition used the same field `keys` for a different rule.
        // Never reinterpret a saved form as a new game.
        if self == Self::GhostHouse && input.numbers.contains_key("hunt_minutes") {
            return Err(vec![Issue::new(
                "/values/numbers/hunt_minutes",
                ghost::EARLIER,
            )]);
        }
        let info = self.info();
        let mut values = info.values;
        values.dynamic_light = input.dynamic_light.or(values.dynamic_light);
        let mut issues = Vec::new();

        if let Some(players) = input.players {
            if self.has_teams() {
                issues.push(Issue::new(
                    "/values/players",
                    "set the seats of each team instead",
                ));
            } else if !(1..=16).contains(&players) {
                issues.push(Issue::new("/values/players", "allow 1 to 16 players"));
            }
            values.players = Some(players);
        }
        for (team, &seats) in &input.teams {
            let path = format!("/values/teams/{team}");
            if !values.teams.contains_key(team) {
                issues.push(Issue::new(path, "this template has no such team"));
            } else if !(1..=MAX_TEAM).contains(&seats) {
                issues.push(Issue::new(path, "give a team 1 to 8 seats"));
            } else {
                values.teams.insert(team.clone(), seats);
            }
        }
        for (name, &value) in &input.numbers {
            let path = format!("/values/numbers/{name}");
            match info.numbers.iter().find(|n| n.name == name) {
                None => issues.push(Issue::new(path, "this template has no such value")),
                Some(n) if !(n.min..=n.max).contains(&value) => issues.push(Issue::new(
                    path,
                    format!("choose a value from {} to {}", n.min, n.max),
                )),
                Some(_) => {
                    values.numbers.insert(name.clone(), value);
                }
            }
        }
        for (team, kit) in &input.kits {
            let path = format!("/values/kits/{team}");
            if !values.kits.contains_key(team) {
                issues.push(Issue::new(path, "this template has no such kit"));
                continue;
            }
            check_kit(&path, kit, &mut issues);
            values.kits.insert(team.clone(), kit.clone());
        }
        for (name, &tokens) in &input.rewards {
            let path = format!("/values/rewards/{name}");
            if !values.rewards.contains_key(name) {
                issues.push(Issue::new(path, "this template has no such reward"));
            } else if !(1..=1_000_000).contains(&tokens) {
                issues.push(Issue::new(path, "grant 1 to 1000000 tokens"));
            } else {
                values.rewards.insert(name.clone(), tokens);
            }
        }
        // A course is one list: naming one checkpoint replaces all of them.
        if input.markers.keys().any(|name| checkpoint(name).is_some()) {
            values.markers.retain(|name, _| checkpoint(name).is_none());
        }
        let (points, zones) = self.places();
        for (name, marker) in &input.markers {
            let path = format!("/values/markers/{name}");
            let is_zone = zones.contains(&name.as_str())
                || (self == Self::Parkour && checkpoint(name).is_some());
            match marker {
                _ if !is_zone && !points.contains(&name.as_str()) => {
                    issues.push(Issue::new(path, "this template has no such marker"));
                    continue;
                }
                Marker::Point { .. } if is_zone => {
                    issues.push(Issue::new(path, "mark a zone with two corners"));
                }
                Marker::Zone { .. } if !is_zone => {
                    issues.push(Issue::new(path, "mark one position"));
                }
                _ => {}
            }
            values.markers.insert(name.clone(), marker.clone());
        }
        if self == Self::GhostHouse {
            ghost::check(&values, &mut issues);
        } else {
            check_markers(self, &values, &mut issues);
        }
        if issues.is_empty() {
            Ok(values)
        } else {
            Err(issues)
        }
    }

    /// Phase graph of the Kraken game definition.
    pub(super) fn phases(self) -> (&'static str, BTreeMap<String, Vec<String>>) {
        let graph: &[(&str, &[&str])] = match self {
            Self::GhostHouse => &[
                ("waiting", &["hiding"]),
                ("hiding", &["night", "end"]),
                ("night", &["lights", "end"]),
                ("lights", &["end"]),
                ("end", &[]),
            ],
            Self::Capture => &[
                ("waiting", &["playing"]),
                ("playing", &["finished"]),
                ("finished", &[]),
            ],
            Self::Ring => &[
                ("waiting", &["countdown"]),
                ("countdown", &["fighting"]),
                ("fighting", &["countdown", "finished"]),
                ("finished", &[]),
            ],
            Self::Parkour => &[
                ("waiting", &["running"]),
                ("running", &["finished"]),
                ("finished", &[]),
            ],
        };
        (
            "waiting",
            graph
                .iter()
                .map(|(phase, next)| {
                    (
                        (*phase).to_owned(),
                        next.iter().map(|p| (*p).to_owned()).collect(),
                    )
                })
                .collect(),
        )
    }

    /// Declared settings of the definition and their chosen values.
    pub(super) fn settings(
        self,
        values: &Values,
    ) -> (BTreeMap<String, Setting>, BTreeMap<String, SettingInput>) {
        let mut schema = BTreeMap::new();
        let mut chosen = BTreeMap::new();
        // A default makes the addition compatible with existing game definitions.
        schema.insert(
            DYNAMIC_LIGHT_CAPABILITY.into(),
            Setting::Boolean {
                default: Some(self == Self::GhostHouse),
            },
        );
        chosen.insert(
            DYNAMIC_LIGHT_CAPABILITY.into(),
            SettingInput::Boolean(values.dynamic_light.unwrap_or(self == Self::GhostHouse)),
        );
        for n in self.numbers() {
            schema.insert(
                n.name.to_owned(),
                Setting::Integer {
                    min: n.min,
                    max: n.max,
                    default: Some(n.default),
                },
            );
            let value = values.numbers.get(n.name).copied().unwrap_or(n.default);
            chosen.insert(n.name.to_owned(), SettingInput::Integer(value));
        }
        (schema, chosen)
    }

    /// Some kits follow equipment choices and must stay in the slots the game reads.
    pub(super) fn kits(self, values: &Values) -> Cow<'_, BTreeMap<String, Vec<KitItem>>> {
        match self {
            Self::GhostHouse => Cow::Owned(ghost::kits(values)),
            _ => Cow::Borrowed(&values.kits),
        }
    }

    /// The template's world, including the named places saved in the map.
    pub(super) fn world(self, values: &Values, seed: u64) -> Platform {
        let goal = match self {
            Self::GhostHouse => return atoll_world::manor::generate(seed),
            Self::Capture => "hill",
            Self::Ring => "ring",
            Self::Parkour => "finish",
        };
        let mut metadata = MapMetadata::default();
        let mut blocks = Vec::new();
        for (team, &seats) in &values.teams {
            metadata.teams.insert(
                team.clone(),
                Team {
                    label: capital(team),
                    capacity: seats,
                },
            );
        }
        let seats = seats(values);
        metadata.players = PlayerLimits {
            min: if self.has_teams() { 2 } else { 1 },
            max: seats,
        };

        let mut low = [i32::MAX; 3];
        let mut high = [i32::MIN; 3];
        for (name, marker) in &values.markers {
            let (min, max) = area(marker);
            for axis in 0..3 {
                low[axis] = low[axis].min(min[axis]);
                high[axis] = high[axis].max(max[axis]);
            }
            match marker {
                Marker::Point { at } if name == "spectate" => {
                    metadata
                        .spawns
                        .insert(name.clone(), spawn(*at, "spectator", None));
                }
                Marker::Point { at } => {
                    let team = values.teams.get(name).map(|_| name.clone());
                    let count = values.teams.get(name).copied().unwrap_or(seats);
                    for (i, at) in starts(*at, count).into_iter().enumerate() {
                        metadata.spawns.insert(
                            format!("{name}_{}", i + 1),
                            spawn(at, "start", team.clone()),
                        );
                    }
                }
                Marker::Zone { min, max } => {
                    metadata.regions.insert(
                        name.clone(),
                        ProtectedRegion {
                            dimension: DIMENSION.into(),
                            shape: RegionShape::Cuboid {
                                bounds: MapBounds {
                                    min: *min,
                                    max: *max,
                                },
                            },
                            priority: 0,
                            rules: BTreeMap::new(),
                        },
                    );
                }
            }
        }
        if let Some(marker) = values.markers.get(goal) {
            metadata.objectives.insert(
                goal.into(),
                Objective {
                    kind: self.name().into(),
                    position: position(stand(marker)),
                    team: None,
                    fields: BTreeMap::new(),
                },
            );
        }

        let mut floor = |min: [i32; 3], max: [i32; 3], block| {
            blocks.push(Cuboid {
                min: [min[0], min[1] - 1, min[2]],
                max: [max[0], min[1] - 1, max[2]],
                block,
            });
        };
        match self {
            Self::GhostHouse => {}
            Self::Capture => {
                let y = low[1];
                let (min, max) = ([low[0] - 4, y, low[2] - 4], [high[0] + 7, y, high[2] + 4]);
                floor(min, max, "minecraft:stone");
                if let Some(marker) = values.markers.get("hill") {
                    let (a, b) = area(marker);
                    floor([a[0], y, a[2]], b, "minecraft:gold_block");
                }
                for (team, block) in [
                    ("red", "minecraft:red_concrete"),
                    ("blue", "minecraft:blue_concrete"),
                ] {
                    if let Some(marker) = values.markers.get(team) {
                        let (a, _) = area(marker);
                        floor([a[0], y, a[2]], [a[0] + 3, y, a[2] + 1], block);
                    }
                }
                // Nobody falls off the field.
                for (a, b) in [
                    ([min[0] - 1, min[2] - 1], [min[0] - 1, max[2] + 1]),
                    ([max[0] + 1, min[2] - 1], [max[0] + 1, max[2] + 1]),
                    ([min[0], min[2] - 1], [max[0], min[2] - 1]),
                    ([min[0], max[2] + 1], [max[0], max[2] + 1]),
                ] {
                    blocks.push(Cuboid {
                        min: [a[0], y - 1, a[1]],
                        max: [b[0], y + 3, b[1]],
                        block: "minecraft:barrier",
                    });
                }
            }
            Self::Ring => {
                if let Some(marker) = values.markers.get("ring") {
                    let (min, max) = area(marker);
                    floor(min, max, "minecraft:smooth_stone");
                }
                if let Some(marker) = values.markers.get("spectate") {
                    let (a, _) = area(marker);
                    floor(
                        [a[0] - 2, a[1], a[2] - 2],
                        [a[0] + 2, a[1], a[2] + 2],
                        "minecraft:glass",
                    );
                }
            }
            Self::Parkour => {
                let course = course(values);
                for pair in course.windows(2) {
                    let (from, to) = (stand(pair[0]), stand(pair[1]));
                    let length = (0..3)
                        .map(|i| (to[i] - from[i]).powi(2))
                        .sum::<f64>()
                        .sqrt();
                    let hops = (length / 3.0).ceil().max(1.0) as i32;
                    for hop in 1..hops {
                        let part = f64::from(hop) / f64::from(hops);
                        let at: [i32; 3] = std::array::from_fn(|i| {
                            (from[i] + (to[i] - from[i]) * part).floor() as i32
                        });
                        floor(at, at, "minecraft:oak_planks");
                    }
                }
                for (i, marker) in course.iter().enumerate() {
                    let (min, max) = area(marker);
                    let block = if i == 0 {
                        "minecraft:stone"
                    } else if i + 1 == course.len() {
                        "minecraft:gold_block"
                    } else {
                        "minecraft:iron_block"
                    };
                    floor(min, max, block);
                }
            }
        }
        let entry = values
            .markers
            .get(if self.has_teams() { "red" } else { "spawn" })
            .map_or([0, 64, 0], |marker| area(marker).0);
        Platform {
            blocks,
            metadata,
            spawn: entry,
        }
    }

    /// The strings the component reads, taken from the saved definition, its
    /// kits and the markers of its map revision. A missing marker is reported
    /// at the field of the definition that names it.
    pub(super) fn guest_settings(
        self,
        game: &Game,
        kits: &BTreeMap<String, String>,
        map: &MapMetadata,
    ) -> Result<BTreeMap<String, String>, Issue> {
        let mut settings = BTreeMap::new();
        for (name, value) in game
            .typed_settings()
            .map_err(|p| Issue::new(p.path, p.message))?
        {
            if let atoll_kraken::builtin::SettingValue::Integer(value) = value {
                settings.insert(name, value.to_string());
            }
        }
        let start = |id: &str| -> Result<[f64; 3], Issue> {
            if !game.map.spawns.contains_key(id) {
                return Err(Issue::new("/map/spawns", format!("declare the spawn {id}")));
            }
            map.spawns
                .get(id)
                .map(|spawn| spawn.position.xyz)
                .ok_or_else(|| {
                    Issue::new(
                        format!("/map/spawns/{id}"),
                        "missing spawn in the pinned map",
                    )
                })
        };
        let region = |id: &str| -> Result<([i32; 3], [i32; 3]), Issue> {
            let listed = game.map.regions.iter().position(|r| r == id);
            let path = listed.map_or("/map/regions".into(), |i| format!("/map/regions/{i}"));
            match map.regions.get(id).map(|region| &region.shape) {
                Some(RegionShape::Cuboid { bounds }) if listed.is_some() => {
                    Ok((bounds.min, bounds.max))
                }
                Some(RegionShape::Polygon { .. }) => Err(Issue::new(path, "mark a box")),
                _ => Err(Issue::new(path, format!("the game needs the region {id}"))),
            }
        };
        let triple = |[x, y, z]: [f64; 3]| format!("{x} {y} {z}");
        // A zone of blocks ends at the far side of its last block.
        let block_box = |(min, max): ([i32; 3], [i32; 3])| {
            format!(
                "{} {} {} {} {} {}",
                min[0],
                min[1],
                min[2],
                max[0] + 1,
                max[1] + 1,
                max[2] + 1
            )
        };
        if self.has_teams() {
            for team in TEAMS {
                settings.insert(format!("base.{team}"), triple(start(&format!("{team}_1"))?));
                let kit = kits
                    .get(team)
                    .ok_or_else(|| Issue::new(format!("/settings/kit_{team}"), "select a kit"))?;
                settings.insert(format!("kit.{team}"), kit.clone());
            }
        }
        match self {
            Self::GhostHouse => ghost::settings(&mut settings, game, kits, map)?,
            Self::Capture => {
                settings.insert("zone".into(), block_box(region("hill")?));
            }
            Self::Ring => {
                let ring = region("ring")?;
                settings.insert("floor".into(), (ring.0[1] - 2).to_string());
                settings.insert("ring".into(), block_box(ring));
                settings.insert("spectate".into(), triple(start("spectate")?));
            }
            Self::Parkour => {
                settings.insert("spawn".into(), triple(start("spawn_1")?));
                let begin = region("start")?;
                let finish = region("finish")?;
                let mut lowest = begin.0[1].min(finish.0[1]);
                for n in 1.. {
                    let id = format!("checkpoint_{n}");
                    if !game.map.regions.contains(&id) {
                        break;
                    }
                    let zone = region(&id)?;
                    lowest = lowest.min(zone.0[1]);
                    settings.insert(format!("checkpoint.{n}"), block_box(zone));
                }
                settings.insert("start".into(), block_box(begin));
                settings.insert("finish".into(), block_box(finish));
                settings.insert("fall_y".into(), (lowest - 3).to_string());
            }
        }
        Ok(settings)
    }

    /// Plan the walk on the same saved blocks as the match.
    pub(super) fn scenario_for(
        self,
        settings: &BTreeMap<String, String>,
        seed: u64,
        map: &super::definition::BotMap,
    ) -> Result<Scenario, Issue> {
        let number = |name: &str, default: u32| {
            settings
                .get(name)
                .and_then(|value| value.parse::<u32>().ok())
                .unwrap_or(default)
        };
        let place = |setting: &str| Place {
            setting: setting.into(),
            offset: [0.0; 3],
        };
        let all = |act| Step { told: None, act };
        let team = |name: &str, act| Step {
            told: Some(format!("team {name}")),
            act,
        };
        Ok(match self {
            Self::GhostHouse => {
                let blocks = map
                    .blocks
                    .as_ref()
                    .ok_or_else(|| Issue::new("/map", "The saved terrain is missing."))?;
                return ghost::on_map(settings, seed, &map.metadata, |at| blocks.get(&at));
            }
            Self::Capture => Scenario {
                players: 2,
                steps: vec![
                    all(Act::Hear {
                        text: "team ".into(),
                    }),
                    team("red", Act::Walk { to: place("zone") }),
                    all(Act::Hear {
                        text: "red wins".into(),
                    }),
                ],
                expect: Expect::Winner {
                    name: Some("red".into()),
                },
                failure: Vec::new(),
            },
            Self::Ring => {
                let mut steps = Vec::new();
                for round in 1..=number("rounds", 3) / 2 + 1 {
                    steps.push(all(Act::Hear {
                        text: format!("round {round}: go"),
                    }));
                    // One block past the far side of the ring.
                    let side = settings
                        .get("ring")
                        .and_then(|spec| {
                            let mut corners = spec.split(' ').filter_map(|v| v.parse::<f64>().ok());
                            Some((corners.next()?, corners.nth(2)?))
                        })
                        .map_or(16.0, |(min, max)| (max - min) / 2.0 + 1.5);
                    steps.push(team(
                        "blue",
                        Act::Walk {
                            to: Place {
                                setting: "ring".into(),
                                offset: [side, 0.0, 0.0],
                            },
                        },
                    ));
                    steps.push(all(Act::Hear {
                        text: format!("red wins round {round}"),
                    }));
                }
                Scenario {
                    players: 2,
                    steps,
                    expect: Expect::Winner {
                        name: Some("red".into()),
                    },
                    failure: Vec::new(),
                }
            }
            Self::Parkour => {
                let checkpoints = (1..)
                    .take_while(|n| settings.contains_key(&format!("checkpoint.{n}")))
                    .count();
                let mut steps = vec![all(Act::Hear {
                    text: "go when ready".into(),
                })];
                for run in 0..number("runs", 1) {
                    if run > 0 {
                        steps.push(all(Act::Walk { to: place("spawn") }));
                    }
                    for n in 1..=checkpoints {
                        steps.push(all(Act::Walk {
                            to: place(&format!("checkpoint.{n}")),
                        }));
                        steps.push(all(Act::Hear {
                            text: format!("checkpoint {n} at"),
                        }));
                    }
                    steps.push(all(Act::Walk {
                        to: place("finish"),
                    }));
                    steps.push(all(Act::Hear {
                        text: "finished in".into(),
                    }));
                }
                Scenario {
                    players: 1,
                    steps,
                    expect: Expect::Winner { name: None },
                    // Straight off the course, where the fall is noticed.
                    failure: vec![
                        all(Act::Hear {
                            text: "go when ready".into(),
                        }),
                        // A run counts once the start zone has seen the player.
                        all(Act::Wait { ticks: 5 }),
                        all(Act::Walk {
                            to: Place {
                                setting: "start".into(),
                                offset: [0.0, -8.0, 12.0],
                            },
                        }),
                        all(Act::Hear {
                            text: "back to checkpoint 0".into(),
                        }),
                    ],
                }
            }
        })
    }
}

/// The number of `checkpoint_<n>`.
fn checkpoint(name: &str) -> Option<usize> {
    name.strip_prefix("checkpoint_")?
        .parse()
        .ok()
        .filter(|n| *n > 0)
}

/// Start, checkpoints in order, finish.
fn course(values: &Values) -> Vec<&Marker> {
    let mut course: Vec<&Marker> = values.markers.get("start").into_iter().collect();
    course.extend((1..).map_while(|n| values.markers.get(&format!("checkpoint_{n}"))));
    course.extend(values.markers.get("finish"));
    course
}

/// Player seats of the whole game.
pub(super) fn seats(values: &Values) -> u32 {
    if values.teams.is_empty() {
        values.players.unwrap_or(1)
    } else {
        values.teams.values().sum()
    }
}

/// Start positions beside each other, each in its own block.
fn starts(at: [f64; 3], count: u32) -> Vec<[f64; 3]> {
    (0..count)
        .map(|i| [at[0] + f64::from(i % 4), at[1], at[2] + f64::from(i / 4)])
        .collect()
}

fn spawn(at: [f64; 3], purpose: &str, team: Option<String>) -> Spawn {
    Spawn {
        position: position(at),
        yaw: 0.0,
        pitch: 0.0,
        purpose: purpose.into(),
        team,
    }
}

/// Block corners of a marker.
fn area(marker: &Marker) -> ([i32; 3], [i32; 3]) {
    match marker {
        Marker::Point { at } => {
            let block = at.map(|v| v.floor() as i32);
            (block, block)
        }
        Marker::Zone { min, max } => (*min, *max),
    }
}

/// Where a player stands in the middle of a marker.
fn stand(marker: &Marker) -> [f64; 3] {
    match marker {
        Marker::Point { at } => *at,
        Marker::Zone { min, max } => [
            f64::midpoint(f64::from(min[0]), f64::from(max[0] + 1)),
            f64::from(min[1]),
            f64::midpoint(f64::from(min[2]), f64::from(max[2] + 1)),
        ],
    }
}

fn capital(name: &str) -> String {
    let mut chars = name.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

fn check_kit(path: &str, kit: &[KitItem], issues: &mut Vec<Issue>) {
    if !(1..=16).contains(&kit.len()) {
        issues.push(Issue::new(path, "give a kit 1 to 16 stacks"));
    }
    let mut slots = BTreeSet::new();
    for (i, stack) in kit.iter().enumerate() {
        let vanilla = stack.item.strip_prefix("minecraft:").is_some_and(|name| {
            !name.is_empty()
                && name.len() <= 64
                && name
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        });
        if !vanilla && stack.item.parse::<atoll_types::ContentId>().is_err() {
            issues.push(Issue::new(
                format!("{path}/{i}/item"),
                "name a vanilla item such as minecraft:iron_sword or a released item ID (cnt_…)",
            ));
        }
        if !(1..=99).contains(&stack.quantity) {
            issues.push(Issue::new(
                format!("{path}/{i}/quantity"),
                "use a stack of 1 to 99 items",
            ));
        }
        if stack.slot > 40 || !slots.insert(stack.slot) {
            issues.push(Issue::new(
                format!("{path}/{i}/slot"),
                "choose a free slot from 0 to 40",
            ));
        }
        if stack.slot > 35 && stack.quantity != 1 {
            issues.push(Issue::new(format!("{path}/{i}/quantity"), "equip one item"));
        }
    }
}

fn inside(zone: ([i32; 3], [i32; 3]), at: [f64; 3]) -> bool {
    (0..3).all(|i| f64::from(zone.0[i]) <= at[i] && at[i] < f64::from(zone.1[i] + 1))
}

fn check_markers(template: Template, values: &Values, issues: &mut Vec<Issue>) {
    let before = issues.len();
    let mut low = [i32::MAX; 2];
    let mut high = [i32::MIN; 2];
    for (name, marker) in &values.markers {
        let path = format!("/values/markers/{name}");
        if let Marker::Point { at } = marker
            && at.iter().any(|v| !v.is_finite() || v.abs() > 1_000.0)
        {
            issues.push(Issue::new(path, "use finite coordinates near the origin"));
            continue;
        }
        let (min, max) = area(marker);
        if (0..3).any(|i| min[i] > max[i]) {
            issues.push(Issue::new(path, "put the lowest corner first"));
        } else if min[1] < HEIGHT.0 || max[1] > HEIGHT.1 {
            issues.push(Issue::new(path, "stay between heights 1 and 200"));
        } else if [min[0], min[2], max[0], max[2]]
            .iter()
            .any(|v| !(-REACH..=REACH).contains(v))
        {
            issues.push(Issue::new(path, "stay within 100 blocks of the origin"));
        }
        for (side, axis) in [0, 2].into_iter().enumerate() {
            low[side] = low[side].min(min[axis]);
            high[side] = high[side].max(max[axis]);
        }
    }
    if issues.len() > before {
        return;
    }
    if (0..2).any(|side| high[side] - low[side] > SPAN) {
        issues.push(Issue::new(
            "/values/markers",
            "keep all markers within 160 blocks of each other",
        ));
        return;
    }
    let numbered = values
        .markers
        .keys()
        .filter_map(|name| checkpoint(name))
        .collect::<BTreeSet<_>>();
    if numbered.len() > MAX_CHECKPOINTS || numbered.iter().copied().ne(1..=numbered.len()) {
        issues.push(Issue::new(
            "/values/markers",
            "number at most 16 checkpoints from checkpoint_1 without gaps",
        ));
    }
    let zone = |name: &str| values.markers.get(name).map(area);
    let at = |name: &str, count: u32| match values.markers.get(name) {
        Some(Marker::Point { at }) => starts(*at, count),
        _ => Vec::new(),
    };
    let bases: Vec<(&String, Vec<[f64; 3]>)> = values
        .teams
        .iter()
        .map(|(team, seats)| (team, at(team, *seats)))
        .collect();
    match template {
        Template::GhostHouse => return,
        Template::Capture => {
            let hill = zone("hill");
            let floor = values.markers.values().map(|m| area(m).0[1]).min();
            for (team, starts) in &bases {
                let path = format!("/values/markers/{team}");
                if starts
                    .iter()
                    .any(|start| hill.is_some_and(|hill| inside(hill, *start)))
                {
                    issues.push(Issue::new(path, "start this team outside the hill"));
                } else if starts.iter().any(|s| Some(s[1].floor() as i32) != floor) {
                    issues.push(Issue::new(path, "put bases and hill on one height"));
                }
            }
            if hill.map(|hill| hill.0[1]) != floor {
                issues.push(Issue::new(
                    "/values/markers/hill",
                    "put bases and hill on one height",
                ));
            }
        }
        Template::Ring => {
            let Some(ring) = zone("ring") else { return };
            for (team, starts) in &bases {
                if starts
                    .iter()
                    .any(|s| !inside(ring, *s) || s[1].floor() as i32 != ring.0[1])
                {
                    issues.push(Issue::new(
                        format!("/values/markers/{team}"),
                        "start every player of this team on the floor of the ring",
                    ));
                }
            }
            if at("spectate", 1)
                .iter()
                .any(|s| s[1].floor() as i32 <= ring.1[1] + 2)
            {
                issues.push(Issue::new(
                    "/values/markers/spectate",
                    "put the spectators at least three blocks above the ring",
                ));
            }
        }
        Template::Parkour => {
            let Some(start) = zone("start") else { return };
            if at("spawn", seats(values))
                .iter()
                .any(|s| !inside(start, *s) || s[1].floor() as i32 != start.0[1])
            {
                issues.push(Issue::new(
                    "/values/markers/spawn",
                    "leave room for every player on the floor of the start zone",
                ));
            }
        }
    }
    if let [(_, one), (_, other)] = bases.as_slice()
        && one
            .iter()
            .any(|a| other.iter().any(|b| a.map(f64::floor) == b.map(f64::floor)))
    {
        issues.push(Issue::new(
            "/values/markers/red",
            "start the teams in different places",
        ));
    }
}

/// Convert an SDK inventory index to the matching fixed Kraken slot.
pub(super) fn kit_slot(index: u8) -> KitSlot {
    match index {
        36 => KitSlot::Equipment(EquipmentSlot::Feet),
        37 => KitSlot::Equipment(EquipmentSlot::Legs),
        38 => KitSlot::Equipment(EquipmentSlot::Chest),
        39 => KitSlot::Equipment(EquipmentSlot::Head),
        40 => KitSlot::Equipment(EquipmentSlot::OffHand),
        _ => KitSlot::Inventory(index),
    }
}

pub(super) fn kit_spec(
    kit: &Kit,
    mut material: impl FnMut(usize) -> Option<String>,
) -> Result<String, Issue> {
    let mut parts = Vec::new();
    for (i, entry) in kit.entries.iter().enumerate() {
        let slot = (0..=40)
            .find(|&slot| kit_slot(slot) == entry.slot)
            .ok_or_else(|| {
                Issue::new(
                    format!("/entries/{i}/slot"),
                    "choose an inventory or player equipment slot",
                )
            })?;
        let item = material(i).ok_or_else(|| {
            Issue::new(format!("/entries/{i}/item"), "select an item of this draft")
        })?;
        if item.starts_with("cnt_") {
            let count = if entry.quantity == 1 {
                String::new()
            } else {
                format!("*{}", entry.quantity)
            };
            parts.push(format!("{}={item}{count}@{slot}", entry.id.into_ulid()));
        } else {
            parts.push(format!("e{}={item}*{}@{slot}", i + 1, entry.quantity));
        }
    }
    let spec = parts.join(", ");
    if spec.len() > 1024 {
        return Err(Issue::new(
            "/entries",
            "use fewer stacks so this kit fits in a game setting",
        ));
    }
    Ok(spec)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn earlier_ghost_house_numbers_load_but_cannot_replace_the_rules() {
        let saved: Values = serde_json::from_value(serde_json::json!({
            "players": 16,
            "numbers": {"hunt_minutes": 6, "arrows": 2, "keys": 1, "quota": 80}
        }))
        .unwrap();
        let issues = Template::GhostHouse.resolve(&saved).unwrap_err();
        assert_eq!(issues.len(), 1);
        assert_eq!(issues[0].message, ghost::EARLIER);
        assert_eq!(saved.numbers["keys"], 1);
    }
}
