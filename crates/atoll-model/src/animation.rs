//! Imported transform tracks and deterministic playback for Studio and the server.
//!
//! Prepare a [`Machine`] once per rig revision. Each [`Player`] has its own
//! clock and parameters. Pass [`Frame::motion`] straight to the rig planner.
//!
//! ```
//! use std::time::Duration;
//! use atoll_model::{
//!     animation::{AnimationClip, AnimationError, Clip, Layer, Machine, State},
//!     rig::{Affine, Rig},
//! };
//! # fn preview(rig: &Rig, source: &AnimationClip) -> Result<(), AnimationError> {
//! let states = [("rest".into(), State::Clip(source.name.clone()))].into();
//! let layer = Layer::new("base", "rest", states);
//! let machine = Machine::new(rig, vec![Clip::from(source)], Default::default(), vec![layer])?;
//! let mut preview = machine.player();
//! preview.play();
//! let frame = preview.advance(Duration::from_millis(50))?;
//! let pose = rig.pose(Affine::IDENTITY, frame.motion())?;
//! assert_eq!(pose.worlds().len(), rig.node_count());
//! # Ok(())
//! # }
//! ```

mod blend;
mod clips;
mod controllers;
mod machine;
mod player;
mod timeline;

pub use clips::{Clip, EventPayload, FiredEvent, TimedEvent, check_clip};
pub use controllers::*;
pub use machine::*;
pub use player::{Frame, Player};

use std::collections::{BTreeMap, BTreeSet};

use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

use crate::{ImportError, pointer_token, read};

/// A named sequence. Times and delays are in seconds, independent of server ticks.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AnimationClip {
    /// Unique within this model.
    pub name: String,
    /// Duration, including any time after the last keyframe.
    #[schemars(range(min = 0))]
    pub length: f64,
    /// What to do at the end of the clip.
    pub loop_mode: LoopMode,
    /// Whether this clip overrides earlier animations.
    pub override_previous: bool,
    /// Constant multiplier for the animation's contribution.
    pub blend_weight: f64,
    /// Initial delay before playback.
    pub start_delay: f64,
    /// Delay between repetitions.
    pub loop_delay: f64,
    /// Tracks keyed by target bone UUID, in stable order.
    pub animators: BTreeMap<String, BoneAnimator>,
}

impl AnimationClip {
    /// Total number of keyframes across all bones and transform channels.
    pub fn keyframe_count(&self) -> usize {
        self.animators
            .values()
            .map(|a| a.rotation.len() + a.position.len() + a.scale.len())
            .sum()
    }
}

/// End-of-animation behavior.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LoopMode {
    /// Stop contributing to the pose at the end.
    #[default]
    #[serde(alias = "play_once")]
    Once,
    /// Repeat from the beginning.
    Loop,
    /// Continue contributing the final pose.
    Hold,
}

/// Independent channels in strictly increasing time order.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct BoneAnimator {
    /// Apply rotations in global space instead of relative to the parent.
    pub rotation_global: bool,
    /// Whether the source animator requests quaternion interpolation.
    pub quaternion_interpolation: bool,
    /// Signed XYZ Euler offsets in degrees. Full turns are preserved.
    pub rotation: Vec<Keyframe>,
    /// XYZ offsets in model units (16 per block).
    pub position: Vec<Keyframe>,
    /// XYZ scale factors, with 1 meaning unchanged.
    pub scale: Vec<Keyframe>,
}

/// One transform key, retaining both sides of any discontinuity.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Keyframe {
    /// Absolute time from clip start, in seconds.
    #[schemars(range(min = 0))]
    pub time: f64,
    /// Interpolation selected for this key.
    pub interpolation: Interpolation,
    /// One XYZ value, or separate incoming and outgoing XYZ values in that order.
    #[schemars(length(min = 1, max = 2))]
    pub data_points: Vec<[f64; 3]>,
}

/// How adjacent values on a transform channel are connected.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Interpolation {
    /// Straight line.
    Linear,
    /// Hold until the next key.
    Step,
    /// Cubic spline using neighboring keys.
    CatmullRom,
    /// Cubic curve with per-axis handles.
    Bezier(Box<BezierHandles>),
}

/// Offsets from the key, in XYZ order. Value offsets use the channel's units.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct BezierHandles {
    /// Incoming control point time offsets in seconds.
    pub left_time: [f64; 3],
    /// Incoming control point value offsets.
    pub left_value: [f64; 3],
    /// Outgoing control point time offsets in seconds.
    pub right_time: [f64; 3],
    /// Outgoing control point value offsets.
    pub right_value: [f64; 3],
}

#[derive(Deserialize)]
struct SourceClip {
    name: String,
    #[serde(deserialize_with = "number")]
    length: f64,
    #[serde(default, rename = "loop")]
    loop_mode: LoopMode,
    #[serde(default, rename = "override")]
    override_previous: bool,
    #[serde(default)]
    anim_time_update: String,
    #[serde(default)]
    animators: BTreeMap<String, Animator>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Animator {
    #[serde(rename = "type")]
    kind: Option<String>,
    rotation_global: bool,
    quaternion_interpolation: bool,
    keyframes: Vec<SourceFrame>,
}

#[derive(Deserialize)]
struct SourceFrame {
    #[serde(deserialize_with = "number")]
    time: f64,
    channel: Channel,
    data_points: Vec<Point>,
    #[serde(default)]
    interpolation: Curve,
    bezier_left_time: Option<[f64; 3]>,
    #[serde(default)]
    bezier_left_value: [f64; 3],
    bezier_right_time: Option<[f64; 3]>,
    #[serde(default)]
    bezier_right_value: [f64; 3],
}

#[derive(Deserialize)]
struct Point {
    #[serde(deserialize_with = "number")]
    x: f64,
    #[serde(deserialize_with = "number")]
    y: f64,
    #[serde(deserialize_with = "number")]
    z: f64,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Curve {
    #[default]
    Linear,
    Step,
    #[serde(alias = "catmull-rom", alias = "catmull_rom")]
    CatmullRom,
    Bezier,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Channel {
    Rotation,
    Position,
    Scale,
}

impl Channel {
    // Match Blockbench's pre-5.0 project migration, including Bézier value offsets.
    fn normalize(self, mut xyz: [f64; 3], legacy: bool) -> [f64; 3] {
        if legacy && matches!(self, Self::Rotation | Self::Position) {
            xyz[0] = -xyz[0];
            if matches!(self, Self::Rotation) {
                xyz[1] = -xyz[1];
            }
        }
        xyz
    }
}

// Blockbench writes numbers and numeric strings interchangeably. Reject expressions,
// including non-finite strings, without evaluating them or leaking their contents.
fn number<'de, D: Deserializer<'de>>(input: D) -> Result<f64, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Literal<'a> {
        Number(f64),
        Text(&'a str),
    }

    match Literal::deserialize(input)? {
        Literal::Number(n) => Some(n),
        Literal::Text(s) => s.trim().parse().ok(),
    }
    .filter(|n| n.is_finite())
    .ok_or_else(|| {
        serde::de::Error::custom("expected a finite number, expressions are unsupported")
    })
}

fn setting(clip: &Value, path: &str, key: &str, default: f64) -> Result<f64, ImportError> {
    match clip.get(key) {
        None => Ok(default),
        Some(Value::String(s)) if s.trim().is_empty() => Ok(default),
        Some(value) => number(value).map_err(|_| {
            ImportError::invalid(format!("{path}/{key}"), "expected a constant number")
        }),
    }
}

pub(crate) fn parse(
    animations: &[Value],
    bones: &BTreeSet<String>,
    legacy: bool,
) -> Result<Vec<AnimationClip>, ImportError> {
    let mut names = BTreeSet::new();
    let mut clips = Vec::with_capacity(animations.len());
    for (index, value) in animations.iter().enumerate() {
        let path = format!("/animations/{index}");
        let clip: SourceClip = read(value, &path)?;
        if clip.name.trim().is_empty() || !names.insert(clip.name.clone()) {
            return Err(ImportError::invalid(
                format!("{path}/name"),
                "missing or duplicate clip name",
            ));
        }
        if clip.length < 0.0 {
            return Err(ImportError::invalid(
                format!("{path}/length"),
                "negative clip duration",
            ));
        }
        if !clip.anim_time_update.trim().is_empty() {
            return Err(ImportError::invalid(
                format!("{path}/anim_time_update"),
                "custom animation clocks are unsupported",
            ));
        }
        let mut animators = BTreeMap::new();
        for (id, animator) in clip.animators {
            let target = format!("{path}/animators/{}", pointer_token(&id));
            // Blockbench saves an empty effects placeholder even in transform-only clips.
            if id == "effects"
                && animator.keyframes.is_empty()
                && animator.kind.as_deref() == Some("effect")
            {
                continue;
            }
            if !matches!(animator.kind.as_deref(), None | Some("bone")) {
                return Err(ImportError::invalid(
                    format!("{target}/type"),
                    "unsupported animator type",
                ));
            }
            if !bones.contains(&id) {
                return Err(ImportError::invalid(target, "unknown animation bone"));
            }
            animators.insert(id, animator.tracks(&target, clip.length, legacy)?);
        }
        clips.push(AnimationClip {
            name: clip.name,
            length: clip.length,
            loop_mode: clip.loop_mode,
            override_previous: clip.override_previous,
            blend_weight: setting(value, &path, "blend_weight", 1.0)?,
            start_delay: setting(value, &path, "start_delay", 0.0)?,
            loop_delay: setting(value, &path, "loop_delay", 0.0)?,
            animators,
        });
    }
    Ok(clips)
}

impl Animator {
    fn tracks(self, path: &str, length: f64, legacy: bool) -> Result<BoneAnimator, ImportError> {
        let mut tracks = BoneAnimator {
            rotation_global: self.rotation_global,
            quaternion_interpolation: self.quaternion_interpolation,
            ..BoneAnimator::default()
        };
        for (index, frame) in self.keyframes.into_iter().enumerate() {
            if !(0.0..=length).contains(&frame.time) {
                return Err(ImportError::invalid(
                    format!("{path}/keyframes/{index}/time"),
                    "keyframe outside clip duration",
                ));
            }
            if !(1..=2).contains(&frame.data_points.len()) {
                return Err(ImportError::invalid(
                    format!("{path}/keyframes/{index}/data_points"),
                    "expected one value or an incoming and outgoing pair",
                ));
            }
            let channel = match frame.channel {
                Channel::Rotation => &mut tracks.rotation,
                Channel::Position => &mut tracks.position,
                Channel::Scale => &mut tracks.scale,
            };
            channel.push(frame.normalize(legacy));
        }
        for channel in [
            &mut tracks.rotation,
            &mut tracks.position,
            &mut tracks.scale,
        ] {
            channel.sort_unstable_by(|a, b| a.time.total_cmp(&b.time));
            if channel.windows(2).any(|pair| pair[0].time == pair[1].time) {
                return Err(ImportError::invalid(
                    format!("{path}/keyframes"),
                    "duplicate time on one channel",
                ));
            }
        }
        Ok(tracks)
    }
}

impl SourceFrame {
    fn normalize(self, legacy: bool) -> Keyframe {
        let convert = |xyz| self.channel.normalize(xyz, legacy);
        let interpolation = match self.interpolation {
            Curve::Linear => Interpolation::Linear,
            Curve::Step => Interpolation::Step,
            Curve::CatmullRom => Interpolation::CatmullRom,
            Curve::Bezier => Interpolation::Bezier(Box::new(BezierHandles {
                left_time: self.bezier_left_time.unwrap_or([-0.1; 3]),
                left_value: convert(self.bezier_left_value),
                right_time: self.bezier_right_time.unwrap_or([0.1; 3]),
                right_value: convert(self.bezier_right_value),
            })),
        };
        Keyframe {
            time: self.time,
            interpolation,
            data_points: self
                .data_points
                .into_iter()
                .map(|p| convert([p.x, p.y, p.z]))
                .collect(),
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use serde_json::json;

    use super::*;

    fn clip() -> Value {
        json!({
            "name": "turn", "length": "2", "loop": "hold", "blend_weight": "0.5",
            "animators": {
                "joint": {
                    "type": "bone", "rotation_global": true,
                    "keyframes": [
                        {"time":"2", "channel":"rotation", "interpolation":"step",
                         "data_points":[{"x":"-720","y":0,"z":0}, {"x":"360","y":0,"z":0}]},
                        {"time":0, "channel":"scale", "interpolation":"catmullrom",
                         "data_points":[{"x":"1","y":1,"z":"1.0"}]},
                        {"time":0, "channel":"rotation", "interpolation":"bezier",
                         "bezier_left_time":[-0.2,-0.1,0], "bezier_left_value":[4,5,6],
                         "bezier_right_value":[7,8,9], "data_points":[{"x":1,"y":2,"z":"3"}]},
                        {"time":0, "channel":"position", "data_points":[{"x":16,"y":1,"z":2}]}
                    ]
                },
                "effects": {"type":"effect"}
            }
        })
    }

    fn import(value: Value, legacy: bool) -> Result<AnimationClip, ImportError> {
        let bones = BTreeSet::from(["joint".into()]);
        Ok(parse(&[value], &bones, legacy)?.remove(0))
    }

    #[test]
    fn separates_and_sorts_channels_without_losing_signed_turns_or_discontinuities() {
        let clip = import(clip(), false).unwrap();
        assert_eq!(clip.keyframe_count(), 4);
        assert_eq!(clip.loop_mode, LoopMode::Hold);
        assert_eq!(clip.blend_weight, 0.5);
        assert_eq!(clip.animators.len(), 1);
        let tracks = &clip.animators["joint"];
        assert!(tracks.rotation_global);
        assert_eq!(tracks.rotation[0].time, 0.0);
        assert_eq!(tracks.rotation[0].data_points, [[1.0, 2.0, 3.0]]);
        assert_eq!(tracks.rotation[1].interpolation, Interpolation::Step);
        assert_eq!(
            tracks.rotation[1].data_points,
            [[-720.0, 0.0, 0.0], [360.0, 0.0, 0.0]]
        );
        assert_eq!(tracks.scale[0].interpolation, Interpolation::CatmullRom);
        assert_eq!(tracks.position[0].interpolation, Interpolation::Linear);
        let json = serde_json::to_string(&clip).unwrap();
        assert_eq!(serde_json::from_str::<AnimationClip>(&json).unwrap(), clip);
    }

    #[test]
    fn migrates_legacy_points_and_bezier_values_but_keeps_time_and_scale() {
        let clip = import(clip(), true).unwrap();
        let tracks = &clip.animators["joint"];
        assert_eq!(tracks.rotation[0].data_points, [[-1.0, -2.0, 3.0]]);
        assert_eq!(tracks.position[0].data_points, [[-16.0, 1.0, 2.0]]);
        assert_eq!(tracks.scale[0].data_points, [[1.0; 3]]);
        let Interpolation::Bezier(handles) = &tracks.rotation[0].interpolation else {
            panic!("missing Bézier control points");
        };
        assert_eq!(handles.left_time, [-0.2, -0.1, 0.0]);
        assert_eq!(handles.left_value, [-4.0, -5.0, 6.0]);
        assert_eq!(handles.right_time, [0.1; 3]);
        assert_eq!(handles.right_value, [-7.0, -8.0, 9.0]);
    }

    #[test]
    fn invalid_numbers_identify_the_exact_channel_input() {
        let pointer = "/animators/joint/keyframes/0/data_points/0/x";
        for bad in [
            json!("query.time"),
            json!("inf"),
            json!("NaN"),
            json!(""),
            json!(null),
        ] {
            let mut value = clip();
            *value.pointer_mut(pointer).unwrap() = bad;
            let error = import(value, false).unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains(&format!("/animations/0{pointer}")),
                "{error}"
            );
        }
    }

    #[test]
    fn clip_defaults_and_loop_modes() {
        let once = import(json!({"name":"idle","length":1}), false).unwrap();
        assert_eq!(once.loop_mode, LoopMode::Once);
        assert_eq!(once.blend_weight, 1.0);
        assert!(once.animators.is_empty());
        let repeated = import(
            json!({"name":"repeat","length":1,"loop":"loop","start_delay":"0.25",
                   "loop_delay":0.5,"override":true,"blend_weight":""}),
            false,
        )
        .unwrap();
        assert_eq!(repeated.loop_mode, LoopMode::Loop);
        assert_eq!(repeated.start_delay, 0.25);
        assert_eq!(repeated.loop_delay, 0.5);
        assert!(repeated.override_previous);
        assert_eq!(repeated.blend_weight, 1.0);
    }

    #[test]
    fn rejects_ambiguous_timing_and_unsupported_channels_or_expressions() {
        for (pointer, bad) in [
            ("/animators/joint/keyframes/0/time", json!(0)),
            ("/animators/joint/keyframes/0/time", json!(-1)),
            ("/animators/joint/keyframes/0/time", json!(3)),
            ("/animators/joint/keyframes/0/interpolation", json!("sine")),
            ("/animators/joint/keyframes/0/channel", json!("timeline")),
            ("/animators/joint/keyframes/0/data_points", json!([])),
            (
                "/animators/joint/keyframes/2/bezier_left_time",
                json!([1, 2]),
            ),
            ("/blend_weight", json!("1 + variable.weight")),
            ("/loop", json!("reverse")),
        ] {
            let mut value = clip();
            *value.pointer_mut(pointer).unwrap() = bad;
            assert!(import(value, false).is_err(), "{pointer}");
        }
        let bones = BTreeSet::from(["joint".into()]);
        assert!(parse(&[clip(), clip()], &bones, false).is_err());
        assert!(parse(&[clip()], &BTreeSet::new(), false).is_err());
    }
}
