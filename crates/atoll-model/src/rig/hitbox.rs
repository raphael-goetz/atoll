//! Server-side decision about what a click on an actor hit. A client only
//! names a candidate actor. The view, the boxes and the limits are ours.

use std::collections::{BTreeSet, VecDeque};

use atoll_content::Hitbox;
pub use atoll_content::MAX_HITBOXES;

use super::{ActorId, Affine, Rig, RigError, ViewerId, WorldId};
use crate::{Bone, bake::sin_cos_degrees};

/// Blocks added to the player's reach attribute. Covers one tick of movement
/// the server has not seen yet. The engine uses the same margin for entities.
pub const REACH_MARGIN: f64 = 1.;
/// Poses a click may refer to: the newest and the four before it, 200 ms back.
pub const POSE_HISTORY: usize = 5;

/// A box in the frame of its actor, or of one bone when `node` is set.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HitboxShape {
    /// Lower corner in blocks.
    pub min: [f64; 3],
    /// Upper corner in blocks.
    pub max: [f64; 3],
    /// Manifest node to follow. The bone's pivot is then the origin.
    pub node: Option<usize>,
}

impl HitboxShape {
    /// Bind an authored box to a rig. `bones` are the bones of the model the
    /// rig was baked from, which hold the authored names.
    pub fn resolve(source: &Hitbox, rig: &Rig, bones: &[Bone]) -> Result<Self, HitboxError> {
        let node = source
            .bone
            .as_ref()
            .map(|name| {
                let mut named = bones.iter().filter(|bone| &bone.name == name);
                let bone = named
                    .next()
                    .ok_or_else(|| HitboxError::UnknownBone(name.clone()))?;
                if named.next().is_some() {
                    return Err(HitboxError::AmbiguousBone(name.clone()));
                }
                bone.uuid
                    .as_deref()
                    .and_then(|uuid| rig.bone_index(uuid))
                    .ok_or_else(|| HitboxError::UnknownBone(name.clone()))
            })
            .transpose()?;
        Ok(Self {
            min: source.min.map(f64::from),
            max: source.max.map(f64::from),
            node,
        })
    }
}

/// An authored hitbox does not fit the model.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum HitboxError {
    /// No bone has this name.
    #[error("hitbox follows the unknown bone {0:?}")]
    UnknownBone(String),
    /// Several bones share this name.
    #[error("hitbox follows {0:?}, which names more than one bone")]
    AmbiguousBone(String),
}

/// The upright, square-based box a client can click. It encloses the exact
/// box, which only the server tests.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Volume {
    /// Center of the base in world blocks.
    pub position: [f64; 3],
    /// Edge length of the base in blocks.
    pub width: f32,
    /// Height in blocks.
    pub height: f32,
}

impl Volume {
    /// Whether a client that shows `sent` should be told about this volume.
    pub fn differs(&self, sent: &Self) -> bool {
        const STEP: f64 = 1. / 64.;
        self.position
            .iter()
            .zip(&sent.position)
            .any(|(a, b)| (a - b).abs() > STEP)
            || f64::from((self.width - sent.width).abs()) > STEP
            || f64::from((self.height - sent.height).abs()) > STEP
    }

    fn enclosing(shape: &HitboxShape, frame: &Affine) -> Self {
        let (mut min, mut max) = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
        for corner in 0..8 {
            let point = frame.transform_point(std::array::from_fn(|i| {
                if (corner >> i) & 1 == 0 {
                    shape.min[i]
                } else {
                    shape.max[i]
                }
            }));
            for ((low, high), value) in min.iter_mut().zip(&mut max).zip(point) {
                *low = low.min(value);
                *high = high.max(value);
            }
        }
        Self {
            position: [(min[0] + max[0]) / 2., min[1], (min[2] + max[2]) / 2.],
            width: (max[0] - min[0]).max(max[2] - min[2]) as f32,
            height: (max[1] - min[1]) as f32,
        }
    }
}

/// Where a player looks from, as the server knows it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sight {
    eye: [f64; 3],
    direction: [f64; 3],
}

impl Sight {
    /// Build a view ray from Java angles in degrees. `None` if not finite.
    pub fn new(eye: [f64; 3], yaw: f32, pitch: f32) -> Option<Self> {
        if !eye.into_iter().all(f64::is_finite) || !yaw.is_finite() || !pitch.is_finite() {
            return None;
        }
        let (sy, cy) = sin_cos_degrees(f64::from(yaw));
        let (sp, cp) = sin_cos_degrees(f64::from(pitch));
        Some(Self {
            eye,
            direction: [-sy * cp, -sp, cy * cp],
        })
    }
}

/// One click after the host resolved the clicked ID to an actor incarnation.
#[derive(Clone, Copy, Debug)]
pub struct Attempt<'a> {
    /// Connection that clicked.
    pub viewer: ViewerId,
    /// Incarnation that owned the entity ID when the click arrived.
    pub actor: ActorId,
    /// World the player is in now.
    pub world: WorldId,
    /// Accepted views, best first.
    pub sights: &'a [Sight],
    /// The player's entity reach attribute in blocks, without the margin.
    pub reach: f64,
    /// Result of the actor's permission check.
    pub permitted: bool,
}

/// The first box the server's ray met.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hit {
    /// Index in the actor's list of boxes.
    pub hitbox: usize,
    /// Blocks from the eye to the surface. Zero from inside.
    pub distance: f64,
    /// The view that met the box.
    pub sight: Sight,
}

impl Hit {
    /// The eye and the point where its ray enters the box, in world blocks.
    pub fn ray(&self) -> [[f64; 3]; 2] {
        let Sight { eye, direction } = self.sight;
        let point = std::array::from_fn(|i| eye[i] + direction[i] * self.distance);
        [eye, point]
    }
}

/// Why a click had no effect.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Refusal {
    /// The ID belonged to another incarnation.
    #[error("actor generation is stale")]
    Stale,
    /// This connection was not shown the actor.
    #[error("actor is not paired with this viewer")]
    Unpaired,
    /// The player is in another world.
    #[error("actor is in another world")]
    WrongWorld,
    /// The ray meets no box in any recent pose.
    #[error("ray misses every hitbox")]
    Missed,
    /// The ray meets a box beyond the reach.
    #[error("hitbox is out of reach")]
    OutOfReach,
    /// The player lacks the actor's permission.
    #[error("permission denied")]
    Forbidden,
}

/// Boxes, recent poses and paired viewers of one actor.
#[derive(Debug)]
pub struct Hitboxes {
    actor: ActorId,
    world: WorldId,
    shapes: Vec<HitboxShape>,
    paired: BTreeSet<ViewerId>,
    /// Newest first. Each holds one transform per shape.
    poses: VecDeque<Vec<Affine>>,
}

impl Hitboxes {
    /// Check the shapes against a rig with `nodes` manifest nodes.
    pub fn new(
        actor: ActorId,
        world: WorldId,
        nodes: usize,
        shapes: Vec<HitboxShape>,
    ) -> Result<Self, RigError> {
        if shapes.len() > MAX_HITBOXES {
            return Err(RigError::Invalid("too many hitboxes"));
        }
        for shape in &shapes {
            if !shape.min.iter().chain(&shape.max).all(|v| v.is_finite())
                || (0..3).any(|i| shape.max[i] <= shape.min[i])
            {
                return Err(RigError::Invalid("hitbox needs a finite, positive extent"));
            }
            if shape.node.is_some_and(|node| node >= nodes) {
                return Err(RigError::Invalid("hitbox follows an unknown bone"));
            }
        }
        Ok(Self {
            actor,
            world,
            shapes,
            paired: BTreeSet::new(),
            poses: VecDeque::new(),
        })
    }

    /// Whether [`Self::advance`] needs the exact bone matrices.
    pub fn follows_bones(&self) -> bool {
        self.shapes.iter().any(|shape| shape.node.is_some())
    }

    /// Record this tick's pose. `bones` are [`super::TickPlan::hitboxes`].
    pub fn advance(&mut self, actor: Affine, bones: &[Affine]) -> Result<(), RigError> {
        let pose = self
            .shapes
            .iter()
            .map(|shape| match shape.node {
                None => Ok(actor),
                Some(node) => bones
                    .get(node)
                    .copied()
                    .ok_or(RigError::Invalid("missing bone matrix for a hitbox")),
            })
            .collect::<Result<Vec<_>, _>>()?;
        self.poses.truncate(POSE_HISTORY - 1);
        self.poses.push_front(pose);
        Ok(())
    }

    /// Replace the paired viewers. Returns those who entered and those who left.
    pub fn pair(&mut self, viewers: BTreeSet<ViewerId>) -> (Vec<ViewerId>, Vec<ViewerId>) {
        let entered = viewers.difference(&self.paired).copied().collect();
        let left = self.paired.difference(&viewers).copied().collect();
        if viewers.is_empty() {
            self.poses.clear();
        }
        self.paired = viewers;
        (entered, left)
    }

    /// Clickable volumes of the newest pose, in shape order. Empty before the
    /// first pose.
    pub fn volumes(&self) -> Vec<Volume> {
        self.poses.front().map_or_else(Vec::new, |pose| {
            self.shapes
                .iter()
                .zip(pose)
                .map(|(shape, frame)| Volume::enclosing(shape, frame))
                .collect()
        })
    }

    /// Decide one click. The newest pose the ray meets within reach wins, and
    /// within that pose the box nearest to the eye.
    pub fn check(&self, attempt: &Attempt<'_>) -> Result<Hit, Refusal> {
        if attempt.actor != self.actor {
            return Err(Refusal::Stale);
        }
        if !self.paired.contains(&attempt.viewer) {
            return Err(Refusal::Unpaired);
        }
        if attempt.world != self.world {
            return Err(Refusal::WrongWorld);
        }
        let limit = attempt.reach + REACH_MARGIN;
        let mut refusal = Refusal::Missed;
        for sight in attempt.sights {
            for pose in &self.poses {
                let nearest = self
                    .shapes
                    .iter()
                    .zip(pose)
                    .enumerate()
                    .filter_map(|(hitbox, (shape, frame))| {
                        let distance = enter(shape, frame, sight)?;
                        Some(Hit {
                            hitbox,
                            distance,
                            sight: *sight,
                        })
                    })
                    .min_by(|a, b| a.distance.total_cmp(&b.distance));
                let Some(hit) = nearest else {
                    continue;
                };
                if hit.distance <= limit {
                    return if attempt.permitted {
                        Ok(hit)
                    } else {
                        Err(Refusal::Forbidden)
                    };
                }
                refusal = Refusal::OutOfReach;
            }
        }
        Err(refusal)
    }
}

/// Distance along the ray to the box, tested in the box's own frame. The ray
/// parameter is the same in both frames. A collapsed box cannot be hit.
fn enter(shape: &HitboxShape, frame: &Affine, sight: &Sight) -> Option<f64> {
    let [a, b, c] = frame.linear;
    let cross = |u: [f64; 3], v: [f64; 3]| {
        [
            u[1] * v[2] - u[2] * v[1],
            u[2] * v[0] - u[0] * v[2],
            u[0] * v[1] - u[1] * v[0],
        ]
    };
    let dot = |u: [f64; 3], v: [f64; 3]| u[0] * v[0] + u[1] * v[1] + u[2] * v[2];
    // Columns of the inverse, before dividing by the determinant.
    let columns = [cross(b, c), cross(c, a), cross(a, b)];
    let determinant = dot(a, columns[0]);
    if !determinant.is_finite() || determinant.abs() < 1e-12 {
        return None;
    }
    let local = |v: [f64; 3]| -> [f64; 3] {
        std::array::from_fn(|i| {
            (columns[0][i] * v[0] + columns[1][i] * v[1] + columns[2][i] * v[2]) / determinant
        })
    };
    let origin = local(std::array::from_fn(|i| sight.eye[i] - frame.translation[i]));
    let step = local(sight.direction);
    let (mut near, mut far) = (0_f64, f64::INFINITY);
    for (i, &step) in step.iter().enumerate() {
        if step == 0. {
            if origin[i] < shape.min[i] || origin[i] > shape.max[i] {
                return None;
            }
            continue;
        }
        let low = (shape.min[i] - origin[i]) / step;
        let high = (shape.max[i] - origin[i]) / step;
        near = near.max(low.min(high));
        far = far.min(low.max(high));
    }
    (near <= far).then_some(near)
}
