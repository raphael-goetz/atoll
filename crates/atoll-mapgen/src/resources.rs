//! Bake reusable quads from the exact resource layers pinned to the snapshot.
//! Atoll's compiler has already applied project overlays and generated carriers.

pub(crate) mod archive;
mod biome;
pub(crate) use biome::Tints;
mod entities;
mod geometry;
mod state;

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Weak},
};

use atoll_model::RuntimeRig;
use atoll_store::BlobId;
use atoll_types::ContentId;
use atoll_world::{Placement, chunk::BlockState};
use serde::Deserialize;

use crate::{Error, Pass};
use archive::Assets;
use geometry::{Element, Orientation, Shape, Transform};
use state::{Apply, Program};

const MAX_QUADS: usize = 4096;
const MODEL_CACHE: usize = 16 << 20;

pub(crate) struct Model {
    pub(crate) quads: Vec<Quad>,
    pub(crate) occludes: bool,
    pub(crate) diagnostic: Option<String>,
    pub(crate) digest: BlobId,
}

pub(crate) struct Quad {
    pub(crate) positions: [[f32; 3]; 4],
    pub(crate) uv: [[f32; 2]; 4],
    pub(crate) cull: Option<[i8; 3]>,
    pub(crate) tinted: bool,
    pub(crate) dye: Option<[u8; 3]>,
    pub(crate) water: bool,
    pub(crate) texture: Arc<Texture>,
    pub(crate) pass: Pass,
}

pub(crate) struct Texture {
    pub(crate) id: BlobId,
    pub(crate) width: u16,
    pub(crate) height: u16,
    pub(crate) rgba: Vec<u8>,
    pub(crate) average: [u8; 4],
    pub(crate) vanilla_path: Option<String>,
    pass: Pass,
}

impl Texture {
    fn solid(color: [u8; 4]) -> Arc<Self> {
        Arc::new(Self {
            id: BlobId::digest(&color),
            width: 1,
            height: 1,
            rgba: color.to_vec(),
            average: color,
            vanilla_path: None,
            pass: Self::classify(&color),
        })
    }

    fn classify(rgba: &[u8]) -> Pass {
        let mut pass = Pass::Opaque;
        for alpha in rgba.iter().skip(3).step_by(4) {
            match alpha {
                255 => (),
                0 => pass = Pass::Cutout,
                _ => return Pass::Translucent,
            }
        }
        pass
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Registry {
    rigs: BTreeMap<ContentId, RuntimeRig>,
    allocations: Allocations,
    content: Inventory,
}

// Project just the identity fields needed for placement checks. The gameplay
// definitions for the rest of the catalog stay in the immutable registry.
#[derive(Default, Deserialize)]
struct Inventory {
    #[serde(default)]
    assets: BTreeMap<String, BlobId>,
    #[serde(default)]
    retired: BTreeSet<ContentId>,
    #[serde(default, deserialize_with = "index_entries")]
    entries: BTreeMap<ContentId, Binding>,
}

fn index_entries<'de, D: serde::Deserializer<'de>>(
    input: D,
) -> Result<BTreeMap<ContentId, Binding>, D::Error> {
    #[derive(Deserialize)]
    struct Entry {
        id: ContentId,
        definition: Binding,
    }
    let entries = Vec::<Entry>::deserialize(input)?;
    let mut output = BTreeMap::new();
    for entry in entries {
        if output.insert(entry.id, entry.definition).is_some() {
            return Err(serde::de::Error::custom("duplicate content ID"));
        }
    }
    Ok(output)
}

#[derive(Deserialize)]
struct Binding {
    kind: String,
    data: BindingData,
}

#[derive(Deserialize)]
struct BindingData {
    model: Option<Source>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Source {
    Asset { path: String, hash: BlobId },
    Other(serde::de::IgnoredAny),
}

impl Inventory {
    fn resolve(&self, id: ContentId, kinds: &[&str]) -> Option<BlobId> {
        let binding = self.entries.get(&id)?;
        if self.retired.contains(&id) || !kinds.contains(&binding.kind.as_str()) {
            return None;
        }
        let Source::Asset { path, hash } = binding.data.model.as_ref()? else {
            return None;
        };
        (self.assets.get(path) == Some(hash)).then_some(*hash)
    }

    /// Is this a live item? One without a model uses the look of its base
    /// material; a model that is set must be an asset of this registry.
    fn represents(&self, id: ContentId) -> bool {
        self.entries.get(&id).is_some_and(|binding| {
            binding.kind == "item" && !self.retired.contains(&id) && binding.data.model.is_none()
        }) || self.resolve(id, &["item"]).is_some()
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Allocations {
    item_models: BTreeMap<ContentId, String>,
}

type Programs = BTreeMap<BTreeMap<String, String>, Program>;

pub(crate) struct Resources {
    assets: Assets,
    registry: Registry,
    palette: bool,
    programs: BTreeMap<String, Programs>,
    biomes: BTreeMap<String, Option<biome::Colors>>,
    memory: Memory,
}

// Dropping the lookup table need not drop every model. The mesher holds
// references in up to three live slices. Keep charging those until released.
#[derive(Default)]
struct Memory {
    cached: usize,
    live: Vec<(Weak<Model>, usize)>,
    retained: usize,
}

impl Memory {
    fn evict(&mut self) {
        self.cached = 0;
        self.live.retain(|(entry, _)| entry.strong_count() > 0);
        self.retained = self.live.iter().map(|(_, size)| size).sum();
    }

    fn record(&mut self, model: Arc<Model>) -> Arc<Model> {
        let charge = 512 + model.quads.capacity() * size_of::<Quad>();
        self.cached += charge;
        self.live.push((Arc::downgrade(&model), charge));
        model
    }
}

impl Resources {
    pub(crate) fn new(
        vanilla: Option<&[u8]>,
        pack: Option<&[u8]>,
        registry: Option<&[u8]>,
    ) -> Result<Self, Error> {
        let mut assets = Assets::default();
        if let Some(data) = vanilla {
            assets.layer(data, true)?;
        }
        if let Some(data) = pack {
            assets.layer(data, false)?;
        }
        if registry.is_some_and(|bytes| bytes.len() > 8 << 20) {
            return Err(Error::Budget);
        }
        let registry = registry
            .map(serde_json::from_slice)
            .transpose()?
            .unwrap_or_default();
        Ok(Self {
            assets,
            registry,
            palette: vanilla.is_none(),
            programs: BTreeMap::new(),
            biomes: BTreeMap::new(),
            memory: Memory::default(),
        })
    }

    /// Cache pressure in a previously rendered tile must never change this tile.
    pub(crate) fn start_tile(&mut self) {
        self.programs.clear();
        self.biomes.clear();
        self.memory.evict();
        self.assets.start_tile();
    }

    /// Ordered resource reads for this tile, or no fast lookup on overflow.
    pub(crate) fn dependencies(&self) -> Option<Vec<(String, Option<BlobId>)>> {
        self.assets.dependencies()
    }

    pub(crate) fn unchanged(&self, dependencies: &[(String, Option<BlobId>)]) -> bool {
        dependencies
            .iter()
            .all(|(path, prior)| self.assets.fingerprint(path) == *prior)
    }

    pub(crate) fn vanilla_enabled(&self) -> bool {
        !self.palette
    }

    /// Resolve a reference to the same client sprite used to build the mesh.
    pub(crate) fn vanilla_sprite(&mut self, path: &str, id: BlobId) -> Option<Arc<Texture>> {
        self.assets
            .sprite(path)
            .filter(|sprite| sprite.id == id && sprite.vanilla_path.is_some())
    }

    pub(crate) fn block(&mut self, state: &BlockState, seed: u64) -> Arc<Model> {
        if self.memory.cached >= MODEL_CACHE {
            self.programs.clear();
            self.memory.evict();
        }
        let existing = self
            .programs
            .get_mut(&state.name)
            .and_then(|v| v.get_mut(&state.properties));
        let groups = if existing.is_none() {
            let path = file(&state.name, "blockstates", ".json");
            let groups = self
                .assets
                .get(&path)
                .and_then(|f| state::select(&f.bytes, state))
                .unwrap_or_default();
            self.memory.cached += state
                .properties
                .iter()
                .map(|(k, v)| k.len() + v.len() + 128)
                .sum::<usize>()
                + state.name.len()
                + 256
                + groups
                    .iter()
                    .flatten()
                    .map(|o| o.model.len() + 96)
                    .sum::<usize>();
            groups
        } else {
            Vec::new()
        };
        let mut bake = |parts: Vec<&Apply>| {
            let mut builder = Builder::new(&mut self.assets);
            let model = if self.memory.retained >= MODEL_CACHE {
                builder.hash.update(state.name.as_bytes());
                builder.finish(Some(Fault::Oversized), &state.name)
            } else {
                builder.block(state, self.palette, parts)
            };
            self.memory.record(model)
        };
        if let Some(program) = existing {
            return program.pick(seed, bake);
        }
        let mut program = if groups.iter().any(|g| g.len() > 1) {
            Program::Weighted {
                groups,
                cache: BTreeMap::new(),
            }
        } else {
            Program::Fixed(bake(groups.iter().flatten().collect()))
        };
        let model = program.pick(seed, bake);
        self.programs
            .entry(state.name.clone())
            .or_default()
            .insert(state.properties.clone(), program);
        model
    }

    pub(crate) fn placement(&mut self, placement: &Placement) -> Arc<Model> {
        let mut builder = Builder::new(&mut self.assets);
        let result = builder.placed(&self.registry, placement);
        builder.finish(result.err(), &placement.asset.to_string())
    }
}

fn file(name: &str, folder: &str, suffix: &str) -> String {
    let (namespace, path) = name.split_once(':').unwrap_or(("minecraft", name));
    format!("assets/{namespace}/{folder}/{path}{suffix}")
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Definition {
    parent: Option<String>,
    textures: BTreeMap<String, SpriteRef>,
    elements: Option<Vec<Element>>,
}

// The same sprite can be drawn in different passes. Keep the override on
// the binding, so a glass model cannot change another model's cached sprite.
#[derive(Deserialize)]
#[serde(untagged)]
enum SpriteRef {
    Name(String),
    Detailed {
        sprite: String,
        #[serde(default)]
        force_translucent: bool,
    },
}

#[derive(Debug, thiserror::Error)]
enum Fault {
    #[error("missing or invalid resource {0}")]
    Missing(String),
    #[error("model has no elements: {0}")]
    NoGeometry(String),
    #[error("oversized geometry")]
    Oversized,
}

type Bake<T> = Result<T, Fault>;

struct Builder<'a> {
    assets: &'a mut Assets,
    hash: blake3::Hasher,
    quads: Vec<Quad>,
}

impl<'a> Builder<'a> {
    fn new(assets: &'a mut Assets) -> Self {
        Self {
            assets,
            hash: blake3::Hasher::new(),
            quads: Vec::new(),
        }
    }

    fn finish(mut self, fault: Option<Fault>, name: &str) -> Arc<Model> {
        let fault = fault.or_else(|| self.quads.is_empty().then(|| Fault::Missing(label(name))));
        if fault.is_some() {
            self.quads = fallback_quads();
        }
        self.baked(fault.map(|err| format!("{}: {err}", label(name))))
    }

    fn baked(mut self, diagnostic: Option<String>) -> Arc<Model> {
        for quad in &self.quads {
            self.hash.update(quad.texture.id.to_string().as_bytes());
        }
        Arc::new(Model {
            digest: BlobId::digest(self.hash.finalize().as_bytes()),
            occludes: diagnostic.is_none() && full_cube(&self.quads),
            diagnostic,
            quads: self.quads,
        })
    }

    fn block(mut self, state: &BlockState, palette: bool, parts: Vec<&Apply>) -> Arc<Model> {
        let path = file(&state.name, "blockstates", ".json");
        self.hash.update(path.as_bytes());
        let present = if let Some(source) = self.assets.get(&path) {
            if source.oversized {
                return self.finish(Some(Fault::Oversized), &state.name);
            }
            self.hash.update(source.hash.as_bytes());
            true
        } else {
            false
        };
        let kind = state.name.strip_prefix("minecraft:").unwrap_or(&state.name);
        let result = if matches!(kind, "water" | "lava") || (!palette && kind == "bubble_column") {
            self.fluid(kind != "lava")
        } else if parts.is_empty() {
            if palette && !present && !kind.contains(':') {
                self.quads = palette_quads(kind);
                Ok(())
            } else {
                Err(Fault::Missing(label(&path)))
            }
        } else {
            parts
                .iter()
                .try_for_each(|part| self.append(&part.model, part.rotation, None))
        };
        // The game draws some blocks separately. Preserve authored pack models
        // and use the client's own elements wherever they are available.
        let waterlogged = state
            .properties
            .get("waterlogged")
            .is_some_and(|s| s == "true");
        let result = match result {
            Err(Fault::NoGeometry(_))
                if !palette
                    && self.quads.is_empty()
                    && matches!(
                        kind,
                        "barrier" | "light" | "moving_piston" | "structure_void"
                    ) =>
            {
                // Particle-only models are deliberately invisible. The water
                // in a waterlogged barrier still has its own surface.
                if !waterlogged {
                    return self.baked(None);
                }
                Ok(())
            }
            Err(Fault::NoGeometry(_)) if !palette && self.quads.is_empty() => {
                self.entity(kind, state)
            }
            Ok(())
                if !palette
                    && kind == "bell"
                    && parts.iter().any(|part| {
                        self.assets
                            .get(&file(&part.model, "models", ".json"))
                            .is_some_and(|f| f.vanilla)
                    }) =>
            {
                self.entity(kind, state)
            }
            other => other,
        };
        let result = result.and_then(|()| {
            if !palette {
                // A tint index requests the block's color provider. Most
                // plants use the biome, but some leaves have a fixed hue.
                // The same cauldron model is used with three different fills.
                for face in self.quads.iter_mut().filter(|q| q.tinted) {
                    match kind {
                        "water_cauldron" => face.water = true,
                        "spruce_leaves" => face.dye = Some([97, 153, 97]),
                        "birch_leaves" => face.dye = Some([128, 167, 85]),
                        "cherry_leaves" | "lava_cauldron" | "powder_snow_cauldron" => {
                            face.tinted = false;
                        }
                        _ => (),
                    }
                }
            }
            if waterlogged {
                self.fluid(true)?;
            }
            Ok(())
        });
        self.finish(result.err(), &state.name)
    }

    fn fluid(&mut self, water: bool) -> Bake<()> {
        if self.quads.len() + 6 > MAX_QUADS {
            return Err(Fault::Oversized);
        }
        let path = if water {
            "minecraft:block/water_still"
        } else {
            "minecraft:block/lava_still"
        };
        let texture = self
            .assets
            .sprite(&file(path, "textures", ".png"))
            .unwrap_or_else(|| {
                Texture::solid(if water {
                    [220, 235, 255, 158]
                } else {
                    [243, 104, 27, 255]
                })
            });
        let pass = if water {
            Pass::Translucent
        } else {
            Pass::Opaque
        };
        self.quads
            .extend(cube(texture, pass, water, water, 8. / 9.));
        Ok(())
    }

    fn placed(&mut self, registry: &Registry, placement: &Placement) -> Bake<()> {
        // A preview can precede release validation. Never silently substitute
        // the latest revision or a different represented item.
        self.hash
            .update(&serde_json::to_vec(placement).map_err(|_| Fault::Oversized)?);
        let root = Transform::new(placement.transform);
        let id = placement.asset;
        if registry.content.resolve(id, &["rig", "furniture"]) != Some(placement.revision) {
            return Err(Fault::Missing(id.to_string()));
        }
        if !registry.content.represents(placement.item) {
            return Err(Fault::Missing(placement.item.to_string()));
        }
        if let Some(rig) = registry.rigs.get(&id) {
            if rig.nodes.len() > MAX_QUADS {
                return Err(Fault::Oversized);
            }
            self.hash
                .update(&serde_json::to_vec(rig).map_err(|_| Fault::Oversized)?);
            let mut transforms = Vec::<Transform>::with_capacity(rig.nodes.len());
            for node in &rig.nodes {
                let parent = match node.parent {
                    None => root,
                    Some(index) => *transforms
                        .get(index)
                        .ok_or_else(|| Fault::Missing(id.to_string()))?,
                };
                let transform = parent.bone(node.pivot, node.rotation);
                transforms.push(transform);
                if let Some(display) = &node.display {
                    self.item(
                        display.item_model.as_str(),
                        transform,
                        display.compensation as f32,
                    )?;
                }
            }
        } else {
            let key = registry
                .allocations
                .item_models
                .get(&id)
                .ok_or_else(|| Fault::Missing(id.to_string()))?;
            self.item(key, root, 1.)?;
        }
        Ok(())
    }

    fn item(&mut self, key: &str, pose: Transform, scale: f32) -> Bake<()> {
        #[derive(Deserialize)]
        struct Item {
            model: Apply,
        }
        let path = file(key, "items", ".json");
        let source = self
            .assets
            .get(&path)
            .ok_or_else(|| Fault::Missing(label(&path)))?;
        self.hash.update(source.hash.as_bytes());
        let item: Item =
            serde_json::from_slice(&source.bytes).map_err(|_| Fault::Missing(label(&path)))?;
        self.append(
            &item.model.model,
            Orientation::default(),
            Some((pose, scale)),
        )
    }

    fn definition(&mut self, name: &str) -> Bake<Definition> {
        let mut model = Definition::default();
        let mut current = Some(name.to_owned());
        let mut visited = BTreeSet::new();
        let mut bytes = 0;
        while let Some(location) = current.take() {
            let path = file(&location, "models", ".json");
            if location.len() > 512
                || !visited.insert(path.clone())
                || visited.len()
                    > atoll_pack::compiler::Target::Java26_4_1
                        .profile()
                        .max_model_depth
            {
                return Err(Fault::Missing(label(&path)));
            }
            self.hash.update(path.as_bytes());
            let definition = if let Some(source) = self.assets.get(&path) {
                bytes += source.bytes.len();
                if source.oversized || bytes > 4 << 20 {
                    return Err(Fault::Oversized);
                }
                self.hash.update(source.hash.as_bytes());
                serde_json::from_slice::<Definition>(&source.bytes)
                    .map_err(|_| Fault::Missing(label(&path)))?
            } else if let Some(simple) = builtin(&location) {
                simple
            } else {
                return Err(Fault::Missing(label(&path)));
            };
            for (slot, value) in definition.textures {
                model.textures.entry(slot).or_insert(value);
            }
            model.elements = model.elements.or(definition.elements);
            current = definition.parent;
        }
        Ok(model)
    }

    fn append(
        &mut self,
        name: &str,
        rotation: Orientation,
        display: Option<(Transform, f32)>,
    ) -> Bake<()> {
        self.hash.update(&rotation.dependency());
        let model = self.definition(name)?;
        let elements = model
            .elements
            .filter(|v| !v.is_empty())
            .ok_or_else(|| Fault::NoGeometry(label(name)))?;
        if elements.len() > MAX_QUADS {
            return Err(Fault::Oversized);
        }
        for element in &elements {
            for (&side, face) in &element.faces {
                if self.quads.len() >= MAX_QUADS {
                    return Err(Fault::Oversized);
                }
                let mut shape = element
                    .shape(side, face, rotation)
                    .ok_or(Fault::Oversized)?;
                if let Some((pose, scale)) = display {
                    pose.display(&mut shape, scale);
                    if shape
                        .positions
                        .iter()
                        .flatten()
                        .any(|v| !(-256. ..=256.).contains(v))
                    {
                        return Err(Fault::Oversized);
                    }
                }
                let mut slot = face.texture.as_str();
                let mut translucent = false;
                let mut depth = 0;
                // Some client models use a bare key on the face. Only the
                // first lookup is implicit. Binding values are sprite paths
                // unless they explicitly refer to another binding.
                while let Some(alias) = slot
                    .strip_prefix('#')
                    .or_else(|| (depth == 0 && model.textures.contains_key(slot)).then_some(slot))
                {
                    depth += 1;
                    if depth > 64 {
                        return Err(Fault::Missing(label(slot)));
                    }
                    slot = match model
                        .textures
                        .get(alias)
                        .ok_or_else(|| Fault::Missing(label(slot)))?
                    {
                        SpriteRef::Name(name) => name,
                        SpriteRef::Detailed {
                            sprite,
                            force_translucent,
                        } => {
                            translucent |= *force_translucent;
                            sprite
                        }
                    };
                }
                let path = file(slot, "textures", ".png");
                let texture = self
                    .assets
                    .sprite(&path)
                    .ok_or_else(|| Fault::Missing(label(&path)))?;
                let pass = if translucent {
                    Pass::Translucent
                } else {
                    texture.pass
                };
                self.quads.push(Quad {
                    positions: shape.positions,
                    uv: shape.uv,
                    cull: shape.cull,
                    tinted: face.tintindex.is_some_and(|i| i >= 0),
                    dye: None,
                    water: false,
                    texture,
                    pass,
                });
            }
        }
        Ok(())
    }
}

fn label(value: &str) -> String {
    value
        .chars()
        .take(160)
        .map(|c| {
            if c.is_ascii_alphanumeric() || ":/_-.#".contains(c) {
                c
            } else {
                '?'
            }
        })
        .collect()
}

// Original unit-cube templates let generated packs use standard parents even
// in palette mode. If supplied, real resources always win.
fn builtin(location: &str) -> Option<Definition> {
    let parent = location.strip_prefix("minecraft:").unwrap_or(location);
    let all = match parent {
        "block/cube_all" => true,
        "block/cube" => false,
        "block/block" => return Some(Definition::default()),
        _ => return None,
    };
    let element = Element::cube(
        |d| {
            if all {
                "#all".into()
            } else {
                format!("#{d:?}").to_lowercase()
            }
        },
        1.,
    );
    Some(Definition {
        elements: Some(vec![element]),
        ..Definition::default()
    })
}

fn full_cube(quads: &[Quad]) -> bool {
    if quads.len() < 6 {
        return false;
    }
    // Grass and other cubes can have a tinted cutout over a solid side.
    // Each of the six boundaries still needs a complete opaque face.
    let mut mask = 0u8;
    'faces: for face in quads {
        if face.pass != Pass::Opaque {
            continue;
        }
        let Some(side) = (0..3).find(|&axis| {
            let value = face.positions[0][axis];
            matches!(value, 0. | 1.) && face.positions.iter().all(|p| p[axis] == value)
        }) else {
            continue;
        };
        let mut corners = 0u8;
        for p in face.positions {
            if !p.iter().all(|v| matches!(*v, 0. | 1.)) {
                continue 'faces;
            }
            corners |= 1 << (p[(side + 1) % 3] as u8 + 2 * p[(side + 2) % 3] as u8);
        }
        if corners != 15 {
            continue;
        }
        mask |= 1 << (2 * side + face.positions[0][side] as usize);
    }
    mask == 63
}

fn cube(texture: Arc<Texture>, pass: Pass, tinted: bool, water: bool, height: f32) -> Vec<Quad> {
    let element = Element::cube(|_| String::new(), height);
    element
        .faces
        .iter()
        .filter_map(|(&side, face)| {
            let Shape {
                positions,
                uv,
                cull,
            } = element.shape(side, face, Orientation::default())?;
            Some(Quad {
                positions,
                uv,
                cull,
                tinted,
                dye: None,
                water,
                texture: texture.clone(),
                pass,
            })
        })
        .collect()
}

fn fallback_quads() -> Vec<Quad> {
    cube(
        Texture::solid([238, 55, 176, 255]),
        Pass::Opaque,
        false,
        false,
        1.,
    )
}

pub(crate) fn fallback() -> Arc<Model> {
    Arc::new(Model {
        quads: fallback_quads(),
        occludes: false,
        diagnostic: None,
        digest: BlobId::digest(b"fallback"),
    })
}

fn palette_quads(name: &str) -> Vec<Quad> {
    let (color, pass, tinted) = if name.contains("glass") || name.ends_with("ice") {
        ([177, 218, 230, 110], Pass::Translucent, false)
    } else if name == "grass_block" {
        ([227, 237, 204, 255], Pass::Opaque, true)
    } else if name.ends_with("leaves") || name.contains("fern") || name.ends_with("grass") {
        ([187, 222, 143, 255], Pass::Cutout, true)
    } else {
        let color = match name {
            "moss_block" => [138, 175, 88],
            "snow" | "snow_block" | "quartz_block" => [235, 239, 244],
            "dirt" | "coarse_dirt" | "mud" => [124, 92, 65],
            "sand" | "sandstone" => [220, 203, 146],
            "netherrack" => [122, 66, 61],
            _ if name.ends_with("_log") || name.ends_with("_wood") => [108, 79, 51],
            _ if name.ends_with("_planks") => [180, 139, 92],
            _ => [134, 133, 132],
        };
        ([color[0], color[1], color[2], 255], Pass::Opaque, false)
    };
    cube(Texture::solid(color), pass, tinted, false, 1.)
}

#[cfg(test)]
mod tests;
