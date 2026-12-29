//! Motion curves in seconds and normalized progress.

/// Limit progress to the unit interval.
pub fn clamp01(t: f32) -> f32 {
    t.clamp(0.0, 1.0)
}
/// Linear interpolation, with extrapolation for overshoot.
pub fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}
/// Ease in and out with level tangents at each end.
pub fn smooth(t: f32) -> f32 {
    let t = clamp01(t);
    t * t * (3.0 - 2.0 * t)
}
/// Go slightly past the target before settling on it.
pub fn out_back(t: f32) -> f32 {
    let x = clamp01(t) - 1.0;
    1.0 + x * x * (2.70158 * x + 1.70158)
}
/// Fall under gravity, then bounce three times.
pub fn out_bounce(t: f32) -> f32 {
    let x = clamp01(t) * 2.75;
    let (shift, base) = if x < 1.0 {
        (0.0, 0.0)
    } else if x < 2.0 {
        (1.5, 0.75)
    } else if x < 2.5 {
        (2.25, 0.9375)
    } else {
        (2.625, 0.984375)
    };
    (x - shift) * (x - shift) + base
}
/// Local progress between two points, including reversed intervals.
pub fn span(p: f32, from: f32, to: f32) -> f32 {
    if from == to {
        return u8::from(p >= to) as f32;
    }
    clamp01((p - from) / (to - from))
}
/// Sine wave starting at zero and rising, over a period in seconds.
pub fn wave(time: f32, seconds: f32) -> f32 {
    if seconds == 0.0 {
        0.0
    } else {
        (std::f32::consts::TAU * time / seconds).sin()
    }
}
