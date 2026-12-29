//! The same stonework at both ends of the crossing.
use super::{
    camera::View,
    lagoon::{self, Light},
    yard,
};
use crate::world::blocks::{self, Look};
use atoll_tide::{
    Frame, GLOW, Ink,
    ease::{span, wave},
    ink::*,
    ramp_swap,
};

use std::sync::LazyLock;

// The west face is shell-pink, the east face reflects the channel. The
// underlying shared bricks stay recognisable as the light changes.
const BRICKS: &[Ink] = &[
    VIOLET_6, VIOLET_11, VIOLET_17, WHITE_1, WHITE_2, BLUE_2, BLUE_7, BLUE_13, BLUE_18, SKY_10,
];
static WEST: LazyLock<[Ink; 256]> = LazyLock::new(|| {
    ramp_swap(
        BRICKS,
        &[
            VIOLET_8, PINK_9, RED_10, WOOD_7, WHITE_2, INDIGO_1, BLUE_9, BLUE_13, BLUE_17,
            VIOLET_19,
        ],
    )
});
static EAST: LazyLock<[Ink; 256]> = LazyLock::new(|| {
    ramp_swap(
        BRICKS,
        &[
            INDIGO_2, VIOLET_6, VIOLET_11, VIOLET_17, VIOLET_19, INDIGO_1, BLUE_2, BLUE_7, BLUE_9,
            BLUE_13,
        ],
    )
});
static DISTANT: LazyLock<[Ink; 256]> = LazyLock::new(|| {
    ramp_swap(
        &[
            INDIGO_3, VIOLET_5, VIOLET_9, VIOLET_15, VIOLET_19, VIOLET_17, BLUE_18, SKY_10, LEAF_7,
            WOOD_2,
        ],
        &[
            INDIGO_2, VIOLET_2, VIOLET_3, VIOLET_8, VIOLET_11, VIOLET_14, INDIGO_12, INDIGO_14,
            LEAF_6, VIOLET_2,
        ],
    )
});

const HEADLAND: &[&str] = &["gggggggggggggg", " mscbcmsbccsm "];
const LIGHTHOUSE: &[&str] = &[
    "    u",
    "   uuu",
    "  fGGGf",
    "  uuuuu",
    "   wow",
    "   uuu  qqqq",
    "   www  qPPq",
    "  uuEuu qPPq",
    "L*wwDww qPPq*L",
];

const CITADEL: &[&str] = &[
    "   v v     v v",
    "   vvv     vvv",
    "   vuv b b vuv",
    " v vovvvbvvvov v",
    " vvvuvvbobvvuvvv",
    " bbbvbbbobbbvbbb",
    "ggggggggggggggggg",
    " mbcmsbmbmcsbmbm",
];

pub(super) fn arena(f: &mut Frame, v: &View) {
    if v.small && v.w < 176 {
        return;
    }
    let (x, y) = v.castle;
    let lit = span(v.open, 0.52, 0.62);
    let look = Look {
        time: v.t,
        lit: lit > 0.5,
        swap: (!v.dawn).then_some(&DISTANT),
        ..Look::default()
    };
    blocks::build(f, CITADEL, x - 34, y + 8, 4, &look);
    blocks::cast_with(f, CITADEL, x - 34, y + 8, 4, &look);
    for u in [x - 16, x + 16] {
        f.rect(u - 7, y - 17, 14, 2, VIOLET_2);
        f.rect(u - 7, y - 18, 11, 1, if v.dawn { PINK_11 } else { PINK_9 });
        f.rect(u + 3, y - 15, 2, 15, VIOLET_2);
    }
    if lit > 0.5 {
        f.rect(x - 3, y - 7, 6, 7, ORANGE_3 | GLOW);
        f.rect(x - 2, y - 6, 4, 6, GOLD_2 | GLOW);
        f.rect(x - 2, y - 5, 2, 5, GOLD_3 | GLOW);
    }
    f.lamp(x, y - 3, 13, (lit * 202.) as u8);
    lagoon::mirror(f, v, (x, y + 8), 64, 23);
    lagoon::shine(f, v, (x, y + 8), 4, (27. * lit) as i32, Light::Lamp);
    for (dx, base, shade, rim) in [(-16, RED_4, RED_2, RED_8), (16, BLUE_15, BLUE_8, BLUE_19)] {
        let pole = x + dx;
        f.rect(pole, y - 34, 1, 14, PINK_1);
        f.rect(pole - 1, y - 36, 3, 2, GOLD_2 | GLOW);
        for i in 0..4 {
            let gust = wave(v.t - i as f32 * 0.19 + dx as f32, 1.58);
            let top = y - 34 + (gust * i as f32 * 0.59).round() as i32 + i / 2;
            let u = pole + 1 + i * 3;
            f.rect(
                u,
                top,
                3,
                if i == 3 { 3 } else { 6 },
                if gust > 0.52 { shade } else { base },
            );
            f.rect(u, top, 3, 1, rim);
        }
    }
}

pub(super) fn workshop(f: &mut Frame, v: &View) {
    if !v.wide {
        return;
    }
    let (x, y) = v.yard;
    let lights = span(v.open, 0.61, 0.93);
    yard::draw(f, v.t, x, y, v.dawn, lights);
    lagoon::mirror(f, v, (x, y + 16), 114, 42);
    let offsets = if v.dawn {
        [-48, -32, -8, 48]
    } else {
        [8, 24, 40, 48]
    };
    for (i, dx) in offsets.into_iter().enumerate() {
        let extent = span(lights, i as f32 * 0.25, i as f32 * 0.25 + 0.22);
        lagoon::shine(
            f,
            v,
            (x + dx, y + 16),
            4,
            ((19 + i * 4) as f32 * extent) as i32,
            Light::Lamp,
        );
    }
}

pub(super) fn lighthouse(f: &mut Frame, v: &View, answer: f32) {
    let (x, y) = v.gate;
    let s = v.block();
    let bottom = y + 2 * s;
    let lamp = span(v.open, 0.18, 0.32).max(answer);
    let energy = 0.62 + 0.38 * span(v.open, 0.30, 0.58);
    let (lx, ly) = v.beacon();
    let angle = v.t * 0.54;
    let turn = angle.cos();
    let flare = angle.sin().max(0.0).powi(10);
    if !v.dawn {
        let tilt = 0.11 * angle.sin();
        let direction = if turn > 0.0 {
            tilt
        } else {
            std::f32::consts::PI - tilt
        };
        let reach = (turn.abs() * s as f32 * 17.) as i32;
        f.beam(lx, ly, direction, 0.12, reach, (lamp * 210.) as u8);
        if lamp > 0.0 {
            shaft(f, v, reach, turn, tilt);
        }
    }
    let look = Look {
        time: v.t,
        lit: lamp > 0.5,
        ..Look::default()
    };
    let left = x - 7 * s;
    blocks::build(f, HEADLAND, left, bottom, s, &look);
    blocks::build(f, LIGHTHOUSE, left, y, s, &look);
    facets(f, v);
    blocks::cast_with(f, LIGHTHOUSE, left, y, s, &look);
    lantern(f, v, lamp, turn, flare.max(answer));
    let (gx, _) = v.portal();
    magic(f, v, energy);
    lagoon::mirror(f, v, (x, bottom), 13 * s, 6 * s);
    lagoon::shine(
        f,
        v,
        (lx + 1, bottom),
        s * 3 / 4,
        ((7. + 4. * answer) * s as f32 * lamp) as i32,
        Light::Lamp,
    );
    lagoon::shine(
        f,
        v,
        (gx, bottom),
        s,
        ((v.h - bottom) as f32 * energy * 0.89) as i32,
        Light::Gate,
    );
}

// The beam also illuminates mist suspended in the air. Colour only the sky,
// so the castle windows retain their original colours as the light passes.
fn shaft(f: &mut Frame, v: &View, reach: i32, turn: f32, tilt: f32) {
    let (x, y) = v.beacon();
    let side = if turn > 0. { 1 } else { -1 };
    for d in 0..reach {
        let u = x + d * side;
        let mid = y + (d as f32 * tilt).round() as i32;
        let half = (d / 12 + 1).min((reach - d) / 4);
        for j in -half..half {
            let ink = match f.get(u, mid + j) {
                INDIGO_6 => VIOLET_5,
                VIOLET_3 => VIOLET_7,
                VIOLET_5 => PINK_4,
                VIOLET_7 => PINK_6,
                PINK_4 => PINK_6,
                PINK_6 => PINK_7,
                PINK_7 => RED_8,
                RED_8 => WOOD_5,
                _ => continue,
            };
            f.set(u, mid + j, ink);
        }
    }
}

fn facets(f: &mut Frame, v: &View) {
    let (x, y) = v.beacon();
    let s = v.block();
    let top = v.gate.1 - 9 * s;
    for (row, width) in [1, 3, 0, 5, 3, 3, 3, 5, 5].into_iter().enumerate() {
        if width == 0 {
            continue;
        }
        let y = top + row as i32 * s;
        let l = x - width * s / 2;
        let r = l + width * s;
        for dy in 0..s {
            for dx in 0..s.min((r - l) / 2) {
                let a = f.get(l + dx, y + dy);
                let b = f.get(r - 1 - dx, y + dy);
                f.set(l + dx, y + dy, WEST[a as usize]);
                f.set(r - 1 - dx, y + dy, EAST[b as usize]);
            }
        }
        f.rect(
            l,
            y,
            1,
            s,
            if row == 4 || row == 6 || row == 8 {
                WOOD_7
            } else {
                VIOLET_17
            },
        );
        f.rect(r - 1, y, 1, s, INDIGO_2);
    }
    // Deep eaves, brass corners and one thin course of shadow over the door.
    let ledge = y + 3 * s / 2;
    f.rect(x - 5 * s / 2, ledge - 1, 5 * s, 2, INDIGO_2);
    f.rect(x - 3 * s / 2, ledge + 1, 3 * s, 1, VIOLET_6);
    for u in [x - 5 * s / 2, x + 5 * s / 2 - 2] {
        f.rect(u, y - s / 2, 2, s, INDIGO_2);
        f.rect(u, y - s / 2, 2, 2, GOLD_2);
    }
    f.rect(x - s / 2 - 1, v.gate.1 - s * 2 - 1, s + 2, 2, INDIGO_2);
    f.rect(x - s / 2 - 1, v.gate.1 - s * 2 - 1, s, 1, WOOD_5);
    // Luminous inlay continues through the stone and into the wet turf.
    let (gx, gy) = v.portal();
    for u in [gx - s - 1, gx + s] {
        f.rect(u, gy - 3 * s / 2, 1, 3 * s, SKY_8 | GLOW);
    }
    f.rect(gx - s, v.gate.1 - 3 * s - 1, 2 * s, 1, SKY_9 | GLOW);
    for u in [gx - 2 * s, gx + 2 * s - s / 2] {
        f.rect(u, v.gate.1 - 4 * s, s / 2, 2, WOOD_5);
        f.rect(u, v.gate.1 - s / 2, s / 2, 2, BLUE_17);
    }
}

fn lantern(f: &mut Frame, v: &View, lamp: f32, turn: f32, peak: f32) {
    let (x, y) = v.beacon();
    let s = v.block();
    let left = x - 3 * s / 2;
    let peak_y = y - 3 * s;
    f.rect(x - 1, peak_y, 2, s / 2, INDIGO_1);
    f.rect(x - 1, peak_y - 1, 2, 2, GOLD_3 | GLOW);
    f.rect(left - 2, y - s / 2 - 2, s * 3 + 4, 2, INDIGO_1);
    f.rect(left - 2, y - s / 2 - 2, 2 * s, 1, WOOD_5);
    f.rect(left - 2, y + s / 2, s * 3 + 4, 2, INDIGO_1);
    f.rect(
        left,
        y - s / 2,
        s * 3,
        s,
        if lamp > 0.0 {
            ORANGE_2 | GLOW
        } else {
            INDIGO_3
        },
    );
    if lamp > 0.0 {
        let glint = x + (turn * s as f32).round() as i32;
        f.rect(left + 1, y - s / 2 + 1, s * 3 - 2, s - 2, GOLD_2 | GLOW);
        f.rect(left + 1, y + s / 2 - 2, s * 3 - 2, 1, ORANGE_3 | GLOW);
        f.rect(glint - s / 4, y - s / 2, s / 2, s, WHITE_2 | GLOW);
        f.lamp(
            glint,
            y,
            (s as f32 * (2.5 + peak * 1.6)) as i32,
            (lamp * (177. + peak * 77.)) as u8,
        );
        if peak > 0.36 {
            let ray = (peak * s as f32 * 2.7) as i32;
            f.rect(x - ray, y, ray * 2, 1, GOLD_3 | GLOW);
            f.rect(x - 1, y - ray / 2, 2, ray, WHITE_2 | GLOW);
        }
    }
    for i in 0..4 {
        f.rect(
            left + i * s - 1,
            y - s / 2,
            if i == 0 || i == 3 { 2 } else { 1 },
            s,
            RED_1,
        );
    }
}

fn magic(f: &mut Frame, v: &View, energy: f32) {
    let (x, y) = v.portal();
    let s = v.block();
    let half = 3 * s / 2;
    let pulse = wave(v.t, 3.8);
    // One vortex winds through all six cells. Use square radii so the
    // corners of the portal, including the lowest row, carry the current.
    for dy in -half..half {
        let ny = (dy as f32 + 0.5) / half as f32;
        for dx in -s..s {
            let nx = (dx as f32 + 0.5) / s as f32;
            let distance = nx.abs().max(ny.abs());
            let phase = ny.atan2(nx) + distance * 12.0 + v.t * 2.7;
            let light = phase.sin() + 0.22 * pulse;
            let ink = if distance > energy * 1.1 {
                INDIGO_4
            } else if distance > energy * 1.1 - 0.09 || distance < 0.13 {
                SKY_10
            } else if light < -0.57 {
                SKY_6
            } else if light < 0.18 {
                SKY_9
            } else {
                TEAL_3
            };
            f.set(x + dx, y + dy, ink | GLOW);
        }
    }
    if energy > 0.0 {
        f.lamp(x, y, s * 3, (energy * (179. + 38. * pulse)) as u8);
        for i in 0..8 {
            let p = (v.t * 0.37 + i as f32 / 8.).fract();
            let u = (wave(v.t + i as f32 * 3.7, 5.1) * (s + 4) as f32) as i32;
            if p < energy * 0.85 {
                f.set(
                    x + u,
                    y + half - (p * (half * 3) as f32) as i32,
                    SKY_10 | GLOW,
                );
            }
        }
        let edge = s + (pulse * 2.) as i32;
        f.rect(x - edge, y + half, edge * 2, 1, SKY_9 | GLOW);
        f.rect(x - edge / 2, y + half + 1, edge, 1, TEAL_3 | GLOW);
    }
}
