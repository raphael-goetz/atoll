use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{AssetRef, ContentId, DropEntry, Inspect, Key, Kind, MAX_FURNITURE_REACH};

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

/// Longest side of a mob's hitbox in blocks. A larger box would catch clicks
/// that are meant for something else.
pub const MAX_HITBOX_SIDE: f32 = 16.;
/// Most entries in [`Mob::drops`].
pub const MAX_DROPS: usize = 16;
/// Most stacks that one death can drop, all entries together. An item has 64
/// pieces per stack unless its definition says less.
pub const MAX_DROP_STACKS: u32 = 64;
/// Most entries in [`Mob::goals`].
pub const MAX_GOALS: usize = 8;
/// Most entries in [`Mob::spawn_rules`].
pub const MAX_SPAWN_RULES: usize = 16;
/// Most health and most attack damage of a mob, as for vanilla attributes.
const MAX_STAT: f32 = 1024.;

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
    /// Factor on the damage of a hit here, such as 2 for a weak spot. Zero
    /// makes the box armor that takes the hit without harm.
    #[serde(default = "unit_scale")]
    #[schemars(range(min = 0, max = 100))]
    pub damage: f32,
}

impl Hitbox {
    fn inspect(&self, cx: &mut Inspect<'_>) {
        inspect_corners(cx, &self.min, &self.max);
        for (axis, (low, high)) in self.min.iter().zip(&self.max).enumerate() {
            if high - low > MAX_HITBOX_SIDE {
                cx.invalid(
                    &format!("/max/{axis}"),
                    format!("A hitbox can be at most {MAX_HITBOX_SIDE} blocks long"),
                );
            }
        }
        if self
            .bone
            .as_ref()
            .is_some_and(|name| name.trim().is_empty())
        {
            cx.invalid("/bone", "Name a bone, or leave the field out");
        }
        if !(0. ..=100.).contains(&self.damage) {
            cx.invalid("/damage", "Damage factor must be between 0 and 100");
        }
    }
}

// Not finite is a finding of its own.
fn within_reach(cx: &mut Inspect<'_>, path: &str, point: &Vec3) {
    for (axis, coordinate) in point.iter().enumerate() {
        if coordinate.is_finite() && coordinate.abs() > MAX_FURNITURE_REACH {
            cx.invalid(
                &format!("{path}/{axis}"),
                format!("Stay within {MAX_FURNITURE_REACH} blocks of the origin of the piece"),
            );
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
    /// Placement rule in a published registry. A missing field is an older
    /// pack with no known rule. An explicit null means no extra permission.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "packed_permission"
    )]
    #[schemars(skip)]
    pub permission: Option<Option<String>>,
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

fn packed_permission<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<Option<String>>, D::Error> {
    Option::<String>::deserialize(d).map(Some)
}

impl Furniture {
    pub(crate) fn inspect(&self, cx: &mut Inspect<'_>) {
        if let Some(item) = self.item {
            cx.reference("/item", item, Kind::Item);
        }
        cx.asset("/model", &self.model);
        cx.position("/display/translation", &self.display.translation);
        within_reach(cx, "/display/translation", &self.display.translation);
        for (axis, angle) in self.display.rotation.iter().enumerate() {
            if !angle.is_finite() {
                cx.invalid(&format!("/display/rotation/{axis}"), "Angle must be finite");
            }
        }
        if !(self.display.scale > 0. && self.display.scale <= 4.) {
            cx.invalid("/display/scale", "Scale must be above 0 and at most 4");
        }
        for (i, seat) in self.seats.iter().enumerate() {
            let path = format!("/seats/{i}/position");
            cx.position(&path, &seat.position);
            within_reach(cx, &path, &seat.position);
            if !seat.yaw.is_finite() {
                cx.invalid(&format!("/seats/{i}/yaw"), "Seat yaw must be finite");
            }
        }
        for (name, boxes) in [
            ("collision_boxes", &self.collision_boxes),
            ("interaction_boxes", &self.interaction_boxes),
        ] {
            for (i, bounds) in boxes.iter().enumerate() {
                cx.at(&format!("/{name}/{i}"), |cx| {
                    bounds.inspect(cx);
                    within_reach(cx, "/min", &bounds.min);
                    within_reach(cx, "/max", &bounds.max);
                });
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
    #[schemars(extend("exclusiveMinimum" = 0, "maximum" = 1024))]
    pub max_health: f32,
    /// Movement speed in blocks per tick.
    #[schemars(range(min = 0))]
    pub movement_speed: f32,
    /// Base attack strength in hit points.
    #[schemars(range(min = 0, max = 1024))]
    pub attack_damage: f32,
    /// Ticks after a hit in which another hit only counts for the damage by
    /// which it exceeds the first one, as for vanilla mobs. Zero lets every
    /// hit count in full.
    #[serde(default = "hurt_cooldown")]
    #[schemars(range(max = 1200))]
    pub hurt_cooldown_ticks: u32,
}

fn hurt_cooldown() -> u32 {
    10
}

/// Size of the upright box that collides with blocks. It is independent of
/// the hitboxes and the visible model.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MobBody {
    /// Width and depth in blocks.
    #[schemars(extend("exclusiveMinimum" = 0, "maximum" = 8))]
    pub width: f32,
    /// Height in blocks.
    #[schemars(extend("exclusiveMinimum" = 0, "maximum" = 8))]
    pub height: f32,
}

impl Default for MobBody {
    fn default() -> Self {
        Self {
            width: 0.6,
            height: 1.8,
        }
    }
}

/// Clips of the rig that the mob plays by itself. Without a clip the rig
/// keeps its bind pose.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MobAnimations {
    /// Exact clip name while the mob stands.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idle: Option<String>,
    /// Exact clip name while the mob walks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub walk: Option<String>,
}

impl MobAnimations {
    /// Every named clip with the field it is in.
    pub fn named(&self) -> impl Iterator<Item = (&'static str, &str)> {
        [("idle", &self.idle), ("walk", &self.walk)]
            .into_iter()
            .filter_map(|(field, clip)| Some((field, clip.as_deref()?)))
    }
}

/// Declarative AI behavior, evaluated in priority order.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Goal {
    /// Walk within a radius of the home position.
    Wander {
        /// Positive radius in blocks.
        #[schemars(extend("exclusiveMinimum" = 0, "maximum" = 64))]
        radius: f32,
    },
    /// Face the nearest visible player.
    LookAtPlayer {
        /// Positive maximum distance in blocks.
        #[schemars(extend("exclusiveMinimum" = 0, "maximum" = 64))]
        range: f32,
    },
    /// Walk to the nearest player and strike when close enough.
    Melee {
        /// Positive attack reach in blocks.
        #[schemars(extend("exclusiveMinimum" = 0, "maximum" = 16))]
        reach: f32,
        /// Minimum ticks between attacks.
        #[schemars(range(min = 1))]
        cooldown_ticks: u32,
        /// Positive distance in blocks at which the mob notices a player.
        #[serde(default = "notice_range")]
        #[schemars(extend("exclusiveMinimum" = 0, "maximum" = 64))]
        range: f32,
    },
}

fn notice_range() -> f32 {
    16.
}

impl Goal {
    fn inspect(&self, cx: &mut Inspect<'_>) {
        let (path, distance, most) = match *self {
            Self::Wander { radius } => ("/radius", radius, 64.),
            Self::LookAtPlayer { range } => ("/range", range, 64.),
            Self::Melee {
                reach,
                cooldown_ticks,
                range,
            } => {
                if !(range > 0. && range <= 64.) {
                    cx.invalid("/range", "Notice range must be above 0 and at most 64");
                }
                if cooldown_ticks == 0 {
                    cx.invalid("/cooldown_ticks", "Melee cooldown must be positive");
                }
                ("/reach", reach, 16.)
            }
        };
        if !(distance > 0. && distance <= most) {
            cx.invalid(
                path,
                format!("Goal distance must be above 0 and at most {most} blocks"),
            );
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
    /// Most mobs of this kind that natural spawning keeps alive on one
    /// server. Mobs that an operator spawns count, but are never refused.
    #[serde(default = "spawn_cap")]
    #[schemars(range(min = 1, max = 64))]
    pub max_alive: u32,
}

fn spawn_cap() -> u32 {
    4
}

/// An animated actor with one authoritative health pool and drop table.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Mob {
    /// Permanent ID of a [`Rig`].
    pub model: ContentId,
    /// Base statistics.
    pub stats: MobStats,
    /// Damage targets relative to the actor, at most 64, each at most 16
    /// blocks long. A block between the player and a target protects it.
    pub hitboxes: Vec<Hitbox>,
    /// Highest priority first, at most 8.
    #[serde(default)]
    #[schemars(length(max = 8))]
    pub goals: Vec<Goal>,
    /// Independent rolls on death, at most 16. Together they can drop at most
    /// 64 stacks.
    #[serde(default)]
    #[schemars(length(max = 16))]
    pub drops: Vec<DropEntry>,
    /// Empty for manually spawned actors, at most 16.
    #[serde(default)]
    #[schemars(length(max = 16))]
    pub spawn_rules: Vec<SpawnRule>,
    /// Collision with blocks.
    #[serde(default)]
    pub body: MobBody,
    /// Clips for standing and walking.
    #[serde(default)]
    pub animations: MobAnimations,
}

impl Mob {
    pub(crate) fn inspect(&self, cx: &mut Inspect<'_>) {
        cx.reference("/model", self.model, Kind::Rig);
        if !(self.stats.max_health > 0. && self.stats.max_health <= MAX_STAT) {
            cx.invalid(
                "/stats/max_health",
                format!("Maximum health must be above 0 and at most {MAX_STAT}"),
            );
        }
        if !self.stats.movement_speed.is_finite() || self.stats.movement_speed < 0. {
            cx.invalid(
                "/stats/movement_speed",
                "Movement speed must be finite and nonnegative",
            );
        }
        if !(0. ..=MAX_STAT).contains(&self.stats.attack_damage) {
            cx.invalid(
                "/stats/attack_damage",
                format!("Attack damage must be between 0 and {MAX_STAT}"),
            );
        }
        for (path, length, most) in [
            ("/drops", self.drops.len(), MAX_DROPS),
            ("/goals", self.goals.len(), MAX_GOALS),
            ("/spawn_rules", self.spawn_rules.len(), MAX_SPAWN_RULES),
        ] {
            if length > most {
                cx.invalid(path, format!("A mob can have at most {most} entries here"));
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
        if self.stats.hurt_cooldown_ticks > 1200 {
            cx.invalid(
                "/stats/hurt_cooldown_ticks",
                "Hurt cooldown can be at most 1200 ticks",
            );
        }
        for (path, value) in [
            ("/body/width", self.body.width),
            ("/body/height", self.body.height),
        ] {
            if !(value > 0. && value <= 8.) {
                cx.invalid(path, "Body size must be above 0 and at most 8 blocks");
            }
        }
        for (field, clip) in self.animations.named() {
            if clip.trim().is_empty() {
                cx.invalid(
                    &format!("/animations/{field}"),
                    "Name a clip, or leave the field out",
                );
            }
        }
        for (i, goal) in self.goals.iter().enumerate() {
            cx.at(&format!("/goals/{i}"), |cx| goal.inspect(cx));
        }
        for (i, drop) in self.drops.iter().enumerate() {
            cx.at(&format!("/drops/{i}"), |cx| drop.inspect(cx));
        }
        let stacks: u32 = self
            .drops
            .iter()
            .map(|drop| u32::from(drop.max).div_ceil(cx.stack_limit(drop.item).max(1).into()))
            .sum();
        if stacks > MAX_DROP_STACKS {
            cx.invalid(
                "/drops",
                format!("One death could drop {stacks} stacks, at most {MAX_DROP_STACKS}"),
            );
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
                if !(1..=64).contains(&rule.max_alive) {
                    cx.invalid("/max_alive", "Spawn cap must be between 1 and 64");
                }
            });
        }
    }
}

/// The look of a non-player character, compiled from its authored entry. The
/// text, places and actions stay with that entry.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Npc {
    /// Skin image of 64 by 64 pixels. Absent for a default look.
    pub skin: Option<AssetRef>,
    /// The skin has slim arms.
    #[serde(default)]
    pub slim: bool,
}

impl Npc {
    /// Name of a skin in the pack, as the client's profile names a texture.
    pub fn texture(skin: &AssetRef) -> String {
        format!("atoll:npc/{}", skin.hash)
    }

    pub(crate) fn inspect(&self, cx: &mut Inspect<'_>) {
        if let Some(skin) = &self.skin {
            cx.asset("/skin", skin);
        }
    }
}
