//! Java block and item models (`models/*.json`) as rest geometry. The
//! importer knows the element format and the plain full-cube parents. It
//! reads no game file, so any other parent is refused by its name.

use std::collections::BTreeMap;

use serde::Deserialize;

use crate::{
    AssetHash, Bone, CompatibilityReport, Cube, DiagnosticCode, Direction, Face, ImportError,
    ImportedModel, Meta, Model, Resolution, Texture, input, pointer_token, read,
};

/// Parents that are one full cube, with the texture variable of each side
/// that has another name than the side itself.
const CUBES: [(&str, &[(&str, &str)]); 8] = [
    ("block/cube", &[]),
    (
        "block/cube_all",
        &[
            ("north", "all"),
            ("south", "all"),
            ("east", "all"),
            ("west", "all"),
            ("up", "all"),
            ("down", "all"),
        ],
    ),
    (
        "block/cube_column",
        &[
            ("north", "side"),
            ("south", "side"),
            ("east", "side"),
            ("west", "side"),
            ("up", "end"),
            ("down", "end"),
        ],
    ),
    (
        "block/cube_bottom_top",
        &[
            ("north", "side"),
            ("south", "side"),
            ("east", "side"),
            ("west", "side"),
            ("up", "top"),
            ("down", "bottom"),
        ],
    ),
    (
        "block/cube_top",
        &[
            ("north", "side"),
            ("south", "side"),
            ("east", "side"),
            ("west", "side"),
            ("up", "top"),
            ("down", "side"),
        ],
    ),
    (
        "block/orientable",
        &[
            ("north", "front"),
            ("south", "side"),
            ("east", "side"),
            ("west", "side"),
            ("up", "top"),
            ("down", "bottom"),
            ("bottom", "top"),
        ],
    ),
    (
        "block/orientable_with_bottom",
        &[
            ("north", "front"),
            ("south", "side"),
            ("east", "side"),
            ("west", "side"),
            ("up", "top"),
            ("down", "bottom"),
        ],
    ),
    (
        "block/orientable_vertical",
        &[
            ("north", "side"),
            ("south", "side"),
            ("east", "side"),
            ("west", "side"),
            ("up", "front"),
            ("down", "side"),
        ],
    ),
];

/// Most elements of one model. Detailed block models have some dozens.
const MAX_ELEMENTS: usize = 2048;

/// Most different textures of one model.
const MAX_TEXTURES: usize = 64;

/// Failure to read a Java model. No partial model is returned.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum JavaModelError {
    /// Malformed JSON, a malformed field or a texture variable without a value.
    #[error(transparent)]
    Invalid(#[from] ImportError),
    /// The geometry or a texture variable comes from an unknown parent.
    #[error(
        "The parent {0} is not supported. Use a model with its own elements, or one of the full cubes block/cube, cube_all, cube_column, cube_bottom_top, cube_top, orientable, orientable_with_bottom and orientable_vertical"
    )]
    Parent(String),
}

#[derive(Deserialize)]
struct Element {
    from: [f64; 3],
    to: [f64; 3],
    #[serde(default)]
    light_emission: u8,
    rotation: Option<Rotation>,
    faces: BTreeMap<Direction, Side>,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Axis {
    X,
    Y,
    Z,
}

#[derive(Deserialize)]
struct Rotation {
    origin: [f64; 3],
    axis: Option<Axis>,
    #[serde(default)]
    angle: f64,
    #[serde(default)]
    x: f64,
    #[serde(default)]
    y: f64,
    #[serde(default)]
    z: f64,
    #[serde(default)]
    rescale: bool,
}

#[derive(Deserialize)]
struct Side {
    uv: Option<[f64; 4]>,
    #[serde(default)]
    rotation: u16,
    texture: String,
}

fn name(direction: Direction) -> &'static str {
    match direction {
        Direction::North => "north",
        Direction::South => "south",
        Direction::East => "east",
        Direction::West => "west",
        Direction::Up => "up",
        Direction::Down => "down",
    }
}

fn full_cube() -> Element {
    let sides = [
        Direction::North,
        Direction::South,
        Direction::East,
        Direction::West,
        Direction::Up,
        Direction::Down,
    ];
    Element {
        from: [0.; 3],
        to: [16.; 3],
        light_emission: 0,
        rotation: None,
        faces: sides
            .into_iter()
            .map(|side| {
                let texture = format!("#{}", name(side));
                (
                    side,
                    Side {
                        uv: None,
                        rotation: 0,
                        texture,
                    },
                )
            })
            .collect(),
    }
}

/// The rectangle a side covers if its model gives none: the texture is
/// projected straight onto the block, seen from outside.
fn projected([x1, y1, z1]: [f64; 3], [x2, y2, z2]: [f64; 3], side: Direction) -> [f64; 4] {
    match side {
        Direction::North => [16. - x2, 16. - y2, 16. - x1, 16. - y1],
        Direction::South => [x1, 16. - y2, x2, 16. - y1],
        Direction::East => [16. - z2, 16. - y2, 16. - z1, 16. - y1],
        Direction::West => [z1, 16. - y2, z2, 16. - y1],
        Direction::Up => [x1, z1, x2, z2],
        Direction::Down => [x1, 16. - z2, x2, 16. - z1],
    }
}

/// Texture resources in first-use order, resolved once each.
struct Textures<R> {
    slots: BTreeMap<String, String>,
    /// A parent whose variables are unknown.
    parent: Option<String>,
    resolver: R,
    /// Variables that were followed before, with their place in the table.
    known: BTreeMap<String, usize>,
    table: Vec<Texture>,
    report: CompatibilityReport,
}

impl<R: FnMut(&str) -> Option<(AssetHash, Resolution)>> Textures<R> {
    /// Follow a face's variable to its resource. As in the game, a face
    /// always names a variable, with or without the leading `#`.
    fn index(&mut self, reference: &str) -> Result<usize, JavaModelError> {
        let mut slot = reference.strip_prefix('#').unwrap_or(reference);
        let mut chain = Vec::new();
        let index = loop {
            if let Some(&index) = self.known.get(slot) {
                break index;
            }
            let path = || format!("/textures/{}", pointer_token(slot));
            let Some(value) = self.slots.get(slot) else {
                return Err(match &self.parent {
                    Some(parent) => JavaModelError::Parent(parent.clone()),
                    None => ImportError::invalid(path(), "texture variable without a value").into(),
                });
            };
            chain.push(slot.to_owned());
            let Some(next) = value.strip_prefix('#') else {
                let (value, slot) = (value.clone(), slot.to_owned());
                break self.resolve(&value, &slot)?;
            };
            if chain.len() > self.slots.len() {
                return Err(ImportError::invalid(path(), "cyclic texture variable").into());
            }
            slot = next;
        };
        self.known
            .extend(chain.into_iter().map(|slot| (slot, index)));
        Ok(index)
    }

    fn resolve(&mut self, resource: &str, slot: &str) -> Result<usize, JavaModelError> {
        let resource = if resource.contains(':') {
            resource.to_owned()
        } else {
            format!("minecraft:{resource}")
        };
        if let Some(index) = self.table.iter().position(|t| t.name == resource) {
            return Ok(index);
        }
        if self.table.len() == MAX_TEXTURES {
            return Err(
                ImportError::invalid("/textures", "more than 64 different textures").into(),
            );
        }
        let found = (self.resolver)(&resource);
        if found.is_none() {
            self.report.push(
                DiagnosticCode::MissingTexture,
                format!("/textures/{}", pointer_token(slot)),
            );
        }
        let (hash, size) = found.unzip();
        let index = self.table.len();
        self.table.push(Texture {
            uuid: None,
            id: index.to_string(),
            name: resource,
            namespace: String::new(),
            folder: String::new(),
            // Java UVs count sixteenths of the sprite, whatever its size.
            uv_resolution: GRID,
            size,
            path: None,
            hash,
        });
        Ok(index)
    }
}

const GRID: Resolution = Resolution {
    width: 16,
    height: 16,
};

/// Import a Java model JSON as one loose bone around the center of the block.
///
/// Its own `elements` win over the parent. Without them the parent must be a
/// plain full cube. `bound` replaces texture variables by resource names, as
/// the pack compiler does with a block's `textures`. The resolver gets each
/// used resource once, such as `demo:block/crate`, and returns the address
/// and pixel size of its PNG. An unresolved one stays in the texture table
/// without a hash, with a [`DiagnosticCode::MissingTexture`] finding.
///
/// The file has the same size and nesting limits as a Blockbench project, and
/// at most 2048 elements and 64 different textures.
/// `display`, `gui_light`, `overrides` and tints do not change the result.
pub fn import_java_model(
    bytes: &[u8],
    bound: &BTreeMap<String, String>,
    resolver: impl FnMut(&str) -> Option<(AssetHash, Resolution)>,
) -> Result<ImportedModel, JavaModelError> {
    let source = input::parse(bytes)?;
    let mut slots: BTreeMap<String, String> = match source.get("textures") {
        Some(value) => read(value, "/textures")?,
        None => BTreeMap::new(),
    };
    slots.extend(bound.clone());
    let parent: Option<String> = match source.get("parent") {
        Some(value) => Some(read(value, "/parent")?),
        None => None,
    };
    let cube = parent.as_deref().and_then(|parent| {
        let parent = parent.strip_prefix("minecraft:").unwrap_or(parent);
        CUBES.iter().find(|(name, _)| *name == parent)
    });
    for (slot, value) in cube.into_iter().flat_map(|(_, aliases)| *aliases) {
        slots
            .entry((*slot).to_owned())
            .or_insert_with(|| format!("#{value}"));
    }
    let mut elements: Vec<Element> = match source.get("elements") {
        Some(value) => read(value, "/elements")?,
        None => Vec::new(),
    };
    if elements.len() > MAX_ELEMENTS {
        return Err(ImportError::invalid("/elements", "more than 2048 elements").into());
    }
    let unknown = parent.filter(|_| cube.is_none());
    if elements.is_empty() {
        match unknown {
            Some(parent) => return Err(JavaModelError::Parent(parent)),
            None if cube.is_none() => {
                return Err(
                    ImportError::invalid("/elements", "expected elements or a parent").into(),
                );
            }
            None => elements.push(full_cube()),
        }
    }

    let mut textures = Textures {
        slots,
        parent: unknown,
        resolver,
        known: BTreeMap::new(),
        table: Vec::new(),
        report: CompatibilityReport::default(),
    };
    let cubes = elements
        .iter()
        .enumerate()
        .map(|(index, element)| convert(index, element, &mut textures))
        .collect::<Result<_, _>>()?;
    Ok(ImportedModel {
        model: Model {
            name: None,
            meta: Meta {
                format_version: "java".into(),
                model_format: Some("java_block".into()),
                box_uv: false,
            },
            resolution: GRID,
            bones: vec![Bone {
                uuid: None,
                name: String::new(),
                parent: None,
                pivot: [CENTER; 3],
                rotation: [0.; 3],
                visibility: true,
                export: true,
                cubes,
                locators: Vec::new(),
            }],
            textures: textures.table,
            animations: Vec::new(),
        },
        report: textures.report,
    })
}

/// The bone stands in the middle, so the client's element limits of -16 and
/// 32 are symmetric around it and the baker never rescales a valid model.
const CENTER: f64 = 8.;

fn convert<R: FnMut(&str) -> Option<(AssetHash, Resolution)>>(
    index: usize,
    element: &Element,
    textures: &mut Textures<R>,
) -> Result<Cube, JavaModelError> {
    let path = format!("/elements/{index}");
    if element.light_emission > 15 {
        return Err(ImportError::invalid(
            format!("{path}/light_emission"),
            "expected a light level from 0 to 15",
        )
        .into());
    }
    for (field, corner) in [("from", element.from), ("to", element.to)] {
        if !corner.iter().all(|c| (-16. ..=32.).contains(c)) {
            return Err(ImportError::invalid(
                format!("{path}/{field}"),
                "element coordinate outside -16 to 32",
            )
            .into());
        }
    }
    let (origin, rotation, rescale) = match &element.rotation {
        None => ([CENTER; 3], [0.; 3], false),
        Some(r) => {
            let angles = match r.axis {
                Some(Axis::X) => [r.angle, 0., 0.],
                Some(Axis::Y) => [0., r.angle, 0.],
                Some(Axis::Z) => [0., 0., r.angle],
                None => [r.x, r.y, r.z],
            };
            (r.origin, angles, r.rescale)
        }
    };
    let mut faces = BTreeMap::new();
    for (&side, face) in &element.faces {
        if !matches!(face.rotation, 0 | 90 | 180 | 270) {
            return Err(ImportError::invalid(
                format!("{path}/faces/{}/rotation", name(side)),
                "expected 0, 90, 180 or 270 degrees",
            )
            .into());
        }
        faces.insert(
            side,
            Face {
                uv: face
                    .uv
                    .unwrap_or_else(|| projected(element.from, element.to, side)),
                rotation: face.rotation,
                texture: Some(textures.index(&face.texture)?),
                unassigned: false,
            },
        );
    }
    let centered = |point: [f64; 3]| point.map(|c| c - CENTER);
    Ok(Cube {
        // The baker orders elements by this text, and the order counts where
        // two elements share a face.
        uuid: format!("{index:06}"),
        name: String::new(),
        from: centered(element.from),
        to: centered(element.to),
        origin: centered(origin),
        rotation,
        inflate: 0.,
        light_emission: element.light_emission,
        rescale,
        visibility: true,
        export: true,
        box_uv: false,
        mirror_uv: false,
        uv_offset: [0.; 2],
        faces,
    })
}
