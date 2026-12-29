//! Distant block settlements linked by light travelling across the water.
use std::f32::consts::TAU;

use super::{View, flight::IGNITION, mix, ramp};
use crate::{
    art::tern as art,
    world::{blocks, fx, sea, sky},
};
use atoll_tide::{
    Frame, GLOW, How, Rect, Rng,
    ease::{span, wave},
    ink::*,
};

const FORT: &[&str] = &[
    "   R   U",
    "  uuu uuu",
    "L wow wow L",
    "L wbbbwbw L",
    "l wwwowww l",
    "ggggggggggg",
    " sbbbsbbbs",
];
const BEACON: &[&str] = &["   u", "  uou", "   w  L", "   u  l", "gggggggg", " sbbbbb"];
const ARCH: &[&str] = &["  qqq", "L qPq L", "l qPq l", "ggggggg", " bbbbb"];
const DORMANT: &[&str] = &["  qqq", "L q q L", "l q q l", "ggggggg", " bbbbb"];
const COTTAGE: &[&str] = &[" L  r", "LL rrr", " l wow n", "ggggggpp", "  bbbs"];
const MILL: &[&str] = &["  r", " rrr  L", " wow LL", "ggggggg", " bbbbs"];
const PIER: &[&str] = &["  L", " LL f", "  l n", " gggppp", "  ss"];

#[derive(Clone, Copy)]
pub(super) struct Ring {
    x: i32,
    y: i32,
    pub(super) rx: i32,
    pub(super) ry: i32,
    small: bool,
    size: i32,
}

impl Ring {
    pub(super) fn layout(w: i32, h: i32, pan: f32) -> Self {
        let small = w < 320;
        let size = if w >= 355 && h >= 180 && pan > 0.67 {
            8
        } else {
            4
        };
        let rx = if small {
            (w * 32 / 100).max(32)
        } else {
            mix(w * 20 / 100, w * 37 / 100, pan)
        };
        let ry = mix((h / 9).max(14), h * 21 / 100, pan);
        let x = mix(
            if small {
                (w / 5).min((w / 2 - 52).max(15)) - rx
            } else {
                w * 25 / 100
            },
            w / 2,
            pan,
        );
        let y = mix(
            if small {
                (h * 81 / 100).max(75)
            } else {
                (h * 83 / 100).min(h - (h / 9).max(14) - 5)
            },
            h * 67 / 100,
            pan,
        );
        Self {
            x,
            y,
            rx,
            ry,
            small,
            size,
        }
    }

    fn count(&self) -> usize {
        if self.small { 4 } else { 6 }
    }

    pub(super) fn target(&self) -> (i32, i32) {
        self.node(1)
    }

    fn node(&self, i: usize) -> (i32, i32) {
        let (u, v): (i32, i32) = if self.small {
            [(0, -8), (8, 0), (0, 8), (-8, 0)][i % 4]
        } else {
            [(0, -8), (7, -7), (6, 7), (0, 8), (-6, 7), (-7, -7)][i % 6]
        };
        // Offsets are eighths of the radius. Round to the nearest tile
        // in either direction so both sides of the circuit stay symmetric.
        let snap = |value: i32| {
            let half = 4 * self.size;
            self.size * ((value + value.signum() * half) / (2 * half))
        };
        (self.x + snap(u * self.rx), self.y + snap(v * self.ry))
    }

    fn trace(&self, i: usize) -> [(i32, i32); 4] {
        let (x, y) = self.node(i);
        let (xx, yy) = self.node(i + 1);
        let mx = x + 4 * ((xx - x) / 8);
        let my = y + 4 * ((yy - y) / 8);
        if self.small && i.is_multiple_of(2) {
            [(x, y), (mx, y), (xx, y), (xx, yy)]
        } else if self.small {
            [(x, y), (x, my), (x, yy), (xx, yy)]
        } else {
            [(x, y), (mx, y), (mx, yy), (xx, yy)]
        }
    }
}

pub(super) fn draw(f: &mut Frame, v: &View, water: &sea::Sea) {
    water.draw(f, v.horizon, sky::NIGHT, v.time);
    let r = v.ring;
    lanes(f, v);
    for depth in 0..=r.count() / 2 {
        island(f, v, water, depth);
        if depth > 0 && depth < r.count() / 2 {
            island(f, v, water, r.count() - depth);
        }
    }
    if v.story >= IGNITION {
        ignite(f, v);
    }
    if v.pan > 0.3 && v.story >= 0.6 {
        rescue(f, v);
    }
    water.rings(f);
}

fn island(f: &mut Frame, v: &View, water: &sea::Sea, i: usize) {
    let r = v.ring;
    let (x, y) = r.node(i);
    let dark = i == 1 && v.story < IGNITION;
    let rows = match i {
        0 => MILL,
        1 if dark => DORMANT,
        1 => ARCH,
        2 if r.small => COTTAGE,
        2 => BEACON,
        3 if r.small => PIER,
        3 => FORT,
        4 => COTTAGE,
        _ => PIER,
    };
    let cell = r.size;
    let width = rows.iter().map(|row| row.len()).max().unwrap_or_default() as i32 * cell;
    let left = x - (width / (cell * 2)) * cell;
    if left + width <= 0 || left >= f.w() {
        return;
    }
    let height = rows.len() as i32 * cell;
    let look = blocks::Look {
        time: v.time,
        lit: !dark,
        ..blocks::Look::default()
    };
    blocks::build(f, rows, left, y, cell, &look);
    blocks::cast_with(f, rows, left, y, cell, &look);
    water.reflect(
        f,
        Rect::new(left, y - height, width, height),
        sky::NIGHT,
        v.time,
    );
    if !dark {
        let color = if i == 1 { SKY_9 } else { GOLD_2 };
        let light = if i == 0 {
            left + cell * 2 + cell / 2
        } else if rows == PIER {
            left + cell * 4 + cell / 2
        } else {
            x + cell / 2
        };
        sea::shine(
            f,
            light,
            y,
            (cell / 2 - 1).max(1),
            height / 2,
            color,
            v.time,
        );
    }
}

fn lanes(f: &mut Frame, v: &View) {
    let r = v.ring;
    let join = ramp(v.story, IGNITION, IGNITION + 0.014);
    for i in 0..r.count() {
        let [a, b, c, d] = r.trace(i);
        let length = (d.0 - a.0).abs() + (d.1 - a.1).abs();
        let mut walked = 0;
        let traffic = (v.time * 0.23 + i as f32 * 0.38).rem_euclid(1.7);
        let boat = mix(0, length, traffic);
        for ((x, y), (xx, yy)) in [(a, b), (b, c), (c, d)] {
            let dx = (xx - x).signum();
            let dy = (yy - y).signum();
            let len = (xx - x).abs() + (yy - y).abs();
            for step in 0..len {
                let px = x + step * dx;
                let py = y + step * dy;
                let t = walked as f32 / length as f32;
                let connected = match i {
                    0 => 1. - t <= join,
                    1 => t < join,
                    _ => true,
                };
                if py > v.horizon && connected {
                    let pulse = (walked as f32 - v.time * 15.).rem_euclid(38.);
                    let ink = if pulse < 7. { SKY_9 } else { SKY_8 };
                    f.set(px + dy.abs(), py + dx.abs(), BLUE_13);
                    f.set(px, py, ink | GLOW);
                    if step == 0 {
                        f.rect(px - 1, py - 1, 3, 3, BLUE_18);
                        f.set(px, py, SKY_10 | GLOW);
                    }
                    if py >= v.horizon + 6 && walked == boat && (0.12..0.88).contains(&traffic) {
                        ferry(f, v, px, py);
                    }
                }
                walked += 1;
            }
        }
    }
}

fn ferry(f: &mut Frame, v: &View, x: i32, y: i32) {
    // At a distance each cabin is a tiny bar of light over a dark keel.
    let wide = v.ring.size == 8;
    let half = if wide { 5 } else { 3 };
    f.rect(x - half, y - 2, 2 * half + 1, 2, BLUE_14);
    f.rect(x - half, y - 2, 2 * half + 1, 1, TEAL_3 | GLOW);
    f.rect(x - half + 1, y - 1, 2 * half - 1, 1, SKY_5);
    f.rect(x - 1, y - 4, 3, 2, WHITE_3 | GLOW);
    if wide {
        f.rect(x - 2, y - 5, 5, 3, SKY_10 | GLOW);
        f.rect(x - 3, y - 6, 7, 1, BLUE_15);
        f.set(x, y - 4, BLUE_17);
    }
    f.lamp(x, y, 10, 165);
    sea::shine(f, x, y + 1, 1, 8, SKY_9, v.time);
}

fn ignite(f: &mut Frame, v: &View) {
    let (x, y) = v.ring.target();
    let age = span(v.story, IGNITION, IGNITION + 0.026);
    if age >= 1. {
        return;
    }
    f.lamp(x, y - 8, 43, mix(245, 0, age) as u8);
    fx::ring(f, x, y, 36, age, TEAL_3 | GLOW);
    let mut rng = Rng::new(781);
    for _ in 0..24 {
        let a = rng.unit() * TAU;
        let distance = (1. - (1. - age).powi(2)) * rng.range(13, 32) as f32;
        let dx = (a.sin() * distance) as i32;
        let dy = (a.cos() * distance * 0.69 + age * age * 15.) as i32;
        if rng.unit() > age * age {
            f.set(x + dx, y - 12 + dy, GOLD_3 | GLOW);
            f.set(x + dx, y - 13 + dy, ORANGE_3 | GLOW);
        }
    }
}

fn rescue(f: &mut Frame, v: &View) {
    let r = v.ring;
    // Even on the four-island layout the call comes from a neighbour,
    // leaving the newly opened gateway shining steadily.
    let (x, y) = r.node(if r.small { 0 } else { 2 });
    // The last part of the automatic fourteen-second visit catches
    // the approach and the answering heart. A held wide view repeats.
    let phase = (v.time / 8.4).fract();
    let cross = ramp(phase, 0.14, 0.59) - ramp(phase, 0.78, 1.);
    let dest = if r.small {
        (x + 11, y + 8)
    } else {
        (x - 4 * r.size - 4, y + 3)
    };
    // Keep the boat outside the fort, then turn into the waiting quay.
    let bx = mix(
        r.x - r.rx + if r.small { 22 } else { 6 * r.size },
        dest.0,
        span(cross, 0., 0.81),
    );
    let lane = if r.small {
        r.y - 4
    } else {
        (r.node(3).1 - 7 * r.size - 4).min(r.y - 4)
    };
    let by = mix(lane, dest.1, span(cross, 0.81, 1.));
    let x = x - r.size / 2;
    let signal_y = y - if r.small { 27 } else { 6 * r.size + 7 };
    if phase < 0.58 && wave(v.time + 0.2, 0.84) > -0.5 {
        let window = y - if r.small { 3 * r.size } else { 5 * r.size };
        let inner = r.size - 2;
        f.rect(x - inner / 2, window + 1, inner, inner, RED_7 | GLOW);
        f.rect(x - inner / 2, window + 1, inner, 1, WOOD_5 | GLOW);
        f.lamp(x, window + r.size / 2, 2 * r.size, 205);
        sea::shine(f, x, y, 1, r.size * 2, PINK_7, v.time);
        f.rect(x - 3, signal_y - 3, 7, 7, RED_7 | GLOW);
        f.rect(x, signal_y - 2, 1, 3, WHITE_2);
        f.set(x, signal_y + 2, WHITE_2);
        f.lamp(x, signal_y, 13, 170);
    }
    if (0.59..0.8).contains(&phase) {
        let top = (signal_y - mix(0, 11, span(phase, 0.59, 0.8))).max(2);
        for (dy, width) in [5, 7, 7, 5, 3, 1].into_iter().enumerate() {
            f.rect(x - width / 2, top + dy as i32, width, 1, PINK_7 | GLOW);
        }
        f.set(x, top, INDIGO_6);
        f.set(x - 2, top + 1, WHITE_2);
        f.lamp(x, top, 11, 145);
    }
    let by = by + wave(v.time, 1.9).round() as i32;
    let back = phase > 0.78;
    let (launch, lantern_x, lantern_y) = if r.size == 8 {
        (&art::LAUNCH, 8, 12)
    } else {
        (&art::LAUNCH_SMALL, 5, 8)
    };
    let dir = if back { -1 } else { 1 };
    let stern = bx - dir * launch.w() / 2;
    if (0.01..0.98).contains(&cross) {
        for j in 0..4 {
            let shift = (v.time * 12. + j as f32 * 4.).rem_euclid(16.) as i32;
            let xx = stern - dir * shift;
            f.rect(
                xx,
                by + 1 + j % 3,
                4 - shift / 5,
                1,
                if shift < 5 { SKY_10 } else { BLUE_17 },
            );
        }
    }
    let lamp = bx + dir * lantern_x;
    f.rect(bx - launch.w() / 2, by + 1, launch.w(), 1, SKY_8);
    sea::shine(f, lamp, by + 2, 1, (r.ry / 3).clamp(5, 15), GOLD_2, v.time);
    f.draw_with(
        launch,
        bx,
        by,
        &How {
            flip: back,
            ..How::default()
        },
    );
    f.lamp(lamp, by - lantern_y, 15, 215);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Input, scenes::tern::Gallery};

    #[test]
    fn the_circuit_closes_at_right_angles_and_stays_in_the_water() {
        for (w, h) in [
            (110, 80),
            (130, 110),
            (200, 150),
            (400, 190),
            (480, 80),
            (480, 270),
        ] {
            let mut frame = Frame::new(w, h);
            for at in [0.5, 0.64, 0.7, 0.74, 0.76, 0.92, 1.] {
                let v = Gallery::default().view(
                    &Input {
                        at,
                        time: 4.,
                        ..Input::default()
                    },
                    w,
                    h,
                );
                let r = v.ring;
                for i in 0..r.count() {
                    let points = r.trace(i);
                    assert_eq!(points[0], r.node(i));
                    assert_eq!(points[3], r.node((i + 1) % r.count()));
                    for [(x, y), (xx, yy)] in points.array_windows() {
                        assert!(x == xx || y == yy);
                    }
                }
                frame.clear(0);
                lanes(&mut frame, &v);
                for y in 0..v.horizon {
                    assert!(
                        frame.row(y).iter().all(|&p| p == 0),
                        "{w}x{h} at {at}, row {y}"
                    );
                }
            }
        }
    }
}
