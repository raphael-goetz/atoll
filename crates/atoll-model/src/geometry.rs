use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{CompatibilityReport, DiagnosticCode, ImportError, read};

/// A rigid cuboid in the owning bone's unrotated coordinate frame.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Cube {
    /// Source element UUID.
    pub uuid: String,
    /// Editor label, which need not be unique.
    pub name: String,
    /// First corner before inflation. Planes may have zero thickness.
    pub from: [f64; 3],
    /// Opposite corner before inflation.
    pub to: [f64; 3],
    /// Rotation pivot in the same bone space as the corners.
    pub origin: [f64; 3],
    /// Euler angles in degrees about the cube's pivot.
    pub rotation: [f64; 3],
    /// Subtract from each `from` component and add to each `to` component.
    pub inflate: f64,
    /// Apply Blockbench's rotation-dependent rescaling when rendering.
    pub rescale: bool,
    /// Minimum light level on this cube, from zero to full brightness at 15.
    #[serde(default, skip_serializing_if = "crate::geometry::unlit")]
    #[schemars(range(max = 15))]
    pub light_emission: u8,
    /// Local visibility, before applying ancestor visibility.
    pub visibility: bool,
    /// Whether Blockbench includes the cube in exports.
    pub export: bool,
    /// Whether UVs were generated from a box net.
    pub box_uv: bool,
    /// Horizontal mirroring of the box net, already applied to the faces.
    pub mirror_uv: bool,
    /// Top-left position of the box net on the UV grid.
    pub uv_offset: [f64; 2],
    /// Drawable sides. Disabled faces and faces with a null texture are absent.
    pub faces: BTreeMap<Direction, Face>,
}

/// Local normal of a cube face, before rotations.
#[derive(
    Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "lowercase")]
pub enum Direction {
    /// Negative Z.
    North,
    /// Positive Z.
    South,
    /// Positive X.
    East,
    /// Negative X.
    West,
    /// Positive Y.
    Up,
    /// Negative Y.
    Down,
}

/// Mapping from one side of a cube to a texture.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Face {
    /// Top-left and bottom-right `[u1, v1, u2, v2]` in texture grid units.
    /// V grows downwards. Reversed intervals encode flips and must stay reversed.
    pub uv: [f64; 4],
    /// Clockwise texture rotation in degrees, in steps of 90.
    pub rotation: u16,
    /// Zero-based index in the texture table, absent for an unresolved reference.
    pub texture: Option<usize>,
    /// The editor left this side unpainted. Distinct from a broken slot index.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unassigned: bool,
}

/// Named attachment point in bone space.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Locator {
    /// Source element UUID.
    pub uuid: String,
    /// Editor label.
    #[serde(default)]
    pub name: String,
    /// Offset from the owning bone pivot, in model units.
    #[serde(default, alias = "from", alias = "origin")]
    pub position: [f64; 3],
    /// Local Euler angles in degrees.
    #[serde(default)]
    pub rotation: [f64; 3],
    /// Local visibility, before applying ancestor visibility.
    #[serde(default = "yes")]
    pub visibility: bool,
    /// Whether the attachment ignores scale inherited from its ancestors.
    #[serde(default)]
    pub ignore_inherited_scale: bool,
}

fn yes() -> bool {
    true
}

pub(crate) fn unlit(level: &u8) -> bool {
    *level == 0
}

#[derive(Deserialize)]
struct RawCube {
    uuid: String,
    #[serde(default)]
    name: String,
    from: [f64; 3],
    to: [f64; 3],
    #[serde(default, alias = "pivot")]
    origin: [f64; 3],
    #[serde(default)]
    rotation: [f64; 3],
    #[serde(default)]
    inflate: f64,
    #[serde(default)]
    rescale: bool,
    #[serde(default)]
    light_emission: u8,
    #[serde(default = "yes")]
    visibility: bool,
    #[serde(default = "yes")]
    export: bool,
    box_uv: Option<bool>,
    #[serde(default)]
    mirror_uv: bool,
    #[serde(default = "yes")]
    shade: bool,
    #[serde(default)]
    uv_offset: [f64; 2],
    #[serde(default)]
    faces: BTreeMap<Direction, RawFace>,
    stretch: Option<[f64; 3]>,
}

#[derive(Deserialize)]
struct RawFace {
    uv: Option<[f64; 4]>,
    #[serde(default)]
    rotation: u16,
    #[serde(default = "yes")]
    enabled: bool,
    // Explicit null hides the side. Omission leaves it visible but unassigned.
    #[serde(default = "unassigned")]
    texture: Value,
}

fn unassigned() -> Value {
    Value::Bool(false)
}

pub(crate) fn relative(
    point: [f64; 3],
    pivot: [f64; 3],
    path: &str,
) -> Result<[f64; 3], ImportError> {
    let result: [f64; 3] = std::array::from_fn(|i| point[i] - pivot[i]);
    if result.iter().any(|v| !v.is_finite()) {
        return Err(ImportError::invalid(path, "bone-local coordinate overflow"));
    }
    Ok(result)
}

pub(crate) fn locator(
    value: &Value,
    path: &str,
    parent_pivot: [f64; 3],
) -> Result<Locator, ImportError> {
    let mut locator: Locator = read(value, path)?;
    locator.position = relative(locator.position, parent_pivot, path)?;
    Ok(locator)
}

pub(crate) fn cube(
    value: &Value,
    path: &str,
    parent_pivot: [f64; 3],
    box_uv: bool,
    legacy_mirror: bool,
    texture_count: usize,
    report: &mut CompatibilityReport,
) -> Result<Cube, ImportError> {
    let raw: RawCube = read(value, path)?;
    if raw.light_emission > 15 {
        return Err(ImportError::invalid(
            format!("{path}/light_emission"),
            "expected a light level from 0 to 15",
        ));
    }
    if raw.stretch.is_some_and(|stretch| stretch != [1.0; 3]) {
        return Err(ImportError::invalid(
            format!("{path}/stretch"),
            "unsupported cube stretch",
        ));
    }
    let mut cube = Cube {
        uuid: raw.uuid,
        name: raw.name,
        from: relative(raw.from, parent_pivot, path)?,
        to: relative(raw.to, parent_pivot, path)?,
        origin: relative(raw.origin, parent_pivot, path)?,
        rotation: raw.rotation,
        inflate: raw.inflate,
        rescale: raw.rescale,
        light_emission: raw.light_emission,
        visibility: raw.visibility,
        export: raw.export,
        box_uv: raw.box_uv.unwrap_or(box_uv),
        mirror_uv: raw.mirror_uv || (legacy_mirror && !raw.shade),
        uv_offset: raw.uv_offset,
        faces: BTreeMap::new(),
    };
    cube.check_item_geometry(path, report);
    // Blockbench floors free-model box dimensions before unwrapping. Use
    // original coordinates so pivot subtraction cannot change the rounding.
    let size = std::array::from_fn(|i| (raw.to[i] - raw.from[i] + 1e-7).floor());
    for (direction, key) in [
        (Direction::North, "north"),
        (Direction::South, "south"),
        (Direction::East, "east"),
        (Direction::West, "west"),
        (Direction::Up, "up"),
        (Direction::Down, "down"),
    ] {
        let face = raw.faces.get(&direction);
        if face.is_none() && !cube.box_uv || face.is_some_and(|f| !f.enabled || f.texture.is_null())
        {
            continue;
        }
        let face_path = format!("{path}/faces/{key}");
        let rotation = face.map_or(0, |f| f.rotation);
        if !matches!(rotation, 0 | 90 | 180 | 270) {
            return Err(ImportError::invalid(
                format!("{face_path}/rotation"),
                "expected 0, 90, 180 or 270 degrees",
            ));
        }
        let uv = if cube.box_uv {
            cube.box_rectangle(direction, size)
        } else {
            face.and_then(|f| f.uv).ok_or_else(|| {
                ImportError::invalid(format!("{face_path}/uv"), "missing face UV rectangle")
            })?
        };
        if uv.iter().any(|n| !n.is_finite()) {
            return Err(ImportError::invalid(
                format!("{face_path}/uv"),
                "UV coordinate overflow",
            ));
        }
        let texture = match face.map(|f| &f.texture) {
            None if texture_count == 1 => Some(0),
            Some(Value::Number(id)) => id.as_u64().and_then(|n| usize::try_from(n).ok()),
            Some(Value::String(id)) => id.parse().ok(),
            _ => None,
        }
        .filter(|&id| id < texture_count);
        if texture.is_none() {
            report.push(
                DiagnosticCode::MissingTexture,
                format!("{face_path}/texture"),
            );
        }
        cube.faces.insert(
            direction,
            Face {
                uv,
                rotation,
                texture,
                unassigned: texture.is_none()
                    && face.is_none_or(|face| face.texture == Value::Bool(false)),
            },
        );
    }
    Ok(cube)
}

impl Cube {
    fn box_rectangle(&self, mut side: Direction, [x, y, z]: [f64; 3]) -> [f64; 4] {
        if self.mirror_uv {
            side = match side {
                Direction::East => Direction::West,
                Direction::West => Direction::East,
                other => other,
            };
        }
        let [u, v] = self.uv_offset;
        let mut uv = match side {
            Direction::East => [u, v + z, u + z, v + z + y],
            Direction::North => [u + z, v + z, u + z + x, v + z + y],
            Direction::West => [u + z + x, v + z, u + 2.0 * z + x, v + z + y],
            Direction::South => [u + 2.0 * z + x, v + z, u + 2.0 * (z + x), v + z + y],
            Direction::Up => [u + z + x, v + z, u + z, v],
            Direction::Down => [u + z + 2.0 * x, v, u + z + x, v + z],
        };
        if self.mirror_uv {
            uv.swap(0, 2);
        }
        uv
    }

    // Java 1.21.4 direct item export, with the bone pivot at [8, 8, 8].
    // A later baker may recenter or split the geometry. Retain the source pose.
    fn check_item_geometry(&self, path: &str, report: &mut CompatibilityReport) {
        if (0..3).any(|axis| {
            let bounds = -16.0..=32.0;
            !bounds.contains(&(self.from[axis] - self.inflate + 8.0))
                || !bounds.contains(&(self.to[axis] + self.inflate + 8.0))
        }) {
            report.push(DiagnosticCode::CubeOutOfBounds, path);
        }
        if self.rotation.iter().filter(|&&angle| angle != 0.0).count() > 1 {
            report.push(
                DiagnosticCode::MultiAxisRotation,
                format!("{path}/rotation"),
            );
        }
        if self
            .rotation
            .iter()
            .any(|angle| !matches!(angle.abs(), 0.0 | 22.5 | 45.0))
        {
            report.push(
                DiagnosticCode::UnsupportedRotationAngle,
                format!("{path}/rotation"),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn preserves_local_corners_pivots_and_reversed_uvs() -> Result<(), ImportError> {
        let mut report = CompatibilityReport::default();
        let pivot = [10.0, 7.0, -3.0];
        let part = cube(
            &json!({
                "uuid": "bar", "from":[9,7,-4], "to":[11,8,-2], "origin":[9,7,-3],
                "rotation":[0,-22.5,0], "inflate":0.25, "visibility":false, "export":false,
                "box_uv":false, "faces":{
                    "east":{"texture":"1","uv":[8,1,3,7],"rotation":270},
                    "west":{"texture":null},
                    "up":{"enabled":false}
                }
            }),
            "/elements/0",
            pivot,
            true,
            false,
            2,
            &mut report,
        )?;
        assert_eq!(part.from, [-1.0, 0.0, -1.0]);
        assert_eq!(part.to, [1.0, 1.0, 1.0]);
        assert_eq!(part.origin, [-1.0, 0.0, 0.0]);
        assert_eq!(part.inflate, 0.25);
        assert!(!part.visibility && !part.export && !part.box_uv);
        assert_eq!(part.faces.len(), 1);
        assert_eq!(
            part.faces[&Direction::East],
            Face {
                uv: [8.0, 1.0, 3.0, 7.0],
                rotation: 270,
                texture: Some(1),
                unassigned: false,
            }
        );
        assert!(report.diagnostics.is_empty());
        let socket = locator(
            &json!({
                "uuid":"marker","name":"tip","position":[10,7,0],
                "rotation":[90,15,0], "ignore_inherited_scale":true
            }),
            "/elements/1",
            pivot,
        )?;
        assert_eq!(socket.position, [0.0, 0.0, 3.0]);
        assert_eq!(socket.rotation, [90.0, 15.0, 0.0]);
        assert!(socket.visibility && socket.ignore_inherited_scale);
        Ok(())
    }

    #[test]
    fn computes_box_net_and_swaps_mirrored_sides() -> Result<(), ImportError> {
        let mut report = CompatibilityReport::default();
        let mut source = json!({
            "uuid":"box", "from":[0,0,0], "to":[2.8,4,3], "inflate":0.5,
            "shade":false, "uv_offset":[1,2], "faces":{"east":{"texture":0}}
        });
        let mut parse_box = |value: &Value, legacy| {
            cube(value, "/elements/0", [0.0; 3], true, legacy, 1, &mut report)
        };
        let normal = parse_box(&source, false)?;
        let faces = normal.faces;
        assert_eq!(faces[&Direction::East].uv, [1.0, 5.0, 4.0, 9.0]);
        assert_eq!(faces[&Direction::North].uv, [4.0, 5.0, 6.0, 9.0]);
        assert_eq!(faces[&Direction::West].uv, [6.0, 5.0, 9.0, 9.0]);
        assert_eq!(faces[&Direction::South].uv, [9.0, 5.0, 11.0, 9.0]);
        assert_eq!(faces[&Direction::Up].uv, [6.0, 5.0, 4.0, 2.0]);
        assert_eq!(faces[&Direction::Down].uv, [8.0, 2.0, 6.0, 5.0]);
        let legacy = parse_box(&source, true)?;
        source["mirror_uv"] = json!(true);
        let mirrored = parse_box(&source, false)?;
        assert_eq!(mirrored, legacy);
        assert_eq!(mirrored.faces[&Direction::East].uv, [9.0, 5.0, 6.0, 9.0]);
        assert_eq!(mirrored.faces[&Direction::West].uv, [4.0, 5.0, 1.0, 9.0]);
        assert_eq!(mirrored.faces[&Direction::Up].uv, [4.0, 5.0, 6.0, 2.0]);
        assert!(report.diagnostics.is_empty());
        Ok(())
    }

    #[test]
    fn checks_centered_inflated_bounds_and_exact_legacy_angles() -> Result<(), ImportError> {
        let mut report = CompatibilityReport::default();
        let mut source = json!({
            "uuid":"plane","from":[-23,0,0],"to":[23,0,0],"inflate":1
        });
        for angle in [-45.0, -22.5, 0.0, 22.5, 45.0] {
            source["rotation"] = json!([angle, 0, 0]);
            cube(
                &source,
                "/elements/0",
                [0.0; 3],
                false,
                false,
                1,
                &mut report,
            )?;
        }
        assert!(report.diagnostics.is_empty());
        source["inflate"] = json!(1.01);
        source["rotation"] = json!([22.5, 45.001, 0]);
        source["faces"] = json!({
            "north": {"uv":[0,0,1,1],"texture":1},
            "south": {"uv":[0,0,1,1]}
        });
        let part = cube(
            &source,
            "/elements/2",
            [0.0; 3],
            false,
            false,
            1,
            &mut report,
        )?;
        assert_eq!(part.rotation, [22.5, 45.001, 0.0]);
        assert_eq!(part.faces[&Direction::North].texture, None);
        assert_eq!(
            report
                .diagnostics
                .iter()
                .map(|d| (&d.code, d.path.as_str()))
                .collect::<Vec<_>>(),
            [
                (&DiagnosticCode::CubeOutOfBounds, "/elements/2"),
                (&DiagnosticCode::MultiAxisRotation, "/elements/2/rotation"),
                (
                    &DiagnosticCode::UnsupportedRotationAngle,
                    "/elements/2/rotation"
                ),
                (
                    &DiagnosticCode::MissingTexture,
                    "/elements/2/faces/north/texture"
                ),
                (
                    &DiagnosticCode::MissingTexture,
                    "/elements/2/faces/south/texture"
                ),
            ]
        );
        Ok(())
    }

    #[test]
    fn malformed_geometry_cannot_become_zeroes() {
        for (field, invalid) in [
            ("faces", json!({"north":{"texture":0}})),
            ("faces", json!({"down":{"uv":[1,2,3,4],"rotation":45}})),
            ("faces", json!({"up":{"uv":[0,1,2,"bad"]}})),
            ("from", json!([0, 1])),
            ("stretch", json!([2, 1, 1])),
        ] {
            let mut source = json!({"uuid":"bad", "from":[0,0,0], "to":[1,2,3]});
            source[field] = invalid;
            let parsed = cube(
                &source,
                "/elements/0",
                [0.0; 3],
                false,
                false,
                1,
                &mut CompatibilityReport::default(),
            );
            assert!(parsed.is_err());
        }
    }
}
