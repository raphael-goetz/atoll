//! Versioned game contracts and immutable inputs for one match.

mod map;
mod settings;
#[cfg(test)]
#[cfg(not(target_arch = "wasm32"))]
mod tests;

use std::collections::{BTreeMap, BTreeSet};

use atoll_content::AssetHash;
use atoll_types::ContentId;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{
    Problem,
    validation::{Targets, decode, escape, name},
};
use crate::{Dependency, RevisionRef};

pub use map::*;
pub use settings::*;

/// Game definition family.
pub const GAME: &str = "atoll.game";
/// New games use literal schema IDs, including IDs defined by the network.
pub const GAME_VERSION: u32 = 2;

/// Interpret the short resource names of a v1 game without changing any
/// bytes in its signed-off revision. Only a new edit stores the expanded IDs.
pub fn game_payload(
    version: u32,
    payload: &serde_json::Value,
) -> std::borrow::Cow<'_, serde_json::Value> {
    use serde_json::Value;

    if version != 1 {
        return std::borrow::Cow::Borrowed(payload);
    }
    fn qualify(value: Option<&mut Value>) {
        let Some(Value::String(name)) = value else {
            return;
        };
        // Frozen v1 spellings. A v2 part can own a literal ID such as "kit".
        let schema = match name.as_str() {
            "kit" => super::KIT,
            "reward" => super::REWARD,
            "message" => super::MESSAGE,
            "item" => super::ITEM,
            "block" => super::BLOCK,
            "menu" => super::MENU,
            "npc" => super::NPC,
            "font" => super::FONT,
            "hud" => super::HUD,
            "sidebar" => super::SIDEBAR,
            "tab_list" => super::TAB_LIST,
            "sound" => super::SOUND,
            "mob" => super::MOB,
            "scene" => super::SCENE,
            _ => return,
        };
        *name = schema.into();
    }
    let mut game = payload.clone();
    if let Some(Value::Object(settings)) = game.get_mut("settings_schema") {
        for setting in settings.values_mut() {
            if setting["kind"] == "reference" {
                qualify(setting.get_mut("target"));
            }
        }
    }
    if let Some(Value::Array(dependencies)) = game.get_mut("dependencies") {
        for dependency in dependencies {
            qualify(dependency.get_mut("kind"));
        }
    }
    std::borrow::Cow::Owned(game)
}

/// Inclusive roster or team bounds. Spectators do not occupy player seats.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PlayerBounds {
    /// Minimum needed to start.
    #[schemars(range(min = 1))]
    pub min: u32,
    /// Maximum supported at once.
    #[schemars(range(min = 1))]
    pub max: u32,
}

impl PlayerBounds {
    fn validate(self, path: &str) -> Result<(), Problem> {
        if self.min == 0 {
            return Err(Problem::new(
                format!("{path}/min"),
                "require at least one player",
            ));
        }
        if self.min > self.max {
            return Err(Problem::new(
                format!("{path}/max"),
                "maximum must cover the minimum",
            ));
        }
        Ok(())
    }
}

/// A dependency whose schema is part of the guest's contract.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GameDependency {
    /// Permanent content identity, resolved in the same release.
    pub id: ContentId,
    /// Full target schema ID, such as `atoll.kit` or `league.prize`.
    pub kind: String,
}

impl GameDependency {
    fn edge(&self, path: String) -> Dependency {
        Dependency {
            path,
            id: self.id,
            schema: self.kind.clone(),
        }
    }
}

/// One outcome of a weighted item draw.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LootEntry {
    /// Custom item identity.
    pub item: ContentId,
    /// Relative integer weight. The sum must fit in a u32.
    #[schemars(range(min = 1))]
    pub weight: u32,
}

/// The guest's editable contract. References resolve in a single frozen graph.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Game {
    /// Exact WASM component bytes expected by the map's release profile.
    pub component: AssetHash,
    /// Pinned resource pack, absent for a vanilla profile.
    pub pack: Option<AssetHash>,
    /// Individual model revisions used by this game.
    #[serde(default)]
    #[schemars(length(max = 256))]
    pub models: Vec<AssetHash>,
    /// One immutable Kraken map revision and required map-local IDs.
    pub map: GameMap,
    /// Total participating players.
    pub players: PlayerBounds,
    /// Per-team occupancy, empty for games without teams.
    #[serde(default)]
    #[schemars(extend("maxProperties" = 64))]
    pub teams: BTreeMap<String, PlayerBounds>,
    /// Initial phase key.
    pub initial_phase: String,
    /// Phase key to permitted successors. An empty list finishes the game.
    #[schemars(extend("minProperties" = 1, "maxProperties" = 128))]
    pub phases: BTreeMap<String, Vec<String>>,
    /// Declared external event names for registered actions.
    #[serde(default)]
    #[schemars(length(max = 64))]
    pub events: Vec<String>,
    /// The schema from which the editor and typed settings are generated.
    #[schemars(extend("maxProperties" = 128))]
    pub settings_schema: BTreeMap<String, Setting>,
    /// Overrides keyed by field name.
    #[serde(default)]
    pub settings: BTreeMap<String, SettingInput>,
    /// Additional resources used independently of editable settings.
    #[serde(default)]
    #[schemars(length(max = 256))]
    pub dependencies: Vec<GameDependency>,
    /// Named, nonempty distributions over custom items.
    #[serde(default)]
    #[schemars(extend("maxProperties" = 64))]
    pub loot_tables: BTreeMap<String, Vec<LootEntry>>,
}

fn check_name(value: &str, path: &str) -> Result<(), Problem> {
    if !name(value) {
        return Err(Problem::new(path, "use a lowercase local identifier"));
    }
    Ok(())
}

fn distinct(values: &[String], path: &str) -> Result<(), Problem> {
    let mut seen = BTreeSet::new();
    for (i, value) in values.iter().enumerate() {
        let field = format!("{path}/{i}");
        check_name(value, &field)?;
        if !seen.insert(value) {
            return Err(Problem::new(field, "remove the duplicate identifier"));
        }
    }
    Ok(())
}

impl Game {
    /// Does this game explicitly declare the event?
    pub fn has_event(&self, name: &str) -> bool {
        self.events.iter().any(|event| event == name)
    }

    fn check_phases(&self) -> Result<(), Problem> {
        if !self.phases.contains_key(&self.initial_phase) {
            return Err(Problem::new("/initial_phase", "select a declared phase"));
        }
        let mut reverse = BTreeMap::<&str, Vec<&str>>::new();
        let mut terminals = Vec::new();
        for (phase, successors) in &self.phases {
            let path = format!("/phases/{}", escape(phase));
            check_name(phase, &path)?;
            distinct(successors, &path)?;
            if successors.is_empty() {
                terminals.push(phase.as_str());
            }
            for (i, target) in successors.iter().enumerate() {
                if !self.phases.contains_key(target) {
                    return Err(Problem::new(
                        format!("{path}/{i}"),
                        "select a declared phase",
                    ));
                }
                reverse.entry(target).or_default().push(phase);
            }
        }
        let mut active = vec![self.initial_phase.as_str()];
        let mut reachable = BTreeSet::new();
        while let Some(phase) = active.pop() {
            if reachable.insert(phase) {
                active.extend(self.phases[phase].iter().map(String::as_str));
            }
        }
        let mut can_finish = BTreeSet::new();
        while let Some(phase) = terminals.pop() {
            if can_finish.insert(phase) {
                terminals.extend(reverse.remove(phase).unwrap_or_default());
            }
        }
        for phase in self.phases.keys() {
            let path = format!("/phases/{}", escape(phase));
            if !reachable.contains(phase.as_str()) {
                return Err(Problem::new(
                    path,
                    "phase is unreachable from the initial phase",
                ));
            }
            if !can_finish.contains(phase.as_str()) {
                return Err(Problem::new(path, "provide a path to a terminal phase"));
            }
        }
        Ok(())
    }

    /// Check local invariants and extract every typed Kraken edge.
    pub fn validate(&self) -> Result<Vec<Dependency>, Problem> {
        self.check_phases()?;
        distinct(&self.events, "/events")?;
        self.players.validate("/players")?;
        let mut minimum = 0u64;
        let mut maximum = 0u64;
        for (team, bounds) in &self.teams {
            let path = format!("/teams/{}", escape(team));
            check_name(team, &path)?;
            bounds.validate(&path)?;
            if bounds.max > self.players.max {
                return Err(Problem::new(
                    format!("{path}/max"),
                    "a team cannot exceed the player limit",
                ));
            }
            minimum += u64::from(bounds.min);
            maximum += u64::from(bounds.max);
        }
        if !self.teams.is_empty()
            && (minimum > u64::from(self.players.min) || maximum < u64::from(self.players.max))
        {
            return Err(Problem::new(
                "/teams",
                "team sizes must fit every allowed roster",
            ));
        }
        self.map.validate(&self.teams)?;
        let mut edges = vec![Dependency {
            id: self.map.id,
            path: "/map/id".into(),
            schema: MAP.into(),
        }];
        self.resolve_settings(&mut edges)?;
        for (i, dep) in self.dependencies.iter().enumerate() {
            if !crate::schema::valid_id(&dep.kind) {
                return Err(Problem::new(
                    format!("/dependencies/{i}/kind"),
                    "name the target schema",
                ));
            }
            edges.push(dep.edge(format!("/dependencies/{i}/id")));
        }
        for (table, entries) in &self.loot_tables {
            let path = format!("/loot_tables/{}", escape(table));
            check_name(table, &path)?;
            if !(1..=256).contains(&entries.len()) {
                return Err(Problem::new(path, "supply 1 to 256 weighted items"));
            }
            let mut total = 0u32;
            for (i, entry) in entries.iter().enumerate() {
                total = total
                    .checked_add(entry.weight)
                    .filter(|_| entry.weight > 0)
                    .ok_or_else(|| {
                        Problem::new(
                            format!("{path}/{i}/weight"),
                            "use positive weights totaling at most 4294967295",
                        )
                    })?;
                edges.push(Dependency {
                    id: entry.item,
                    path: format!("{path}/{i}/item"),
                    schema: super::ITEM.into(),
                });
            }
        }
        Ok(edges)
    }

    /// Check map constraints against the actual pinned revision after graph resolution.
    pub fn check_resolved(&self, targets: &Targets) -> Result<(), Problem> {
        self.resolved_map(targets).map(|_| ())
    }

    fn resolved_map(&self, targets: &Targets) -> Result<Map, Problem> {
        let target = targets
            .get(&self.map.id)
            .filter(|t| t.schema == MAP && t.schema_version == 1)
            .ok_or_else(|| Problem::new("/map/id", "select a live v1 map"))?;
        if target.revision != self.map.revision {
            return Err(Problem::new(
                "/map/revision",
                "select the exact map revision in the release",
            ));
        }
        let map: Map = decode(&target.payload)
            .map_err(|_| Problem::new("/map/id", "select a valid map projection"))?;
        map.check_game(self)?;
        Ok(map)
    }
}

/// Copy these values into match state before admitting anyone. No field follows
/// a mutable head. The game pin comes from the manifest to avoid a self-edge.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MatchPins {
    /// Exact game component bytes.
    pub component: AssetHash,
    /// Immutable game definition.
    pub game: RevisionRef,
    /// Kraken projection pin.
    pub map: RevisionRef,
    /// Immutable world manifest.
    pub manifest: AssetHash,
    /// Equipment definitions.
    pub kits: BTreeMap<ContentId, u64>,
    /// Localized message bundles.
    pub translations: BTreeMap<ContentId, u64>,
    /// Pinned model bytes.
    pub models: Vec<AssetHash>,
    /// Compiled pack if the release uses one.
    pub pack: Option<AssetHash>,
    /// Other game dependencies, including weighted loot.
    pub dependencies: BTreeMap<ContentId, u64>,
}

impl MatchPins {
    /// Resolve directly from one validated release view, including the game's
    /// own pin. Reuse this value for late spectators and reconnects.
    pub fn resolve(id: ContentId, targets: &Targets) -> Result<Self, Problem> {
        let row = targets
            .get(&id)
            .filter(|t| t.schema == GAME && t.revision > 0)
            .ok_or_else(|| Problem::new("/game", "select a released game"))?;
        let game: Game = decode(&game_payload(row.schema_version, &row.payload))?;
        let map = game.resolved_map(targets)?;
        Self::collect(
            RevisionRef {
                id,
                revision: row.revision,
            },
            &game,
            &map,
            |edge| {
                targets
                    .get(&edge.id)
                    .filter(|t| t.matches(&edge.schema))
                    .map(|t| t.revision)
            },
        )
    }

    pub(super) fn collect(
        pin: RevisionRef,
        game: &Game,
        map: &Map,
        revision: impl Fn(&Dependency) -> Option<u64>,
    ) -> Result<Self, Problem> {
        let mut pins = Self {
            component: game.component.clone(),
            game: pin,
            map: RevisionRef {
                id: game.map.id,
                revision: game.map.revision,
            },
            manifest: map.manifest.clone(),
            kits: BTreeMap::new(),
            translations: BTreeMap::new(),
            models: game.models.clone(),
            pack: game.pack.clone(),
            dependencies: BTreeMap::new(),
        };
        for edge in game.validate()? {
            let revision = revision(&edge)
                .filter(|&v| v > 0 && (edge.id != game.map.id || v == game.map.revision))
                .ok_or_else(|| Problem::new(edge.path, "missing or incompatible release pin"))?;
            let group = match edge.schema.as_str() {
                super::KIT => &mut pins.kits,
                super::MESSAGE => &mut pins.translations,
                MAP if edge.id == game.map.id => continue,
                _ => &mut pins.dependencies,
            };
            group.insert(edge.id, revision);
        }
        Ok(pins)
    }
}
