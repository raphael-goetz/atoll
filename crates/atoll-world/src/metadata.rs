//! Versioned gameplay data. Collection keys are stable, map-local IDs, independent
//! of labels and iteration order. Dimensions use Java resource locations.

use std::collections::{BTreeMap, BTreeSet};

use atoll_store::BlobId;
use atoll_types::{ContentId, play::LobbyBorder};
use schemars::{JsonSchema, Schema, schema_for};
use serde::{Deserialize, Serialize};

/// Current version of the gameplay document, independent of the map revision.
pub const METADATA_VERSION: u32 = 1;

/// A complete gameplay document stored alongside the world's own NBT metadata.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MapMetadata {
    /// Format discriminator. Unknown formats must be migrated explicitly.
    #[schemars(extend("const" = METADATA_VERSION))]
    pub version: u32,
    /// Playable areas keyed by namespaced dimension ID.
    #[schemars(extend("minProperties" = 1))]
    pub dimensions: BTreeMap<String, Dimension>,
    /// Supported number of simultaneous players.
    pub players: PlayerLimits,
    /// Entry points keyed by stable spawn ID.
    #[serde(default)]
    pub spawns: BTreeMap<String, Spawn>,
    /// Teams keyed by stable team ID.
    #[serde(default)]
    pub teams: BTreeMap<String, Team>,
    /// Protected volumes keyed by stable region ID.
    #[serde(default)]
    pub regions: BTreeMap<String, ProtectedRegion>,
    /// Game-specific targets keyed by stable objective ID.
    #[serde(default)]
    pub objectives: BTreeMap<String, Objective>,
    /// Routes keyed by stable path ID, each in traversal order.
    #[serde(default)]
    pub paths: BTreeMap<String, Vec<Position>>,
    /// Named points of interest keyed by stable marker ID.
    #[serde(default)]
    pub markers: BTreeMap<String, Marker>,
    /// Display records keyed by permanent placement ID.
    #[serde(default)]
    pub placements: BTreeMap<String, Placement>,
    /// Game-defined parameters and references.
    #[serde(default)]
    pub fields: GameFields,
}

/// The minimum and maximum player counts are both inclusive.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PlayerLimits {
    /// Fewest players needed to start.
    pub min: u32,
    /// Largest supported group.
    #[schemars(range(min = 1))]
    pub max: u32,
}

/// Per-dimension settings. An imported dimension can start without play limits.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Dimension {
    /// Optional playable block volume.
    pub bounds: Option<MapBounds>,
}

/// An inclusive block cuboid. Fractional points belong to their floored block.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MapBounds {
    /// Minimum X, Y, Z.
    pub min: [i32; 3],
    /// Maximum X, Y, Z.
    pub max: [i32; 3],
}

/// World-space coordinates in blocks.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Position {
    /// Key in [MapMetadata::dimensions].
    pub dimension: String,
    /// X, Y, Z, with sub-block precision.
    pub xyz: [f64; 3],
}

/// A player entry point.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Spawn {
    /// Player's feet.
    pub position: Position,
    /// Horizontal rotation in degrees.
    pub yaw: f32,
    /// Vertical rotation in degrees, positive down.
    #[schemars(range(min = -90, max = 90))]
    pub pitch: f32,
    /// Game-defined role, such as spectator or respawn.
    pub purpose: String,
    /// Optional owning team ID.
    pub team: Option<String>,
}

impl Spawn {
    /// A lobby rotates through neutral player starts in map key order.
    pub fn is_lobby_start(&self) -> bool {
        self.team.is_none() && matches!(self.purpose.as_str(), "start" | "player")
    }
}

/// A team. Its spawns point back to its ID, so there is one source of membership.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Team {
    /// Editable display name.
    pub label: String,
    /// Maximum players on this team.
    #[schemars(range(min = 1))]
    pub capacity: u32,
}

/// Gameplay protection in one dimension.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProtectedRegion {
    /// Key in [MapMetadata::dimensions].
    pub dimension: String,
    /// Protected block volume.
    pub shape: RegionShape,
    /// Higher priority wins for overlaps.
    pub priority: i32,
    /// Typed rule parameters.
    #[serde(default)]
    pub rules: GameFields,
}

/// Block-aligned volumes for protection and area objectives.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum RegionShape {
    /// Inclusive axis-aligned box.
    Cuboid {
        /// Protected blocks.
        bounds: MapBounds,
    },
    /// A simple polygon extruded along the Y axis.
    Polygon {
        /// Ordered X, Z vertices. The closing edge is implicit.
        #[schemars(length(min = 3, max = 512))]
        vertices: Vec<[i32; 2]>,
        /// Lowest protected Y, inclusive.
        min_y: i32,
        /// Highest protected Y, inclusive.
        max_y: i32,
    },
}

/// A game-defined objective, optionally owned by a team.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Objective {
    /// Objective type in the game's schema.
    pub kind: String,
    /// Anchor of the objective.
    pub position: Position,
    /// Optional team ID.
    pub team: Option<String>,
    /// Game parameters, including area and path references.
    #[serde(default)]
    pub fields: GameFields,
}

/// Labeled map point.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Marker {
    /// Location of the marker.
    pub position: Position,
    /// Text shown to the viewer.
    pub label: String,
    /// Whether players can see this marker outside the editor.
    pub public: bool,
}

/// A placed display independent of the runtime's entity serialization.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Placement {
    /// Anchor point in the world.
    pub position: Position,
    /// Stable content identity of the placed model.
    pub asset: ContentId,
    /// Exact model bytes, independent of later catalog revisions.
    #[schemars(with = "String", extend("pattern" = "^[0-9a-f]{64}$"))]
    pub revision: BlobId,
    /// Represented item in the snapshot's pinned content registry.
    pub item: ContentId,
    /// Three rows of an affine 4×4 display transform relative to the anchor.
    pub transform: [[f32; 4]; 3],
}

/// Placed models by their permanent name.
pub type Placements = BTreeMap<String, Placement>;

/// Parameters are ordered by field name for reproducible snapshot bytes.
pub type GameFields = BTreeMap<String, GameField>;

/// Read a map's optional frozen clock. Without an override the group sets it.
pub fn lobby_time(fields: &GameFields) -> crate::Result<Option<u32>> {
    match fields.get("lobby_time") {
        None => Ok(None),
        Some(GameField::Integer(ticks)) if (0..24_000).contains(ticks) => Ok(Some(*ticks as u32)),
        Some(_) => Err(crate::invalid(
            "/fields/lobby_time",
            "lobby_time must be an integer from 0 to 23999",
        )),
    }
}

/// Optional view radius of a reviewed lobby, in chunks. Limit the cost of
/// sending distant scenery without changing the simulation radius.
pub fn lobby_view_distance(fields: &GameFields) -> crate::Result<Option<u8>> {
    match fields.get("lobby_view_distance") {
        None => Ok(None),
        Some(GameField::Integer(distance @ 2..=8)) => Ok(Some(*distance as u8)),
        Some(_) => Err(crate::invalid(
            "/fields/lobby_view_distance",
            "lobby_view_distance must be an integer from 2 to 8",
        )),
    }
}

/// A typed game parameter. Each reference resolves in its own ID namespace.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "type",
    content = "value",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum GameField {
    /// A switch.
    Boolean(bool),
    /// An exact count.
    Integer(i64),
    /// A finite scalar.
    Number(f64),
    /// Literal text.
    Text(String),
    /// Spawn ID.
    Spawn(String),
    /// Team ID.
    Team(String),
    /// Protected region ID.
    Region(String),
    /// Objective ID.
    Objective(String),
    /// Route ID.
    Path(String),
    /// Marker ID.
    Marker(String),
    /// Model placement ID.
    Placement(String),
}

/// Failure in a specific field of the metadata document.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{path}: {reason}")]
pub struct MetadataError {
    /// JSON Pointer into the submitted metadata.
    pub path: String,
    /// Explanation safe to return without echoing the submitted value.
    pub reason: &'static str,
}

fn invalid(path: impl Into<String>, reason: &'static str) -> MetadataError {
    MetadataError {
        path: path.into(),
        reason,
    }
}

pub(crate) fn escape(id: &str) -> String {
    id.replace('~', "~0").replace('/', "~1")
}

fn safe_segment(id: &str) -> bool {
    id.bytes().any(|b| b != b'.')
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(&b))
}

pub(crate) fn valid_dimension(id: &str) -> bool {
    id.split_once(':').is_some_and(|(namespace, path)| {
        safe_segment(namespace) && path.split('/').all(safe_segment)
    })
}

impl Default for MapMetadata {
    fn default() -> Self {
        Self::for_dimensions(["minecraft:overworld".into()])
    }
}

/// Permanent identity of a piece in both Build and a match. Keep UUIDs
/// written by Build. For a named piece use the first 16 bytes of its digest,
/// as Build did before matches also kept the identity. A UUID in another
/// spelling than Build's is such a name, so it never shares an identity.
#[must_use]
pub fn placement_id(name: &str) -> uuid::Uuid {
    match name.parse::<uuid::Uuid>() {
        Ok(id) if id.to_string() == name => id,
        _ => {
            let mut bytes = [0; 16];
            bytes.copy_from_slice(&blake3::hash(name.as_bytes()).as_bytes()[..16]);
            uuid::Uuid::from_bytes(bytes)
        }
    }
}

impl Placement {
    /// Resolve a placement exactly as Build restores it from the pinned pack.
    pub(crate) fn pose(
        &self,
        model: &atoll_pack::compiler::FurnitureModel,
    ) -> Option<([i32; 3], f64)> {
        if self.position.dimension != "minecraft:overworld"
            || model.shape.item != Some(self.item)
            || model.shape.model.hash.to_string() != self.revision.to_string()
        {
            return None;
        }
        atoll_model::rig::FurniturePose {
            shape: &model.shape,
            java: model.java,
        }
        .resolve(self.position.xyz, self.transform)
    }
}

impl MapMetadata {
    /// The server uses the first neutral start as the shared spawn, then
    /// rotates new arrivals through all neutral starts in the same key order.
    pub(crate) fn check_lobby_starts(&self, diameter: u32) -> crate::Result<()> {
        let mut starts = self
            .spawns
            .values()
            .filter(|s| s.is_lobby_start())
            .peekable();
        let first = starts
            .peek()
            .ok_or_else(|| crate::invalid("spawns", "the lobby needs a neutral player start"))?;
        let spawn = first.position.xyz.map(|value| value.floor() as i32);
        let border = LobbyBorder::new(spawn, diameter).ok_or_else(|| {
            crate::invalid("spawns", "lobby spawn or border outside overworld bounds")
        })?;
        if starts.any(|s| !border.admits(s.position.xyz)) {
            return Err(crate::invalid(
                "spawns",
                "place every lobby start inside the border around the first start or increase server.lobby.border_diameter",
            ));
        }
        Ok(())
    }

    /// Start an unconfigured map with one player slot and no bounds.
    pub fn for_dimensions(ids: impl IntoIterator<Item = String>) -> Self {
        Self {
            version: METADATA_VERSION,
            dimensions: ids
                .into_iter()
                .map(|id| (id, Dimension::default()))
                .collect(),
            players: PlayerLimits { min: 1, max: 1 },
            spawns: BTreeMap::new(),
            teams: BTreeMap::new(),
            regions: BTreeMap::new(),
            objectives: BTreeMap::new(),
            paths: BTreeMap::new(),
            markers: BTreeMap::new(),
            placements: BTreeMap::new(),
            fields: BTreeMap::new(),
        }
    }

    /// Standalone JSON Schema for tools and editors. Use [Self::validate] for
    /// cross-field checks, such as reference resolution and world bounds.
    pub fn schema() -> Schema {
        let mut schema = schema_for!(Self);
        schema.insert(
            "$id".into(),
            format!("urn:atoll:map:metadata:v{METADATA_VERSION}").into(),
        );
        schema
    }

    /// Model blobs which must survive for the lifetime of this revision.
    pub fn asset_pins(&self) -> impl Iterator<Item = BlobId> + '_ {
        self.placements.values().map(|p| p.revision)
    }

    // Project the embedded content set from the v1 registry written by
    // crates/atoll-pack/src/compiler/archive.rs. Other definitions (e.g. mobs)
    // can use a content ID in their model field instead of an asset binding.
    pub(crate) fn resolve_placements(&self, registry: &[u8]) -> Result<(), MetadataError> {
        #[derive(Deserialize)]
        struct Registry {
            schema_version: u32,
            content: Content,
        }
        #[derive(Deserialize)]
        struct Content {
            entries: Vec<Entry>,
            #[serde(default)]
            retired: BTreeSet<ContentId>,
            assets: BTreeMap<String, BlobId>,
        }
        #[derive(Deserialize)]
        struct Entry {
            id: ContentId,
            schema_version: u32,
            definition: Definition,
        }
        #[derive(Deserialize)]
        struct Definition {
            kind: String,
            data: Data,
        }
        #[derive(Deserialize)]
        struct Data {
            model: Option<Model>,
        }
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Model {
            Asset { path: String, hash: BlobId },
            Other(serde::de::IgnoredAny),
        }

        if self.placements.is_empty() {
            return Ok(());
        }
        let Registry {
            schema_version,
            content,
        } = serde_json::from_slice(registry)
            .map_err(|_| invalid("/registry", "invalid compiled content registry"))?;
        if schema_version != 1 {
            return Err(invalid(
                "/registry/schema_version",
                "unsupported content registry version",
            ));
        }
        let mut entries = BTreeMap::new();
        for (i, entry) in content.entries.into_iter().enumerate() {
            if entry.schema_version != 1 {
                return Err(invalid(
                    format!("/registry/content/entries/{i}/schema_version"),
                    "unsupported content version",
                ));
            }
            if entries.insert(entry.id, entry.definition).is_some() {
                return Err(invalid(
                    format!("/registry/content/entries/{i}/id"),
                    "duplicate content ID",
                ));
            }
        }
        for (id, placement) in &self.placements {
            let path = local_path("/placements", id)?;
            let resolve = |field: &str, key: ContentId, kinds: &[&str]| {
                let field_path = format!("{path}/{field}");
                let definition = entries
                    .get(&key)
                    .filter(|_| !content.retired.contains(&key))
                    .ok_or_else(|| invalid(&field_path, "missing or retired content ID"))?;
                if !kinds.contains(&definition.kind.as_str()) {
                    return Err(invalid(field_path, "wrong placement content kind"));
                }
                let (model, hash) = match &definition.data.model {
                    Some(Model::Asset { path, hash }) => (path, hash),
                    // An item without a model has the look of its material.
                    None if definition.kind == "item" => return Ok(None),
                    _ => return Err(invalid(field_path, "missing model binding")),
                };
                if content.assets.get(model) != Some(hash) {
                    return Err(invalid(field_path, "model unavailable in pinned registry"));
                }
                Ok(Some(*hash))
            };
            if resolve("asset", placement.asset, &["rig", "furniture"])? != Some(placement.revision)
            {
                return Err(invalid(
                    format!("{path}/revision"),
                    "model revision differs from pinned registry",
                ));
            }
            resolve("item", placement.item, &["item"])?;
        }
        Ok(())
    }

    /// Check intrinsic validity. Publication additionally needs the target
    /// runtime, content registry, game schema and persisted terrain.
    pub fn validate(&self) -> Result<(), MetadataError> {
        if self.version != METADATA_VERSION {
            return Err(invalid("/version", "unsupported map metadata version"));
        }
        if self.players.max == 0 || self.players.min > self.players.max {
            return Err(invalid(
                "/players/max",
                "expected a positive maximum at least as large as the minimum",
            ));
        }
        if self.dimensions.is_empty() {
            return Err(invalid("/dimensions", "at least one dimension is required"));
        }
        for (id, dimension) in &self.dimensions {
            let path = format!("/dimensions/{}", escape(id));
            if !valid_dimension(id) {
                return Err(invalid(path, "expected a namespaced dimension ID"));
            }
            if let Some(bounds) = dimension.bounds {
                bounds.validate(&format!("{path}/bounds"))?;
            }
        }
        for (id, team) in &self.teams {
            let path = local_path("/teams", id)?;
            if team.capacity == 0 || team.capacity > self.players.max {
                return Err(invalid(
                    format!("{path}/capacity"),
                    "team capacity must fit the player limit",
                ));
            }
            if team.label.trim().is_empty() {
                return Err(invalid(format!("{path}/label"), "empty team label"));
            }
        }
        for (id, spawn) in &self.spawns {
            let path = local_path("/spawns", id)?;
            self.position(&format!("{path}/position"), &spawn.position)?;
            self.team(&path, &spawn.team)?;
            if !spawn.yaw.is_finite() {
                return Err(invalid(format!("{path}/yaw"), "expected a finite yaw"));
            }
            if !(-90.0..=90.0).contains(&spawn.pitch) {
                return Err(invalid(
                    format!("{path}/pitch"),
                    "pitch outside -90 to 90 degrees",
                ));
            }
            if spawn.purpose.trim().is_empty() {
                return Err(invalid(format!("{path}/purpose"), "empty spawn purpose"));
            }
        }
        for (id, region) in &self.regions {
            let path = local_path("/regions", id)?;
            let dimension = self.dimension(&path, &region.dimension)?;
            let shape = format!("{path}/shape");
            let bounds = region.shape.bounds(&shape)?;
            bounds.validate(&shape)?;
            if let Some(playable) = dimension.bounds
                && (!playable.contains(bounds.min.map(f64::from))
                    || !playable.contains(bounds.max.map(f64::from)))
            {
                return Err(invalid(shape, "protected region outside dimension bounds"));
            }
            self.game_fields(&format!("{path}/rules"), &region.rules)?;
        }
        for (id, objective) in &self.objectives {
            let path = local_path("/objectives", id)?;
            if objective.kind.trim().is_empty() {
                return Err(invalid(format!("{path}/kind"), "empty objective kind"));
            }
            self.position(&format!("{path}/position"), &objective.position)?;
            self.team(&path, &objective.team)?;
            self.game_fields(&format!("{path}/fields"), &objective.fields)?;
        }
        for (id, points) in &self.paths {
            let path = local_path("/paths", id)?;
            if points.len() < 2 {
                return Err(invalid(path, "a path requires at least two points"));
            }
            for (i, point) in points.iter().enumerate() {
                self.position(&format!("{path}/{i}"), point)?;
            }
        }
        for (id, marker) in &self.markers {
            let path = local_path("/markers", id)?;
            self.position(&format!("{path}/position"), &marker.position)?;
            if marker.label.trim().is_empty() {
                return Err(invalid(format!("{path}/label"), "empty marker label"));
            }
        }
        for (id, placement) in &self.placements {
            let path = local_path("/placements", id)?;
            self.position(&format!("{path}/position"), &placement.position)?;
            if !placement.transform.iter().flatten().all(|n| n.is_finite()) {
                return Err(invalid(
                    format!("{path}/transform"),
                    "non-finite display transform",
                ));
            }
        }
        self.game_fields("/fields", &self.fields)
    }

    fn team(&self, path: &str, team: &Option<String>) -> Result<(), MetadataError> {
        if team.as_ref().is_some_and(|id| !self.teams.contains_key(id)) {
            return Err(invalid(format!("{path}/team"), "unknown team"));
        }
        Ok(())
    }

    fn dimension(&self, path: &str, id: &str) -> Result<&Dimension, MetadataError> {
        self.dimensions
            .get(id)
            .ok_or_else(|| invalid(format!("{path}/dimension"), "unknown dimension"))
    }

    fn position(&self, path: &str, point: &Position) -> Result<(), MetadataError> {
        let dimension = self.dimension(path, &point.dimension)?;
        if !point.xyz.iter().all(|n| n.is_finite()) {
            return Err(invalid(format!("{path}/xyz"), "non-finite position"));
        }
        if let Some(bounds) = dimension.bounds
            && !bounds.contains(point.xyz)
        {
            return Err(invalid(
                format!("{path}/xyz"),
                "position outside dimension bounds",
            ));
        }
        Ok(())
    }

    fn game_fields(&self, path: &str, fields: &GameFields) -> Result<(), MetadataError> {
        for (key, value) in fields {
            let field = local_path(path, key)?;
            let valid = match value {
                GameField::Text(_) | GameField::Boolean(_) | GameField::Integer(_) => true,
                GameField::Number(n) => {
                    if !n.is_finite() {
                        return Err(invalid(format!("{field}/value"), "non-finite number"));
                    }
                    true
                }
                GameField::Spawn(id) => self.spawns.contains_key(id),
                GameField::Team(id) => self.teams.contains_key(id),
                GameField::Region(id) => self.regions.contains_key(id),
                GameField::Objective(id) => self.objectives.contains_key(id),
                GameField::Path(id) => self.paths.contains_key(id),
                GameField::Marker(id) => self.markers.contains_key(id),
                GameField::Placement(id) => self.placements.contains_key(id),
            };
            if !valid {
                return Err(invalid(
                    format!("{field}/value"),
                    "unresolved game reference",
                ));
            }
        }
        Ok(())
    }
}

fn local_path(parent: &str, id: &str) -> Result<String, MetadataError> {
    let path = format!("{parent}/{}", escape(id));
    if id.trim().is_empty() || id.trim() != id || id.chars().any(char::is_control) {
        return Err(invalid(
            path,
            "expected a nonempty ID without surrounding whitespace or control characters",
        ));
    }
    Ok(path)
}

impl MapBounds {
    fn validate(&self, path: &str) -> Result<(), MetadataError> {
        if (0..3).any(|axis| self.min[axis] > self.max[axis]) {
            return Err(invalid(path, "inverted block bounds"));
        }
        Ok(())
    }

    pub(crate) fn contains(&self, point: [f64; 3]) -> bool {
        (0..3).all(|axis| {
            (f64::from(self.min[axis])..=f64::from(self.max[axis])).contains(&point[axis].floor())
        })
    }
}

impl RegionShape {
    pub(crate) fn bounds(&self, path: &str) -> Result<MapBounds, MetadataError> {
        match self {
            Self::Cuboid { bounds } => Ok(*bounds),
            Self::Polygon {
                vertices,
                min_y,
                max_y,
            } => {
                if !(3..=512).contains(&vertices.len()) || !simple_polygon(vertices) {
                    return Err(invalid(
                        format!("{path}/vertices"),
                        "expected a simple polygon of 3 to 512 vertices",
                    ));
                }
                let mut min = [i32::MAX, *min_y, i32::MAX];
                let mut max = [i32::MIN, *max_y, i32::MIN];
                for &[x, z] in vertices {
                    min[0] = min[0].min(x);
                    min[2] = min[2].min(z);
                    max[0] = max[0].max(x);
                    max[2] = max[2].max(z);
                }
                Ok(MapBounds { min, max })
            }
        }
    }
}

// Bounded quadratic edge check. Widen before subtracting so even opposite
// extremes of the integer coordinate range have an exact cross product.
fn simple_polygon(v: &[[i32; 2]]) -> bool {
    type Vertex = [i32; 2];
    fn side(a: Vertex, b: Vertex, p: Vertex) -> i128 {
        let a = a.map(i128::from);
        let b = b.map(i128::from);
        let p = p.map(i128::from);
        ((b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0])).signum()
    }
    fn between(a: Vertex, b: Vertex, p: Vertex) -> bool {
        (0..2).all(|i| (a[i].min(b[i])..=a[i].max(b[i])).contains(&p[i]))
    }
    for i in 0..v.len() {
        let (a, b, next) = (v[i], v[(i + 1) % v.len()], v[(i + 2) % v.len()]);
        if a == b || (side(a, b, next) == 0 && !between(a, next, b)) {
            return false;
        }
        for j in i + 2..v.len() {
            if i == 0 && j == v.len() - 1 {
                continue;
            }
            let (c, d) = (v[j], v[(j + 1) % v.len()]);
            let (ac, ad, ca, cb) = (side(a, b, c), side(a, b, d), side(c, d, a), side(c, d, b));
            if (ac * ad < 0 && ca * cb < 0)
                || (ac == 0 && between(a, b, c))
                || (ad == 0 && between(a, b, d))
                || (ca == 0 && between(c, d, a))
                || (cb == 0 && between(c, d, b))
            {
                return false;
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn arena() -> MapMetadata {
        let start = json!({"dimension": "minecraft:overworld", "xyz": [-0.5, 65.0, 0.5]});
        let end = json!({"dimension": "arena:levels/final", "xyz": [-6.0, 42.0, 6.0]});
        serde_json::from_value(json!({
            "version": 1,
            "dimensions": {
                "minecraft:overworld": {"bounds": {"min": [-8, 64, -8], "max": [7, 80, 7]}},
                "arena:levels/final": {}
            },
            "players": {"min": 2, "max": 8},
            "spawns": {
                "west": {"position": start, "yaw": 160.0, "pitch": -12.0, "purpose": "start", "team": "red"},
                "east": {"position": end, "yaw": -32.0, "pitch": 8.0, "purpose": "start", "team": "blue"}
            },
            "teams": {
                "red": {"label": "West", "capacity": 4},
                "blue": {"label": "East", "capacity": 4}
            },
            "regions": {"safe": {
                "dimension": "minecraft:overworld",
                "shape": {"kind": "polygon", "vertices": [[-5,-2],[4,-2],[4,2],[-5,2]], "min_y": 64, "max_y": 72},
                "priority": 1, "rules": {"damage": {"type": "boolean", "value": false}}
            }},
            "objectives": {"goal": {
                "kind": "capture", "position": start, "team": "red",
                "fields": {"area": {"type": "region", "value": "safe"}, "ticks": {"type": "integer", "value": 20}}
            }},
            "paths": {"route": [start, end]},
            "markers": {"flag": {"label": "Flag", "position": end, "public": true}},
            "placements": {"statue": {
                "position": end, "asset": ContentId::generate(), "revision": BlobId::digest(b"original"),
                "item": ContentId::generate(), "transform": [[0,0,-1,0.5],[0,1,0,-0.5],[1,0,0,0]]
            }},
            "fields": {"winner": {"type": "objective", "value": "goal"}, "model": {"type": "placement", "value": "statue"}}
        })).unwrap()
    }

    #[test]
    fn a_lobby_checks_all_neutral_starts_from_the_center_of_the_first_block() {
        let mut map = arena();
        let width = LobbyBorder::DEFAULT_DIAMETER;
        assert!(map.check_lobby_starts(width).is_err());
        let first = map.spawns.get_mut("east").unwrap();
        first.team = None;
        first.position.dimension = "minecraft:overworld".into();
        first.position.xyz = [-0.1, 64., -1.9];
        let last = map.spawns.get_mut("west").unwrap();
        last.position.xyz = [299.9, 64., -1.9];
        // Team spawns never receive lobby visitors.
        map.check_lobby_starts(width).unwrap();
        map.spawns.get_mut("west").unwrap().team = None;
        assert!(map.check_lobby_starts(width).is_err());
        map.check_lobby_starts(602).unwrap();
        // The first block's center is (-0.5, -1.5), regardless of the
        // fractions in the authored arrival.
        map.spawns.get_mut("west").unwrap().position.xyz = [255.3, 64., -1.5];
        assert!(map.check_lobby_starts(width).is_err());
        map.spawns.get_mut("west").unwrap().position.xyz = [255.1, 64., -1.5];
        map.check_lobby_starts(width).unwrap();
    }

    #[test]
    fn every_spelling_of_a_placement_has_its_own_identity() {
        let id = "67e55044-10b1-426f-9247-bb680e5fe0c8";
        assert_eq!(placement_id(id).to_string(), id);
        let names = [
            id.to_owned(),
            id.replace('-', ""),
            id.to_uppercase(),
            format!("{{{id}}}"),
            format!("urn:uuid:{id}"),
            "statue".into(),
        ];
        let ids: BTreeSet<_> = names.iter().map(|name| placement_id(name)).collect();
        assert_eq!(ids.len(), names.len());
        assert_eq!(placement_id("statue"), placement_id("statue"));
    }

    #[test]
    fn resolves_only_live_placements_in_the_pinned_registry() {
        let map = arena();
        let placement = &map.placements["statue"];
        let item_model = BlobId::digest(b"item model");
        let registry = json!({
            "schema_version": 1,
            "content": {
                "entries": [
                    {"id": placement.asset, "schema_version": 1, "definition": {"kind": "rig", "data": {
                        "model": {"path": "arena:statue.bbmodel", "hash": placement.revision}
                    }}},
                    {"id": placement.item, "schema_version": 1, "definition": {"kind": "item", "data": {
                        "model": {"path": "arena:item.json", "hash": item_model}
                    }}},
                    {"id": ContentId::generate(), "schema_version": 1, "definition": {"kind": "mob", "data": {
                        "model": placement.asset
                    }}}
                ],
                "retired": [],
                "assets": {"arena:statue.bbmodel": placement.revision, "arena:item.json": item_model}
            }
        });
        let check =
            |value: &serde_json::Value| map.resolve_placements(&serde_json::to_vec(value).unwrap());
        check(&registry).unwrap();
        for (pointer, replacement, expected) in [
            (
                "/content/entries/0/id",
                json!(ContentId::generate()),
                "/placements/statue/asset",
            ),
            (
                "/content/retired",
                json!([placement.item]),
                "/placements/statue/item",
            ),
            (
                "/content/entries/0/definition/kind",
                json!("item"),
                "/placements/statue/asset",
            ),
            (
                "/content/entries/1/definition/kind",
                json!("block"),
                "/placements/statue/item",
            ),
            (
                "/content/assets/arena:item.json",
                json!(placement.revision),
                "/placements/statue/item",
            ),
            (
                "/content/entries/2/id",
                json!(placement.item),
                "/registry/content/entries/2/id",
            ),
            ("/schema_version", json!(2), "/registry/schema_version"),
        ] {
            let mut changed = registry.clone();
            *changed.pointer_mut(pointer).unwrap() = replacement;
            assert_eq!(check(&changed).unwrap_err().path, expected);
        }
        // The represented item may have no model, the placed asset may not.
        let mut bare = registry.clone();
        bare["content"]["entries"][1]["definition"]["data"] =
            json!({"material": "minecraft:paper"});
        check(&bare).unwrap();
        bare["content"]["retired"] = json!([placement.item]);
        assert_eq!(check(&bare).unwrap_err().path, "/placements/statue/item");
        let mut bare = registry.clone();
        bare["content"]["entries"][0]["definition"]["data"] = json!({});
        assert_eq!(check(&bare).unwrap_err().path, "/placements/statue/asset");
        let mut changed = registry;
        changed["content"]["entries"][0]["definition"]["data"]["model"]["hash"] = json!(item_model);
        changed["content"]["assets"]["arena:statue.bbmodel"] = json!(item_model);
        assert_eq!(
            check(&changed).unwrap_err().path,
            "/placements/statue/revision"
        );
    }

    #[test]
    fn schema_accepts_arena_and_rejects_unknown_versions_and_bad_pins() {
        let schema = MapMetadata::schema().into();
        let validator = jsonschema::validator_for(&schema).unwrap();
        let mut document = serde_json::to_value(arena()).unwrap();
        validator.validate(&document).unwrap();
        document["version"] = json!(2);
        assert!(!validator.is_valid(&document));
        document["version"] = json!(1);
        document["placements"]["statue"]["revision"] = json!("latest");
        assert!(!validator.is_valid(&document));
    }

    #[test]
    fn round_trip_multi_dimension_arena_and_pinned_display() {
        let mut map = arena();
        map.validate().unwrap();
        let bytes = serde_json::to_vec(&map).unwrap();
        let restored: MapMetadata = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(restored, map);
        assert_eq!(restored.spawns["west"].yaw, 160.0);
        assert_eq!(restored.spawns["west"].pitch, -12.0);
        map.teams.get_mut("red").unwrap().label = "Sunset".into();
        map.placements.get_mut("statue").unwrap().revision = BlobId::digest(b"new");
        map.validate().unwrap();
        assert_eq!(
            restored.asset_pins().collect::<Vec<_>>(),
            [BlobId::digest(b"original")]
        );
        assert_eq!(map.spawns["west"].team.as_deref(), Some("red"));
        assert_ne!(
            map.placements["statue"].revision,
            restored.placements["statue"].revision
        );
        assert_eq!(serde_json::to_vec(&restored).unwrap(), bytes);
    }

    #[test]
    fn reports_metadata_errors_at_json_pointers() {
        let mut map = arena();
        map.regions.clear();
        assert_eq!(
            map.validate().unwrap_err().path,
            "/objectives/goal/fields/area/value"
        );
        let mut map = arena();
        map.spawns.get_mut("west").unwrap().position.xyz[0] = -8.001;
        assert_eq!(
            map.validate().unwrap_err().path,
            "/spawns/west/position/xyz"
        );
        let mut map = arena();
        map.teams.get_mut("blue").unwrap().capacity = 9;
        assert_eq!(map.validate().unwrap_err().path, "/teams/blue/capacity");
        let mut map = arena();
        map.version = 2;
        assert_eq!(map.validate().unwrap_err().path, "/version");
        let mut map = arena();
        map.fields
            .insert("a/b~".into(), GameField::Number(f64::NAN));
        assert_eq!(map.validate().unwrap_err().path, "/fields/a~1b~0/value");
        let mut map = arena();
        map.placements.clear();
        assert_eq!(map.validate().unwrap_err().path, "/fields/model/value");
    }

    #[test]
    fn rejects_ambiguous_dimension_paths_and_crossing_polygons() {
        for id in [
            "missing_namespace",
            "x:../a",
            "x:/a",
            "x:a//b",
            "..:x",
            "x:a\\b",
            "x:a:2",
        ] {
            assert!(!valid_dimension(id));
        }
        assert!(!simple_polygon(&[[0, 0], [1, 1], [1, 0], [0, 1]]));
        assert!(!simple_polygon(&[[0, 0], [1, 1], [2, 2]]));
        assert!(simple_polygon(&[
            [i32::MIN, i32::MAX],
            [i32::MAX, i32::MAX],
            [i32::MIN, i32::MIN]
        ]));
    }
}
