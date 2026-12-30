//! The editable projection of the v1 gameplay document. Keep rule payloads and
//! unsupported shapes intact. The server validates the merged document again.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub(super) struct Bounds {
    pub min: [i32; 3],
    pub max: [i32; 3],
}

#[derive(Clone, PartialEq, Deserialize)]
pub(super) struct Dimension {
    bounds: Option<Bounds>,
}

#[derive(Clone, PartialEq, Deserialize)]
pub(super) struct Team {
    pub label: String,
}

#[derive(Clone, PartialEq, Deserialize)]
pub(super) struct Metadata {
    pub version: u32,
    pub dimensions: BTreeMap<String, Dimension>,
    #[serde(default)]
    pub teams: BTreeMap<String, Team>,
    #[serde(flatten)]
    pub layers: Layers,
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Position {
    pub dimension: String,
    pub xyz: [f64; 3],
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Marker {
    pub position: Position,
    pub label: String,
    pub public: bool,
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Spawn {
    pub position: Position,
    pub purpose: String,
    pub team: Option<String>,
    pub yaw: f32,
    pub pitch: f32,
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub(super) struct Objective {
    pub position: Position,
    pub kind: String,
    /// Keep ownership and game-specific fields when moving an objective.
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Shape {
    Cuboid {
        bounds: Bounds,
    },
    Polygon {
        vertices: Vec<[i32; 2]>,
        min_y: i32,
        max_y: i32,
    },
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Region {
    pub dimension: String,
    pub shape: Shape,
    pub priority: i32,
    #[serde(default)]
    pub rules: BTreeMap<String, Value>,
}

#[derive(Clone, Copy, Debug, PartialEq, Deserialize, Serialize)]
pub(super) struct Players {
    pub min: u32,
    pub max: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub(super) struct Layers {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub players: Option<Players>,
    pub markers: BTreeMap<String, Marker>,
    pub spawns: BTreeMap<String, Spawn>,
    pub objectives: BTreeMap<String, Objective>,
    pub regions: BTreeMap<String, Region>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Kind {
    Marker,
    Spawn,
    Objective,
    Region,
}

impl Kind {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Marker => "marker",
            Self::Spawn => "spawn",
            Self::Objective => "objective",
            Self::Region => "region",
        }
    }

    pub(super) fn collection(self) -> &'static str {
        match self {
            Self::Marker => "markers",
            Self::Spawn => "spawns",
            Self::Objective => "objectives",
            Self::Region => "regions",
        }
    }
}

impl Layers {
    /// Hit testing mirrors the editor's placement rules. The selected
    /// terrain block supports the feet of a spawn one block above it.
    pub(super) fn at_block(&self, kind: Kind, id: &str, dimension: &str, block: [i32; 3]) -> bool {
        let matches = |position: &Position, above: f64| {
            let [x, y, z] = block.map(f64::from);
            position.dimension == dimension && position.xyz.map(f64::floor) == [x, y + above, z]
        };
        match kind {
            Kind::Marker => self
                .markers
                .get(id)
                .is_some_and(|item| matches(&item.position, 0.)),
            Kind::Spawn => self
                .spawns
                .get(id)
                .is_some_and(|item| matches(&item.position, 1.)),
            Kind::Objective => self
                .objectives
                .get(id)
                .is_some_and(|item| matches(&item.position, 0.)),
            Kind::Region => self.regions.get(id).is_some_and(|region| {
                if region.dimension != dimension {
                    return false;
                }
                match &region.shape {
                    Shape::Cuboid { bounds } => (0..3)
                        .all(|axis| (bounds.min[axis]..=bounds.max[axis]).contains(&block[axis])),
                    Shape::Polygon {
                        vertices,
                        min_y,
                        max_y,
                    } => {
                        (*min_y..=*max_y).contains(&block[1])
                            && covers_center(vertices, block[0], block[2])
                    }
                }
            }),
        }
    }

    pub(super) fn location(&self, kind: Kind, id: &str) -> Option<(String, [f64; 3])> {
        let point = match kind {
            Kind::Marker => &self.markers.get(id)?.position,
            Kind::Spawn => &self.spawns.get(id)?.position,
            Kind::Objective => &self.objectives.get(id)?.position,
            Kind::Region => {
                let region = self.regions.get(id)?;
                let Shape::Cuboid { bounds } = &region.shape else {
                    return None;
                };
                let center = std::array::from_fn(|i| {
                    (f64::from(bounds.min[i]) + f64::from(bounds.max[i]) + 1.) / 2.
                });
                return Some((region.dimension.clone(), center));
            }
        };
        Some((point.dimension.clone(), point.xyz))
    }

    pub(super) fn contains(&self, kind: Kind, id: &str) -> bool {
        match kind {
            Kind::Marker => self.markers.contains_key(id),
            Kind::Spawn => self.spawns.contains_key(id),
            Kind::Objective => self.objectives.contains_key(id),
            Kind::Region => self.regions.contains_key(id),
        }
    }

    pub(super) fn remove(&mut self, kind: Kind, id: &str) {
        match kind {
            Kind::Marker => {
                self.markers.remove(id);
            }
            Kind::Spawn => {
                self.spawns.remove(id);
            }
            Kind::Objective => {
                self.objectives.remove(id);
            }
            Kind::Region => {
                self.regions.remove(id);
            }
        }
    }

    pub(super) fn edit(&self, kind: Kind, id: &str) -> Option<Draft> {
        let mut draft = Draft::new(kind, String::new(), None);
        draft.id = id.to_owned();
        draft.existing = true;
        let point = match kind {
            Kind::Marker => {
                let item = self.markers.get(id)?;
                draft.title.clone_from(&item.label);
                draft.public = item.public;
                &item.position
            }
            Kind::Spawn => {
                let item = self.spawns.get(id)?;
                draft.title.clone_from(&item.purpose);
                draft.team = item.team.clone().unwrap_or_default();
                draft.yaw = item.yaw.to_string();
                draft.pitch = item.pitch.to_string();
                &item.position
            }
            Kind::Objective => {
                let item = self.objectives.get(id)?;
                draft.title.clone_from(&item.kind);
                &item.position
            }
            Kind::Region => {
                let item = self.regions.get(id)?;
                let Shape::Cuboid { bounds } = &item.shape else {
                    return None;
                };
                draft.dimension.clone_from(&item.dimension);
                draft.xyz = bounds.min.map(|n| n.to_string());
                draft.opposite = bounds.max.map(|n| n.to_string());
                draft.priority = item.priority.to_string();
                return Some(draft);
            }
        };
        draft.dimension.clone_from(&point.dimension);
        draft.xyz = point.xyz.map(|n| n.to_string());
        Some(draft)
    }
}

// Count ray crossings at the block center, including a center on an edge.
// Doubling coordinates keeps half blocks exact, even on a diagonal.
fn covers_center(vertices: &[[i32; 2]], x: i32, z: i32) -> bool {
    let x = 2 * i128::from(x) + 1;
    let z = 2 * i128::from(z) + 1;
    let mut inside = false;
    for (a, b) in vertices.iter().zip(vertices.iter().cycle().skip(1)) {
        let [ax, az] = a.map(|v| 2 * i128::from(v));
        let [bx, bz] = b.map(|v| 2 * i128::from(v));
        if (az > z) != (bz > z) {
            let side = (bx - ax) * (z - az) - (bz - az) * (x - ax);
            if side == 0 {
                return true;
            }
            if (side > 0) == (bz > az) {
                inside = !inside;
            }
        }
    }
    inside
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Draft {
    pub id: String,
    pub existing: bool,
    pub kind: Kind,
    pub dimension: String,
    pub xyz: [String; 3],
    pub opposite: [String; 3],
    pub title: String,
    pub public: bool,
    pub team: String,
    pub yaw: String,
    pub pitch: String,
    pub priority: String,
    pub manual: bool,
    pub confirmed: bool,
    /// Side of a new objective where its matching floor marker will go.
    pub stand: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Issue(pub &'static str, pub &'static str);

pub(super) const AXES: [[&str; 3]; 2] = [["x", "y", "z"], ["x2", "y2", "z2"]];

fn point(values: &[String; 3], second: bool) -> Result<[f64; 3], Issue> {
    let mut xyz = [0.0; 3];
    for (i, value) in values.iter().enumerate() {
        xyz[i] = value
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|n| (f64::from(i32::MIN)..=f64::from(i32::MAX)).contains(&n.floor()))
            .ok_or(Issue(
                AXES[usize::from(second)][i],
                "Enter a finite block coordinate.",
            ))?;
    }
    Ok(xyz)
}

impl Draft {
    pub(super) fn new(kind: Kind, dimension: String, picked: Option<[i32; 3]>) -> Self {
        let mut draft = Self {
            id: String::new(),
            existing: false,
            kind,
            dimension,
            xyz: Default::default(),
            opposite: Default::default(),
            title: if kind == Kind::Spawn {
                "start".into()
            } else {
                String::new()
            },
            public: false,
            team: String::new(),
            yaw: "0".into(),
            pitch: "0".into(),
            priority: "0".into(),
            manual: false,
            confirmed: false,
            stand: None,
        };
        if let Some(block) = picked {
            draft.pick(block, false);
        }
        draft
    }

    pub(super) fn pick(&mut self, block: [i32; 3], second: bool) {
        let [x, y, z] = block.map(f64::from);
        let point = match self.kind {
            Kind::Spawn => [x + 0.5, y + 1.0, z + 0.5],
            Kind::Marker => [x + 0.5, y + 0.5, z + 0.5],
            Kind::Objective => [x, y, z],
            Kind::Region => [x, y, z],
        };
        if second {
            self.opposite = point.map(|n| n.to_string());
        } else {
            self.xyz = point.map(|n| n.to_string());
        }
        self.confirmed = false;
    }

    pub(super) fn manual_edit(&mut self) {
        self.manual = true;
        self.confirmed = false;
    }

    pub(super) fn snap(&mut self) -> Result<(), Issue> {
        let [x, y, z] = point(&self.xyz, false)?.map(f64::floor);
        let y = if self.kind == Kind::Spawn { y } else { y + 0.5 };
        self.xyz = [x + 0.5, y, z + 0.5].map(|n| n.to_string());
        self.manual_edit();
        Ok(())
    }

    fn coordinates(&self, dimension: &Dimension, second: bool) -> Result<[f64; 3], Issue> {
        let values = if second { &self.opposite } else { &self.xyz };
        let xyz = point(values, second)?;
        if let Some(bounds) = &dimension.bounds {
            for (axis, coordinate) in xyz.iter().enumerate() {
                if !(bounds.min[axis]..=bounds.max[axis]).contains(&(coordinate.floor() as i32)) {
                    return Err(Issue(
                        AXES[usize::from(second)][axis],
                        "Choose a block inside the playable bounds.",
                    ));
                }
            }
        }
        Ok(xyz)
    }

    pub(super) fn stage(&self, source: &Metadata, layers: &mut Layers) -> Result<(), Issue> {
        if self.id.is_empty() || self.id.trim() != self.id || self.id.chars().any(char::is_control)
        {
            return Err(Issue(
                "id",
                "Enter an ID without surrounding spaces or control characters.",
            ));
        }
        if !self.existing && layers.contains(self.kind, &self.id) {
            return Err(Issue(
                "id",
                "That ID is in use. Choose another or edit the existing entry.",
            ));
        }
        let dimension = source
            .dimensions
            .get(&self.dimension)
            .ok_or(Issue("dimension", "Choose a dimension from this revision."))?;
        let xyz = self.coordinates(dimension, false)?;
        let position = Position {
            dimension: self.dimension.clone(),
            xyz,
        };
        if self.kind != Kind::Region && self.title.trim().is_empty() {
            return Err(Issue("title", "Enter a nonempty value."));
        }
        if self.manual && !self.confirmed {
            return Err(Issue(
                "confirm",
                "Check the typed coordinates and confirm them before staging.",
            ));
        }
        match self.kind {
            Kind::Objective => {
                if let Some(side) = &self.stand {
                    if layers.markers.contains_key(&self.id) {
                        return Err(Issue("id", "A marker already uses that name."));
                    }
                    let [dx, dz] = match side.as_str() {
                        "north" => [0., -1.],
                        "south" => [0., 1.],
                        "east" => [1., 0.],
                        "west" => [-1., 0.],
                        _ => return Err(Issue("stand", "Choose where the player stands.")),
                    };
                    let [x, y, z] = xyz.map(f64::floor);
                    let feet = [x + 0.5 + dx, y - 1., z + 0.5 + dz];
                    if let Some(bounds) = &dimension.bounds
                        && feet.iter().enumerate().any(|(i, n)| {
                            !(bounds.min[i]..=bounds.max[i]).contains(&(n.floor() as i32))
                        })
                    {
                        return Err(Issue("stand", "Choose a side inside the playable bounds."));
                    }
                    layers.markers.insert(
                        self.id.clone(),
                        Marker {
                            label: format!("Stand at {}", self.id.replace('_', " ")),
                            position: Position {
                                dimension: self.dimension.clone(),
                                xyz: feet,
                            },
                            public: false,
                        },
                    );
                }
                let extra = layers
                    .objectives
                    .get(&self.id)
                    .map(|item| item.extra.clone())
                    .unwrap_or_default();
                layers.objectives.insert(
                    self.id.clone(),
                    Objective {
                        position,
                        kind: self.title.clone(),
                        extra,
                    },
                );
            }
            Kind::Marker => {
                layers.markers.insert(
                    self.id.clone(),
                    Marker {
                        position,
                        label: self.title.clone(),
                        public: self.public,
                    },
                );
            }
            Kind::Spawn => {
                let team = (!self.team.is_empty()).then(|| self.team.clone());
                if team
                    .as_ref()
                    .is_some_and(|id| !source.teams.contains_key(id))
                {
                    return Err(Issue("team", "Choose a team from this map."));
                }
                let yaw = self
                    .yaw
                    .parse::<f32>()
                    .ok()
                    .filter(|v| v.is_finite())
                    .ok_or(Issue("yaw", "Enter a finite angle in degrees."))?;
                let pitch = self
                    .pitch
                    .parse::<f32>()
                    .ok()
                    .filter(|v| (-90.0..=90.0).contains(v))
                    .ok_or(Issue("pitch", "Enter an angle from −90 to 90 degrees."))?;
                layers.spawns.insert(
                    self.id.clone(),
                    Spawn {
                        position,
                        purpose: self.title.clone(),
                        team,
                        yaw,
                        pitch,
                    },
                );
            }
            Kind::Region => {
                let a = xyz.map(|v| v.floor() as i32);
                let b = self.coordinates(dimension, true)?.map(|v| v.floor() as i32);
                let bounds = Bounds {
                    min: std::array::from_fn(|i| a[i].min(b[i])),
                    max: std::array::from_fn(|i| a[i].max(b[i])),
                };
                let priority = self
                    .priority
                    .parse()
                    .map_err(|_| Issue("priority", "Enter a whole number for priority."))?;
                let rules = layers
                    .regions
                    .get(&self.id)
                    .map(|r| r.rules.clone())
                    .unwrap_or_default();
                layers.regions.insert(
                    self.id.clone(),
                    Region {
                        dimension: self.dimension.clone(),
                        priority,
                        shape: Shape::Cuboid { bounds },
                        rules,
                    },
                );
            }
        }
        Ok(())
    }
}
