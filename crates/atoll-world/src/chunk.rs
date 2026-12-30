//! Shared view of modern Java Anvil chunks. The original, bounded NBT document
//! remains authoritative even when a consumer only needs a few modeled fields.

pub mod contents;
mod lighting;
pub(crate) mod links;
mod nbt;
pub mod schematic;

use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
};

use nbt::{Compound, Tag};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Maximum size of one expanded document, including all arrays and strings.
pub const MAX_NBT_BYTES: usize = 16 * 1024 * 1024;

type Result<T> = std::result::Result<T, ChunkError>;

/// Validation failure within a single document. The region reader supplies the file path.
#[derive(Clone, Debug, Eq, PartialEq, Error)]
pub enum ChunkError {
    /// No object was stored at the requested coordinates.
    #[error("absent chunk")]
    Absent,
    /// Broken binary structure or exhausted parser budget.
    #[error("nbt[{offset}]: {reason}")]
    Malformed {
        /// Byte offset in the expanded document.
        offset: usize,
        /// Diagnostic without any untrusted content.
        reason: &'static str,
    },
    /// A recognized tag violates the selected format.
    #[error("{path}: {reason}")]
    Invalid {
        /// Field or array element relative to the document root.
        path: String,
        /// Validation rule that failed.
        reason: &'static str,
    },
    /// No decoder for this data version.
    #[error("DataVersion: unsupported version {0}")]
    Unsupported(i32),
    /// Opaque native terrain can be restored but has no Anvil projection.
    #[error("native PCHK terrain requires a native decoder")]
    Native,
}

fn invalid(path: impl Into<String>, reason: &'static str) -> ChunkError {
    ChunkError::Invalid {
        path: path.into(),
        reason,
    }
}

/// Recognize 1.18 section-based Anvil through the pinned Java 26.4.1 release.
/// This import range is independent of the runtime's narrower conversion range.
pub fn check_version(version: i32) -> Result<()> {
    match version {
        2844..=5141 => Ok(()),
        _ => Err(ChunkError::Unsupported(version)),
    }
}

/// Validate the binary structure of a named, decompressed NBT document.
pub fn validate_nbt(nbt: &[u8]) -> Result<()> {
    nbt::root(nbt).map(drop)
}

/// Names under which a server records which item definition a stack belongs to.
const IDENTITY: &[u8] = b"atoll:";

/// A document from outside without the identities of custom items, or `None` if
/// it has none. A server turns every stack with such an identity into the real
/// item, so only a world that our own servers saved may bring them along.
pub(crate) fn without_identities(nbt: &[u8], named: bool) -> Result<Option<Vec<u8>>> {
    nbt::without(nbt, named, nbt::MAX_TAGS, IDENTITY)
}

/// Tags in one chunk of a world that anybody may have made.
pub(crate) const UPLOAD_TAGS: usize = nbt::MAX_TAGS;
/// Tags in one chunk of a world that our own servers saved.
pub(crate) const SAVED_TAGS: usize = nbt::MAX_CHUNK_TAGS;

/// The same for a chunk of a region file, which may hold up to `tags`.
pub(crate) fn chunk_without_identities(
    nbt: &[u8],
    named: bool,
    tags: usize,
) -> Result<Option<Vec<u8>>> {
    nbt::without(nbt, named, tags, IDENTITY)
}

// Never serialize the raw player compound. Books, custom items and other
// nested tags can contain arbitrary text and references to other players.
pub(crate) fn player_summary(bytes: &[u8]) -> Result<serde_json::Value> {
    let data = nbt::root(bytes)?;
    // The engine also writes counters into the player compound. Rebuild
    // numeric category and registry IDs instead of exporting arbitrary keys.
    let mut statistics = Vec::new();
    if let Some(stats) = data.child("Statistics")? {
        for (&key, field) in &stats.fields {
            if let Ok(key) = str::from_utf8(key)
                && let Some((category, statistic)) = key.split_once(':')
                && let Ok(category @ 0..=8) = category.parse::<u8>()
                && let Ok(statistic) = statistic.parse::<u16>()
                && let Tag::Int(value) = &field.value
            {
                statistics.push(serde_json::json!({
                    "category":category, "statistic":statistic, "value":value,
                }));
            }
        }
    }
    Ok(serde_json::json!({
        "level": data.int("XpLevel")?,
        "experience": data.int("XpTotal")?,
        "score": data.int("Score")?,
        "statistics": statistics,
        "game_mode": data.int("playerGameType")?,
        "inventory_stacks": data.list("Inventory", 10)?.len(),
        "ender_chest_stacks": data.list("EnderItems", 10)?.len(),
    }))
}

// Step 22 refuses native payloads requiring a data fix. Unlike historical
// Anvil, an omitted version in a native record cannot inherit the level's.
pub(crate) fn check_native_nbt(nbt: &[u8]) -> Result<()> {
    let root = nbt::chunk(nbt, nbt.starts_with(&[10, 0, 0]))?;
    if root.int("DataVersion")? != Some(crate::DATA_VERSION) {
        return Err(invalid("DataVersion", "native record requires conversion"));
    }
    Ok(())
}

/// Read the data version and optional game name from decompressed `level.dat`.
pub fn level_version(nbt: &[u8]) -> Result<(i32, Option<String>)> {
    let root = nbt::root(nbt)?;
    let data = root.child("Data")?.unwrap_or(&root);
    let version = data.child("Version")?;
    let version_id = version.map(|v| v.int("Id")).transpose()?.flatten();
    let id = data
        .int("DataVersion")?
        .or(version_id)
        .ok_or_else(|| invalid("Data.DataVersion", "missing version"))?;
    check_version(id)?;
    let name = version.map(|v| v.text("Name")).transpose()?.flatten();
    Ok((id, name.map(str::to_owned)))
}

/// Match LevelData's defaults and the order in which the engine reads the
/// modern spawn compound and the older per-axis overrides.
pub(crate) fn level_spawn(nbt: &[u8]) -> Result<[i32; 3]> {
    let root = nbt::root(nbt)?;
    let data = root.child("Data")?.unwrap_or(&root);
    let mut pos = [0, 200, 0];
    if let Some(Tag::Compound(spawn)) = data.get("spawn")
        && let Some(Tag::Ints(bytes)) = spawn.get("pos")
        && let [x, y, z, ..] = bytes.as_chunks::<4>().0
    {
        pos = [*x, *y, *z].map(i32::from_be_bytes);
    }
    for (axis, key) in pos.iter_mut().zip(["SpawnX", "SpawnY", "SpawnZ"]) {
        if let Some(Tag::Int(value)) = data.get(key) {
            *axis = *value;
        }
    }
    Ok(pos)
}

/// Before Minecraft 26, `level.dat` held the generator of each dimension. The
/// engine reads it from a file of its own and takes a normal world without one.
/// Returns the document of that file, or `None` if the level has no seed.
pub(crate) fn generator_settings(level: &[u8], version: i32) -> Result<Option<Vec<u8>>> {
    let root = nbt::root(level)?;
    let data = root.child("Data")?.unwrap_or(&root);
    let Some(Tag::Compound(settings)) = data.get("WorldGenSettings") else {
        return Ok(None);
    };
    if !has_seed(settings) {
        return Ok(None);
    }
    let mut out = b"\x0a\0\0\x03\0\x0bDataVersion".to_vec();
    out.extend(version.to_be_bytes());
    out.extend(b"\x0a\0\x04data");
    // The span ends with the end tag of the compound.
    out.extend(&level[settings.span.clone()]);
    out.push(0);
    complete_generator(&mut out)?;
    Ok(Some(out))
}

// The parser uses Integral for both bytes and longs. Pumpkin requires a long.
fn has_seed(data: &Compound<'_>) -> bool {
    data.fields
        .get(b"seed".as_slice())
        .is_some_and(|field| matches!(field.value, Tag::Integral(_)) && field.span.len() == 8)
}

// Follow the engine's world_gen_settings_payload through Java and Paper wrappers.
fn settings_payload<'a, 'nbt>(mut data: &'a Compound<'nbt>) -> Option<&'a Compound<'nbt>> {
    loop {
        if has_seed(data) {
            return Some(data);
        }
        data = data
            .child("data")
            .ok()
            .flatten()
            .or_else(|| data.child("Data").ok().flatten())?;
    }
}

/// Whether the engine will use this file. Supply only the missing part of the
/// overworld generator, keeping the seed, other dimensions and unknown tags.
pub(crate) fn complete_generator(nbt: &mut Vec<u8>) -> Result<bool> {
    let root = nbt::root(nbt)?;
    let Some(settings) = settings_payload(&root) else {
        return Ok(false);
    };
    let (parent, tag) = match settings.child("dimensions")? {
        None => (settings, crate::platform::void_dimensions()),
        Some(all) => match all.child("minecraft:overworld")? {
            None => (all, crate::platform::void_overworld()),
            Some(world) if world.child("generator")?.is_none() => {
                (world, crate::platform::void_generator())
            }
            Some(_) => return Ok(true),
        },
    };
    // Insert before this compound's end tag. Check the enlarged document
    // against the same size, depth and tag limits as the original.
    let end = parent.span.end - 1;
    nbt.splice(end..end, tag);
    validate_nbt(nbt)?;
    Ok(true)
}

const VOID: &str = "minecraft:the_void";

/// The flat generator chooses a biome independently of its block layers.
fn flat_layers<'a, 'nbt>(dimension: &'a Tag<'nbt>) -> Option<(&'a str, &'a [Tag<'nbt>])> {
    let dimension = dimension.compound("dimensions").ok()?;
    let generator = dimension.child("generator").ok().flatten()?;
    if !matches!(generator.text("type"), Ok(Some("minecraft:flat"))) {
        return None;
    }
    match generator.get("settings")? {
        Tag::Text(preset) if *preset == VOID.as_bytes() || *preset == b"the_void" => {
            Some((VOID, &[]))
        }
        Tag::Compound(settings) => Some((
            settings.text("biome").ok().flatten()?,
            settings.list("layers", 10).ok()?,
        )),
        _ => None,
    }
}

/// FlatGenerator fills the Overworld from the bottom up, skipping layers
/// with nonpositive height and using air for unknown blocks.
fn no_flat_ground(layers: &[Tag<'_>]) -> bool {
    let mut remaining = 384;
    for layer in layers {
        let Ok(layer) = layer.compound("layers") else {
            return false;
        };
        let Ok(Some(name)) = layer.text("block") else {
            return false;
        };
        let height = match layer.get("height") {
            None => Some(1),
            Some(Tag::Int(n)) => Some(*n),
            Some(Tag::Short(n)) => Some(i32::from(*n)),
            Some(Tag::Integral(n)) => i32::try_from(*n).ok(),
            _ => None,
        };
        let Some(height) = height else { return false };
        if height > 0 && remaining > 0 {
            let id = name.strip_prefix("minecraft:").unwrap_or(name);
            if !matches!(id, "air" | "cave_air" | "void_air")
                && crate::blocks::block(name).is_some()
            {
                return false;
            }
            remaining -= height;
        }
    }
    true
}

/// Whether the Overworld generator leaves the spawn column empty. A file
/// without a seed is skipped by the engine, which tries the next file.
pub(crate) fn overworld_generates_only_air(settings: &[u8]) -> Result<Option<bool>> {
    let root = nbt::root(settings)?;
    let Some(data) = settings_payload(&root) else {
        return Ok(None);
    };
    Ok(Some(
        data.child("dimensions")?
            .and_then(|all| all.get("minecraft:overworld"))
            .and_then(flat_layers)
            .is_some_and(|(_, layers)| no_flat_ground(layers)),
    ))
}

/// Only a void biome can replace the void chunks omitted from a save.
pub(crate) fn void_dimensions(settings: &[u8]) -> Result<BTreeSet<String>> {
    let root = nbt::root(settings)?;
    let Some(data) = settings_payload(&root) else {
        return Ok(BTreeSet::new());
    };
    let Some(dimensions) = data.child("dimensions")? else {
        return Ok(BTreeSet::new());
    };
    Ok(dimensions
        .fields
        .iter()
        .filter(|(_, field)| {
            let Some((VOID, layers)) = flat_layers(&field.value) else {
                return false;
            };
            layers.iter().all(|layer| {
                layer.compound("layers").is_ok_and(|layer| {
                    matches!(layer.text("block"), Ok(Some("minecraft:air" | "air")))
                })
            })
        })
        .filter_map(|(name, _)| str::from_utf8(name).ok().map(str::to_owned))
        .collect())
}

/// Independent Anvil indexes at the same chunk coordinates.
#[derive(
    Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum ChunkKind {
    /// Terrain, light and embedded block entities.
    Terrain,
    /// Separate entity records.
    Entities,
    /// Point-of-interest records.
    Poi,
}

/// An indexed location. A missing or unreadable object cannot be mistaken for air.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Chunk {
    /// No region entry.
    Absent,
    /// Valid saved data with no occupied blocks or records.
    Empty(ChunkData),
    /// Decoded terrain or records.
    Present(ChunkData),
    /// Invalid structure, coordinates or palette.
    Corrupt(ChunkError),
    /// The file needs a different decoder.
    Unsupported(ChunkError),
}

/// Validated projection of the original bytes at one region location.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ChunkData {
    /// Authoritative uncompressed NBT, including unknown tags in original order.
    pub nbt: Vec<u8>,
    /// Effective data version for this chunk.
    pub data_version: i32,
    /// Source index.
    pub kind: ChunkKind,
    /// Absolute chunk coordinates, in X,Z order.
    pub position: [i32; 2],
    /// Original generation status, accepting both Java and Pumpkin spellings.
    pub status: Option<String>,
    /// Terrain sections keyed by signed section Y.
    pub sections: BTreeMap<i32, Section>,
    records: Vec<Range<usize>>,
}

fn stage_payload(stage: &str) -> Result<Vec<u8>> {
    let len = u16::try_from(stage.len()).map_err(|_| invalid("status", "name too long"))?;
    Ok(len.to_be_bytes().into_iter().chain(stage.bytes()).collect())
}

impl ChunkData {
    /// The engine looks for the top non-air block anywhere in this column.
    pub(crate) fn column_has_block(&self, x: i32, z: i32) -> bool {
        let [x, z] = [x, z].map(|v| v.rem_euclid(16) as u8);
        self.sections
            .values()
            .filter_map(|s| s.blocks.as_ref())
            .any(|blocks| (0..16).any(|y| blocks.get(x, y, z).is_some_and(BlockState::non_air)))
    }

    /// Older chunks can move to noise_biomes during the upgrade. Pumpkin
    /// then reads the retrogen target as the actual generation stage.
    fn retrogen_target<'a, 'nbt>(
        &self,
        root: &'a Compound<'nbt>,
        stage: &str,
    ) -> Result<Option<&'a nbt::Field<'nbt>>> {
        let old = self.data_version < 5116;
        let moves_to_noise_biomes = old
            && !matches!(
                stage,
                "minecraft:empty" | "minecraft:structure_starts" | "minecraft:structure_references"
            );
        if stage != "minecraft:noise_biomes" && !moves_to_noise_biomes {
            return Ok(None);
        }
        let key = if old && root.get("below_zero_retrogen").is_some() {
            "below_zero_retrogen"
        } else {
            "retrogen"
        };
        Ok(root
            .child(key)?
            .and_then(|data| data.fields.get(b"target_status".as_slice())))
    }

    // Both the spawn check and static delivery must see the same effective
    // stage as the engine, including a target left by a world upgrade.
    fn generation_at(&self, stages: &[&str]) -> Result<bool> {
        let Some(stage) = self.status.as_deref() else {
            return Ok(false);
        };
        if self.data_version < 5116 || stage == "minecraft:noise_biomes" {
            let root = nbt::chunk(&self.nbt, true)?;
            if let Some(field) = self.retrogen_target(&root, stage)? {
                return Ok(stages.contains(&field.value.text("retrogen.target_status")?));
            }
        }
        Ok(stages.contains(&stage))
    }

    /// A chunk at or beyond features will not get new terrain under spawn.
    pub(crate) fn spawn_terrain_finished(&self) -> Result<bool> {
        self.generation_at(&[
            "minecraft:features",
            "minecraft:initialize_light",
            "minecraft:light",
            "minecraft:spawn",
            "minecraft:full",
        ])
    }

    /// Stored-only servers can admit only the final generation stage.
    pub(crate) fn terrain_complete(&self) -> Result<bool> {
        self.generation_at(&["minecraft:full"])
    }

    /// Return the bytes to store for an import. Pumpkin treats a missing
    /// status or a name without its namespace as terrain to generate again.
    /// Consume the view because changing a tag invalidates record offsets.
    pub(crate) fn import_nbt(mut self, tags: usize) -> Result<Vec<u8>> {
        if self.kind != ChunkKind::Terrain {
            return Ok(self.nbt);
        }
        let Some(status) = self
            .status
            .as_deref()
            .or_else(|| self.has_blocks().then_some("full"))
        else {
            return Ok(self.nbt);
        };
        let Some(stage) = self.import_stage(status, "status")? else {
            return Ok(self.nbt);
        };
        let old = self.data_version < 5116;
        if !old && stage == status && stage != "minecraft:noise_biomes" {
            return Ok(self.nbt);
        }

        let root = nbt::bounded(&self.nbt, true, tags)?;
        let mut changes = Vec::new();
        if stage != status {
            for key in ["Status", "status"] {
                if let Some(field) = root.fields.get(key.as_bytes()) {
                    changes.push((field.span.clone(), stage_payload(&stage)?));
                }
            }
        }
        // The 5013 fix defaults a missing Status to Empty. The 5116 fix
        // then moves that value over status. Keep any existing spelling too:
        // Pumpkin's modern Anvil writer still uses Status with 4³ biomes.
        let key = if old { "Status" } else { "status" };
        if root.get(key).is_none() {
            let mut field = vec![8, 0, 6];
            field.extend(key.as_bytes());
            field.extend(stage_payload(&stage)?);
            let end = root.span.end - 1;
            changes.push((end..end, field));
        }
        if let Some(field) = self.retrogen_target(&root, &stage)? {
            let target = field.value.text("retrogen.target_status")?;
            if let Some(name) = self.import_stage(target, "retrogen.target_status")?
                && name != target
            {
                changes.push((field.span.clone(), stage_payload(&name)?));
            }
        }
        if !changes.is_empty() {
            changes.sort_unstable_by_key(|(span, _)| std::cmp::Reverse(span.start));
            for (span, value) in changes {
                self.nbt.splice(span, value);
            }
            nbt::bounded(&self.nbt, true, tags)?;
        }
        Ok(self.nbt)
    }

    fn import_stage(&self, status: &str, path: &str) -> Result<Option<String>> {
        let stage = status.strip_prefix("minecraft:").unwrap_or(status);
        match stage {
            "empty"
            | "structure_starts"
            | "structure_references"
            | "noise_biomes"
            | "biomes"
            | "terrain"
            | "noise"
            | "surface"
            | "carvers"
            | "features"
            | "initialize_light"
            | "light"
            | "spawn"
            | "full" => Ok(Some(format!("minecraft:{stage}"))),
            _ if self.has_blocks() => Err(invalid(
                path,
                "unknown generation stage in a populated chunk",
            )),
            _ => Ok(None),
        }
    }

    fn has_blocks(&self) -> bool {
        self.sections
            .values()
            .filter_map(|s| s.blocks.as_ref())
            .any(Palette::occupied)
    }

    /// Whether a void world has the same biome everywhere in this chunk.
    pub(crate) fn has_void_biomes(&self) -> bool {
        self.sections.values().all(|section| {
            [&section.biomes, &section.noise_biomes]
                .into_iter()
                .flatten()
                .all(|biomes| biomes.entries.iter().all(|biome| biome == VOID))
        })
    }

    /// Original compound payloads of block entities, entities or points of interest.
    /// Each slice starts at its first named tag and includes the end tag.
    pub fn records(&self) -> impl Iterator<Item = &[u8]> {
        self.records
            .iter()
            .filter_map(|span| self.nbt.get(span.clone()))
    }
}

/// One 16³ section. Light-only sections and partially generated terrain are valid.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Section {
    /// Explicit block states with their properties.
    pub blocks: Option<Palette<BlockState>>,
    /// Final biome samples, when generated.
    pub biomes: Option<Palette<String>>,
    /// Coarse generation samples when stored separately.
    pub noise_biomes: Option<Palette<String>>,
    /// Two block light samples per byte, low nibble first.
    pub block_light: Option<Vec<u8>>,
    /// Two sky light samples per byte, low nibble first.
    pub sky_light: Option<Vec<u8>>,
}

/// Block identity independent of palette order and runtime numeric IDs.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BlockState {
    /// Block resource identifier.
    pub name: String,
    /// Named properties such as facing or waterlogged state.
    pub properties: BTreeMap<String, String>,
}

/// Checked samples, with no index allocation for a uniform section.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Palette<T> {
    /// Entries in on-disk order.
    pub entries: Vec<T>,
    side: usize,
    indices: Vec<u16>,
}

impl<T> Palette<T> {
    /// Number of samples per axis, either 4 or 16.
    pub fn resolution(&self) -> usize {
        self.side
    }

    /// Look up a section-local block coordinate in either sampling layout.
    pub fn get(&self, x: u8, y: u8, z: u8) -> Option<&T> {
        if x >= 16 || y >= 16 || z >= 16 {
            return None;
        }
        let [x, y, z] = [x, y, z].map(|v| usize::from(v) * self.side / 16);
        let offset = (y * self.side + z) * self.side + x;
        let index = self.indices.get(offset).copied().unwrap_or(0);
        self.entries.get(usize::from(index))
    }
}

impl BlockState {
    /// Fill omitted properties from the pinned game's block catalog.
    /// Leave explicit values and blocks outside the catalog unchanged.
    pub fn complete_properties(&mut self) {
        crate::blocks::complete(self);
    }

    fn non_air(&self) -> bool {
        !matches!(
            self.name.as_str(),
            "minecraft:air" | "minecraft:cave_air" | "minecraft:void_air" | "air"
        )
    }
}

impl Palette<BlockState> {
    fn occupied(&self) -> bool {
        // A writer may have left unused states in the palette after editing.
        if self.indices.is_empty() {
            self.entries.first().is_some_and(BlockState::non_air)
        } else {
            self.indices
                .iter()
                .any(|&i| self.entries[usize::from(i)].non_air())
        }
    }
}

impl Chunk {
    /// Decode one expanded payload at its expected region location. A mixed-version
    /// save can contain chunks older than its level metadata.
    pub fn decode(nbt: Vec<u8>, x: i32, z: i32, world_version: i32, kind: ChunkKind) -> Self {
        Self::decode_within(nbt, [x, z], world_version, kind, SAVED_TAGS)
    }

    /// Decode a chunk that may hold at most `tags`.
    pub(crate) fn decode_within(
        nbt: Vec<u8>,
        position: [i32; 2],
        world_version: i32,
        kind: ChunkKind,
        tags: usize,
    ) -> Self {
        match decode(nbt, position, world_version, kind, tags) {
            Ok(data) => {
                let occupied = !data.records.is_empty() || data.has_blocks();
                if occupied {
                    Self::Present(data)
                } else {
                    Self::Empty(data)
                }
            }
            Err(error @ ChunkError::Unsupported(_)) => Self::Unsupported(error),
            Err(error) => Self::Corrupt(error),
        }
    }

    /// Require a saved, readable object while admitting explicitly empty chunks.
    pub fn into_data(self) -> Result<ChunkData> {
        match self {
            Self::Present(data) | Self::Empty(data) => Ok(data),
            Self::Corrupt(error) | Self::Unsupported(error) => Err(error),
            Self::Absent => Err(ChunkError::Absent),
        }
    }
}

fn decode(
    nbt: Vec<u8>,
    position: [i32; 2],
    world_version: i32,
    kind: ChunkKind,
    tags: usize,
) -> Result<ChunkData> {
    check_version(world_version)?;
    let root = nbt::bounded(
        &nbt,
        kind != ChunkKind::Entities || nbt.starts_with(&[10, 0, 0]),
        tags,
    )?;
    let data_version = root.int("DataVersion")?.unwrap_or(world_version);
    check_version(data_version)?;
    let mut sections = BTreeMap::new();
    let mut records = Vec::new();
    let mut status = None;
    match kind {
        ChunkKind::Terrain => {
            check_position(&root, ["xPos", "zPos"], position)?;
            let modern = root.text("status")?;
            let legacy = root.text("Status")?;
            if modern.is_some() && legacy.is_some() && modern != legacy {
                return Err(invalid("status", "conflicting status tags"));
            }
            status = modern.or(legacy).map(str::to_owned);
            if status.is_none() && root.get("sections").is_none() {
                return Err(invalid("sections", "missing terrain and generation status"));
            }
            // Java switched to block-resolution biomes at 5116. The pinned
            // Pumpkin writer still emits Status and 4³ samples even at 5141.
            let side = if data_version >= 5116 && legacy.is_none() {
                16
            } else {
                4
            };
            let list = root.list("sections", 10)?;
            if list.len() > 256 {
                return Err(invalid("sections", "too many sections"));
            }
            for (i, section) in list.iter().enumerate() {
                let section = section.compound("sections")?;
                let y = height(section, i)?;
                let decoded = Section::decode(section, i, side)?;
                if sections.insert(y, decoded).is_some() {
                    return Err(invalid(format!("sections[{i}].Y"), "duplicate section"));
                }
            }
            record_spans(&root, "block_entities", &mut records)?;
        }
        ChunkKind::Entities => {
            entity_position(&root, position)?;
            record_spans(&root, "Entities", &mut records)?;
        }
        ChunkKind::Poi => {
            if let Some(sections) = root.child("Sections")? {
                for section in sections.fields.values() {
                    record_spans(section.value.compound("Sections")?, "Records", &mut records)?;
                }
            }
        }
    }
    Ok(ChunkData {
        nbt,
        data_version,
        kind,
        position,
        status,
        sections,
        records,
    })
}

fn entity_position(root: &Compound<'_>, position: [i32; 2]) -> Result<()> {
    check_position(root, ["Position-X", "Position-Z"], position)?;
    if let Some(tag) = root.get("Position") {
        let expected = position.map(i32::to_be_bytes);
        if !matches!(tag, Tag::Ints(bytes) if *bytes == expected.as_flattened()) {
            return Err(invalid(
                "Position",
                "entity coordinates disagree with region",
            ));
        }
    }
    Ok(())
}

fn height(section: &Compound<'_>, i: usize) -> Result<i32> {
    match section.get("Y") {
        Some(Tag::Int(y)) => Some(*y),
        Some(Tag::Short(y)) => Some(i32::from(*y)),
        Some(Tag::Integral(y)) => i32::try_from(*y).ok(),
        _ => None,
    }
    .ok_or_else(|| invalid(format!("sections[{i}].Y"), "missing or invalid height"))
}

fn check_position(root: &Compound<'_>, keys: [&str; 2], position: [i32; 2]) -> Result<()> {
    for (field, expected) in keys.into_iter().zip(position) {
        if root.int(field)?.is_some_and(|n| n != expected) {
            return Err(invalid(field, "coordinates disagree with region"));
        }
    }
    Ok(())
}

fn record_spans(root: &Compound<'_>, field: &str, records: &mut Vec<Range<usize>>) -> Result<()> {
    for record in root.list(field, 10)? {
        records.push(record.compound(field)?.span.clone());
    }
    Ok(())
}

impl Section {
    fn decode(section: &Compound<'_>, index: usize, biome_side: usize) -> Result<Self> {
        let path = |key: &str| format!("sections[{index}].{key}");
        let light = |key: &str| match section.get(key) {
            None => Ok(None),
            Some(Tag::Bytes(bytes)) if bytes.len() == 2048 => Ok(Some(bytes.to_vec())),
            _ => Err(invalid(path(key), "expected 2048 light bytes")),
        };
        let biome = |key: &str, side| {
            section
                .child(key)?
                .map(|value| {
                    palette(value, &path(key), side, 8, |tag| {
                        Ok(tag.text("biome")?.to_owned())
                    })
                })
                .transpose()
        };
        let blocks = section
            .child("block_states")?
            .map(|value| palette(value, &path("block_states"), 16, 10, block_state))
            .transpose()?;
        Ok(Self {
            blocks,
            biomes: biome("biomes", biome_side)?,
            noise_biomes: biome("noise_biomes", 4)?,
            block_light: light("BlockLight")?,
            sky_light: light("SkyLight")?,
        })
    }
}

fn block_state(tag: &Tag<'_>) -> Result<BlockState> {
    let state = tag.compound("palette")?;
    let name = state
        .text("Name")?
        .ok_or_else(|| invalid("Name", "missing block name"))?;
    let mut properties = BTreeMap::new();
    if let Some(fields) = state.child("Properties")? {
        for (&key, value) in &fields.fields {
            let key =
                str::from_utf8(key).map_err(|_| invalid("Properties", "invalid property name"))?;
            properties.insert(key.to_owned(), value.value.text("Properties")?.to_owned());
        }
    }
    Ok(BlockState {
        name: name.to_owned(),
        properties,
    })
}

fn palette<T>(
    value: &Compound<'_>,
    path: &str,
    side: usize,
    kind: u8,
    read_entry: impl Fn(&Tag<'_>) -> Result<T>,
) -> Result<Palette<T>> {
    let values = value.list("palette", kind)?;
    let count = side.pow(3);
    if values.is_empty() || values.len() > count {
        return Err(invalid(format!("{path}.palette"), "invalid palette size"));
    }
    let entries = values.iter().map(read_entry).collect::<Result<Vec<_>>>()?;
    let mut indices = Vec::new();
    let data = match value.get("data") {
        None if entries.len() == 1 => &[][..],
        Some(Tag::Longs(bytes)) => *bytes,
        _ => return Err(invalid(format!("{path}.data"), "expected packed longs")),
    };
    if entries.len() > 1 || !data.is_empty() {
        // Since 1.16 samples do not cross word boundaries. Ignore unused high
        // bits but validate every addressable sample, including the final word.
        let min_bits = if kind == 10 { 4 } else { 1 };
        let bits = (entries.len() - 1)
            .checked_ilog2()
            .map_or(0, |v| v + 1)
            .max(min_bits) as usize;
        let per_word = 64 / bits;
        if data.len() != 8 * count.div_ceil(per_word) {
            return Err(invalid(format!("{path}.data"), "wrong packed length"));
        }
        let mask = (1_u64 << bits) - 1;
        indices.reserve(count);
        for bytes in data.as_chunks::<8>().0 {
            let mut word = u64::from_be_bytes(*bytes);
            for _ in 0..per_word.min(count - indices.len()) {
                let index = (word & mask) as u16;
                if usize::from(index) >= entries.len() {
                    return Err(invalid(
                        format!("{path}.data[{}]", indices.len()),
                        "index outside palette",
                    ));
                }
                indices.push(index);
                word >>= bits;
            }
        }
    }
    Ok(Palette {
        entries,
        side,
        indices,
    })
}

#[cfg(test)]
mod tests;
