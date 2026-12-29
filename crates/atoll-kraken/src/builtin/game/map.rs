use std::collections::{BTreeMap, BTreeSet};

use atoll_content::AssetHash;
use atoll_types::ContentId;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{Game, PlayerBounds, Problem, escape};

/// Projection of a reviewed world revision for the content release graph.
pub const MAP: &str = "atoll.map";

/// Contract for one mandatory named spawn.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RequiredSpawn {
    /// Map-defined role, e.g. start or spectator.
    pub purpose: String,
    /// Exact team, absent for a neutral spawn.
    pub team: Option<String>,
}

/// The map and stable map-local IDs a component expects to find.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GameMap {
    /// Permanent Kraken map identity.
    pub id: ContentId,
    /// Exact revision of the projection. The release must pin this same number.
    #[schemars(range(min = 1))]
    pub revision: u64,
    /// Spawn contracts keyed by stable map-local ID.
    #[schemars(extend("minProperties" = 1))]
    pub spawns: BTreeMap<String, RequiredSpawn>,
    /// Protected volumes used by game logic.
    #[serde(default)]
    pub regions: Vec<String>,
    /// Required objective IDs.
    #[serde(default)]
    pub objectives: Vec<String>,
}

fn local_id(value: &str) -> bool {
    !value.is_empty() && value.trim() == value && !value.chars().any(char::is_control)
}

impl GameMap {
    pub(super) fn validate(&self, teams: &BTreeMap<String, PlayerBounds>) -> Result<(), Problem> {
        if self.revision == 0 {
            return Err(Problem::new("/map/revision", "pin a positive map revision"));
        }
        if self.spawns.is_empty() {
            return Err(Problem::new(
                "/map/spawns",
                "declare the required spawn IDs",
            ));
        }
        for (id, spawn) in &self.spawns {
            let path = format!("/map/spawns/{}", escape(id));
            if !local_id(id) {
                return Err(Problem::new(path, "use a stable map-local ID"));
            }
            if !local_id(&spawn.purpose) {
                return Err(Problem::new(
                    format!("{path}/purpose"),
                    "specify a spawn role",
                ));
            }
            if spawn
                .team
                .as_ref()
                .is_some_and(|team| !teams.contains_key(team))
            {
                return Err(Problem::new(format!("{path}/team"), "unknown game team"));
            }
        }
        for (field, ids) in [("regions", &self.regions), ("objectives", &self.objectives)] {
            let mut seen = BTreeSet::new();
            for (i, id) in ids.iter().enumerate() {
                if !local_id(id) || !seen.insert(id) {
                    return Err(Problem::new(
                        format!("/map/{field}/{i}"),
                        "use distinct map-local IDs",
                    ));
                }
            }
        }
        Ok(())
    }
}

/// Inclusive playable block volume in one dimension.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PlayBounds {
    /// Lowest X, Y, Z.
    pub min: [i32; 3],
    /// Highest X, Y, Z.
    pub max: [i32; 3],
}

/// World-space point copied from the frozen map metadata.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MapPoint {
    /// Namespaced dimension.
    pub dimension: String,
    /// X, Y, Z in blocks.
    pub xyz: [f64; 3],
}

/// One spawn and its terrain check results for the pinned manifest.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MapSpawn {
    /// Player's feet.
    pub position: MapPoint,
    /// Role, such as player, start or spectator.
    pub purpose: String,
    /// Owning team, absent if neutral.
    pub team: Option<String>,
    /// Every column under the player's hitbox has safe ground.
    pub safe_floor: bool,
    /// The full player hitbox is unobstructed.
    pub clear_headroom: bool,
}

/// Small, portable subset of a verified world release. Only the trusted map
/// importer may issue these records. A CMS author cannot certify terrain.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Map {
    /// World identity in the same network.
    #[schemars(extend("pattern" = "^map_[0-7][0-9A-HJKMNP-TV-Z]{25}$"))]
    pub world: String,
    /// Immutable publication, independent of channel pointers.
    #[schemars(extend("pattern" = "^mrel_[0-7][0-9A-HJKMNP-TV-Z]{25}$"))]
    pub release: String,
    /// Immutable world manifest.
    pub manifest: AssetHash,
    /// Digest of the map release's validation evidence.
    pub evidence: AssetHash,
    /// Guest component from the map's verified runtime profile.
    pub component: AssetHash,
    /// Required pack digest, absent for a vanilla profile.
    pub pack: Option<AssetHash>,
    /// Models bound to active definitions in the map's verified registry.
    #[serde(default)]
    pub models: BTreeSet<AssetHash>,
    /// Inclusive map capacity.
    pub players: PlayerBounds,
    /// Dimension IDs and their optional limits.
    pub dimensions: BTreeMap<String, Option<PlayBounds>>,
    /// Map-local team IDs and seat counts.
    #[serde(default)]
    pub teams: BTreeMap<String, u32>,
    /// Entry points and terrain evidence.
    pub spawns: BTreeMap<String, MapSpawn>,
    /// Protected region IDs.
    #[serde(default)]
    pub regions: BTreeSet<String>,
    /// Objective anchors.
    #[serde(default)]
    pub objectives: BTreeMap<String, MapPoint>,
}

impl Map {
    fn point(&self, path: &str, point: &MapPoint) -> Result<[i32; 3], Problem> {
        let bounds = self
            .dimensions
            .get(&point.dimension)
            .ok_or_else(|| Problem::new(format!("{path}/dimension"), "unknown map dimension"))?;
        let block = point.xyz.map(f64::floor);
        if block
            .iter()
            .any(|&v| !(f64::from(i32::MIN)..=f64::from(i32::MAX)).contains(&v))
        {
            return Err(Problem::new(
                format!("{path}/xyz"),
                "position outside block coordinates",
            ));
        }
        let block = block.map(|v| v as i32);
        if let Some(bounds) = bounds
            && (0..3).any(|axis| !(bounds.min[axis]..=bounds.max[axis]).contains(&block[axis]))
        {
            return Err(Problem::new(
                format!("{path}/xyz"),
                "position outside playable bounds",
            ));
        }
        Ok(block)
    }

    /// Check the same projected safety and capacity facts in Studio and publication.
    pub fn validate(&self) -> Result<(), Problem> {
        self.players.validate("/players")?;
        for (id, bounds) in &self.dimensions {
            if let Some(bounds) = bounds
                && (0..3).any(|axis| bounds.min[axis] > bounds.max[axis])
            {
                return Err(Problem::new(
                    format!("/dimensions/{}", escape(id)),
                    "inverted bounds",
                ));
            }
        }
        let mut occupied = BTreeSet::new();
        let mut seats = BTreeMap::new();
        for (id, spawn) in &self.spawns {
            let path = format!("/spawns/{}", escape(id));
            let block = self.point(&format!("{path}/position"), &spawn.position)?;
            if !spawn.safe_floor {
                return Err(Problem::new(
                    format!("{path}/safe_floor"),
                    "unsafe or unknown spawn floor",
                ));
            }
            if !spawn.clear_headroom {
                return Err(Problem::new(
                    format!("{path}/clear_headroom"),
                    "blocked or unknown spawn clearance",
                ));
            }
            if spawn
                .team
                .as_ref()
                .is_some_and(|t| !self.teams.contains_key(t))
            {
                return Err(Problem::new(format!("{path}/team"), "unknown map team"));
            }
            if matches!(spawn.purpose.as_str(), "start" | "player") {
                if !occupied.insert((&spawn.position.dimension, block)) {
                    return Err(Problem::new(
                        format!("{path}/position/xyz"),
                        "player starts overlap",
                    ));
                }
                *seats.entry(spawn.team.as_deref()).or_insert(0usize) += 1;
            }
        }
        if self.teams.is_empty() {
            if seats.get(&None).copied().unwrap_or_default() < self.players.max as usize {
                return Err(Problem::new("/spawns", "not enough neutral player starts"));
            }
        } else {
            let mut total = 0u64;
            for (id, &capacity) in &self.teams {
                if capacity == 0
                    || capacity > self.players.max
                    || seats.get(&Some(id.as_str())).copied().unwrap_or_default()
                        < capacity as usize
                {
                    return Err(Problem::new(
                        format!("/teams/{}", escape(id)),
                        "team capacity must fit the roster and available starts",
                    ));
                }
                total += u64::from(capacity);
            }
            if total < u64::from(self.players.max) || self.teams.len() > self.players.max as usize {
                return Err(Problem::new(
                    "/teams",
                    "insufficient or impossible map team capacities",
                ));
            }
        }
        for (id, objective) in &self.objectives {
            self.point(&format!("/objectives/{}", escape(id)), objective)?;
        }
        Ok(())
    }

    pub(super) fn check_game(&self, game: &Game) -> Result<(), Problem> {
        self.validate().map_err(|mut issue| {
            issue.path.insert_str(0, "/map");
            issue
        })?;
        if self.component != game.component {
            return Err(Problem::new(
                "/component",
                "component differs from the map profile",
            ));
        }
        if self.pack != game.pack {
            return Err(Problem::new("/pack", "pack differs from the map profile"));
        }
        for (i, digest) in game.models.iter().enumerate() {
            if !self.models.contains(digest) {
                return Err(Problem::new(
                    format!("/models/{i}"),
                    "model unavailable in the pinned map registry",
                ));
            }
        }
        if self.players.min > game.players.min || self.players.max < game.players.max {
            return Err(Problem::new(
                "/players",
                "the pinned map must support every roster",
            ));
        }
        if self.teams.keys().ne(game.teams.keys()) {
            return Err(Problem::new(
                "/teams",
                "team IDs differ from the pinned map",
            ));
        }
        for (team, limits) in &game.teams {
            if limits.max > self.teams[team] {
                return Err(Problem::new(
                    format!("/teams/{}/max", escape(team)),
                    "team exceeds map seats",
                ));
            }
        }
        for (id, rule) in &game.map.spawns {
            let path = format!("/map/spawns/{}", escape(id));
            let spawn = self
                .spawns
                .get(id)
                .ok_or_else(|| Problem::new(&path, "missing spawn in the pinned map"))?;
            if spawn.team != rule.team {
                return Err(Problem::new(format!("{path}/team"), "wrong spawn owner"));
            }
            if spawn.purpose != rule.purpose {
                return Err(Problem::new(
                    format!("{path}/purpose"),
                    "wrong spawn purpose",
                ));
            }
        }
        for (i, id) in game.map.regions.iter().enumerate() {
            if !self.regions.contains(id) {
                return Err(Problem::new(
                    format!("/map/regions/{i}"),
                    "missing map region",
                ));
            }
        }
        for (i, id) in game.map.objectives.iter().enumerate() {
            if !self.objectives.contains_key(id) {
                return Err(Problem::new(
                    format!("/map/objectives/{i}"),
                    "missing map objective",
                ));
            }
        }
        Ok(())
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn registry_models(bytes: &[u8]) -> crate::Result<BTreeSet<AssetHash>> {
    use atoll_content::{AssetRef, ContentSet, Definition};

    #[derive(Deserialize)]
    struct Registry {
        content: ContentSet,
    }

    let Registry { content } = serde_json::from_slice(bytes)
        .map_err(|_| Problem::new("/models", "invalid map content registry").error())?;
    let mut models = BTreeSet::new();
    let mut add = |model: &AssetRef| {
        if content.assets.get(&model.path) == Some(&model.hash) {
            models.insert(model.hash.clone());
        }
    };
    for entry in &content.entries {
        if content.retired.contains(&entry.id) {
            continue;
        }
        match &entry.definition {
            Definition::Item(item) => {
                if let Some(model) = &item.model {
                    add(model);
                }
            }
            Definition::Furniture(furniture) => add(&furniture.model),
            Definition::Rig(rig) => add(&rig.model),
            Definition::Block(block) => {
                add(&block.model);
                for model in block.variants.iter().filter_map(|v| v.model.as_ref()) {
                    add(model);
                }
            }
            _ => {}
        }
    }
    Ok(models)
}

/// Import a new world projection or advance the exact current revision.
#[cfg(not(target_arch = "wasm32"))]
pub enum MapImport {
    /// Mint a permanent Kraken identity under this key.
    New(crate::ContentKey),
    /// Update the current projection, retaining its identity.
    Update(crate::RevisionRef),
}

#[cfg(not(target_arch = "wasm32"))]
impl crate::Kraken {
    /// Save a projection derived entirely from a published world. Neither
    /// generic JSON saves nor draft patches can write map safety evidence.
    /// Authorize the network's map read and CMS edit grants before calling.
    pub fn import_map(
        &self,
        actor: &str,
        map: atoll_world::MapId,
        release: atoll_world::MapReleaseId,
        target: MapImport,
    ) -> crate::Result<crate::ContentRevision> {
        let schema = self.require_schema(MAP, crate::builtin::VERSION)?;
        let (id, key, parent) = match target {
            MapImport::New(key) => (ContentId::generate(), key, None),
            MapImport::Update(pin) => {
                let current = self.current(pin.id, pin.revision)?;
                if current.schema != MAP || current.schema_version != schema.version {
                    return Err(Problem::new("/schema", "select a v1 map projection").api(pin.id));
                }
                (pin.id, current.key, Some(pin.revision))
            }
        };
        let projection = self.map_projection(actor, map, release)?;
        let payload = serde_json::to_value(projection).map_err(atoll_store::Error::from)?;
        self.save(id, key, parent, schema, payload)
    }

    /// Authorize a map read in this network, recheck the published terrain
    /// and project only immutable, verified facts. Supply the authenticated
    /// map principal. Use [Self::import_map] to persist this projection.
    pub fn map_projection(
        &self,
        actor: &str,
        map: atoll_world::MapId,
        release: atoll_world::MapReleaseId,
    ) -> crate::Result<Map> {
        use atoll_store::Storage;

        let maps = atoll_world::MapStore::new(self.store.clone());
        let scope = format!("network:{}", self.network);
        let record = self
            .store
            .read(|tx| Ok(maps.map_release(tx, &scope, actor, map, release)?))?;
        self.project_release(&record)
    }

    /// Project a release record that the caller read with authority, or that
    /// it is publishing in the same transaction.
    pub fn project_release(&self, record: &atoll_world::MapRelease) -> crate::Result<Map> {
        use atoll_store::{BlobId, Storage};
        use atoll_types::{ApiError, ErrorCode};
        use atoll_world::{MapStore, Position, WorldError};
        use serde_json::json;

        fn failure(error: WorldError) -> ApiError {
            if let WorldError::Invalid { path, reason } = error {
                let mut issue = ApiError::new(ErrorCode::InvalidInput, reason);
                issue.details = json!({"path": path});
                issue
            } else {
                error.into()
            }
        }

        fn hash(id: BlobId) -> crate::Result<AssetHash> {
            id.to_string()
                .parse()
                .map_err(|_| ApiError::new(ErrorCode::Internal, "invalid map digest"))
        }

        fn point(p: Position) -> MapPoint {
            MapPoint {
                dimension: p.dimension,
                xyz: p.xyz,
            }
        }

        let maps = MapStore::new(self.store.clone());
        let map = record.candidate.map;
        let release = record.id;
        let revision = record.candidate.revision;
        let profile = record.profile.profile.clone();
        maps.validate_published(revision, &profile)
            .map_err(failure)?;
        let metadata = maps.metadata(revision).map_err(failure)?;
        let game = profile.game.ok_or_else(|| {
            Problem::new("/component", "publish the map for a game component").error()
        })?;
        let models = if let Some(registry) = profile.target.dependencies.registry {
            let bytes = self
                .store
                .blobs()
                .get(registry)
                .map_err(atoll_store::Error::from)?;
            if BlobId::digest(&bytes) != registry {
                return Err(Problem::new("/models", "map registry digest mismatch").error());
            }
            registry_models(&bytes)?
        } else {
            BTreeSet::new()
        };
        Ok(Map {
            world: map.to_string(),
            release: release.to_string(),
            manifest: hash(revision)?,
            evidence: hash(record.evidence.digest)?,
            component: hash(game)?,
            pack: profile.target.dependencies.pack.map(hash).transpose()?,
            models,
            players: PlayerBounds {
                min: metadata.players.min,
                max: metadata.players.max,
            },
            dimensions: metadata
                .dimensions
                .into_iter()
                .map(|(id, d)| {
                    (
                        id,
                        d.bounds.map(|b| PlayBounds {
                            min: b.min,
                            max: b.max,
                        }),
                    )
                })
                .collect(),
            teams: metadata
                .teams
                .into_iter()
                .map(|(id, team)| (id, team.capacity))
                .collect(),
            spawns: metadata
                .spawns
                .into_iter()
                .map(|(id, spawn)| {
                    (
                        id,
                        MapSpawn {
                            position: point(spawn.position),
                            purpose: spawn.purpose,
                            team: spawn.team,
                            // validate_published checked every column against this exact manifest.
                            safe_floor: true,
                            clear_headroom: true,
                        },
                    )
                })
                .collect(),
            regions: metadata.regions.into_keys().collect(),
            objectives: metadata
                .objectives
                .into_iter()
                .map(|(id, o)| (id, point(o.position)))
                .collect(),
        })
    }
}
