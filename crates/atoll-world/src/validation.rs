//! Shared, engine-independent checks for Studio, frozen submissions and release.

use std::collections::{BTreeMap, BTreeSet};

use atoll_store::{BlobId, Storage};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    DATA_VERSION, Dependencies, GAME_VERSION, GameField, GameFields, MapMetadata, MapStore, Result,
    Target, WorldError,
    chunk::{ChunkData, ChunkKind},
    invalid,
    metadata::escape,
};

/// Bump whenever the interpretation of a passing report changes.
pub const MAP_SUITE_VERSION: &str = "map-release-v2";

/// All non-manifest inputs to a reproducible map check. Supply the inventory
/// and game contract of the intended runtime, including its immutable binaries.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ValidationProfile {
    /// Runtime binary in the object pool.
    #[schemars(with = "String", regex(pattern = "^[0-9a-f]{64}$"))]
    pub runtime_digest: BlobId,
    /// Optional game component in the object pool.
    #[schemars(with = "Option<String>", regex(pattern = "^[0-9a-f]{64}$"))]
    pub game: Option<BlobId>,
    /// Runtime format, capabilities, content bindings and required terrain.
    pub target: Target,
    /// Version of the checks used to produce evidence.
    pub suite_version: String,
    /// Reproducibility seed bound to the report even for deterministic checks.
    pub seed: u64,
    /// Additional game-specific metadata constraints.
    #[serde(default)]
    pub rules: GameRules,
}

/// Game contract expressed in stable map-local IDs. Omitted constraints are
/// open. All references and physical spawn locations are checked regardless.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct GameRules {
    /// If supplied, require these exact team IDs and capacities.
    pub teams: Option<BTreeMap<String, u32>>,
    /// Required spawns and their expected owners. Null means neutral.
    pub spawn_teams: BTreeMap<String, Option<String>>,
    /// Additional required roles, for example spectator.
    pub required_purposes: BTreeSet<String>,
    /// Required top-level typed parameters.
    pub fields: BTreeMap<String, FieldKind>,
    /// Required objectives, indexed by objective ID.
    pub objectives: BTreeMap<String, ObjectiveRule>,
}

/// Rules for a specific objective in the game contract.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ObjectiveRule {
    /// Game-specific objective kind.
    pub kind: String,
    /// Expected owner, or null for a neutral objective.
    pub team: Option<String>,
    /// Required typed parameters.
    #[serde(default)]
    pub fields: BTreeMap<String, FieldKind>,
}

/// Type tag of a required [GameField].
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FieldKind {
    /// Switch.
    Boolean,
    /// Exact count.
    Integer,
    /// Finite scalar.
    Number,
    /// Literal text.
    Text,
    /// Spawn reference.
    Spawn,
    /// Team reference.
    Team,
    /// Region reference.
    Region,
    /// Objective reference.
    Objective,
    /// Route reference.
    Path,
    /// Marker reference.
    Marker,
    /// Display reference.
    Placement,
}

impl GameField {
    /// Return the schema tag without exposing the parameter value.
    pub fn kind(&self) -> FieldKind {
        match self {
            Self::Boolean(_) => FieldKind::Boolean,
            Self::Integer(_) => FieldKind::Integer,
            Self::Number(_) => FieldKind::Number,
            Self::Text(_) => FieldKind::Text,
            Self::Spawn(_) => FieldKind::Spawn,
            Self::Team(_) => FieldKind::Team,
            Self::Region(_) => FieldKind::Region,
            Self::Objective(_) => FieldKind::Objective,
            Self::Path(_) => FieldKind::Path,
            Self::Marker(_) => FieldKind::Marker,
            Self::Placement(_) => FieldKind::Placement,
        }
    }
}

fn check_fields(
    path: &str,
    values: &GameFields,
    required: &BTreeMap<String, FieldKind>,
) -> Result<()> {
    for (key, &kind) in required {
        if values.get(key).map(GameField::kind) != Some(kind) {
            return Err(invalid(
                format!("{path}/{}", escape(key)),
                "missing or incorrectly typed game field",
            ));
        }
    }
    Ok(())
}

impl ValidationProfile {
    /// The pinned Java release with no pack, game component or custom assets.
    pub fn vanilla(runtime_digest: BlobId) -> Self {
        Self {
            runtime_digest,
            game: None,
            target: Target {
                game_version: GAME_VERSION.into(),
                data_version: DATA_VERSION,
                dependencies: Dependencies::default(),
                placements: BTreeMap::new(),
                required: BTreeSet::new(),
            },
            suite_version: MAP_SUITE_VERSION.into(),
            seed: 0,
            rules: GameRules::default(),
        }
    }

    /// Check the document and game contract before saving. Use
    /// [MapStore::validate_release] for terrain and binary verification.
    pub fn check_metadata(&self, map: &MapMetadata) -> Result<()> {
        map.validate()?;
        if map.players.min == 0 {
            return Err(invalid(
                "/players/min",
                "a playable map requires at least one player",
            ));
        }
        let rules = &self.rules;
        check_fields("/fields", &map.fields, &rules.fields)?;
        for (id, rule) in &rules.objectives {
            let path = format!("/objectives/{}", escape(id));
            let objective = map
                .objectives
                .get(id)
                .ok_or_else(|| invalid(&path, "missing required objective"))?;
            if objective.kind != rule.kind || objective.team != rule.team {
                return Err(invalid(
                    path,
                    "objective kind or team differs from game contract",
                ));
            }
            check_fields(&format!("{path}/fields"), &objective.fields, &rule.fields)?;
        }
        for (id, owner) in &rules.spawn_teams {
            if map.spawns.get(id).map(|s| &s.team) != Some(owner) {
                return Err(invalid(
                    format!("/spawns/{}/team", escape(id)),
                    "missing spawn or incorrect team",
                ));
            }
        }
        for purpose in &rules.required_purposes {
            if !map.spawns.values().any(|spawn| &spawn.purpose == purpose) {
                return Err(invalid(
                    format!("/rules/required_purposes/{}", escape(purpose)),
                    "missing required spawn role",
                ));
            }
        }
        if let Some(teams) = &rules.teams
            && !teams
                .iter()
                .eq(map.teams.iter().map(|(id, t)| (id, &t.capacity)))
        {
            return Err(invalid("/teams", "team layout differs from game contract"));
        }
        if !map.teams.is_empty()
            && (map.teams.len() > map.players.max as usize
                || map
                    .teams
                    .values()
                    .map(|t| u64::from(t.capacity))
                    .sum::<u64>()
                    < u64::from(map.players.max))
        {
            return Err(invalid(
                "/teams",
                "team capacities cannot accommodate the roster",
            ));
        }
        let mut seats = BTreeMap::new();
        let mut occupied = BTreeSet::new();
        for (id, spawn) in &map.spawns {
            let xyz = spawn.position.xyz;
            if xyz
                .iter()
                .any(|n| n.floor() <= f64::from(i32::MIN) || n.floor() > f64::from(i32::MAX - 2))
            {
                return Err(invalid(
                    format!("/spawns/{}/position/xyz", escape(id)),
                    "spawn outside block coordinate range",
                ));
            }
            if matches!(spawn.purpose.as_str(), "start" | "player") {
                let block = xyz.map(|n| n.floor() as i32);
                if !occupied.insert((&spawn.position.dimension, block)) {
                    return Err(invalid(
                        format!("/spawns/{}/position/xyz", escape(id)),
                        "two player starts share a block",
                    ));
                }
                *seats.entry(spawn.team.as_deref()).or_insert(0usize) += 1;
            }
        }
        if map.teams.is_empty()
            && seats.get(&None).copied().unwrap_or_default() < map.players.max as usize
        {
            return Err(invalid(
                "/spawns",
                "not enough player starts for the maximum roster",
            ));
        }
        for (id, team) in &map.teams {
            if seats.get(&Some(id.as_str())).copied().unwrap_or_default() < team.capacity as usize {
                return Err(invalid(
                    format!("/teams/{}/capacity", escape(id)),
                    "not enough player starts for this team",
                ));
            }
        }
        Ok(())
    }
}

// Keep only the test points in memory. Decode each required chunk once, even
// when many spawns share a chunk or one player's hitbox straddles a border.
struct Column<'a> {
    spawn: &'a str,
    x: i32,
    z: i32,
    feet: i32,
    head: i32,
}

/// A saved world checked once for a game's plan or apply. The collection
/// fence belongs to the store that verified the immutable graph.
#[derive(Debug)]
pub struct GameArena {
    pub(crate) world: crate::Prepared,
    pub(crate) runtime: BlobId,
    pub(crate) size_bytes: u64,
}

impl GameArena {
    /// Exact saved version that passed the checks.
    pub fn revision(&self) -> BlobId {
        self.world.id()
    }
}

impl MapStore {
    /// Check a game's terrain and vanilla contract before entering the writer.
    /// The component is checked separately when it has been stored.
    pub fn prepare_game_arena(
        &self,
        snapshot: &crate::ArenaSnapshot,
        runtime: BlobId,
    ) -> Result<GameArena> {
        let revision = snapshot.revision;
        if snapshot.epoch != self.epoch()? {
            return Err(WorldError::Conflict);
        }
        self.check_gameplay(revision, None, &ValidationProfile::vanilla(runtime), true)?;
        // A vanilla target has no external pack or registry. The delivery
        // graph already contains exactly the objects counted by release_size.
        self.verify_remaining(revision, snapshot.objects.keys().copied().collect())?;
        Ok(GameArena {
            world: self.prepared(revision, snapshot.epoch),
            runtime,
            size_bytes: snapshot
                .objects
                .values()
                .map(|bytes| bytes.len() as u64)
                .sum(),
        })
    }

    /// Run the publication checks against immutable inputs. A failure identifies
    /// a metadata field, dependency, region slot, chunk or exact unsafe block.
    pub fn validate_release(&self, revision: BlobId, profile: &ValidationProfile) -> Result<()> {
        self.validate_gameplay(revision, None, profile, true)
    }

    /// Check a published revision again before it is used. Requirements that
    /// came later must not keep a map from starting that already runs, so a
    /// placed model that a match cannot show is no failure here. The delivery
    /// to a match has its own check of the size.
    pub fn validate_published(&self, revision: BlobId, profile: &ValidationProfile) -> Result<()> {
        self.validate_gameplay(revision, None, profile, false)
    }

    /// Validate unsaved editor metadata against the exact terrain and dependencies
    /// of the selected base. This does not stage objects or modify the catalog.
    pub fn validate_draft(
        &self,
        revision: BlobId,
        metadata: &MapMetadata,
        profile: &ValidationProfile,
    ) -> Result<()> {
        self.validate_gameplay(revision, Some(metadata), profile, true)
    }

    fn validate_gameplay(
        &self,
        revision: BlobId,
        draft: Option<&MapMetadata>,
        profile: &ValidationProfile,
        releasing: bool,
    ) -> Result<()> {
        let manifest = self.check_gameplay(revision, draft, profile, releasing)?;
        if releasing {
            self.check_arena_size(revision)?;
            self.verify_objects(revision)?;
        } else {
            self.verify_snapshot(revision, &manifest)?;
        }
        Ok(())
    }

    fn check_gameplay(
        &self,
        revision: BlobId,
        draft: Option<&MapMetadata>,
        profile: &ValidationProfile,
        releasing: bool,
    ) -> Result<crate::Manifest> {
        if profile.suite_version != MAP_SUITE_VERSION
            && (releasing || profile.suite_version != "map-release-v1")
        {
            return Err(invalid(
                "suite_version",
                "configure the map release profile with map-release-v2",
            ));
        }
        // Historical Anvil imports remain inspectable. Matching an older
        // import with a similarly old target cannot authorize deployment.
        if profile.target.game_version != GAME_VERSION {
            return Err(invalid("game_version", "unsupported runtime game version"));
        }
        if profile.target.data_version != DATA_VERSION {
            return Err(invalid("data_version", "unsupported runtime data version"));
        }
        for (name, pin) in [
            ("runtime_digest", Some(profile.runtime_digest)),
            ("game", profile.game),
        ] {
            if let Some(id) = pin {
                self.store
                    .blobs()
                    .verify(id)
                    .map_err(|source| WorldError::Object {
                        path: name.into(),
                        source,
                    })?;
            }
        }
        let (manifest, map) = self.check_inventory(revision, &profile.target, draft)?;
        profile.check_metadata(&map)?;
        if releasing {
            crate::delivery::arena_starts(&map)?;
            self.check_pieces(&manifest, &map)?;
        }
        let mut checks = BTreeMap::new();
        for (dim, x, z) in &profile.target.required {
            checks.insert((dim, *x, *z), Vec::new());
        }
        for (id, spawn) in &map.spawns {
            let [x, y, z] = spawn.position.xyz;
            let span = |n: f64| (n - 0.3).floor() as i32..=((n + 0.3).ceil() - 1.0) as i32;
            for x in span(x) {
                for z in span(z) {
                    let chunk = (
                        &spawn.position.dimension,
                        x.div_euclid(16),
                        z.div_euclid(16),
                    );
                    checks.entry(chunk).or_default().push(Column {
                        spawn: id,
                        x,
                        z,
                        feet: y.floor() as i32,
                        head: ((y + 1.8).ceil() - 1.0) as i32,
                    });
                }
            }
        }
        for ((dim, x, z), columns) in checks {
            let path = || format!("{dim}/region[{x},{z}]");
            let chunk = self
                .lookup(&manifest, dim, ChunkKind::Terrain, x, z)
                .map_err(|error| match error {
                    WorldError::Object { source, .. } => WorldError::Object {
                        path: path(),
                        source,
                    },
                    WorldError::Invalid { reason, .. } => invalid(path(), reason),
                    error => error,
                })?
                .into_data()
                .map_err(|source| WorldError::Nbt {
                    path: path(),
                    source,
                })?;
            if chunk.data_version != profile.target.data_version {
                return Err(invalid(
                    format!("{}/DataVersion", path()),
                    "required terrain needs conversion",
                ));
            }
            for column in columns {
                column.check(dim, &chunk)?;
            }
        }
        Ok(manifest)
    }
}

impl Column<'_> {
    fn check(&self, dim: &str, chunk: &ChunkData) -> Result<()> {
        let Self {
            x,
            z,
            feet,
            head,
            spawn,
        } = *self;
        for y in feet - 1..=head {
            let state = chunk
                .sections
                .get(&y.div_euclid(16))
                .and_then(|s| s.blocks.as_ref())
                .and_then(|b| {
                    b.get(
                        x.rem_euclid(16) as u8,
                        y.rem_euclid(16) as u8,
                        z.rem_euclid(16) as u8,
                    )
                });
            let safe = state.is_some_and(|block| {
                if y < feet {
                    safe_floor(&block.name)
                        && block
                            .properties
                            .get("waterlogged")
                            .is_none_or(|v| v != "true")
                } else {
                    matches!(
                        block.name.as_str(),
                        "minecraft:air" | "minecraft:cave_air" | "air"
                    )
                }
            });
            if !safe {
                let path = format!("/spawns/{}/position/{dim}[{x},{y},{z}]", escape(spawn));
                return Err(invalid(
                    path,
                    if y < feet {
                        "unsafe or unknown spawn floor"
                    } else {
                        "blocked or unknown spawn clearance"
                    },
                ));
            }
        }
        Ok(())
    }
}

/// Whether the block state below a standing marker gives a player a firm,
/// dry surface. Include full beams and the weathered stone of the manor.
pub fn standing_floor(state: &str) -> bool {
    let (name, properties) = state.split_once('[').unwrap_or((state, ""));
    !properties.contains("waterlogged=true")
        && (safe_floor(name)
            || matches!(
                name,
                "minecraft:mossy_stone_bricks"
                    | "minecraft:cracked_stone_bricks"
                    | "minecraft:deepslate_bricks"
                    | "minecraft:polished_diorite"
                    | "minecraft:redstone_lamp"
            )
            || (name.ends_with("_log") && crate::blocks::block(name).is_some()))
}

// Until the engine can supply collision shapes, fail closed for unrecognized
// surfaces, partial blocks, fluids and hazards.
fn safe_floor(block: &str) -> bool {
    let name = block.strip_prefix("minecraft:").unwrap_or(block);
    crate::blocks::block(name).is_some()
        && (matches!(
            name,
            "stone"
                | "smooth_stone"
                | "dirt"
                | "grass_block"
                | "bedrock"
                | "cobblestone"
                | "deepslate"
                | "sandstone"
                | "netherrack"
                | "end_stone"
                | "obsidian"
                | "glass"
                | "bricks"
                | "stone_bricks"
                | "quartz_block"
                | "iron_block"
                | "gold_block"
                | "diamond_block"
                | "terracotta"
                | "polished_andesite"
                | "andesite"
                | "diorite"
                | "granite"
        ) || [
            "_planks",
            "_concrete",
            "_wool",
            "_terracotta",
            "_stained_glass",
        ]
        .iter()
        .any(|suffix| name.ends_with(suffix)))
}

#[cfg(test)]
mod fixture {
    use crate as atoll_world;
    include!("../tests/support/arena.rs");
}

#[cfg(test)]
pub(crate) fn arena(maps: &MapStore) -> (crate::Prepared, ValidationProfile) {
    fixture::arena(&maps.store)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MapBounds, Marker, Objective, Placement, Team};
    use atoll_store::Store;
    use atoll_types::ContentId;

    fn maps() -> (tempfile::TempDir, MapStore) {
        let temp = tempfile::tempdir().unwrap();
        let maps = MapStore::new(Store::open(temp.path()).unwrap());
        (temp, maps)
    }

    fn rejects(result: Result<()>, path: &str) {
        let error = result.unwrap_err();
        let actual = match &error {
            WorldError::Invalid { path, .. }
            | WorldError::Object { path, .. }
            | WorldError::Nbt { path, .. } => path,
            WorldError::Metadata(issue) => &issue.path,
            _ => panic!("missing diagnostic for {path}: {error}"),
        };
        assert_eq!(actual, path, "{error}");
    }

    #[test]
    fn runtime_inventory_and_suite_are_verified_against_the_frozen_world() {
        let (_temp, maps) = maps();
        let (candidate, profile) = arena(&maps);
        let check = |target| maps.validate_release(candidate.id(), target);
        check(&profile).unwrap();
        let wire = serde_json::to_value(&profile).unwrap();
        let schema = schemars::schema_for!(ValidationProfile).into();
        jsonschema::validator_for(&schema)
            .unwrap()
            .validate(&wire)
            .unwrap();
        assert_eq!(
            serde_json::from_value::<ValidationProfile>(wire).unwrap(),
            profile
        );
        let mut wrong = profile.clone();
        wrong.target.game_version = "other".into();
        rejects(check(&wrong), "game_version");
        let mut wrong = profile.clone();
        wrong.target.data_version -= 1;
        rejects(check(&wrong), "data_version");
        let mut wrong = profile.clone();
        wrong.suite_version = "old".into();
        rejects(check(&wrong), "suite_version");
        let mut wrong = profile.clone();
        wrong.runtime_digest = BlobId::digest(b"absent runtime");
        rejects(check(&wrong), "runtime_digest");
        let mut wrong = profile.clone();
        wrong.game = Some(BlobId::digest(b"absent game"));
        rejects(check(&wrong), "game");
        let mut required = Dependencies::default();
        required.capabilities.insert("displays".into());
        let needs_display = maps.stage_dependencies(candidate.id(), required).unwrap();
        rejects(
            maps.validate_release(needs_display.id(), &profile),
            "dependencies.capabilities/displays",
        );
    }

    #[test]
    fn spawn_floors_must_exist_in_the_pinned_game() {
        let (_temp, maps) = maps();
        let (base, profile) = arena(&maps);
        let metadata = maps.metadata(base.id()).unwrap();
        let stage = |block| {
            maps.stage_platform(&crate::Platform {
                blocks: vec![crate::Cuboid {
                    min: [0, 63, 0],
                    max: [15, 63, 15],
                    block,
                }],
                metadata: metadata.clone(),
                spawn: [2, 64, 2],
            })
            .unwrap()
            .id()
        };
        maps.validate_release(stage("minecraft:pale_oak_planks"), &profile)
            .unwrap();
        let unknown = stage("minecraft:cloud_planks");
        let floor = "/spawns/s1/position/minecraft:overworld[2,63,2]";
        rejects(maps.validate_draft(unknown, &metadata, &profile), floor);
        rejects(maps.validate_release(unknown, &profile), floor);
    }

    #[test]
    fn unreadable_terrain_missing_neighbor_floor_and_headroom_have_coordinates() {
        let (_temp, maps) = maps();
        let (blocked, profile) = fixture::stage(&maps.store, true);
        rejects(
            maps.validate_release(blocked.id(), &profile),
            "/spawns/s1/position/minecraft:overworld[2,65,2]",
        );
        let (base, mut profile) = arena(&maps);
        let mut map = maps.metadata(base.id()).unwrap();
        map.spawns.get_mut("s1").unwrap().position.xyz[1] = 65.0;
        rejects(
            maps.validate_draft(base.id(), &map, &profile),
            "/spawns/s1/position/minecraft:overworld[2,64,2]",
        );
        let unsafe_floor = maps.stage_metadata(base.id(), &map).unwrap();
        rejects(
            maps.validate_release(unsafe_floor.id(), &profile),
            "/spawns/s1/position/minecraft:overworld[2,64,2]",
        );

        map.spawns.get_mut("s1").unwrap().position.xyz = [0.1, 64.0, 0.1];
        let border = maps.stage_metadata(base.id(), &map).unwrap();
        rejects(
            maps.validate_release(border.id(), &profile),
            "minecraft:overworld/region[-1,-1]",
        );
        profile
            .target
            .required
            .insert(("minecraft:overworld".into(), -2, 1));
        rejects(
            maps.validate_release(base.id(), &profile),
            "minecraft:overworld/region[-2,1]",
        );
        profile.target.required.clear();
        let mut manifest = maps.manifest(base.id()).unwrap();
        let index = manifest.regions.get_mut("region/r.0.0.mca").unwrap();
        let mut region = maps.index(*index).unwrap();
        let mut terrain = maps.store.blobs().get(region.slots[&0].blob).unwrap();
        terrain.splice(3..3, b"\x03\0\x0bDataVersion\0\0\x10\x5d".iter().copied());
        region.slots.get_mut(&0).unwrap().blob = maps.store.blobs().put(&terrain).unwrap();
        *index = maps.put(&region).unwrap();
        rejects(
            maps.validate_release(maps.put(&manifest).unwrap(), &profile),
            "minecraft:overworld/region[0,0]/DataVersion",
        );
        let index = manifest.regions.get_mut("region/r.0.0.mca").unwrap();
        region.slots.get_mut(&0).unwrap().blob = maps.store.blobs().put(b"not nbt").unwrap();
        *index = maps.put(&region).unwrap();
        let corrupt = maps.put(&manifest).unwrap();
        rejects(
            maps.validate_release(corrupt, &profile),
            "minecraft:overworld/region[0,0]",
        );
        let index = manifest.regions.get_mut("region/r.0.0.mca").unwrap();
        region.slots.get_mut(&0).unwrap().blob = BlobId::digest(b"absent");
        *index = maps.put(&region).unwrap();
        rejects(
            maps.validate_release(maps.put(&manifest).unwrap(), &profile),
            "minecraft:overworld/region[0,0]",
        );
    }

    #[test]
    fn editor_and_publication_agree_on_roles_teams_typed_fields_and_bounds() {
        let (_temp, maps) = maps();
        let (base, mut profile) = arena(&maps);
        let mut map = maps.metadata(base.id()).unwrap();
        for id in ["red", "blue"] {
            map.teams.insert(
                id.into(),
                Team {
                    label: id.into(),
                    capacity: 2,
                },
            );
        }
        for (i, spawn) in map.spawns.values_mut().enumerate() {
            spawn.team = Some(if i < 2 { "red" } else { "blue" }.into());
        }
        map.players.min = 2;
        let check = |map: &MapMetadata, profile: &ValidationProfile, expected: &str| {
            rejects(profile.check_metadata(map), expected);
            rejects(maps.validate_draft(base.id(), map, profile), expected);
            // Deliberately bypass editor validation to exercise the stored-input check.
            let mut manifest = maps.manifest(base.id()).unwrap();
            manifest.metadata = maps.put(map).unwrap();
            rejects(
                maps.validate_release(maps.put(&manifest).unwrap(), profile),
                expected,
            );
        };
        profile.check_metadata(&map).unwrap();
        map.teams.get_mut("red").unwrap().capacity = 1;
        check(&map, &profile, "/teams");
        map.teams.get_mut("red").unwrap().capacity = 2;
        profile
            .rules
            .spawn_teams
            .insert("s1".into(), Some("blue".into()));
        check(&map, &profile, "/spawns/s1/team");
        profile.rules.spawn_teams.clear();
        map.spawns.remove("s4");
        check(&map, &profile, "/teams/blue/capacity");
        profile.rules.required_purposes.insert("spectator".into());
        check(&map, &profile, "/rules/required_purposes/spectator");
        profile
            .rules
            .fields
            .insert("rounds".into(), FieldKind::Integer);
        map.fields
            .insert("rounds".into(), GameField::Text("one".into()));
        check(&map, &profile, "/fields/rounds");
        map.fields.insert("rounds".into(), GameField::Integer(3));
        profile.rules.objectives.insert(
            "gate".into(),
            ObjectiveRule {
                kind: "capture".into(),
                team: Some("red".into()),
                fields: BTreeMap::from([("ticks".into(), FieldKind::Integer)]),
            },
        );
        check(&map, &profile, "/objectives/gate");
        map.objectives.insert(
            "gate".into(),
            Objective {
                kind: "capture".into(),
                team: Some("red".into()),
                position: map.spawns["s1"].position.clone(),
                fields: BTreeMap::new(),
            },
        );
        check(&map, &profile, "/objectives/gate/fields/ticks");
        map.dimensions
            .get_mut("minecraft:overworld")
            .unwrap()
            .bounds = Some(MapBounds {
            min: [0, 0, 0],
            max: [15, 80, 15],
        });
        let mut position = map.spawns["s1"].position.clone();
        position.xyz[0] = 16.0;
        map.objectives.get_mut("gate").unwrap().position = position.clone();
        check(&map, &profile, "/objectives/gate/position/xyz");
        map.objectives.clear();
        map.markers.insert(
            "flag".into(),
            Marker {
                position,
                label: "Flag".into(),
                public: true,
            },
        );
        check(&map, &profile, "/markers/flag/position/xyz");
    }

    #[test]
    fn unavailable_assets_and_unresolved_placements_are_distinct() {
        let (_temp, maps) = maps();
        let (base, profile) = arena(&maps);
        let mut map = maps.metadata(base.id()).unwrap();
        map.placements.insert(
            "statue".into(),
            Placement {
                position: map.spawns["s1"].position.clone(),
                asset: ContentId::generate(),
                revision: BlobId::digest(b"statue"),
                item: ContentId::generate(),
                transform: [[0.0; 4]; 3],
            },
        );
        let mut manifest = maps.manifest(base.id()).unwrap();
        manifest.metadata = maps.put(&map).unwrap();
        let candidate = maps.put(&manifest).unwrap();
        rejects(
            maps.validate_draft(base.id(), &map, &profile),
            "placements/statue/revision",
        );
        rejects(
            maps.validate_release(candidate, &profile),
            "placements/statue/revision",
        );
        maps.store.blobs().put(b"statue").unwrap();
        rejects(
            maps.validate_release(candidate, &profile),
            "dependencies.registry",
        );
    }

    #[test]
    fn release_checks_all_starts_including_spectators() {
        let (_temp, maps) = maps();
        let (base, mut profile) = arena(&maps);
        let mut map = maps.metadata(base.id()).unwrap();
        let mut extra = map.spawns["s1"].clone();
        extra.purpose = "spectator".into();
        for n in map.spawns.len()..128 {
            map.spawns.insert(format!("view{n}"), extra.clone());
        }
        let full = maps.stage_metadata(base.id(), &map).unwrap();
        maps.validate_release(full.id(), &profile).unwrap();
        map.spawns.insert("extra".into(), extra);
        let over = maps.stage_metadata(full.id(), &map).unwrap();
        rejects(maps.validate_draft(full.id(), &map, &profile), "spawns");
        rejects(maps.validate_release(over.id(), &profile), "spawns");

        // Existing publications remain readable, but old profiles cannot
        // produce new evidence without the managed start checks.
        profile.suite_version = "map-release-v1".into();
        maps.validate_published(over.id(), &profile).unwrap();
        rejects(maps.validate_release(full.id(), &profile), "suite_version");
    }

    #[test]
    fn a_map_that_no_match_can_load_is_refused_at_its_release() {
        let (_temp, maps) = maps();
        let (base, profile) = arena(&maps);
        maps.validate_release(base.id(), &profile).unwrap();
        let mut manifest = maps.manifest(base.id()).unwrap();
        let level = manifest.files["level.dat"];
        for n in 0..crate::ARENA_MAP_OBJECTS {
            manifest.files.insert(format!("data/f{n}.dat"), level);
        }
        let revision = maps.put(&manifest).unwrap();
        rejects(maps.validate_release(revision, &profile), "map");
        maps.validate_published(revision, &profile).unwrap();
    }

    #[test]
    fn a_game_check_is_bound_to_the_world_runtime_and_collection_fence() {
        let (_temp, maps) = maps();
        let base = maps.stage_platform(&crate::manor::generate(1)).unwrap();
        let profile = ValidationProfile::vanilla(maps.store.blobs().put(b"runtime").unwrap());
        let prepare = |id| {
            maps.prepare_game_arena(&maps.arena_snapshot(id).unwrap(), profile.runtime_digest)
                .unwrap()
        };
        let checked = prepare(base.id());
        let next = maps
            .stage_metadata(base.id(), &maps.metadata(base.id()).unwrap())
            .unwrap();
        let wrong_world = prepare(next.id());
        let other_runtime = maps.store.blobs().put(b"other runtime").unwrap();
        let wrong_runtime = maps
            .prepare_game_arena(&maps.arena_snapshot(base.id()).unwrap(), other_runtime)
            .unwrap();
        let (map, key) = maps
            .store
            .write(|tx| {
                let map = maps.create(tx, "test", "House", None, &base)?.id;
                maps.configure(tx, "test", "admin", map, None, &profile)?
                    .commit(tx)?;
                let key = maps
                    .submit(tx, "test", "admin", map, "main", base.id())?
                    .commit(tx)?
                    .key();
                Ok((map, key))
            })
            .unwrap();
        let copy = crate::MapEdit::CloneMap {
            map,
            branch: "main".into(),
            name: "Copy".into(),
            category: None,
        };
        assert!(matches!(
            copy.prepare_game_copy(&maps, "test", "admin", &wrong_world),
            Err(WorldError::Conflict)
        ));
        let publish = |proof: &GameArena| {
            maps.store.write(|tx| {
                Ok(maps.publish_game(tx, "test", "admin", "reviewer", key, Some(proof))?)
            })
        };
        assert!(publish(&wrong_world).is_err());
        assert!(publish(&wrong_runtime).is_err());
        maps.collect(std::time::Duration::from_secs(3600), |_, _| Ok(()))
            .unwrap();
        assert!(publish(&checked).is_err());
        let release = publish(&prepare(base.id())).unwrap();
        assert_eq!(
            release.evidence.size_bytes,
            maps.release_size(base.id()).unwrap()
        );
        assert_eq!(release.approvals[0].reviewer, "reviewer");
    }

    #[test]
    fn a_recessed_lamp_supports_a_player_but_a_fluid_or_partial_block_does_not() {
        for lit in ["true", "false"] {
            assert!(standing_floor(&format!(
                "minecraft:redstone_lamp[lit={lit}]"
            )));
        }
        for state in [
            "minecraft:water",
            "minecraft:oak_slab[type=bottom]",
            "minecraft:air",
        ] {
            assert!(!standing_floor(state));
        }
    }

    #[test]
    fn oversized_arenas_stop_before_touching_editor_history() {
        let (_temp, maps) = maps();
        let (base, profile) = arena(&maps);
        let mut m = maps.manifest(base.id()).unwrap();
        m.parents = vec![BlobId::digest(b"unavailable parent")];
        let level = m.files["level.dat"];
        for i in 0..crate::ARENA_MAP_OBJECTS {
            m.files.insert(format!("data/extra{i}.dat"), level);
        }
        let revision = maps.put(&m).unwrap();
        let error = maps.validate_release(revision, &profile).unwrap_err();
        assert!(
            matches!(error, WorldError::Invalid { reason, .. } if reason.contains("4,096")),
            "{error}"
        );
    }

    #[test]
    fn release_size_counts_shared_objects_once_and_omits_parent_history() {
        let (_temp, maps) = maps();
        let (base, _) = arena(&maps);
        let mut manifest = maps.manifest(base.id()).unwrap();
        assert!(!manifest.parents.is_empty());
        let level = manifest.files["level.dat"];
        manifest.files.insert("data/copy.dat".into(), level);
        let revision = maps.put(&manifest).unwrap();
        let index = manifest.regions["region/r.0.0.mca"];
        let chunk = maps.index(index).unwrap().slots[&0].blob;
        let expected = [revision, manifest.metadata, index, chunk]
            .into_iter()
            .chain(manifest.files.values().copied())
            .collect::<std::collections::HashSet<_>>()
            .into_iter()
            .map(|id| maps.store.blobs().get(id).unwrap().len() as u64)
            .sum::<u64>();
        assert_eq!(maps.release_size(revision).unwrap(), expected);
    }
}
