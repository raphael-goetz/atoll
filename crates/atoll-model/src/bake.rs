//! Rigid geometry in item-display space.

use std::collections::{BTreeMap, BTreeSet};

use atoll_content::Key;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{AssetHash, Cube, Direction, Model};

/// Client element rules selected by the pack compiler, also usable in Studio.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub enum BakeProfile {
    /// Format 104.0 at Pumpkin-MC/Pumpkin/assets/game_version.json.
    #[serde(rename = "java-26.4.1")]
    Java26_4_1,
    /// Format 46 compiler fixture.
    #[serde(rename = "java-1.21.4")]
    Java1_21_4,
}

impl BakeProfile {
    /// Inclusive endpoints for every component of `from` and `to`.
    ///
    /// The Pumpkin pin selects the release. The element parser is client-side.
    /// Mojang/Minecraft 26.4.1 client, net/minecraft/client/resources/model/
    /// cuboid/CuboidModelElement$Deserializer.getPosition, and 1.21.4 client,
    /// net/minecraft/client/renderer/block/model/BlockElement$Deserializer.
    /// Official client artifacts and mappings:
    /// <https://piston-meta.mojang.com/v1/packages/2e78ccd27d8b41f8450ba452a9d47689ee544578/26.4.1.json>
    /// <https://piston-meta.mojang.com/v1/packages/a564ad80fc1a102f6a85be5e02489b972abc51f7/1.21.4.json>
    pub const fn element_bounds(self) -> [f64; 2] {
        match self {
            Self::Java26_4_1 | Self::Java1_21_4 => [-16., 32.],
        }
    }

    /// The legacy parser accepts a single axis and discrete angles. Format
    /// 104 retains the unrestricted X, then Y, then Z fields introduced in
    /// <https://www.minecraft.net/en-us/article/minecraft-java-edition-1-21-11>
    /// (Block Models). Never emit both syntaxes, as axis/angle takes priority.
    pub fn supports_rotation(self, angles: [f64; 3]) -> bool {
        match self {
            Self::Java26_4_1 => angles.into_iter().all(client_float),
            Self::Java1_21_4 => {
                angles.iter().filter(|&&a| a != 0.).count() <= 1
                    && angles
                        .into_iter()
                        .all(|a| matches!(a.abs(), 0. | 22.5 | 45.))
            }
        }
    }
}

/// Parent-first node shared by baked geometry and the runtime manifest.
///
/// Compose parent × T(pivot) × Rz × Ry × Rx, followed by any local animation.
/// Apply compensation to the display alone. The item renderer already centers
/// coordinates on [8, 8, 8] and divides by 16, so divide node translations by
/// 16 at the world-space boundary.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RigNode<D> {
    /// Stable within the rig. `bone:<uuid>` targets an animation track,
    /// `cube:<uuid>` is a split child and `root` collects loose elements.
    pub id: String,
    /// Index of the parent in this rig. Roots have no parent.
    pub parent: Option<usize>,
    /// Parent-relative pivot, also the local rest translation in sixteenths.
    pub pivot: [f64; 3],
    /// Local rest rotation in XYZ degrees, before animation.
    pub rotation: [f64; 3],
    /// Absent for transform-only nodes, which never spawn a display.
    pub display: Option<D>,
}

/// Server and Studio view of one rig. Generate its wire schema with
/// `schemars::schema_for!(atoll_model::RuntimeRig)`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RuntimeRig {
    /// Parent-first transform graph, including synthetic display children.
    pub nodes: Vec<RigNode<RuntimeDisplay>>,
}

/// Selection and transform supplied to a single item display.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RuntimeDisplay {
    /// Value of the item's `minecraft:item_model` component.
    pub item_model: Key,
    /// Uniform factor already applied to the item geometry.
    pub scale: f64,
    /// Multiply this display's scale by this value, never its children's.
    pub compensation: f64,
}

/// Complete bake result, independent of the blob store and carrier allocations.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct BakedRig {
    /// Original bones at their original indices, followed by any split children.
    pub nodes: Vec<RigNode<BakedDisplay>>,
    /// Adjustments and compatibility warnings, with pointers into the input IR.
    pub diagnostics: Vec<BakeDiagnostic>,
}

/// One drawable group of elements sharing a single local transform.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct BakedDisplay {
    /// Factor used to fit all elements about the pivot, at most one.
    pub scale: f64,
    /// Reciprocal scale for this display alone.
    pub compensation: f64,
    /// Local Java texture variables bound to content addresses.
    pub textures: BTreeMap<String, AssetHash>,
    /// Item geometry with explicit face UVs.
    pub elements: Vec<BakedElement>,
}

/// A Java model element after inflation, local translation and scaling.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct BakedElement {
    /// First item-space corner.
    pub from: [f64; 3],
    /// Opposite item-space corner.
    pub to: [f64; 3],
    /// Minimum light on these faces, omitted when ambient light alone applies.
    #[serde(default, skip_serializing_if = "crate::geometry::unlit")]
    #[schemars(range(max = 15))]
    pub light_emission: u8,
    /// Omitted for unrotated elements and display-carried rotations.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rotation: Option<ElementRotation>,
    /// Visible faces in their original directions.
    pub faces: BTreeMap<Direction, BakedFace>,
}

/// Mutually exclusive Java element rotation syntaxes.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum ElementRotation {
    /// Modern Euler angles.
    Xyz {
        /// Item-space rotation center.
        origin: [f64; 3],
        /// X rotation in degrees.
        x: f64,
        /// Y rotation in degrees.
        y: f64,
        /// Z rotation in degrees.
        z: f64,
        /// Apply Java rotation-dependent rescaling.
        rescale: bool,
    },
    /// Single-axis legacy rotation.
    Axis {
        /// Item-space rotation center.
        origin: [f64; 3],
        /// Lowercase axis name.
        axis: char,
        /// Signed rotation in degrees.
        angle: f64,
        /// Apply Java rotation-dependent rescaling.
        rescale: bool,
    },
}

/// Java model face.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct BakedFace {
    /// Rectangle in sixteenths of the sprite, including reversals.
    pub uv: [f64; 4],
    /// Clockwise rotation in degrees.
    pub rotation: u16,
    /// Local texture variable including the leading '#'.
    pub texture: String,
}

/// A non-fatal adjustment, located in the original model IR.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct BakeDiagnostic {
    /// RFC 6901 pointer relative to the input model.
    pub path: String,
    /// Adjustment made by the baker.
    pub code: BakeCode,
}

/// Target-specific changes to direct export.
#[derive(
    Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema, thiserror::Error,
)]
#[serde(rename_all = "snake_case")]
pub enum BakeCode {
    /// A visible editing guide without any assigned sides has no item geometry.
    #[error("Skipped an entirely unpainted cube")]
    UnpaintedCube,
    /// The runtime must apply the split child's rest transform.
    #[error("Element rotation moved to a child display")]
    SplitRotation,
    /// The runtime must apply the display's scale compensation.
    #[error("Scaled geometry to fit item element bounds")]
    ScaledGeometry,
    /// Java samples the texture atlas directly outside this range.
    #[error("UVs outside the sprite may sample neighboring atlas pixels")]
    OutsideSprite,
}

/// Invalid model IR or an unresolved visible texture. No partial rig is returned.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum BakeError {
    /// Invalid transform, geometry or hierarchy.
    #[error("{reason} at {path}")]
    Invalid {
        /// RFC 6901 pointer into the model IR.
        path: String,
        /// Explanation without source values.
        reason: &'static str,
    },
    /// An enabled face cannot be resolved to a texture asset.
    #[error("Missing texture at {path}")]
    MissingTexture {
        /// RFC 6901 pointer to the reference or texture slot.
        path: String,
    },
}

fn invalid(path: impl Into<String>, reason: &'static str) -> BakeError {
    BakeError::Invalid {
        path: path.into(),
        reason,
    }
}

fn client_float(value: f64) -> bool {
    (value as f32).is_finite()
}

/// Bake an imported rig for one Java resource-pack profile. Hidden and
/// non-exported subtrees retain their transforms without generating geometry.
pub fn bake(model: &Model, profile: BakeProfile) -> Result<BakedRig, BakeError> {
    let mut nodes = Vec::with_capacity(model.bones.len());
    let mut children = Vec::new();
    let mut visible = Vec::with_capacity(model.bones.len());
    let mut ids = BTreeSet::new();
    let mut diagnostics = Vec::new();
    for (i, bone) in model.bones.iter().enumerate() {
        let path = format!("/bones/{i}");
        if bone.parent.is_some_and(|p| p >= i) {
            return Err(invalid(
                format!("{path}/parent"),
                "expected a preceding parent",
            ));
        }
        let id = bone
            .uuid
            .as_ref()
            .map_or_else(|| "root".into(), |id| format!("bone:{id}"));
        if !ids.insert(id.clone()) {
            return Err(invalid(format!("{path}/uuid"), "duplicate part ID"));
        }
        if !bone
            .pivot
            .into_iter()
            .chain(bone.rotation)
            .all(client_float)
        {
            return Err(invalid(path, "invalid rest transform"));
        }
        let render = bone.export && bone.visibility && bone.parent.is_none_or(|p| visible[p]);
        visible.push(render);
        let mut group = Vec::new();
        let mut cubes: Vec<_> = bone
            .cubes
            .iter()
            .enumerate()
            .filter(|(_, c)| render && c.export && c.visibility && !c.faces.is_empty())
            .collect();
        cubes.sort_by_key(|(_, c)| &c.uuid);
        for (index, cube) in cubes {
            let source = format!("{path}/cubes/{index}");
            if cube
                .faces
                .values()
                .all(|f| f.unassigned && f.texture.is_none())
            {
                diagnostics.push(BakeDiagnostic {
                    path: format!("{source}/faces"),
                    code: BakeCode::UnpaintedCube,
                });
                continue;
            }
            if !cube
                .rotation
                .into_iter()
                .chain(cube.origin)
                .all(client_float)
            {
                return Err(invalid(source, "invalid element transform"));
            }
            if profile.supports_rotation(cube.rotation) {
                group.push((cube, source));
            } else {
                let child = format!("cube:{}", cube.uuid);
                if !ids.insert(child.clone()) {
                    return Err(invalid(format!("{source}/uuid"), "duplicate part ID"));
                }
                diagnostics.push(BakeDiagnostic {
                    path: format!("{source}/rotation"),
                    code: BakeCode::SplitRotation,
                });
                children.push(RigNode {
                    id: child,
                    parent: Some(i),
                    pivot: cube.origin,
                    rotation: cube.rotation,
                    display: Some(display(
                        model,
                        profile,
                        &[(cube, source)],
                        true,
                        &mut diagnostics,
                    )?),
                });
            }
        }
        nodes.push(RigNode {
            id,
            parent: bone.parent,
            pivot: bone.pivot,
            rotation: bone.rotation,
            display: (!group.is_empty())
                .then(|| display(model, profile, &group, false, &mut diagnostics))
                .transpose()?,
        });
    }
    nodes.extend(children);
    Ok(BakedRig { nodes, diagnostics })
}

fn display(
    model: &Model,
    profile: BakeProfile,
    cubes: &[(&Cube, String)],
    split: bool,
    diagnostics: &mut Vec<BakeDiagnostic>,
) -> Result<BakedDisplay, BakeError> {
    let [min, max] = profile.element_bounds();
    let radius = (8. - min).min(max - 8.);
    let mut extent = radius;
    let mut limiting_cube = None;
    // Number only the referenced sprites, in digest order. Reordering source
    // slots or giving a copy of the same geometry fresh UUIDs cannot rename them.
    let slots: BTreeMap<_, _> = cubes
        .iter()
        .flat_map(|(cube, _)| cube.faces.values())
        .filter_map(|face| model.textures.get(face.texture?)?.hash.as_ref())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .enumerate()
        .map(|(i, hash)| (hash, format!("t{i}")))
        .collect();
    let mut elements = Vec::with_capacity(cubes.len());
    for (cube, path) in cubes {
        if cube.light_emission > 15 {
            return Err(invalid(
                format!("{path}/light_emission"),
                "expected a light level from 0 to 15",
            ));
        }
        let offset = if split { cube.origin } else { [0.; 3] };
        let rescale = if split && cube.rescale {
            split_rescale(cube.rotation)
        } else {
            [1.; 3]
        };
        let from = std::array::from_fn(|i| (cube.from[i] - cube.inflate - offset[i]) * rescale[i]);
        let to = std::array::from_fn(|i| (cube.to[i] + cube.inflate - offset[i]) * rescale[i]);
        for n in from.into_iter().chain(to) {
            if !n.is_finite() {
                return Err(invalid(path, "element coordinate overflow"));
            }
            if n.abs() > extent {
                extent = n.abs();
                limiting_cube = Some(path);
            }
        }
        elements.push(BakedElement {
            from,
            to,
            light_emission: cube.light_emission,
            faces: bake_faces(model, cube, path, &slots, diagnostics)?,
            rotation: None,
        });
    }

    // Round down by one ULP only if multiplication would cross the boundary.
    // The same factor applies to both corners and every rotation center.
    let mut scale = radius / extent;
    if extent * scale > radius {
        scale = scale.next_down();
    }
    if let Some(path) = limiting_cube {
        if !client_float(scale.recip()) {
            return Err(invalid(path, "display scale exceeds client range"));
        }
        diagnostics.push(BakeDiagnostic {
            path: path.clone(),
            code: BakeCode::ScaledGeometry,
        });
    }
    let center = |p: [f64; 3]| p.map(|v| 8. + v * scale);
    for (element, (cube, _)) in elements.iter_mut().zip(cubes) {
        element.from = center(element.from);
        element.to = center(element.to);
        if !split && let Some(axis) = cube.rotation.iter().position(|&a| a != 0.) {
            let origin = center(cube.origin);
            let rescale = cube.rescale;
            let [x, y, z] = cube.rotation;
            element.rotation = Some(match profile {
                BakeProfile::Java26_4_1 => ElementRotation::Xyz {
                    origin,
                    x,
                    y,
                    z,
                    rescale,
                },
                BakeProfile::Java1_21_4 => ElementRotation::Axis {
                    origin,
                    axis: ['x', 'y', 'z'][axis],
                    angle: cube.rotation[axis],
                    rescale,
                },
            });
        }
    }
    let textures = slots
        .into_iter()
        .map(|(hash, slot)| (slot, hash.clone()))
        .collect();
    Ok(BakedDisplay {
        scale,
        compensation: scale.recip(),
        textures,
        elements,
    })
}

fn bake_faces(
    model: &Model,
    cube: &Cube,
    path: &str,
    slots: &BTreeMap<&AssetHash, String>,
    diagnostics: &mut Vec<BakeDiagnostic>,
) -> Result<BTreeMap<Direction, BakedFace>, BakeError> {
    let mut faces = BTreeMap::new();
    for (&direction, face) in &cube.faces {
        let pointer = || {
            format!(
                "{path}/faces/{}",
                format!("{direction:?}").to_ascii_lowercase()
            )
        };
        let (index, texture) = face
            .texture
            .and_then(|i| model.textures.get(i).map(|t| (i, t)))
            .ok_or_else(|| BakeError::MissingTexture {
                path: format!("{}/texture", pointer()),
            })?;
        let slot = texture
            .hash
            .as_ref()
            .and_then(|hash| slots.get(hash))
            .ok_or_else(|| BakeError::MissingTexture {
                path: format!("/textures/{index}/hash"),
            })?;
        let grid = [texture.uv_resolution.width, texture.uv_resolution.height].map(f64::from);
        let uv = std::array::from_fn(|i| face.uv[i] * 16. / grid[i % 2]);
        if !uv.into_iter().all(client_float) {
            return Err(invalid(
                format!("{}/uv", pointer()),
                "invalid sprite coordinates",
            ));
        }
        if uv.iter().any(|v| !(0.0..=16.0).contains(v)) {
            diagnostics.push(BakeDiagnostic {
                path: format!("{}/uv", pointer()),
                code: BakeCode::OutsideSprite,
            });
        }
        if !matches!(face.rotation, 0 | 90 | 180 | 270) {
            return Err(invalid(
                format!("{}/rotation", pointer()),
                "invalid face rotation",
            ));
        }
        faces.insert(
            direction,
            BakedFace {
                uv,
                rotation: face.rotation,
                texture: format!("#{slot}"),
            },
        );
    }
    Ok(faces)
}

// A display-carried rotation loses Java's element rescale flag. Bake the
// pre-rotation factors into the corners relative to the split pivot. Per
// Mojang/Minecraft 26.4.1 net/minecraft/client/resources/model/cuboid/
// CuboidRotation.computeRescale, each factor is the reciprocal of the largest
// absolute component of that rotated local unit axis (columns of Rz Ry Rx).
pub(crate) fn split_rescale(rotation: [f64; 3]) -> [f64; 3] {
    let [(sx, cx), (sy, cy), (sz, cz)] = rotation.map(sin_cos_degrees);
    [
        [cz * cy, sz * cy, -sy],
        [cz * sy * sx - sz * cx, sz * sy * sx + cz * cx, cy * sx],
        [cz * sy * cx + sz * sx, sz * sy * cx - cz * sx, cy * cx],
    ]
    .map(|axis| axis.into_iter().map(f64::abs).fold(0., f64::max).recip())
}

// Platform sin_cos implementations can differ by an ulp, which changes the
// geometry digest. Reduce to [-pi/4, pi/4] and use fixed Taylor terms through
// degrees 19 and 18. The first omitted term is below 4e-21 on that interval.
pub(crate) fn sin_cos_degrees(angle: f64) -> (f64, f64) {
    let degrees = angle % 360.;
    let quadrant = (degrees / 90.).round();
    let x = (degrees - quadrant * 90.).to_radians();
    let (mut sin, mut cos) = (x, 1.);
    let (mut s, mut c) = (x, 1.);
    for i in 1..=9 {
        let n = f64::from(2 * i);
        s *= -x * x / (n * (n + 1.));
        c *= -x * x / (n * (n - 1.));
        sin += s;
        cos += c;
    }
    match (quadrant as i32).rem_euclid(4) {
        0 => (sin, cos),
        1 => (cos, -sin),
        2 => (-sin, -cos),
        _ => (-cos, sin),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn reduced_angles_match_reference_across_quadrants_and_turns() {
        for i in -2880..=2880 {
            let degrees = f64::from(i) / 4.;
            let (s, c) = super::sin_cos_degrees(degrees);
            let (expected_s, expected_c) = degrees.to_radians().sin_cos();
            assert!((s - expected_s).abs() < 3e-15 && (c - expected_c).abs() < 3e-15);
        }
    }
}
