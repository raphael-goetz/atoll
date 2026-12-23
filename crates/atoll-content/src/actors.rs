use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{AssetRef, ContentId, DropEntry, Inspect, Key, Kind, RichText};

/// X, Y and Z in blocks relative to the owning object's origin.
pub type Vec3 = [f32; 3];

/// Axis-aligned volume in local coordinates.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Bounds {
    /// Lower corner.
    pub min: Vec3,
    /// Upper corner, strictly above the minimum along every axis.
    pub max: Vec3,
}

impl Bounds {
    fn inspect(&self, cx: &mut Inspect<'_>) {
        inspect_corners(cx, &self.min, &self.max);
    }
}

fn inspect_corners(cx: &mut Inspect<'_>, min: &Vec3, max: &Vec3) {
    cx.position("/min", min);
    cx.position("/max", max);
    for (axis, (low, high)) in min.iter().zip(max).enumerate() {
        if high <= low {
            cx.invalid(
                &format!("/max/{axis}"),
                "Box must have positive extent along this axis",
            );
        }
    }
}

/// Most hitboxes one actor can have. Each one is an entity that every client
/// in range tracks.
pub const MAX_HITBOXES: usize = 64;

/// One damage target of an actor. Players aim at an upright box with a square
/// base that encloses this one, but the server tests this exact box. Split a
/// long, thin or slanted target into several short boxes. Otherwise a click on
/// the empty part of the enclosing box is taken from whatever is behind it and
/// has no effect.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Hitbox {
    /// Lower corner.
    pub min: Vec3,
    /// Upper corner, strictly above the minimum along every axis.
    pub max: Vec3,
    /// Name of the model bone to follow. The corners are then relative to
    /// the bone's pivot, and the box moves, turns and scales with the bone.
    /// Without it the box stays at the actor's origin.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bone: Option<String>,
}

impl Hitbox {
    fn inspect(&self, cx: &mut Inspect<'_>) {
        inspect_corners(cx, &self.min, &self.max);
        if self
            .bone
            .as_ref()
            .is_some_and(|name| name.trim().is_empty())
        {
            cx.invalid("/bone", "Name a bone, or leave the field out");
        }
    }
}

/// How to orient a placed furnishing around its vertical axis.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Rotation {
    /// Always keep the authored orientation.
    Fixed,
    /// Snap to the closest cardinal direction.
    Cardinal,
    /// Snap to the nearest sixteenth of a turn.
    SixteenWay,
    /// Use the exact placement yaw.
    Free,
}

/// One rider position relative to a furnishing.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Seat {
    /// Rider anchor.
    pub position: Vec3,
    /// Rider orientation relative to the furniture in degrees,
    /// counterclockwise from above. At zero the rider faces the way the front
    /// (north) of the model does.
    pub yaw: f32,
}

/// Transform from the model's own origin to the placed furnishing's origin.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FurnitureDisplay {
    /// Offset in blocks, applied last.
    #[serde(default)]
    pub translation: Vec3,
    /// XYZ Euler angles in degrees.
    #[serde(default)]
    pub rotation: Vec3,
    /// Uniform scale factor.
    #[serde(default = "unit_scale")]
    #[schemars(extend("exclusiveMinimum" = 0, "maximum" = 4))]
    pub scale: f32,
}

fn unit_scale() -> f32 {
    1.
}

impl Default for FurnitureDisplay {
    fn default() -> Self {
        Self {
            translation: [0.; 3],
            rotation: [0.; 3],
            scale: 1.,
        }
    }
}

/// A placeable model with independent physical and clickable volumes.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Furniture {
    /// Item that places it. Publication fills this in from the entry around
    /// the shape, so authored shapes leave it out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(skip)]
    pub item: Option<ContentId>,
    /// Source model.
    pub model: AssetRef,
    /// Model placement relative to the furnishing's origin.
    #[serde(default)]
    pub display: FurnitureDisplay,
    /// Placement rule, including the rotation step.
    pub rotation: Rotation,
    /// Rider anchors, in boarding order.
    #[serde(default)]
    pub seats: Vec<Seat>,
    /// Solid volumes.
    #[serde(default)]
    pub collision_boxes: Vec<Bounds>,
    /// Volumes for targeting and interaction.
    #[serde(default)]
    pub interaction_boxes: Vec<Bounds>,
}

impl Furniture {
    pub(crate) fn inspect(&self, cx: &mut Inspect<'_>) {
        if let Some(item) = self.item {
            cx.reference("/item", item, Kind::Item);
        }
        cx.asset("/model", &self.model);
        cx.position("/display/translation", &self.display.translation);
        for (axis, angle) in self.display.rotation.iter().enumerate() {
            if !angle.is_finite() {
                cx.invalid(&format!("/display/rotation/{axis}"), "Angle must be finite");
            }
        }
        if !(self.display.scale > 0. && self.display.scale <= 4.) {
            cx.invalid("/display/scale", "Scale must be above 0 and at most 4");
        }
        for (i, seat) in self.seats.iter().enumerate() {
            cx.position(&format!("/seats/{i}/position"), &seat.position);
            if !seat.yaw.is_finite() {
                cx.invalid(&format!("/seats/{i}/yaw"), "Seat yaw must be finite");
            }
        }
        for (name, boxes) in [
            ("collision_boxes", &self.collision_boxes),
            ("interaction_boxes", &self.interaction_boxes),
        ] {
            for (i, bounds) in boxes.iter().enumerate() {
                cx.at(&format!("/{name}/{i}"), |cx| bounds.inspect(cx));
            }
        }
    }
}

/// Shared animated model input. Bone and clip extraction belongs to the model importer.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Rig {
    /// Source Blockbench model.
    pub model: AssetRef,
    /// External textures by model texture variable.
    #[serde(default)]
    pub textures: BTreeMap<String, AssetRef>,
}

impl Rig {
    pub(crate) fn inspect(&self, cx: &mut Inspect<'_>) {
        cx.asset("/model", &self.model);
        cx.textures(&self.textures);
    }
}

/// Authoritative statistics shared by all of a mob's hitboxes.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MobStats {
    /// Maximum health in hit points.
    #[schemars(extend("exclusiveMinimum" = 0))]
    pub max_health: f32,
    /// Movement speed in blocks per tick.
    #[schemars(range(min = 0))]
    pub movement_speed: f32,
    /// Base attack strength in hit points.
    #[schemars(range(min = 0))]
    pub attack_damage: f32,
}

/// Declarative AI behavior, evaluated in priority order.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Goal {
    /// Walk within a radius of the home position.
    Wander {
        /// Positive radius in blocks.
        #[schemars(extend("exclusiveMinimum" = 0))]
        radius: f32,
    },
    /// Face the nearest visible player.
    LookAtPlayer {
        /// Positive maximum distance in blocks.
        #[schemars(extend("exclusiveMinimum" = 0))]
        range: f32,
    },
    /// Strike a nearby target.
    Melee {
        /// Positive attack reach in blocks.
        #[schemars(extend("exclusiveMinimum" = 0))]
        reach: f32,
        /// Minimum ticks between attacks.
        #[schemars(range(min = 1))]
        cooldown_ticks: u32,
    },
}

impl Goal {
    fn inspect(&self, cx: &mut Inspect<'_>) {
        let (path, distance) = match *self {
            Self::Wander { radius } => ("/radius", radius),
            Self::LookAtPlayer { range } => ("/range", range),
            Self::Melee {
                reach,
                cooldown_ticks,
            } => {
                if cooldown_ticks == 0 {
                    cx.invalid("/cooldown_ticks", "Melee cooldown must be positive");
                }
                ("/reach", reach)
            }
        };
        if !distance.is_finite() || distance <= 0.0 {
            cx.invalid(path, "Goal distance must be finite and positive");
        }
    }
}

/// Weighted eligibility rule for natural spawning.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SpawnRule {
    /// Required biome registry key.
    pub biome: Key,
    /// Lowest eligible light level, inclusive.
    #[schemars(range(max = 15))]
    pub min_light: u8,
    /// Highest eligible light level, inclusive.
    #[schemars(range(max = 15))]
    pub max_light: u8,
    /// Relative frequency among eligible candidates.
    #[schemars(range(min = 1))]
    pub weight: u32,
}

/// An animated actor with one authoritative health pool and drop table.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Mob {
    /// Permanent ID of a [`Rig`].
    pub model: ContentId,
    /// Base statistics.
    pub stats: MobStats,
    /// Damage targets relative to the actor, at most 64. Walls do not protect a
    /// target: a click within reach counts even through a block. A game that cares
    /// must check the line of sight itself.
    pub hitboxes: Vec<Hitbox>,
    /// Highest priority first.
    #[serde(default)]
    pub goals: Vec<Goal>,
    /// Independent rolls on death.
    #[serde(default)]
    pub drops: Vec<DropEntry>,
    /// Empty for manually spawned actors.
    #[serde(default)]
    pub spawn_rules: Vec<SpawnRule>,
}

impl Mob {
    pub(crate) fn inspect(&self, cx: &mut Inspect<'_>) {
        cx.reference("/model", self.model, Kind::Rig);
        if !self.stats.max_health.is_finite() || self.stats.max_health <= 0.0 {
            cx.invalid(
                "/stats/max_health",
                "Maximum health must be finite and positive",
            );
        }
        for (path, value) in [
            ("/stats/movement_speed", self.stats.movement_speed),
            ("/stats/attack_damage", self.stats.attack_damage),
        ] {
            if !value.is_finite() || value < 0.0 {
                cx.invalid(path, "Stat must be finite and nonnegative");
            }
        }
        if self.hitboxes.len() > MAX_HITBOXES {
            cx.invalid(
                "/hitboxes",
                format!("An actor can have at most {MAX_HITBOXES} hitboxes"),
            );
        }
        for (i, hitbox) in self.hitboxes.iter().enumerate() {
            cx.at(&format!("/hitboxes/{i}"), |cx| hitbox.inspect(cx));
        }
        for (i, goal) in self.goals.iter().enumerate() {
            cx.at(&format!("/goals/{i}"), |cx| goal.inspect(cx));
        }
        for (i, drop) in self.drops.iter().enumerate() {
            cx.at(&format!("/drops/{i}"), |cx| drop.inspect(cx));
        }
        for (i, rule) in self.spawn_rules.iter().enumerate() {
            cx.at(&format!("/spawn_rules/{i}"), |cx| {
                if rule.min_light > 15 {
                    cx.invalid("/min_light", "Minimum light cannot exceed 15");
                }
                if rule.max_light > 15 || rule.max_light < rule.min_light {
                    cx.invalid(
                        "/max_light",
                        "Maximum light must be between minimum light and 15",
                    );
                }
                if rule.weight == 0 {
                    cx.invalid("/weight", "Spawn weight must be positive");
                }
            });
        }
    }
}

/// A non-player character with localized dialogue and an optional operation binding.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Npc {
    /// Permanent ID of a [`Rig`].
    pub model: ContentId,
    /// Nameplate text.
    pub display_name: RichText,
    /// Dialogue lines in authored order.
    #[serde(default)]
    pub dialogue: Vec<RichText>,
    /// Registered operation invoked when the player interacts.
    pub on_interact: Option<String>,
}

impl Npc {
    pub(crate) fn inspect(&self, cx: &mut Inspect<'_>) {
        cx.reference("/model", self.model, Kind::Rig);
        cx.rich_text("/display_name", &self.display_name);
        for (i, line) in self.dialogue.iter().enumerate() {
            cx.rich_text(&format!("/dialogue/{i}"), line);
        }
        if let Some(action) = &self.on_interact {
            cx.operation("/on_interact", action);
        }
    }
}
