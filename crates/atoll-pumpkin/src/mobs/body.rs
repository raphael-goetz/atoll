//! The physical side of a mob: an engine entity that is never added to the
//! world. It borrows the engine's collision, step and path code, but clients
//! never hear of it, no engine AI or spawner touches it and the world save
//! does not contain it.

use std::sync::{Arc, atomic::Ordering::Relaxed};

use atoll_content::MobBody;
use pumpkin_core::{
    entity::{
        Entity, EntityBase,
        ai::pathfinder::{
            EvaluatorKind, NavigatorGoal, PathNavigation, walk_node_evaluator::WalkNodeEvaluator,
        },
        living::LivingEntity,
    },
    world::World,
};
use pumpkin_data::{
    damage::DamageType,
    entity::{EntityType, MovementEmission},
};
use pumpkin_util::math::{
    boundingbox::{BoundingBox, EntityDimensions},
    position::BlockPos,
    vector3::Vector3,
};
use pumpkin_util::text::TextComponent;

/// Vanilla gravity and air drag per tick.
const GRAVITY: f64 = 0.08;
const DRAG: f64 = 0.98;
/// Vanilla jump speed. It clears one block.
const JUMP: f64 = 0.42;
/// Least ticks between two path searches.
const REPATH: u64 = 10;
/// Most degrees the body turns per tick.
const TURN: f64 = 30.;

/// Falls do no damage and steps make no sound. The definition has no fields
/// for either.
pub(super) struct Shell(LivingEntity);

impl EntityBase for Shell {
    fn get_entity(&self) -> &Entity {
        &self.0.entity
    }

    fn get_living_entity(&self) -> Option<&LivingEntity> {
        Some(&self.0)
    }

    fn cast_any(&self) -> &dyn std::any::Any {
        self
    }

    fn check_fall_damage(&self, _: &dyn EntityBase, _: f64, _: bool) {}

    // Only the mob runtime takes health. Thorns on a victim's armor must not
    // reach the unused health of this entity.
    fn damage_with_context(
        &self,
        _: &dyn EntityBase,
        _: f32,
        _: DamageType,
        _: Option<Vector3<f64>>,
        _: Option<&dyn EntityBase>,
        _: Option<&dyn EntityBase>,
    ) -> bool {
        false
    }

    fn movement_emission(&self) -> MovementEmission {
        MovementEmission::None
    }
}

/// Bounds of a body whose feet are at `position`.
pub(super) fn bounds(body: MobBody, [x, y, z]: [f64; 3]) -> BoundingBox {
    BoundingBox::new_from_pos(x, y, z, &dimensions(body))
}

fn dimensions(body: MobBody) -> EntityDimensions {
    EntityDimensions {
        width: body.width,
        height: body.height,
        eye_height: body.height * 0.85,
    }
}

pub(super) struct Body {
    shell: Arc<Shell>,
    navigation: PathNavigation,
    speed: f64,
    fall: f64,
    /// Vanilla yaw: 0 looks along positive Z and it grows clockwise.
    yaw: f64,
    goal: Option<[f64; 3]>,
    /// Tick of the last path search. An unreachable target must not cost a
    /// search per tick.
    searched: Option<u64>,
}

impl Body {
    pub(super) fn new(
        world: &Arc<World>,
        body: MobBody,
        speed: f32,
        [x, y, z]: [f64; 3],
        yaw: f64,
        name: &str,
    ) -> Self {
        let position = Vector3::new(x, y, z);
        // The type only selects attribute defaults, such as the step height.
        let entity = Entity::new(Arc::clone(world), position, &EntityType::ZOMBIE);
        entity.entity_dimension.store(dimensions(body));
        entity.set_pos(position);
        entity.bounding_box.store(bounds(body, [x, y, z]));
        let shell = Shell(LivingEntity::new(entity));
        // Shown when it kills a player.
        shell.set_custom_name(TextComponent::text(name.to_owned()));
        Self {
            shell: Arc::new(shell),
            navigation: PathNavigation::new(EvaluatorKind::Walk(WalkNodeEvaluator::new())),
            speed: speed.into(),
            fall: 0.,
            yaw,
            goal: None,
            searched: None,
        }
    }

    /// The attacker behind a strike.
    pub(super) fn attacker(&self) -> Arc<Shell> {
        Arc::clone(&self.shell)
    }

    pub(super) fn entity(&self) -> &Entity {
        &self.shell.0.entity
    }

    pub(super) fn position(&self) -> [f64; 3] {
        let at = self.entity().pos.load();
        [at.x, at.y, at.z]
    }

    pub(super) fn yaw(&self) -> f64 {
        self.yaw
    }

    /// Still on the way to the last destination.
    pub(super) fn walking(&self) -> bool {
        self.goal.is_some()
    }

    /// Walk one tick towards `target`, or stand, and fall if nothing is
    /// below. Returns whether the body moved sideways.
    pub(super) fn step(
        &mut self,
        world: &World,
        tick: u64,
        target: Option<[f64; 3]>,
        face: Option<[f64; 3]>,
    ) -> bool {
        self.aim(world, tick, target);
        let [x, y, z] = self.position();
        let living = &self.shell.0;
        let ground = living.entity.on_ground.load(Relaxed);
        let mut motion = [0.; 2];
        if self.goal.is_some() {
            let next = self
                .navigation
                .tick_ground(living)
                .map(|next| [next.position.x, next.position.y, next.position.z])
                // A path ends in the middle of a block. Walk the rest straight.
                .or(target.filter(|end| {
                    let left = (end[0] - x).hypot(end[2] - z);
                    (0.1..2.).contains(&left) && (end[1] - y).abs() < 1.
                }));
            if let Some(next) = next {
                let way = [next[0] - x, next[2] - z];
                let length = way[0].hypot(way[1]);
                if length > 1e-4 {
                    let step = self.speed.min(length) / length;
                    motion = way.map(|v| v * step);
                }
                let rise = next[1] - y;
                let blocked = living.entity.horizontal_collision.load(Relaxed);
                if ground && rise > 0.6 && (blocked || length < 1.2) {
                    self.fall = JUMP;
                }
            } else {
                self.goal = None;
            }
        }
        if ground && self.fall <= 0. {
            self.fall = 0.;
        }
        let down = (self.fall - GRAVITY) * DRAG;
        let wish = Vector3::new(
            motion[0],
            if self.fall > 0. { self.fall } else { down },
            motion[1],
        );
        self.shell.0.entity.move_entity(self.shell.as_ref(), wish);
        self.fall = down;
        let now = self.position();
        let walked = [now[0] - x, now[2] - z];
        let moved = walked[0].hypot(walked[1]) > 1e-3;
        let direction = match face {
            Some([fx, _, fz]) => Some([fx - now[0], fz - now[2]]),
            None if moved => Some(walked),
            None => None,
        };
        if let Some([dx, dz]) = direction.filter(|d| d[0].hypot(d[1]) > 1e-3) {
            self.turn((-dx).atan2(dz).to_degrees());
        }
        moved
    }

    // Search a path for a new destination, or again when the target moved.
    fn aim(&mut self, world: &World, tick: u64, target: Option<[f64; 3]>) {
        let Some(target) = target.filter(|_| self.speed > 0.) else {
            if self.goal.take().is_some() {
                self.navigation.stop();
            }
            return;
        };
        if self.goal == Some(target) || self.searched.is_some_and(|at| tick < at + REPATH) {
            return;
        }
        let [x, y, z] = target;
        let mut feet = BlockPos::floored(x, y, z);
        if !world.is_loaded(&feet) {
            return;
        }
        feet = PathNavigation::find_surface_position(world, feet);
        let from = self.entity().pos.load();
        let to = Vector3::new(x, f64::from(feet.0.y), z);
        self.navigation
            .set_progress(NavigatorGoal::new(from, to, 1.));
        self.goal = Some(target);
        self.searched = Some(tick);
    }

    fn turn(&mut self, wanted: f64) {
        let left = (wanted - self.yaw + 180.).rem_euclid(360.) - 180.;
        self.yaw = (self.yaw + left.clamp(-TURN, TURN) + 180.).rem_euclid(360.) - 180.;
    }
}

/// Straight distance between two boxes, zero when they touch.
pub(super) fn gap(a: &BoundingBox, b: &BoundingBox) -> f64 {
    let axis = |low: f64, high: f64, other_low: f64, other_high: f64| {
        (other_low - high).max(low - other_high).max(0.)
    };
    let x = axis(a.min.x, a.max.x, b.min.x, b.max.x);
    let y = axis(a.min.y, a.max.y, b.min.y, b.max.y);
    let z = axis(a.min.z, a.max.z, b.min.z, b.max.z);
    x.hypot(y).hypot(z)
}

/// Yaw of the rig for a vanilla yaw. A Blockbench model looks to the north,
/// which is a vanilla yaw of 180 degrees, and actors turn the other way round.
pub(super) fn rig_yaw(yaw: f64) -> f64 {
    180. - yaw
}
