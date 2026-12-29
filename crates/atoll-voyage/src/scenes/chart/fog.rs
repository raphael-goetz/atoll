//! The blank survey squares on the eastern fold keep the pencilled plans
//! hidden. A lantern exposes whole squares and leaves a fading trail.

use super::{Map, Point};
use crate::{Input, art::chart::*};
use atoll_tide::{
    Frame, GLOW, Ink, Sprite,
    ease::{smooth, span, wave},
    ink::*,
};

#[derive(Default)]
pub(super) struct Lantern {
    trail: [(Point, f32); 6],
    age: f32,
}

impl Lantern {
    pub(super) fn step(&mut self, input: &Input<'_>, active: bool) {
        self.age += input.dt;
        for (_, strength) in &mut self.trail {
            *strength = (*strength - input.dt * 1.65).max(0.0);
        }
        if active && let Some(p) = input.pointer {
            if self.age > 0.065 {
                self.age = 0.0;
                self.trail.rotate_right(1);
            }
            self.trail[0] = (p, 1.0);
        }
    }

    fn opening(&self, x: i32, y: i32, radius: i32) -> i32 {
        self.trail.iter().fold(-100, |best, &((px, py), strength)| {
            if strength == 0.0 {
                return best;
            }
            best.max((radius as f32 * strength) as i32 - (x - px).abs().max((y - py).abs()))
        })
    }
}

fn tint(c: Ink, day: f32) -> Ink {
    match c {
        WOOD_8 if day < 0.32 => VIOLET_19,
        WOOD_8 if day < 0.6 => PINK_11,
        PINK_10 if day < 0.5 => VIOLET_18,
        VIOLET_14 if day < 0.32 => INDIGO_11,
        _ => c,
    }
}

const PLANS: [&Sprite; 3] = [&SEALED, &CRANE, &BRIDGE];
const ETCHINGS: [&Sprite; 3] = [&GATE_PLAN, &CRANE_PLAN, &BRIDGE_PLAN];

/// The pulley and deck are painted into each plan. Sample the moving layer
/// inside the same revealed squares so the load can never show through fog.
struct Hoist {
    cargo: &'static Sprite,
    pulley: Point,
    top: i32,
}

impl Hoist {
    fn new(miniature: bool, t: f32) -> Self {
        let (cargo, pulley, travel) = if miniature {
            (&CARGO_PLAN, (20, 7), 3)
        } else {
            (&CARGO, (52, 15), 8)
        };
        // Ease the load onto the planks, hold, then wind it up for another run.
        let phase = t.rem_euclid(7.5);
        let down = smooth(span(phase, 0.6, 4.7)) - smooth(span(phase, 5.6, 7.5));
        let top = pulley.1 + (down * travel as f32).round() as i32;
        Self { cargo, pulley, top }
    }

    fn ink(&self, x: i32, y: i32) -> Ink {
        let (cx, cy) = self.pulley;
        if x == cx && (cy..self.top).contains(&y) {
            return VIOLET_19;
        }
        self.cargo
            .get(x - cx + (self.cargo.w() - 1) / 2, y - self.top)
    }
}

pub(super) fn draw(f: &mut Frame, map: Map, t: f32, at: f32, lamp: &Lantern, focus: &[f32; 9]) {
    let a = map.area;
    let size = if map.small { 4 } else { 6 };
    let dawn = smooth(span(at, 0.2, 0.8));
    let retreat = (smooth(span(at, 0.5, 0.9)) * a.w as f32 * 0.025) as i32;
    let left = map.camera(a.x + a.w * 4 / 5 + retreat, 0).0;
    let dyes: [Ink; 256] = std::array::from_fn(|i| tint(i as Ink, at));
    let sites = [6, 7, 8].map(|i| map.island(i));
    let pointer = lamp.trail.iter().any(|e| e.1 > 0.0);
    let far = focus[6..].iter().copied().fold(0.0_f32, f32::max);
    let margin = (smooth(far) * (a.w as f32 * 0.48 + 14.0)) as i32;
    let selected = focus[6..].iter().position(|&n| n == far && far > 0.0);
    let scale = if selected.is_some() && !map.small {
        2
    } else {
        1
    };
    // Three complete little drawings fit in the unrolled strip on the small
    // cards. The larger plans are reserved for a deliberate list selection.
    let miniature = map.small && selected.is_none();
    let hoist = Hoist::new(miniature, t);
    let beam = if miniature { 23 } else { 42 };
    for y in (0..f.h()).step_by(size as usize) {
        let v = (y - map.area.y - map.offset.1 / 4 + 29 + (wave(t, 12.7) * 5.0) as i32)
            .rem_euclid(MIST.h() * 2);
        let v = v.min(MIST.h() * 2 - 1 - v);
        let src = &MIST.pixels()[(v * MIST.w()) as usize..][..MIST.w() as usize];
        let first = src.iter().position(|&c| c != 0).unwrap_or(src.len()) as i32;
        let drift = (wave(t + y as f32 * 0.09, 9.0) * 3.0) as i32;
        // Sunlight runs farther along the face of each moving fold than
        // into the little shaded coves between them.
        let crest = (dawn * (3.4 + 2.2 * wave(t * 0.5 + y as f32 * 0.11, 6.7)))
            .round()
            .min(3.0) as i32;
        let start = left - margin + (first - 30) * a.w / 470 + drift;
        let i = selected.unwrap_or_else(|| {
            sites
                .iter()
                .position(|&(_, sy)| y < sy + a.h / 6)
                .unwrap_or(2)
        });
        let (mut cx, cy) = sites[i];
        let sprite = if miniature { ETCHINGS[i] } else { PLANS[i] };
        let reach = if pointer && selected.is_none() {
            lamp.opening(cx, y, beam).max(0)
        } else {
            0
        };
        if selected.is_none() {
            cx = cx.min(a.right() - sprite.w() / 2 - 2);
        }
        let start = (start - reach / 2).div_euclid(size) * size;
        f.rect(start - 3, y, 3, size, BLUE_5);
        let radius = (smooth(focus[i + 6]) * 49.0) as i32 * scale;
        for x in (start.max(0)..f.w()).step_by(size as usize) {
            let u = (first + x - start).rem_euclid(MIST.w() * 2);
            let u = u.min(MIST.w() * 2 - 1 - u);
            let ink = dyes[src[u as usize] as usize];
            // The first sun catches the raised western lip of each bank.
            let rim = crest - (x - start) / size;
            let paper = match rim {
                3.. => WOOD_8,
                2 => PINK_11,
                1 => PINK_10,
                _ if ink == 0 => VIOLET_17,
                _ => ink,
            };
            let (col, row) = (x / size, y / size);
            let grain = ((col * 61 + row * 31 + (col ^ row) * 11).rem_euclid(17) - 8) / 3;
            let cast = if pointer {
                lamp.opening(x + size / 2, y + size / 2, beam)
            } else {
                -100
            };
            let d = (x + size / 2 - cx)
                .abs()
                .max((y + size / 2 - cy).abs() + 6 * scale);
            let light = cast.max(if radius > 0 { radius - d } else { -100 }) + grain;
            if light >= 0 {
                let blue = match light {
                    0..=2 => VIOLET_14,
                    3..=6 => INDIGO_11,
                    7..=10 => INDIGO_7,
                    _ => INDIGO_2,
                };
                f.rect(x, y, size, size, blue);
                // Only the intersections of the drafting grid shine through
                // the exposed paper. Long rules obscure the thin ink lines.
                if light > 11 && x % (size * 3) == 0 && y % (size * 3) == 0 {
                    f.rect(x - 1, y, 3, 1, INDIGO_11);
                    f.rect(x, y - 1, 1, 3, INDIGO_11);
                }
                for j in 0..size {
                    for k in 0..size {
                        let sx = (x + k - cx).div_euclid(scale) + sprite.w() / 2;
                        let sy = (y + j - cy).div_euclid(scale) + sprite.h() / 2;
                        let load = if i == 1 { hoist.ink(sx, sy) } else { 0 };
                        let c = if load == 0 { sprite.get(sx, sy) } else { load };
                        if c != 0 {
                            f.set(x + k, y + j, c);
                        }
                    }
                }
            } else {
                let shadow = match paper {
                    WOOD_8 | PINK_11 | PINK_10 => VIOLET_18,
                    VIOLET_18 => VIOLET_17,
                    VIOLET_17 => INDIGO_14,
                    _ => VIOLET_14,
                };
                f.rect(
                    x,
                    y,
                    size,
                    size,
                    if light >= -3 { WOOD_8 | GLOW } else { paper },
                );
                if grain > 0 || light >= -5 {
                    f.rect(x, y + size - 1, size, 1, shadow);
                    f.rect(x + size - 1, y, 1, size, shadow);
                }
            }
        }
    }
    for (i, (cx, cy)) in sites.into_iter().enumerate() {
        let glow = focus[i + 6];
        if glow > 0.0 {
            let lx = cx + 36 * scale;
            let ly = cy - 25 * scale + wave(t, 3.8).round() as i32;
            f.lamp(cx + 14 * scale, cy - 5, 56 * scale, (glow * 175.0) as u8);
            f.lamp(lx, ly, 31, (glow * 240.0) as u8);
            if glow > 0.5 {
                f.draw(&LANTERN, lx, ly + 5);
            }
        } else if far == 0.0 && lamp.opening(cx, cy, beam) < -10 {
            mark(f, cx, cy, i, map.mini);
        }
    }
    if let ((x, y), 1.0) = lamp.trail[0] {
        f.lamp(x, y, 38, 235);
        // Lift the lantern above the hook as the pointer approaches the
        // downloads stamp. Otherwise the handle hides the arrow on the box.
        let (cx, cy) = sites[1];
        let d = (x - cx).abs().max((y - cy).abs()) as f32;
        let reach = if miniature { 22.0 } else { 42.0 };
        let lift = smooth(span(d, reach, reach * 0.5));
        let lx = (x + 5 + (lift * 9.0) as i32).min(a.right() - 6);
        let ly = y + 11 - (lift * reach) as i32;
        f.draw(&LANTERN, lx, ly);
    }
}

fn mark(f: &mut Frame, x: i32, y: i32, i: usize, mini: bool) {
    // Two impressions of a woodcut stamp. The displaced light edge keeps
    // the silhouettes legible on both sunlit and shaded patches of paper.
    let rows = match i {
        0 => [
            "  ####  ", " ##  ## ", " ##  ## ", "########", "###  ###", "###  ###", "########",
            " ###### ",
        ],
        1 => [
            "   ##   ", "   ##   ", "   ##   ", " ###### ", "  ####  ", "   ##   ", "#      #",
            "########",
        ],
        _ => [
            " #      ", " ###    ", " #  #   ", " #   ###", " #   #  ", "####### ", " #   #  ",
            " #      ",
        ],
    };
    let s = if mini { 1 } else { 2 };
    for (dy, ink) in [(1, VIOLET_19), (0, INDIGO_3)] {
        for (j, line) in rows.iter().enumerate() {
            for (k, c) in line.bytes().enumerate() {
                if c == b'#' {
                    f.rect(
                        x + (k as i32 - 4) * s,
                        y + (j as i32 - 4) * s + dy,
                        s,
                        s,
                        ink,
                    );
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_cables_reach_the_crate_and_stop_at_the_deck() {
        for (miniature, plan, deck) in [(true, &CRANE_PLAN, 19), (false, &CRANE, 49)] {
            let raised = Hoist::new(miniature, 0.0);
            let landed = Hoist::new(miniature, 5.0);
            let (x, y) = landed.pulley;
            assert!(raised.top < landed.top);
            assert_eq!(Hoist::new(miniature, 7.5).top, raised.top);
            assert_ne!(plan.get(x, deck), 0);
            assert_ne!(landed.ink(x, deck - 1), 0);
            assert_eq!(landed.ink(x, deck), 0);
            for tick in 0..=75 {
                let hoist = Hoist::new(miniature, tick as f32 * 0.1);
                assert!((raised.top..=landed.top).contains(&hoist.top));
                assert!((y..=hoist.top).all(|row| hoist.ink(x, row) != 0));
            }
        }
    }
}
