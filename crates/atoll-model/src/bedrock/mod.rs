//! Bake an imported model as one Bedrock geometry, a texture atlas and named
//! clips. Bones use absolute **unposed** pivots. A parent transform must never
//! be baked into the child's bind coordinates.
//!
//! Formats: [geometry 1.21.0](https://learn.microsoft.com/minecraft/creator/reference/content/schemasreference/schemas/minecraftschema_geometry_1.21.0),
//! [actor animation 1.8.0](https://learn.microsoft.com/minecraft/creator/reference/content/visualreference/actor_animation.v1.8.0)
//! and [emissive alpha](https://wiki.bedrock.dev/visuals/glowing-texture).

mod animation;
mod atlas;
mod render;

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};

use crate::{AssetHash, BakeError, Cube, Direction, Model, Texture, bake::split_rescale};
use atlas::Atlas;

/// Self-contained resources for one client entity, attachable or block.
#[derive(Debug, PartialEq)]
pub struct Baked {
    /// A geometry file with identifier `geometry.atoll.<stem>`. Bind the first
    /// bone, `root`, to the player's equipment slot when used as an attachable.
    pub geometry: Value,
    /// RGBA PNG shared by every cube of the geometry.
    pub texture: Vec<u8>,
    /// An animation file. Omit it from the pack when [Self::clips] is empty.
    pub animations: Value,
    /// Authored clip names to short, unique animation identifiers.
    pub clips: BTreeMap<String, String>,
    /// Select `entity_emissive_alpha` so nonzero partial alpha emits light.
    pub emissive: bool,
    /// Differences to report at the owning content entry.
    pub warnings: Vec<String>,
}

type Point = [f64; 3];

fn invalid(path: impl Into<String>, reason: &'static str) -> BakeError {
    BakeError::Invalid {
        path: path.into(),
        reason,
    }
}

fn finite(values: impl IntoIterator<Item = f64>) -> bool {
    values.into_iter().all(|v| (v as f32).is_finite())
}

fn add(a: Point, b: Point) -> Point {
    std::array::from_fn(|i| a[i] + b[i])
}

// Blockbench 5 uses east-positive model space. Bedrock measures east toward
// negative X, with pitch and yaw opposite the editor's angle conventions.
fn position([x, y, z]: Point) -> Point {
    [-x, y, z]
}

fn rotation([x, y, z]: Point) -> Point {
    [-x, -y, z]
}

fn texture(model: &Model, index: Option<usize>) -> Result<(&Texture, &AssetHash), BakeError> {
    let missing = || BakeError::MissingTexture {
        path: "/textures".to_owned(),
    };
    let slot = index
        .and_then(|i| model.textures.get(i))
        .ok_or_else(missing)?;
    Ok((slot, slot.hash.as_ref().ok_or_else(missing)?))
}

struct Frame<'a> {
    pivot: Point,
    visible: bool,
    cubes: Vec<&'a Cube>,
    // Java applies local motion after the rest rotation. Bedrock adds
    // rotations on a single bone, so two frames preserve their composition.
    split: bool,
}

fn frames(model: &Model) -> Result<Vec<Frame<'_>>, BakeError> {
    let mut frames: Vec<Frame<'_>> = Vec::with_capacity(model.bones.len());
    let origin = if model.meta.model_format.as_deref() == Some("java_block") {
        [-8., 0., -8.]
    } else {
        [0.; 3]
    };
    let rotating: BTreeSet<_> = model
        .animations
        .iter()
        .flat_map(|clip| &clip.animators)
        .filter(|(_, track)| !track.rotation.is_empty())
        .map(|(uuid, _)| uuid)
        .collect();
    for (i, bone) in model.bones.iter().enumerate() {
        let (parent, shown) = match bone.parent {
            None => (origin, true),
            Some(parent) => {
                let frame = frames.get(parent).ok_or_else(|| {
                    invalid(
                        format!("/bones/{i}/parent"),
                        "Expected a preceding parent bone",
                    )
                })?;
                (frame.pivot, frame.visible)
            }
        };
        let pivot = add(parent, bone.pivot);
        if !finite(pivot) || !finite(bone.rotation) {
            return Err(invalid(format!("/bones/{i}"), "Invalid bone transform"));
        }
        let visible = shown && bone.visibility && bone.export;
        let mut cubes: Vec<_> = bone
            .cubes
            .iter()
            .filter(|c| {
                visible
                    && c.visibility
                    && c.export
                    && c.faces
                        .values()
                        .any(|f| !f.unassigned || f.texture.is_some())
            })
            .collect();
        cubes.sort_by_key(|cube| &cube.uuid);
        let split =
            bone.rotation != [0.; 3] && bone.uuid.as_ref().is_some_and(|id| rotating.contains(id));
        frames.push(Frame {
            pivot,
            visible,
            cubes,
            split,
        });
    }
    Ok(frames)
}

fn geometry_cube(
    model: &Model,
    atlas: &Atlas<'_>,
    cube: &Cube,
    bone: Point,
    warnings: &mut BTreeSet<String>,
    radius: &mut f64,
) -> Result<Value, BakeError> {
    let scale = if cube.rescale {
        split_rescale(cube.rotation)
    } else {
        [1.; 3]
    };
    let pivot = add(bone, cube.origin);
    let corner = |p: Point, inflate: f64| -> Point {
        std::array::from_fn(|i| pivot[i] + (p[i] + inflate - cube.origin[i]) * scale[i])
    };
    let a = corner(cube.from, -cube.inflate);
    let b = corner(cube.to, cube.inflate);
    let from: Point = std::array::from_fn(|i| a[i].min(b[i]));
    let to: Point = std::array::from_fn(|i| a[i].max(b[i]));
    let size: Point = std::array::from_fn(|i| to[i] - from[i]);
    if !finite(from) || !finite(to) || !finite(size) || !finite(pivot) || !finite(cube.rotation) {
        return Err(invalid("/bones", "Invalid Bedrock cube transform"));
    }
    for value in from.into_iter().chain(to).chain(pivot) {
        *radius = radius.max(value.abs());
    }
    let mut faces = BTreeMap::new();
    for (&side, face) in &cube.faces {
        let (sprite, hash) = texture(model, face.texture)?;
        let slot = atlas.slots[&(hash, cube.light_emission)];
        let grid = [sprite.uv_resolution.width, sprite.uv_resolution.height].map(f64::from);
        let normalized: [f64; 4] = std::array::from_fn(|i| face.uv[i] / grid[i % 2]);
        if !finite(normalized) || !matches!(face.rotation, 0 | 90 | 180 | 270) {
            return Err(invalid("/bones", "Invalid Bedrock texture coordinates"));
        }
        if normalized.iter().any(|v| !(0.0..=1.0).contains(v)) {
            warnings.insert("Bedrock trims faces that extend beyond their texture.".to_owned());
        }
        let [mut x, mut y, mut u, mut v] = std::array::from_fn(|i| {
            f64::from(slot.offset[i % 2])
                + normalized[i].clamp(0., 1.) * f64::from(slot.size[i % 2])
        });
        // The horizontal faces start at the opposite corner of the UV
        // rectangle. Keep signed sizes for mirrored box nets and face flips.
        if matches!(side, Direction::Up | Direction::Down) {
            std::mem::swap(&mut x, &mut u);
            std::mem::swap(&mut y, &mut v);
        }
        let mut uv = json!({"uv":[x,y], "uv_size":[u-x,v-y]});
        if face.rotation != 0 {
            uv["uv_rotation"] = json!(face.rotation);
        }
        faces.insert(side, uv);
    }
    let mut out = json!({
        "origin":[-to[0],from[1],from[2]],
        "size":size,
        "uv":faces
    });
    if cube.rotation != [0.; 3] {
        out["pivot"] = json!(position(pivot));
        out["rotation"] = json!(rotation(cube.rotation));
    }
    Ok(out)
}

/// Convert already resolved project or Java model geometry. Supply verified
/// PNGs keyed by the model's texture hashes, and a distinct lowercase stem
/// per model. The same root offset places Java blocks and items at the
/// horizontal center of their bottom face. An entity project keeps its origin.
pub fn bake(
    model: &Model,
    stem: &str,
    textures: &BTreeMap<AssetHash, Vec<u8>>,
) -> Result<Baked, BakeError> {
    if stem.is_empty()
        || stem.len() > 48
        || !stem
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
    {
        return Err(invalid(
            "/identifier",
            "Use a short lowercase Bedrock model name",
        ));
    }
    let frames = frames(model)?;
    let mut sprites = BTreeSet::new();
    for cube in frames.iter().flat_map(|frame| &frame.cubes) {
        if cube.light_emission > 15 {
            return Err(invalid("/bones", "Expected a light level from 0 to 15"));
        }
        for face in cube.faces.values() {
            sprites.insert((texture(model, face.texture)?.1, cube.light_emission));
        }
    }
    let mut warnings = BTreeSet::new();
    if sprites.is_empty() {
        warnings.insert("The Bedrock model has no visible faces.".to_owned());
    }
    let atlas = Atlas::pack(sprites, textures)?;
    if atlas.cutout {
        warnings
            .insert("Bedrock uses solid or clear pixels for models with glowing parts.".to_owned());
    }
    let mut radius: f64 = 0.;
    let mut bones = vec![json!({"name":"root","pivot":[0,0,0]})];
    for (i, (bone, frame)) in model.bones.iter().zip(&frames).enumerate() {
        let mut parent = bone
            .parent
            .map_or_else(|| "root".to_owned(), |p| format!("b{p}"));
        let pivot = position(frame.pivot);
        let mut rest = rotation(bone.rotation);
        if frame.split {
            bones.push(
                json!({"name":format!("r{i}"),"parent":parent,"pivot":pivot,"rotation":rest}),
            );
            parent = format!("r{i}");
            rest = [0.; 3];
        }
        let mut out = json!({"name":format!("b{i}"),"parent":parent,"pivot":pivot});
        if rest != [0.; 3] {
            out["rotation"] = json!(rest);
        }
        if !frame.cubes.is_empty() {
            let cubes = frame
                .cubes
                .iter()
                .map(|cube| {
                    geometry_cube(model, &atlas, cube, frame.pivot, &mut warnings, &mut radius)
                })
                .collect::<Result<Vec<_>, _>>()?;
            out["cubes"] = Value::Array(cubes);
        }
        for (j, locator) in bone.locators.iter().enumerate() {
            if frame.visible && locator.visibility {
                let offset = position(add(frame.pivot, locator.position));
                if !finite(offset) || !finite(locator.rotation) {
                    return Err(invalid(
                        format!("/bones/{i}/locators/{j}"),
                        "Invalid locator transform",
                    ));
                }
                out["locators"][format!("l{i}_{j}")] = json!({
                    "offset":offset,
                    "rotation":rotation(locator.rotation),
                    "ignore_inherited_scale":locator.ignore_inherited_scale,
                });
            }
        }
        bones.push(out);
    }
    let bounds = (radius / 8.).ceil().max(1.) + 1.;
    let geometry = json!({
        "format_version":"1.21.0",
        "minecraft:geometry":[{
            "description":{
                "identifier":format!("geometry.atoll.{stem}"),
                "texture_width":atlas.image.width,
                "texture_height":atlas.image.height,
                "visible_bounds_width":bounds,
                "visible_bounds_height":bounds,
                "visible_bounds_offset":[0,0,0]
            },
            "bones":bones
        }]
    });
    let mut clips = BTreeMap::new();
    let animations = animation::build(model, &frames, stem, &mut clips, &mut warnings)?;
    Ok(Baked {
        geometry,
        texture: atlas.image.encode()?,
        emissive: atlas.emissive,
        animations,
        clips,
        warnings: warnings.into_iter().collect(),
    })
}
