use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{Diagnostics, Limits, invalid, json};

/// Java animation metadata, with dimensions and timings resolved in pixels and ticks.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Animation {
    /// Width of one sprite cell.
    pub frame_width: u32,
    /// Height of one sprite cell.
    pub frame_height: u32,
    /// Total number of cells in the sheet, regardless of playback order.
    pub frame_count: u32,
    /// Default duration of each frame in ticks.
    pub frametime: u32,
    /// Blend between consecutive frames.
    pub interpolate: bool,
    /// Ordered playback instructions. An empty list means all cells in row-major order.
    pub frames: Vec<AnimationFrame>,
}

/// One entry in a texture's playback sequence.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AnimationFrame {
    /// Zero-based index in the sheet.
    pub index: u32,
    /// Duration in ticks, including any inherited default.
    pub time: u32,
}

pub(super) fn parse(
    mcmeta: Option<&[u8]>,
    width: u32,
    height: u32,
    limits: &Limits,
) -> Result<Option<Animation>, Diagnostics> {
    let Some(bytes) = mcmeta else {
        return Ok(None);
    };
    let root = json::parse(bytes, limits, limits.max_frames as usize)?;
    let root = root
        .as_object()
        .ok_or_else(|| invalid("expected .mcmeta object"))?;
    let Some(spec) = root.get("animation") else {
        return Ok(None);
    };
    if !spec.is_object() {
        return Err(invalid("expected .mcmeta animation object"));
    }

    let side = width.min(height);
    let frame_width = positive(
        spec.get("width"),
        if spec.get("height").is_some() {
            width
        } else {
            side
        },
    )?;
    let frame_height = positive(
        spec.get("height"),
        if spec.get("width").is_some() {
            height
        } else {
            side
        },
    )?;
    if !width.is_multiple_of(frame_width) || !height.is_multiple_of(frame_height) {
        return Err(invalid("animation frames must divide the texture evenly"));
    }
    let frame_count = (width / frame_width)
        .checked_mul(height / frame_height)
        .filter(|&n| n <= limits.max_frames)
        .ok_or_else(|| invalid("animation exceeds the frame limit"))?;
    let frametime = positive(spec.get("frametime"), 1)?;
    let interpolate = match spec.get("interpolate") {
        None => false,
        Some(Value::Bool(b)) => *b,
        _ => return Err(invalid("animation interpolate must be a boolean")),
    };
    let mut frames = Vec::new();
    if let Some(sequence) = spec.get("frames") {
        let sequence = sequence
            .as_array()
            .ok_or_else(|| invalid("expected animation frames array"))?;
        for entry in sequence {
            let (index, time) = if entry.is_object() {
                (&entry["index"], positive(entry.get("time"), frametime)?)
            } else {
                (entry, frametime)
            };
            let index = index
                .as_u64()
                .filter(|&i| i < u64::from(frame_count))
                .ok_or_else(|| invalid("animation frame index outside the sheet"))?;
            frames.push(AnimationFrame {
                index: index as u32,
                time,
            });
        }
    }
    Ok(Some(Animation {
        frame_width,
        frame_height,
        frame_count,
        frametime,
        interpolate,
        frames,
    }))
}

fn positive(value: Option<&Value>, default: u32) -> Result<u32, Diagnostics> {
    let Some(value) = value else {
        return Ok(default);
    };
    value
        .as_u64()
        .filter(|&n| n > 0 && n <= i32::MAX as u64)
        .map(|n| n as u32)
        .ok_or_else(|| {
            invalid("animation dimensions and tick counts must be positive Java integers")
        })
}
