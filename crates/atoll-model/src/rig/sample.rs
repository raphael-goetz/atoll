//! Sample the imported, unwrapped channels before converting rotations to matrices.

use crate::{AnimationClip, BoneAnimator, Interpolation, Keyframe};

/// Time remapping applied to each segment, independently of its spatial curve.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Easing {
    /// Constant speed along the segment parameter.
    #[default]
    Linear,
    /// Quadratic acceleration from rest.
    EaseIn,
    /// Quadratic deceleration to rest.
    EaseOut,
    /// Quadratic acceleration to the midpoint, then quadratic deceleration.
    EaseInOut,
}

impl Easing {
    fn apply(self, t: f64) -> f64 {
        match self {
            Self::Linear => t,
            Self::EaseIn => t * t,
            Self::EaseOut => t * (2. - t),
            Self::EaseInOut if t < 0.5 => 2. * t * t,
            Self::EaseInOut => 1. - 2. * (1. - t) * (1. - t),
        }
    }

    fn max_slope(self) -> f64 {
        match self {
            Self::Linear => 1.,
            Self::EaseIn | Self::EaseOut | Self::EaseInOut => 2.,
        }
    }
}

/// Animated offsets to apply to one node's rest pose.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LocalPose {
    /// Parent-space offset in sixteenths of a block.
    pub position: [f64; 3],
    /// Signed XYZ Euler offsets in degrees, including complete turns.
    pub rotation: [f64; 3],
    /// Per-axis local scale factors.
    pub scale: [f64; 3],
}

impl Default for LocalPose {
    fn default() -> Self {
        Self {
            position: [0.; 3],
            rotation: [0.; 3],
            scale: [1.; 3],
        }
    }
}

/// Invalid clip data or an unsupported source feature.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SampleError {
    /// The clip duration must be finite and nonnegative.
    #[error("invalid duration for clip {0}")]
    InvalidDuration(String),
    /// A caller supplied an infinite or NaN sample time.
    #[error("expected a finite sample time")]
    InvalidTime,
    /// A track cannot be interpreted faithfully.
    #[error("clip {clip}, bone {bone}, {channel}: {reason}")]
    Track {
        /// Name of the imported clip.
        clip: String,
        /// Target UUID in the source.
        bone: String,
        /// Affected transform channel.
        channel: &'static str,
        /// Diagnostic without the malformed source value.
        reason: &'static str,
    },
}

/// Validated, reusable clip sampler for both simulation and preview.
///
/// The caller resolves the playback clock, looping and blends. Sampling uses
/// local seconds and holds each track outside its keyed interval. A segment
/// uses the left key's interpolation and joins its outgoing value to the right
/// key's incoming value. At a key the outgoing value takes effect immediately.
#[derive(Clone, Copy, Debug)]
pub struct Sampler<'a> {
    clip: &'a AnimationClip,
    easing: Easing,
    max_rotation_speed: f64,
    has_jumps: bool,
}

impl<'a> Sampler<'a> {
    /// Check the entire clip once, including tracks deserialized from the IR.
    /// Global rotations, quaternion interpolation and Bézier curves are unsupported.
    pub fn new(clip: &'a AnimationClip, easing: Easing) -> Result<Self, SampleError> {
        if !clip.length.is_finite() || clip.length < 0. {
            return Err(SampleError::InvalidDuration(clip.name.clone()));
        }
        let mut max_rotation_speed = 0.;
        let mut has_jumps = false;
        for (bone, tracks) in &clip.animators {
            let error = |channel, reason| SampleError::Track {
                clip: clip.name.clone(),
                bone: bone.clone(),
                channel,
                reason,
            };
            if tracks.rotation_global || tracks.quaternion_interpolation {
                return Err(error("rotation", "expected local Euler interpolation"));
            }
            for (name, keys) in [
                ("position", &tracks.position),
                ("rotation", &tracks.rotation),
                ("scale", &tracks.scale),
            ] {
                let mut previous = None;
                for key in keys {
                    if !(0.0..=clip.length).contains(&key.time)
                        || previous.is_some_and(|t| t >= key.time)
                    {
                        return Err(error(name, "expected increasing times within the clip"));
                    }
                    previous = Some(key.time);
                    if !(1..=2).contains(&key.data_points.len())
                        || !key.data_points.iter().flatten().all(|x| x.is_finite())
                    {
                        return Err(error(name, "expected one or two finite XYZ points"));
                    }
                    if matches!(key.interpolation, Interpolation::Bezier(_)) {
                        return Err(error(name, "Bézier interpolation is unsupported"));
                    }
                }
            }
            has_jumps |= crosses_jump(tracks, f64::NEG_INFINITY, clip.length);
            max_rotation_speed += rotation_speed(&tracks.rotation) * easing.max_slope();
            if !max_rotation_speed.is_finite() {
                return Err(error("rotation", "angular speed overflow"));
            }
        }
        Ok(Self {
            clip,
            easing,
            max_rotation_speed,
            has_jumps,
        })
    }

    /// Original clip, including playback settings for the caller's clock.
    pub fn clip(&self) -> &'a AnimationClip {
        self.clip
    }

    /// Conservative degrees per second along any ancestor chain. Sums per-bone
    /// peak absolute Euler rates on all axes. Instantaneous jumps are handled
    /// separately by [`Self::discontinuous`].
    pub fn max_rotation_speed(&self) -> f64 {
        self.max_rotation_speed
    }

    /// Sample by source UUID. Unanimated bones and missing channels use identity.
    pub fn sample(&self, bone_uuid: &str, time: f64) -> Result<LocalPose, SampleError> {
        if !time.is_finite() {
            return Err(SampleError::InvalidTime);
        }
        let Some(tracks) = self.clip.animators.get(bone_uuid) else {
            return Ok(LocalPose::default());
        };
        let channel = |name, keys: &[Keyframe], fallback| {
            let xyz = sample_channel(keys, time, self.easing).unwrap_or(fallback);
            if !xyz.into_iter().all(f64::is_finite) {
                return Err(SampleError::Track {
                    clip: self.clip.name.clone(),
                    bone: bone_uuid.to_owned(),
                    channel: name,
                    reason: "interpolation overflow",
                });
            }
            Ok(xyz)
        };
        Ok(LocalPose {
            position: channel("position", &tracks.position, [0.; 3])?,
            rotation: channel("rotation", &tracks.rotation, [0.; 3])?,
            scale: channel("scale", &tracks.scale, [1.; 3])?,
        })
    }

    /// Whether either direction of travel crosses a step or a two-sided jump.
    /// The lower endpoint is exclusive and the upper endpoint inclusive because
    /// exact keys already carry their outgoing value.
    pub fn discontinuous(&self, bone_uuid: &str, from: f64, to: f64) -> bool {
        self.has_jumps
            && self
                .clip
                .animators
                .get(bone_uuid)
                .is_some_and(|tracks| crosses_jump(tracks, from, to))
    }

    /// Check all bones for a jump between samples. Constant time for smooth clips.
    pub fn has_discontinuity(&self, from: f64, to: f64) -> bool {
        self.has_jumps
            && self
                .clip
                .animators
                .values()
                .any(|tracks| crosses_jump(tracks, from, to))
    }
}

fn crosses_jump(tracks: &BoneAnimator, from: f64, to: f64) -> bool {
    [&tracks.rotation, &tracks.position, &tracks.scale]
        .into_iter()
        .any(|keys| {
            let start = keys.partition_point(|k| k.time <= from.min(to));
            let end = keys.partition_point(|k| k.time <= from.max(to));
            (start..end).any(|i| {
                let before = if i > 0 && keys[i - 1].interpolation == Interpolation::Step {
                    outgoing(&keys[i - 1])
                } else {
                    keys[i].data_points[0]
                };
                before != outgoing(&keys[i])
            })
        })
}

// Sampler::new has checked every point count and the ordering of all keys.
fn outgoing(key: &Keyframe) -> [f64; 3] {
    key.data_points[key.data_points.len() - 1]
}

fn sample_channel(keys: &[Keyframe], time: f64, easing: Easing) -> Option<[f64; 3]> {
    let end = keys.partition_point(|k| k.time <= time);
    if end == 0 {
        return keys.first().map(|k| k.data_points[0]);
    }
    let start = &keys[end - 1];
    let a = outgoing(start);
    if time == start.time || end == keys.len() || start.interpolation == Interpolation::Step {
        return Some(a);
    }
    let b = keys[end].data_points[0];
    let t = easing.apply((time - start.time) / (keys[end].time - start.time));
    Some(std::array::from_fn(|axis| {
        let d = b[axis] - a[axis];
        if start.interpolation == Interpolation::CatmullRom {
            let (m, n) = tangents(keys, end - 1, axis);
            a[axis] + t * (m + t * (3. * d - 2. * m - n + t * (m + n - 2. * d)))
        } else {
            a[axis] + t * d
        }
    }))
}

// Uniform Catmull–Rom in Hermite form. Repeat endpoints at track boundaries
// and jumps so values on the far side cannot influence this segment's slope.
fn tangents(keys: &[Keyframe], i: usize, axis: usize) -> (f64, f64) {
    let a = outgoing(&keys[i])[axis];
    let b = keys[i + 1].data_points[0][axis];
    let previous = if i == 0
        || keys[i].data_points.len() == 2
        || keys[i - 1].interpolation == Interpolation::Step
    {
        a
    } else {
        outgoing(&keys[i - 1])[axis]
    };
    let next = if i + 2 == keys.len()
        || keys[i + 1].data_points.len() == 2
        || keys[i + 1].interpolation == Interpolation::Step
    {
        b
    } else {
        keys[i + 2].data_points[0][axis]
    };
    (0.5 * (b - previous), 0.5 * (next - a))
}

fn rotation_speed(keys: &[Keyframe]) -> f64 {
    let mut peak: f64 = 0.;
    for (i, pair) in keys.windows(2).enumerate() {
        if pair[0].interpolation == Interpolation::Step {
            continue;
        }
        let mut distance = 0.;
        for axis in 0..3 {
            let d = pair[1].data_points[0][axis] - outgoing(&pair[0])[axis];
            distance += if pair[0].interpolation == Interpolation::CatmullRom {
                // The derivative is a quadratic Bézier. Its absolute value is
                // bounded by the largest absolute control value.
                let (m, n) = tangents(keys, i, axis);
                m.abs().max(n.abs()).max((3. * d - m - n).abs())
            } else {
                d.abs()
            };
        }
        peak = peak.max(distance / (pair[1].time - pair[0].time));
    }
    peak
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::{BezierHandles, LoopMode};
    use Interpolation::{CatmullRom, Linear, Step};

    fn key(time: f64, value: f64, interpolation: Interpolation) -> Keyframe {
        Keyframe {
            time,
            interpolation,
            data_points: vec![[value, -value, 0.]],
        }
    }

    fn clip(rotation: Vec<Keyframe>) -> AnimationClip {
        let tracks = BoneAnimator {
            rotation,
            ..BoneAnimator::default()
        };
        AnimationClip {
            name: "spin".into(),
            length: 4.,
            loop_mode: LoopMode::Hold,
            override_previous: false,
            blend_weight: 1.,
            start_delay: 0.,
            loop_delay: 0.,
            animators: [("joint".into(), tracks)].into(),
        }
    }

    #[test]
    fn signed_turns_and_each_easing_have_fixed_quarter_samples() {
        let clip = clip(vec![key(1., 0., Linear), key(3., 720., Linear)]);
        for (easing, first, last) in [
            (Easing::Linear, 180., 540.),
            (Easing::EaseIn, 45., 405.),
            (Easing::EaseOut, 315., 675.),
            (Easing::EaseInOut, 90., 630.),
        ] {
            let sampler = Sampler::new(&clip, easing).unwrap();
            for (time, value) in [(0., 0.), (1.5, first), (2.5, last), (3., 720.), (4., 720.)] {
                let pose = sampler.sample("joint", time).unwrap();
                assert_eq!(pose.rotation, [value, -value, 0.]);
                assert_eq!(pose.scale, [1.; 3]);
            }
            assert!(!sampler.has_discontinuity(0., 4.));
            assert_eq!(sampler.sample("other", 2.).unwrap(), LocalPose::default());
        }
    }

    #[test]
    fn uniform_spline_uses_neighbors_and_repeats_outer_endpoints() {
        let clip = clip(vec![
            key(0., 0., CatmullRom),
            key(1., 1., CatmullRom),
            key(2., 4., CatmullRom),
            key(3., 9., CatmullRom),
        ]);
        let sampler = Sampler::new(&clip, Easing::Linear).unwrap();
        for (time, value) in [(0.5, 0.3125), (1.5, 2.25), (2.5, 6.6875)] {
            assert_eq!(sampler.sample("joint", time).unwrap().rotation[0], value);
        }
    }

    #[test]
    fn jumps_isolate_spline_tangents_and_take_effect_at_the_key() {
        let mut split = key(1., 4., CatmullRom);
        split.data_points.push([100., -100., 0.]);
        let mut clip = clip(vec![key(0., 0., CatmullRom), split, key(2., 104., Linear)]);
        let tracks = clip.animators.get_mut("joint").unwrap();
        tracks.position = vec![key(0., 1., Step), key(2., 7., Linear), key(3., 11., Linear)];
        let mut first = key(0., 1., Linear);
        first.data_points.push([2.; 3]);
        tracks.scale = vec![first];
        let sampler = Sampler::new(&clip, Easing::Linear).unwrap();
        for (time, value) in [(0.5, 2.), (1., 100.), (1.5, 102.)] {
            assert_eq!(sampler.sample("joint", time).unwrap().rotation[0], value);
        }
        assert_eq!(sampler.sample("joint", -1.).unwrap().scale[0], 1.);
        assert_eq!(sampler.sample("joint", 0.).unwrap().scale, [2.; 3]);
        assert_eq!(sampler.sample("joint", 1.99).unwrap().position[0], 1.);
        assert_eq!(sampler.sample("joint", 2.).unwrap().position[0], 7.);
        assert_eq!(sampler.sample("joint", 2.5).unwrap().position[0], 9.);
        for t in [0., 1., 2.] {
            assert!(sampler.has_discontinuity(t - 0.5, t));
            assert!(sampler.discontinuous("joint", t, t - 0.5));
            assert!(!sampler.has_discontinuity(t, t + 0.5));
            assert!(!sampler.discontinuous("other", t - 0.5, t));
        }
    }

    #[test]
    fn speed_bound_includes_each_axis_bone_easing_and_spline_overshoot() {
        let mut clip = clip(vec![
            key(0., 0., Linear),
            key(2., 180., Step),
            key(3., 900., Step),
        ]);
        let mut other = clip.animators["joint"].clone();
        other.rotation[0].interpolation = CatmullRom;
        clip.animators.insert("other".into(), other);
        let sampler = Sampler::new(&clip, Easing::EaseInOut).unwrap();
        // Per axis, linear contributes 90°/s, spline at most 180°/s.
        // The large final step is instantaneous and contributes nothing.
        assert_eq!(sampler.max_rotation_speed(), 1080.);
    }

    #[test]
    fn malformed_or_unsupported_channels_fail_before_sampling() {
        let bezier = Interpolation::Bezier(Box::new(BezierHandles {
            left_time: [0.; 3],
            left_value: [0.; 3],
            right_time: [0.; 3],
            right_value: [0.; 3],
        }));
        let mut empty = key(1., 1., Linear);
        empty.data_points.clear();
        for bad in [
            empty,
            key(1., 1., bezier),
            key(1., f64::NAN, Linear),
            key(0., 0., Linear),
        ] {
            let clip = clip(vec![key(0., 0., Linear), bad]);
            let err = Sampler::new(&clip, Easing::Linear).unwrap_err();
            assert!(
                matches!(err, SampleError::Track { clip, bone, channel: "rotation", .. }
                if clip == "spin" && bone == "joint")
            );
        }
        let mut clip = clip(vec![]);
        let sampler = Sampler::new(&clip, Easing::Linear).unwrap();
        assert_eq!(
            sampler.sample("joint", f64::NAN),
            Err(SampleError::InvalidTime)
        );
        clip.animators.get_mut("joint").unwrap().rotation_global = true;
        assert!(Sampler::new(&clip, Easing::Linear).is_err());
    }
}
