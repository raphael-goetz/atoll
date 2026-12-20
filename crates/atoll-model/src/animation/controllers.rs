//! Optional, ordered corrections to a fully blended local pose.

use crate::{
    bake::sin_cos_degrees,
    rig::{Affine, LocalPose, Motion, Rig, cross, dot, transpose},
};

use super::AnimationError;

type Vector = [f64; 3];

/// A correction for one actor at the current sample. Use manifest indices from
/// [`Rig::bone_index`]. Targets and poles are actor-relative points in blocks.
/// Earlier corrections affect later controllers in the slice.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Controller {
    /// Turn the animated local +Z axis toward a point. Preserve the clip's
    /// orientation as the reference for both angular limits.
    LookAt {
        /// Bone to turn.
        bone: usize,
        /// Point to face.
        target: [f64; 3],
        /// Maximum absolute horizontal correction in degrees, 0 to 180.
        max_yaw: f64,
        /// Maximum absolute vertical correction in degrees, 0 to 90.
        max_pitch: f64,
    },
    /// Aim a chain of three consecutive pivots without stretching either link.
    /// The root scale must have equal magnitudes on all axes. A collapsed
    /// chain or unsupported scale leaves the incoming pose intact.
    TwoBoneIk {
        /// First rotating bone.
        root: usize,
        /// Direct child of the root, e.g. the elbow.
        joint: usize,
        /// Direct child of the joint. Its own rotation is left untouched.
        tip: usize,
        /// Requested tip position.
        target: [f64; 3],
        /// Point on the preferred side of the bend plane.
        pole: [f64; 3],
        /// Maximum deflection in degrees, from 0 (straight) to 180 (folded).
        max_bend: f64,
    },
}

/// Deterministic work accounting for a single pose. The first controller that
/// does not fit and all following ones are skipped, preserving priority order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ControllerReport {
    /// Controllers solved, including constrained targets.
    pub applied: usize,
    /// Controllers omitted because of the work budget.
    pub skipped: usize,
    /// Attempts that could not define a rotation and retained the input pose.
    pub degenerate: usize,
    /// Joint units consumed, including degenerate attempts.
    pub spent: usize,
}

impl Controller {
    /// Work budget in driven joints. An IK pair is always scheduled as a unit.
    pub const fn cost(self) -> usize {
        match self {
            Self::LookAt { .. } => 1,
            Self::TwoBoneIk { .. } => 2,
        }
    }

    fn root(self) -> usize {
        match self {
            Self::LookAt { bone, .. } => bone,
            Self::TwoBoneIk { root, .. } => root,
        }
    }

    /// Check the target, limits and manifest references even if the actor has
    /// no procedural budget on this tick.
    pub fn validate(self, rig: &Rig) -> Result<(), AnimationError> {
        let invalid = |bone, reason| AnimationError::Invalid {
            object: format!("controller on bone {bone}"),
            reason,
        };
        let root = self.root();
        if root >= rig.node_count() {
            return Err(invalid(root, "unknown bone index"));
        }
        let target = match self {
            Self::LookAt {
                target,
                max_yaw,
                max_pitch,
                ..
            } => {
                if !(0.0..=180.0).contains(&max_yaw) || !(0.0..=90.0).contains(&max_pitch) {
                    return Err(invalid(root, "invalid look-at limits"));
                }
                target
            }
            Self::TwoBoneIk {
                joint,
                tip,
                target,
                pole,
                max_bend,
                ..
            } => {
                if joint >= rig.node_count() || rig.parent(joint) != Some(root) {
                    return Err(invalid(joint, "expected a direct child of the IK root"));
                }
                if tip >= rig.node_count() || rig.parent(tip) != Some(joint) {
                    return Err(invalid(tip, "expected a direct child of the IK joint"));
                }
                if !pole.into_iter().all(f64::is_finite) || !(0.0..=180.0).contains(&max_bend) {
                    return Err(invalid(root, "invalid IK pole or bend limit"));
                }
                target
            }
        };
        if !target.into_iter().all(f64::is_finite) {
            return Err(invalid(root, "non-finite controller target"));
        }
        Ok(())
    }

    fn solve(self, rig: &Rig, locals: &mut [LocalPose], world: Affine) -> Option<()> {
        // Work after the animated rotation but before the root's scale. An
        // arbitrary invertible ancestor frame, including shear, cancels here.
        let scale = locals[self.root()].scale;
        let local = |point| {
            let v = inverse_direction(world, sub(point, world.translation))?;
            Some(std::array::from_fn(|i| v[i] * scale[i]))
        };
        match self {
            Self::LookAt {
                bone,
                target,
                max_yaw,
                max_pitch,
            } => {
                let [x, y, z] = unit(local(target)?)?.map(|v| v * scale[2].signum());
                let yaw = angle(x, z).clamp(-max_yaw, max_yaw);
                let pitch = angle(-y, (x * x + z * z).sqrt()).clamp(-max_pitch, max_pitch);
                let turn = rotation([pitch, yaw, 0.]);
                locals[bone].rotation = corrected(locals[bone].rotation, turn)?;
            }
            Self::TwoBoneIk {
                root,
                joint,
                tip,
                target,
                pole,
                max_bend,
            } => {
                let size = scale[0].abs();
                if scale.iter().any(|x| x.abs() != size) {
                    return None;
                }
                let link = |parent: usize, child: usize| {
                    let pivot = rig.rest(child).translation;
                    std::array::from_fn(|i| {
                        locals[parent].scale[i] * (pivot[i] + locals[child].position[i] / 16.)
                    })
                };
                let upper = link(root, joint);
                let lower = link(joint, tip);
                let (elbow, end) = triangle(
                    upper,
                    size * length(lower),
                    local(target)?,
                    local(pole)?,
                    max_bend,
                )?;
                let first = swing(upper, elbow)?;
                let joint_frame = first
                    .compose(Affine::trs([0.; 3], [0.; 3], scale))
                    .compose(rig.rest(joint))
                    .compose(rotation(locals[joint].rotation));
                let second = swing(lower, inverse_direction(joint_frame, sub(end, elbow))?)?;
                // Solve both before modifying either joint.
                let a = corrected(locals[root].rotation, first)?;
                let b = corrected(locals[joint].rotation, second)?;
                locals[root].rotation = a;
                locals[joint].rotation = b;
            }
        }
        Some(())
    }
}

pub(super) fn apply_controllers(
    rig: &Rig,
    locals: &mut [LocalPose],
    controllers: &[Controller],
    budget: usize,
) -> Result<ControllerReport, AnimationError> {
    let mut report = ControllerReport::default();
    for (i, &controller) in controllers.iter().enumerate() {
        if controller.cost() > budget - report.spent {
            report.skipped = controllers.len() - i;
            break;
        }
        controller.validate(rig)?;
        report.spent += controller.cost();
        let pose = rig.pose(Affine::IDENTITY, Motion::Local(locals))?;
        let world =
            pose.worlds()
                .nth(controller.root())
                .ok_or_else(|| AnimationError::Invalid {
                    object: format!("controller on bone {}", controller.root()),
                    reason: "missing world transform",
                })?;
        if controller.solve(rig, locals, world).is_some() {
            report.applied += 1;
        } else {
            report.degenerate += 1;
        }
    }
    Ok(report)
}

// The cosine rule gives the shortest legal reach at the maximum bend.
// Project the pole onto the plane perpendicular to the target direction.
fn triangle(
    upper: Vector,
    b: f64,
    target: Vector,
    pole: Vector,
    bend: f64,
) -> Option<(Vector, Vector)> {
    let a = length(upper);
    let reach = length(target);
    if a <= 0. || b <= 0. || !(a + b + reach).is_finite() {
        return None;
    }
    let direction = unit(target).or_else(|| unit(upper))?;
    let side = unit(sub(pole, direction.map(|v| v * dot(pole, direction))))
        .or_else(|| perpendicular(direction))?;
    let cosine = sin_cos_degrees(bend).1.clamp(-1., 1.);
    let min = ((a - b) * (a - b) + 2. * a * b * (1. + cosine)).sqrt();
    let d = reach.max(min).min(a + b);
    let along = if d == a + b {
        a
    } else if d == 0. {
        0.
    } else if d == (a - b).abs() {
        a.copysign(a - b)
    } else {
        (d + (a - b) * (a + b) / d) * 0.5
    };
    let height = ((a - along) * (a + along)).max(0.).sqrt();
    let elbow = std::array::from_fn(|i| direction[i] * along + side[i] * height);
    Some((elbow, direction.map(|x| x * d)))
}

fn sub(a: Vector, b: Vector) -> Vector {
    std::array::from_fn(|i| a[i] - b[i])
}

fn length(v: Vector) -> f64 {
    dot(v, v).sqrt()
}

fn unit(v: Vector) -> Option<Vector> {
    let n = length(v);
    (n > 1e-12 && n.is_finite()).then(|| v.map(|x| x / n))
}

fn perpendicular(v: Vector) -> Option<Vector> {
    let reference = if v[0].abs() < 0.8 {
        [1., 0., 0.]
    } else {
        [0., 1., 0.]
    };
    unit(cross(v, reference))
}

fn inverse_direction(frame: Affine, v: Vector) -> Option<Vector> {
    let [x, y, z] = transpose(frame.linear);
    let rows = [cross(y, z), cross(z, x), cross(x, y)];
    let det = dot(x, rows[0]);
    let result = rows.map(|row| dot(row, v) / det);
    result.into_iter().all(f64::is_finite).then_some(result)
}

fn rotation(angles: Vector) -> Affine {
    Affine::trs([0.; 3], angles, [1.; 3])
}

// Rodrigues rotation about the shortest-arc axis. At exactly 180 degrees
// select a deterministic perpendicular axis, since the cross product vanishes.
fn swing(from: Vector, to: Vector) -> Option<Affine> {
    let (a, b) = (unit(from)?, unit(to)?);
    let normal = cross(a, b);
    let axis = unit(normal).or_else(|| perpendicular(a))?;
    let [x, y, z] = axis;
    let skew = [[0., -z, y], [z, 0., -x], [-y, x, 0.]];
    let c = dot(a, b).clamp(-1., 1.);
    let s = length(normal);
    let linear = std::array::from_fn(|i| {
        std::array::from_fn(|j| {
            c * Affine::IDENTITY.linear[i][j] + s * skew[i][j] + (1. - c) * axis[i] * axis[j]
        })
    });
    Some(Affine {
        linear,
        translation: [0.; 3],
    })
}

// Recover Rz × Ry × Rx. Of the two equivalent Euler branches, choose the
// nearest to the input, including whole turns authored into the clip.
fn corrected(previous: Vector, turn: Affine) -> Option<Vector> {
    if turn == Affine::IDENTITY {
        return Some(previous);
    }
    let m = rotation(previous).compose(turn).linear;
    let cy = (m[0][0] * m[0][0] + m[1][0] * m[1][0]).sqrt();
    let y = angle(-m[2][0], cy);
    let (x, z) = if cy < 1e-12 {
        // At gimbal lock only z - sign(y) * x is observable.
        (
            previous[0],
            angle(-m[0][1], m[1][1]) + y.signum() * previous[0],
        )
    } else {
        (angle(m[2][1], m[2][2]), angle(m[1][0], m[0][0]))
    };
    let nearest = |angles: Vector| sub(angles, previous).map(|d| d - (d / 360.).round() * 360.);
    let a = nearest([x, y, z]);
    let b = nearest([x + 180., 180. - y, z + 180.]);
    let delta = if dot(a, a) <= dot(b, b) { a } else { b };
    let result: Vector = std::array::from_fn(|i| previous[i] + delta[i]);
    result.into_iter().all(f64::is_finite).then_some(result)
}

// Deterministic atan2 in degrees. Reduce to the first octant, then halve
// twice. On [0, tan(pi/16)] the first omitted term is below 4e-18 radians.
fn angle(y: f64, x: f64) -> f64 {
    let (a, b) = (y.abs(), x.abs());
    if a.max(b) == 0. {
        return 0.;
    }
    let mut t = a.min(b) / a.max(b);
    for _ in 0..2 {
        t /= 1. + (1. + t * t).sqrt();
    }
    let mut sum = 1. / 21.;
    for i in (0..10).rev() {
        sum = 1. / f64::from(2 * i + 1) - t * t * sum;
    }
    let mut degrees = (4. * t * sum).to_degrees();
    if a > b {
        degrees = 90. - degrees;
    }
    if x < 0. {
        degrees = 180. - degrees;
    }
    degrees.copysign(y)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use crate::{RigNode, RuntimeRig};

    use super::*;

    fn arm(joint_rotation: Vector) -> Rig {
        let nodes = (0usize..4)
            .map(|i| RigNode {
                id: format!("bone:{i}"),
                parent: i.checked_sub(1),
                pivot: if i < 2 { [0.; 3] } else { [16., 0., 0.] },
                rotation: if i == 2 { joint_rotation } else { [0.; 3] },
                display: None,
            })
            .collect();
        Rig::new(RuntimeRig { nodes }).unwrap()
    }

    fn ik(target: Vector, max_bend: f64) -> Controller {
        Controller::TwoBoneIk {
            root: 1,
            joint: 2,
            tip: 3,
            target,
            pole: [0., 1., 0.],
            max_bend,
        }
    }

    fn node(rig: &Rig, locals: &[LocalPose], i: usize) -> Affine {
        rig.pose(Affine::IDENTITY, Motion::Local(locals))
            .unwrap()
            .worlds()
            .nth(i)
            .unwrap()
    }

    fn close(actual: Vector, expected: Vector) {
        assert!(
            length(sub(actual, expected)) < 1e-9,
            "{actual:?} != {expected:?}"
        );
    }

    #[test]
    fn reaches_in_three_dimensions_and_clamps_extension_and_flexion() {
        let rig = arm([0.; 3]);
        for (target, bend, expected) in [
            ([0.25, 1., -0.75], 180., [0.25, 1., -0.75]),
            ([0., 4., 0.], 180., [0., 2., 0.]),
            ([-5., 0., 0.], 180., [-2., 0., 0.]),
            ([0.1, 0., 0.], 90., [2_f64.sqrt(), 0., 0.]),
            ([0.; 3], 180., [0.; 3]),
        ] {
            let mut pose = [LocalPose::default(); 4];
            let report = apply_controllers(&rig, &mut pose, &[ik(target, bend)], 2).unwrap();
            assert_eq!(report.applied, 1);
            let joint = node(&rig, &pose, 2).translation;
            let tip = node(&rig, &pose, 3).translation;
            close(tip, expected);
            assert!((length(joint) - 1.).abs() < 1e-9);
            assert!((length(sub(tip, joint)) - 1.).abs() < 1e-9);
            if bend == 90. {
                assert!(joint[1] > 0.);
            }
        }
        let mut pose = [LocalPose::default(); 4];
        pose[3].position[0] = 8.;
        apply_controllers(&rig, &mut pose, &[ik([0.1, 0., 0.], 180.)], 2).unwrap();
        close(node(&rig, &pose, 3).translation, [0.5, 0., 0.]);
    }

    #[test]
    fn solves_through_animated_parents_rest_rotations_and_reflections() {
        let rig = arm([25., -15., 30.]);
        let mut pose = [LocalPose::default(); 4];
        pose[0].rotation = [20., 0., 30.];
        pose[0].scale = [0.5, 1.5, 0.8];
        pose[1].position = [1., 2., 3.];
        pose[1].rotation = [0., 720., 15.];
        pose[1].scale = [1., -1., 1.];
        pose[2].rotation = [-15., 17., -32.];
        pose[2].position = [1., 2., 3.];
        let target = node(&rig, &pose, 1).transform_point([0., 0.75, -0.25]);
        apply_controllers(&rig, &mut pose, &[ik(target, 180.)], 2).unwrap();
        close(node(&rig, &pose, 3).translation, target);
        assert!(pose[1].rotation[1] > 500.);
    }

    #[test]
    fn look_at_limits_are_relative_to_the_animated_bone() {
        let rig = arm([0.; 3]);
        let mut pose = [LocalPose::default(); 4];
        pose[0].rotation = [12., -27., 55.];
        pose[1].rotation = [0., 400., 0.];
        let frame = node(&rig, &pose, 1);
        let controller = Controller::LookAt {
            bone: 1,
            target: frame.transform_point([1., 1., 0.]),
            max_yaw: 30.,
            max_pitch: 20.,
        };
        apply_controllers(&rig, &mut pose, &[controller], 1).unwrap();
        close(pose[1].rotation, [-20., 430., 0.]);
    }

    #[test]
    fn mirrored_look_at_faces_the_target_at_gimbal_lock() {
        let rig = arm([0.; 3]);
        let mut pose = [LocalPose::default(); 4];
        pose[1].scale[2] = -1.;
        let controller = Controller::LookAt {
            bone: 1,
            target: [1., 0., 0.],
            max_yaw: 180.,
            max_pitch: 90.,
        };
        apply_controllers(&rig, &mut pose, &[controller], 1).unwrap();
        close(
            node(&rig, &pose, 1).transform_point([0., 0., 1.]),
            [1., 0., 0.],
        );
    }

    #[test]
    fn budget_keeps_whole_chains_and_degenerate_inputs_keep_the_clip() {
        let rig = arm([0.; 3]);
        let look = Controller::LookAt {
            bone: 3,
            target: [0., 0., 1.],
            max_yaw: 90.,
            max_pitch: 45.,
        };
        let reach = ik([1., 1., 0.], 180.);
        let mut pose = [LocalPose::default(); 4];
        pose[1].rotation = [12., 0., 30.];
        let original = pose;
        for budget in 0..=1 {
            let report = apply_controllers(&rig, &mut pose, &[reach, look], budget).unwrap();
            assert_eq!(
                report,
                ControllerReport {
                    skipped: 2,
                    ..Default::default()
                }
            );
            assert_eq!(pose, original);
        }
        let report = apply_controllers(&rig, &mut pose, &[reach, look], 2).unwrap();
        assert_eq!((report.spent, report.applied, report.skipped), (2, 1, 1));
        assert_eq!(pose[3], original[3]);
        for scale in [[0.; 3], [0.5, 1., 1.]] {
            let mut pose = original;
            pose[1].scale = scale;
            let before = pose;
            let report = apply_controllers(&rig, &mut pose, &[reach], 2).unwrap();
            assert_eq!((report.degenerate, report.spent), (1, 2));
            assert_eq!(pose, before);
        }
    }

    #[test]
    fn invalid_inputs_identify_the_bone() {
        let rig = arm([0.; 3]);
        assert!(ik([0.; 3], 181.).validate(&rig).is_err());
        assert!(ik([f64::NAN; 3], 120.).validate(&rig).is_err());
        let invalid = Controller::TwoBoneIk {
            root: 1,
            joint: 3,
            tip: 2,
            target: [0.; 3],
            pole: [0.; 3],
            max_bend: 90.,
        };
        assert!(
            invalid
                .validate(&rig)
                .unwrap_err()
                .to_string()
                .contains("bone 3")
        );
    }

    #[test]
    fn inverse_angles_cover_every_octant() {
        for i in -720..=720 {
            let degrees = f64::from(i) / 4.;
            let (y, x) = sin_cos_degrees(degrees);
            assert!((angle(y, x) - y.atan2(x).to_degrees()).abs() < 1e-12);
        }
    }
}
