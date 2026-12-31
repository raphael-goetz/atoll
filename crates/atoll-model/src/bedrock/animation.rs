use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};

use super::{BakeError, Frame, Model, Point, finite, invalid, position, rotation};
use crate::{
    Interpolation, Keyframe, LoopMode,
    rig::{Easing, Sampler},
};

fn channel(keys: &[Keyframe], transform: fn(Point) -> Point) -> Result<Value, BakeError> {
    let mut times = json!({});
    let mut hold = None;
    for key in keys {
        // Sampler::new checked that each key has one or two points. A step
        // belongs to the left key, so hold that value up to the *next* key.
        let pre = hold.take().unwrap_or_else(|| transform(key.data_points[0]));
        let post = transform(key.data_points[key.data_points.len() - 1]);
        if !finite(pre) || !finite(post) {
            return Err(invalid(
                "/animations",
                "Animation value exceeds the Bedrock range",
            ));
        }
        let value = match key.interpolation {
            Interpolation::CatmullRom => json!({"pre":pre,"post":post,"lerp_mode":"catmullrom"}),
            _ if pre != post => json!({"pre":pre,"post":post}),
            _ => json!(post),
        };
        times[key.time.to_string()] = value;
        if key.interpolation == Interpolation::Step {
            hold = Some(post);
        }
    }
    Ok(times)
}

pub(super) fn build(
    model: &Model,
    frames: &[Frame<'_>],
    stem: &str,
    clips: &mut BTreeMap<String, String>,
    warnings: &mut BTreeSet<String>,
) -> Result<Value, BakeError> {
    let mut animations = json!({});
    let ids: BTreeMap<_, _> = model
        .bones
        .iter()
        .enumerate()
        .filter_map(|(i, bone)| Some((bone.uuid.as_ref()?, i)))
        .collect();
    for (number, clip) in model.animations.iter().enumerate() {
        let path = format!("/animations/{number}");
        if Sampler::new(clip, Easing::Linear).is_err()
            || !finite([
                clip.length,
                clip.start_delay,
                clip.loop_delay,
                clip.blend_weight,
            ])
        {
            warnings.insert("Bedrock skipped a clip with unsupported motion.".to_owned());
            continue;
        }
        let mut bones = json!({});
        for (uuid, track) in &clip.animators {
            let &i = ids
                .get(uuid)
                .ok_or_else(|| invalid(&path, "Unknown animation bone"))?;
            let bone = format!("b{i}");
            if !track.position.is_empty() {
                let target = if frames[i].split {
                    format!("r{i}")
                } else {
                    bone.clone()
                };
                bones[target]["position"] = channel(&track.position, position)?;
            }
            if !track.rotation.is_empty() {
                bones[&bone]["rotation"] = channel(&track.rotation, rotation)?;
            }
            if !track.scale.is_empty() {
                bones[&bone]["scale"] = channel(&track.scale, std::convert::identity)?;
            }
        }
        let mode = match clip.loop_mode {
            LoopMode::Once => json!(false),
            LoopMode::Loop => json!(true),
            LoopMode::Hold => json!("hold_on_last_frame"),
        };
        let id = format!("animation.atoll.{stem}.a{number}");
        animations[&id] = json!({
            "animation_length":clip.length,
            "loop":mode,
            "override_previous_animation":clip.override_previous,
            "blend_weight":clip.blend_weight,
            "start_delay":clip.start_delay,
            "loop_delay":clip.loop_delay,
            "bones":bones
        });
        if clips.insert(clip.name.clone(), id).is_some() {
            return Err(invalid(path, "Duplicate animation name"));
        }
    }
    Ok(json!({"format_version":"1.8.0","animations":animations}))
}
