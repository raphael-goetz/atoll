use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize};

use super::{Block, BlockSounds, BlockVariant, DropEntry};
use crate::{AssetRef, CarrierFamily, Inspect, Key};

/// Required physical shape in local block coordinates, independent of geometry.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum CollisionClass {
    /// One solid cube.
    Full,
    /// No solid collision.
    None,
    /// A solid bottom half.
    Slab,
    /// Axis-aligned bounds measured in sixteenths of a block, in XYZ order.
    /// Only exact matches for supported carrier shapes are accepted.
    Custom {
        /// Lower corner.
        min: [u8; 3],
        /// Upper corner.
        max: [u8; 3],
    },
}

impl CollisionClass {
    /// Resolve custom bounds without rounding or weakening collision.
    pub fn supported(self) -> Option<Self> {
        match self {
            Self::Custom {
                min: [0, 0, 0],
                max: [16, 16, 16],
            } => Some(Self::Full),
            Self::Custom {
                min: [0, 0, 0],
                max: [16, 8, 16],
            } => Some(Self::Slab),
            Self::Custom { .. } => None,
            class => Some(class),
        }
    }
}

impl CarrierFamily {
    /// Collision shared by every eligible slot. An unbacked display is intangible.
    pub fn collision(self) -> CollisionClass {
        match self {
            Self::NoteBlock | Self::Mushroom => CollisionClass::Full,
            Self::Tripwire | Self::DisplayEntity => CollisionClass::None,
            Self::Slab => CollisionClass::Slab,
        }
    }
}

/// Ordinary Java states with no custom model dependency.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub enum BlockFallback {
    /// Opaque full cube.
    #[serde(rename = "minecraft:stone")]
    Stone,
    /// Transparent full cube.
    #[serde(rename = "minecraft:glass")]
    Glass,
    /// Invisible and passable.
    #[serde(rename = "minecraft:air")]
    Air,
    /// Dry bottom stone slab.
    #[serde(rename = "minecraft:stone_slab")]
    StoneSlab,
}

impl BlockFallback {
    /// Vanilla resource location and complete Java state selector.
    pub fn state(self) -> (&'static str, &'static str) {
        match self {
            Self::Stone => ("minecraft:stone", ""),
            Self::Glass => ("minecraft:glass", ""),
            Self::Air => ("minecraft:air", ""),
            Self::StoneSlab => ("minecraft:stone_slab", "type=bottom,waterlogged=false"),
        }
    }

    fn collision(self) -> CollisionClass {
        match self {
            Self::Stone | Self::Glass => CollisionClass::Full,
            Self::Air => CollisionClass::None,
            Self::StoneSlab => CollisionClass::Slab,
        }
    }
}

/// Java model rotations about the block center, in degrees.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct BlockRotation {
    /// Rotation around the X axis.
    #[schemars(extend("enum" = [0, 90, 180, 270]))]
    pub x: u16,
    /// Rotation around the Y axis.
    #[schemars(extend("enum" = [0, 90, 180, 270]))]
    pub y: u16,
}

impl BlockRotation {
    pub(super) fn inspect(self, family: CarrierFamily, cx: &mut Inspect<'_>) {
        for (field, angle) in [("/x", self.x), ("/y", self.y)] {
            if !matches!(angle, 0 | 90 | 180 | 270) {
                cx.invalid(field, "Use a rotation of 0, 90, 180 or 270 degrees");
            } else if family == CarrierFamily::DisplayEntity && angle != 0 {
                cx.unsupported(field, "Display entities cannot use blockstate rotations");
            }
        }
    }
}

/// Select tools by a trusted item tag on the server.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ToolRequirement {
    /// Vanilla or authored tool tag, without a leading hash.
    pub tag: Key,
    /// Suppress loot rolls when the held item lacks the tag.
    pub required_for_drops: bool,
}

/// Rule for choosing the initial logical state. Model rotations remain explicit.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BlockOrientation {
    /// Use the first value of every property.
    #[default]
    None,
    /// Write the block's outward horizontal direction to `facing`.
    Facing,
    /// Write the clicked face's axis to `axis`.
    Axis,
}

/// Horizontal direction in which a placed block faces.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum HorizontalFacing {
    /// Negative Z.
    North,
    /// Positive X.
    East,
    /// Positive Z.
    South,
    /// Negative X.
    West,
}

/// Axis normal to the clicked face.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BlockAxis {
    /// East or west.
    X,
    /// Up or down.
    Y,
    /// North or south.
    Z,
}

impl Block {
    /// Pick one complete selector from a validated definition. Properties
    /// outside the orientation rule use their first authored value.
    pub fn placement_properties(
        &self,
        facing: HorizontalFacing,
        axis: BlockAxis,
    ) -> BTreeMap<String, String> {
        let mut properties: BTreeMap<_, _> = self
            .properties
            .iter()
            .filter_map(|(name, values)| Some((name.clone(), values.first()?.clone())))
            .collect();
        let (name, value) = match self.orientation {
            BlockOrientation::None => return properties,
            BlockOrientation::Facing => (
                "facing",
                match facing {
                    HorizontalFacing::North => "north",
                    HorizontalFacing::East => "east",
                    HorizontalFacing::South => "south",
                    HorizontalFacing::West => "west",
                },
            ),
            BlockOrientation::Axis => (
                "axis",
                match axis {
                    BlockAxis::X => "x",
                    BlockAxis::Y => "y",
                    BlockAxis::Z => "z",
                },
            ),
        };
        properties.insert(name.into(), value.into());
        properties
    }

    pub(super) fn inspect_physics(&self, cx: &mut Inspect<'_>) {
        match self.collision.supported() {
            None => cx.unsupported("/collision", "No carrier has these exact collision bounds"),
            Some(class) if class != self.carrier.collision() => {
                cx.unsupported(
                    "/collision",
                    "Collision must match the selected carrier family",
                );
            }
            Some(class) if self.fallback.is_some_and(|f| f.collision() != class) => {
                cx.unsupported("/fallback", "Fallback must preserve the declared collision");
            }
            _ => {}
        }
        let (name, domain): (&str, &[&str]) = match self.orientation {
            BlockOrientation::None => return,
            BlockOrientation::Facing => ("facing", &["north", "east", "south", "west"]),
            BlockOrientation::Axis => ("axis", &["x", "y", "z"]),
        };
        if !self.properties.get(name).is_some_and(|values| {
            values.len() == domain.len()
                && domain
                    .iter()
                    .all(|&v| values.iter().any(|value| value == v))
        }) {
            cx.invalid(
                &format!("/properties/{name}"),
                format!(
                    "This orientation requires every {name} value in {}",
                    domain.join(", ")
                ),
            );
        }
    }
}

// Older content snapshots predate explicit collision. Resolve that omission
// once at decode time so an edit to the carrier cannot change the shape.
// The authoring schema requires an explicit class on new drafts.
impl<'de> Deserialize<'de> for Block {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // Only a missing field is legacy. Never treat an explicit null as a shape.
        fn declared<'a, T: Deserializer<'a>>(d: T) -> Result<Option<CollisionClass>, T::Error> {
            CollisionClass::deserialize(d).map(Some)
        }

        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Input {
            model: AssetRef,
            #[serde(default)]
            rotation: BlockRotation,
            #[serde(default)]
            textures: BTreeMap<String, AssetRef>,
            carrier: CarrierFamily,
            #[serde(default, deserialize_with = "declared")]
            collision: Option<CollisionClass>,
            #[serde(default)]
            orientation: BlockOrientation,
            tool: Option<ToolRequirement>,
            fallback: Option<BlockFallback>,
            hardness: f32,
            #[serde(default)]
            item: Option<crate::ContentId>,
            #[serde(default)]
            drops: Vec<DropEntry>,
            #[serde(default)]
            sounds: BlockSounds,
            #[serde(default)]
            light: u8,
            #[serde(default)]
            properties: BTreeMap<String, Vec<String>>,
            #[serde(default)]
            variants: Vec<BlockVariant>,
        }
        let input = Input::deserialize(deserializer)?;
        Ok(Self {
            model: input.model,
            rotation: input.rotation,
            textures: input.textures,
            carrier: input.carrier,
            collision: input.collision.unwrap_or_else(|| input.carrier.collision()),
            orientation: input.orientation,
            tool: input.tool,
            fallback: input.fallback,
            hardness: input.hardness,
            item: input.item,
            drops: input.drops,
            sounds: input.sounds,
            light: input.light,
            properties: input.properties,
            variants: input.variants,
        })
    }
}
