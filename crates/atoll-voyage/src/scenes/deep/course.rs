//! Moving destinations. Each swimmer keeps its own place as the school changes shape.

use super::{Point, View, school::COUNT};
use atoll_tide::ease::{lerp, smooth, span};
use std::f32::consts::TAU;

// The same eight swimmers carry the light through the whole dive. Exchange
// slots, never occupants: all 200 destinations must remain in use.
pub(super) const TETHERS: [usize; 8] = [53, 60, 67, 94, 105, 159, 167, 174];
const STEM: [usize; COUNT] = slots([150, 157, 164, 170, 176, 183, 190, 197]);
const SPIRAL: [usize; COUNT] = slots([3, 27, 51, 75, 103, 127, 151, 177]);

const fn slots(dest: [usize; 8]) -> [usize; COUNT] {
    let mut ids = [0; COUNT];
    let mut i = 0;
    while i < COUNT {
        ids[i] = i;
        i += 1;
    }
    let mut n = 0;
    while n < TETHERS.len() {
        ids.swap(TETHERS[n], dest[n]);
        n += 1;
    }
    ids
}

#[derive(Clone, Copy, Default)]
pub(super) struct Target {
    pub p: Point,
    pub depth: f32,
}

impl Target {
    fn mix(self, other: Self, amount: f32) -> Self {
        Self {
            p: self.p + (other.p - self.p) * amount,
            depth: lerp(self.depth, other.depth, amount),
        }
    }
}

// Paired lanes follow the outside and inside of each stroke. The long
// straight portions get more swimmers than the clipped corners.
fn stroke(two: bool, u: f32) -> Point {
    const TWO: &[(f32, f32, f32)] = &[
        (0.0, -0.5, -0.26),
        (0.05, -0.5, -0.39),
        (0.10, -0.32, -0.5),
        (0.25, 0.32, -0.5),
        (0.30, 0.5, -0.39),
        (0.39, 0.5, -0.17),
        (0.68, -0.5, 0.28),
        (0.76, -0.5, 0.5),
        (1.0, 0.5, 0.5),
    ];
    const ZERO: &[(f32, f32, f32)] = &[
        (0.0, 0.0, -0.5),
        (0.068, 0.32, -0.5),
        (0.121, 0.50, -0.37),
        (0.379, 0.50, 0.37),
        (0.432, 0.32, 0.50),
        (0.568, -0.32, 0.50),
        (0.621, -0.50, 0.37),
        (0.879, -0.50, -0.37),
        (0.932, -0.32, -0.50),
        (1.0, 0.0, -0.50),
    ];
    let path = if two { TWO } else { ZERO };
    let u = if two {
        u.clamp(0.0, 1.0)
    } else {
        u.rem_euclid(1.0)
    };
    let i = path.partition_point(|k| k.0 < u).clamp(1, path.len() - 1);
    let (a, x, y) = path[i - 1];
    let (b, xx, yy) = path[i];
    let t = span(u, a, b);
    Point::new(lerp(x, xx, t), lerp(y, yy, t))
}

fn hundreds(view: &View, i: usize) -> Point {
    let (digit, n, count) = match i {
        0..68 => (-1.0, i, 68),
        68..134 => (0.0, i - 68, 66),
        _ => (1.0, i - 134, 66),
    };
    let lane = if n.is_multiple_of(2) { -1.0 } else { 1.0 };
    // A stroke breathes as the same divers advance and tread water in
    // succession. Ease off at the two open ends, wrap through both zeros.
    let rest = (n as f32 + 0.5) / count as f32;
    let room = if digit < 0.0 {
        (rest.min(1.0 - rest) * 12.0).min(1.0)
    } else {
        1.0
    };
    let surge = (view.t * 1.32 + n as f32 * 0.12 + digit * 1.9).sin();
    let u = rest + 1.26 * room * surge / count as f32;
    let across = view.size.x * (0.945 + 0.055 * smooth(span(view.at, 0.28, 0.5)));
    let width = across * 0.241;
    let height = (width * 1.5).min(view.size.y * 0.73);
    let gap = (width * 0.055).clamp(1.65, 3.65);
    let p = stroke(digit < 0.0, u);
    let d = stroke(digit < 0.0, u + 0.011) - stroke(digit < 0.0, u - 0.011);
    let normal = Point::new(-d.y * height, d.x * width);
    let offset = normal * (gap * lane / normal.length().max(0.01));
    view.center + Point::new(digit * across * 0.344 + p.x * width, p.y * height) + offset
}

fn single(view: &View, i: usize) -> Point {
    // Sloping flag, stem, foot. Stagger the rows so that the inner swimmers
    // are still visible between the ones nearer the eye.
    let (x, y) = match i {
        0..40 => {
            let f = (i / 4) as f32 / 10.0;
            (-0.45 + f * 0.41, -0.26 - 0.21 * f + 0.048 * (i % 4) as f32)
        }
        40..150 => {
            let n = i - 40;
            (
                (n % 5) as f32 * 0.065 - 0.045,
                -0.48 + (n / 5) as f32 * 0.038,
            )
        }
        _ => {
            let n = i - 150;
            ((n / 5) as f32 * 0.097 - 0.40, 0.35 + (n % 5) as f32 * 0.035)
        }
    };
    let h = (view.size.y * 0.81).min(view.size.x * 0.82).min(176.0);
    view.center + Point::new(x * h * 0.94, y * h)
}

// The near side of a folded loop sweeps diagonally up through the light.
// The school turns at the ends and the returning swimmers sink into blue.
fn current(view: &View, i: usize) -> Target {
    const LOOP: [(f32, f32, f32); 14] = [
        (-0.44, 0.16, 0.38),
        (-0.33, 0.04, 0.66),
        (-0.14, -0.01, 0.91),
        (0.06, -0.06, 1.0),
        (0.27, -0.14, 0.86),
        (0.42, -0.24, 0.62),
        (0.46, -0.38, 0.42),
        (0.33, -0.46, 0.25),
        (0.14, -0.39, 0.10),
        (0.00, -0.13, 0.01),
        (-0.08, 0.21, 0.08),
        (-0.06, 0.46, 0.15),
        (-0.28, 0.38, 0.18),
        (-0.43, 0.28, 0.26),
    ];
    let lane = (i % 5) as f32 - 2.0;
    let u = (i as f32 / 200.0 + view.t * (0.036 + lane * 0.0007)).fract();
    let (x, y, depth) = follow(&LOOP, u);
    let spread = lane * (1.9 + depth * view.size.y.min(180.0) * 0.03);
    let drift = (view.t * 0.77 + u * TAU * 2.0).sin();
    Target {
        p: view.center
            + Point::new(
                x * view.size.x + spread * 0.42,
                y * view.size.y + spread + drift * 3.0,
            ),
        depth,
    }
}

// Closed Catmull-Rom curves keep the tangent continuous through the seam.
fn follow(path: &[(f32, f32, f32)], phase: f32) -> (f32, f32, f32) {
    let u = phase * path.len() as f32;
    let k = u as usize % path.len();
    let t = u.fract();
    let a = path[(k + path.len() - 1) % path.len()];
    let b = path[k];
    let c = path[(k + 1) % path.len()];
    let d = path[(k + 2) % path.len()];
    let curve = |a: f32, b: f32, c: f32, d: f32| {
        let start = (c - a) * 0.5;
        let end = (d - b) * 0.5;
        b + t
            * (start + t * (3.0 * (c - b) - 2.0 * start - end + t * (2.0 * (b - c) + start + end)))
    };
    let x = curve(a.0, b.0, c.0, d.0);
    let y = curve(a.1, b.1, c.1, d.1);
    let depth = curve(a.2, b.2, c.2, d.2);
    (x, y, depth.clamp(0.0, 1.0))
}

fn spiral(view: &View, i: usize) -> Target {
    // Spiral up from the lamp, then slip behind the near coils on the
    // return. The lowest arc is tied to the sand even on a tall screen.
    const COILS: [(f32, f32, f32); 20] = [
        (0.00, 0.99, 0.70),
        (0.21, 0.93, 0.90),
        (0.28, 0.79, 0.67),
        (0.13, 0.70, 0.33),
        (-0.12, 0.69, 0.21),
        (-0.30, 0.63, 0.37),
        (-0.34, 0.52, 0.67),
        (-0.15, 0.47, 0.92),
        (0.12, 0.46, 0.97),
        (0.34, 0.40, 0.80),
        (0.40, 0.27, 0.60),
        (0.30, 0.15, 0.41),
        (0.11, 0.07, 0.26),
        (-0.10, 0.02, 0.16),
        (-0.28, 0.08, 0.21),
        (-0.33, 0.20, 0.31),
        (-0.19, 0.32, 0.24),
        (-0.04, 0.46, 0.13),
        (-0.10, 0.64, 0.11),
        (-0.16, 0.86, 0.37),
    ];
    let split = view.compare;
    let right = i >= COUNT / 2;
    let lane = (i % 3) as f32 - 1.0;
    let lead = if right { 0.005 + 0.083 * split } else { 0.0 };
    let phase = (i as f32 / 100.0 + view.t * 0.042 + lead).fract();
    let (mut x, y, depth) = follow(&COILS, phase);
    let b = view.block as f32;
    let spacing = view.furnace.x - view.pearl.x;
    let width = lerp(view.size.x, (view.size.x * 0.47).min(spacing * 0.92), split);
    // The second current turns inwards. Rotate through depth instead
    // of squashing the loop flat halfway through the turn.
    let center = if right {
        let turn = split * std::f32::consts::PI;
        x = x * turn.cos() + (depth - 0.5) * 0.65 * turn.sin();
        view.pearl.x + split * spacing
    } else {
        view.pearl.x
    };
    let top = view.center.y - view.size.y * 0.36;
    let height = if right { 2.0 * b } else { b };
    let bottom = view.pearl.y - lerp(0.65 * b + 1.0, height + (b * 0.9).min(11.0), split);
    let spread = lane * (2.5 + depth * 3.0) * (view.size.y / 140.0).clamp(0.45, 1.0);
    Target {
        p: Point::new(
            center + width * x + spread * 0.8,
            lerp(top, bottom, y) + spread,
        ),
        depth,
    }
}

pub(super) fn goal(view: &View, i: usize) -> Target {
    let id = i as f32;
    let phase = id * 2.39996;
    let t = view.t;
    let stagger = 0.005 * (0.5 + 0.5 * phase.sin());
    // Consecutive swimmers land in stroke order. The first hook is already
    // legible while the last zero is still coming around the far bend.
    let pen = id / 200.0;
    let at = view.at;
    let write = smooth(span(at - stagger - 0.045 * pen, 0.074, 0.108));
    let gather = smooth(span(at - stagger - 0.01 * pen, 0.505, 0.546));
    let release = smooth(span(at - stagger - 0.011 * (1.0 - pen), 0.61, 0.649));
    let jitter = Point::new((phase + t * 1.7).cos(), (phase * 1.3 + t * 2.0).sin());
    // Only the transition itself needs two paths. In particular a still
    // number doesn't need either of the two splines for the currents.
    let number = || Target {
        p: hundreds(view, i),
        depth: 0.72 + 0.15 * (phase * 1.31).sin(),
    };
    let stem = || Target {
        p: single(view, STEM[i]),
        depth: 0.53 + 0.18 * (phase * 1.31).sin(),
    };
    let mut aim = if write <= 0.0 {
        current(view, i)
    } else if write < 1.0 {
        current(view, i).mix(number(), write)
    } else if gather <= 0.0 {
        number()
    } else if gather < 1.0 {
        let mut digits = number().mix(stem(), gather);
        let turn = gather * (1.0 - gather);
        let (sin, cos) = (TAU * pen).sin_cos();
        digits.p.x += view.size.x * 0.35 * turn * sin;
        digits.p.y -= view.size.y * 0.39 * turn * cos;
        digits
    } else if release <= 0.0 {
        stem()
    } else if release < 1.0 {
        stem().mix(spiral(view, SPIRAL[i]), release)
    } else {
        spiral(view, SPIRAL[i])
    };
    aim.p = aim.p
        + jitter * (0.85 + 2.0 * (1.0 - write + release)) * (view.size.x / 230.0).clamp(0.45, 1.0);
    aim.p.y = aim.p.y.min(view.pearl.y - 4.0);
    aim
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_destinations_still_include_every_swimmer() {
        for slots in [STEM, SPIRAL] {
            let mut used = [false; COUNT];
            for slot in slots {
                assert!(!used[slot]);
                used[slot] = true;
            }
            assert!(used.into_iter().all(|taken| taken));
        }
        // Every swimmer stays with their own half during the comparison.
        for (i, slot) in SPIRAL.into_iter().enumerate() {
            assert_eq!(i / 100, slot / 100);
        }
    }
}
