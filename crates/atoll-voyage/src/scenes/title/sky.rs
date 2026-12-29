//! Cumulus in three planes. The upper faces catch the last apricot light.
use super::camera::View;
use crate::world::sky;
use atoll_tide::{
    Frame, GLOW,
    ease::{span, wave},
    ink::*,
};

// Each letter is one eight-pixel block. The sun is down to the left: a shelf
// stays bright where it projects beyond the shadow of the layer above it.
const CROWN: &[&str] = &[
    "                       YYOORR",
    "                    YYOOORRRSSS",
    "                    YORRRSSSSPPP    RSSS",
    "            YOOORR  YOOORSSPPPPPPRRSSSPPP",
    "          YYOORRSSYYOORRSSSSPPPPSSSPPPMMMPPP",
    "          YORRSSSSRRSSSSPPPPPMMPPPPMMMMMMMMM",
    "      YYOOOORRSSSSSSSPPPPPMMMMMMPMMMMMMMMMMM",
    "   YYOOORRRSSSSSPPPPPPPMMMMMMMMMMMMMMMMMMMMM",
    "YOOORRSSSSPPPPPPPPMMMMMMMMMMMMMMMMMMMMMMMMMM",
];
const SHELF: &[&str] = &[
    "                        YOOOR",
    "                   YYOOOORRRSSS     OORR",
    "             YOOO  YORRRRSSSSPPPPPPRRSSSPP",
    "       YOORRROORRRRRSSSSPPPPPMMMPSSPPPPMMMM",
    "    YOOORRSSSSSSSSPPPPPPPPMMMPPPPPMMMMMMMMM",
    " YORRRRSSSSSSPPPPP      PPPPPPPPPMM",
    "RRRSS       SS",
];
const FRONT: &[&str] = &[
    "                 ORRR      RRRSS",
    "              OORRSSSSSRRRRSSSPPPPP",
    "        RRRRRRRSSSSPPPPSSSPPPPPMMPPPPP",
    "  RRRSSSSSSSSSSPPP   PPPPPPMM",
    "SSSS      SSS",
];

// On a small card the crest still needs a sunlit side and a storm side.
// Cropping the long bank would leave just its flat skirt.
const CREST: &[&str] = &[
    "         YOOR",
    "       YOORRSS",
    "    YOOORRSSPPPP",
    "  YOORSSSPPPMMMPPP",
    "ORRRSSPPPMMMMMMM",
];
const ROLL: &[&str] = &[
    "         ORR     RS",
    "      OORSSSPRRRSSPP",
    "  ORRSSPPPPPPPMPPMMM",
    "RSSSPPP   PPP",
];

pub(super) fn draw(f: &mut Frame, v: &View) {
    let (w, h) = (v.w, v.horizon);
    let day = if v.dawn { sky::DAWN } else { sky::DUSK };
    sky::gradient(f, h, day);
    sky::stars(f, h, day, v.t);
    if v.dawn {
        rays(f, v);
    } else {
        glints(f, v);
    }
    let distance = v.drift.0 / 5 + (wave(v.t, 63.) * 7.) as i32;
    let base = h * 4 / 5;
    let radius = if w < 176 || h < 60 {
        6
    } else if w < 320 || (v.panorama() && w < 420) {
        8
    } else {
        11
    };
    let sun_y = h - radius * 2;
    let wisp = if v.closing() { v.gate.0 } else { w / 3 };
    sky::cloud(f, wisp + distance, base + 4, 0, day, false);
    if v.dawn {
        sky::cloud(
            f,
            w - 34 + distance,
            base - 3,
            usize::from(v.wide()),
            day,
            true,
        );
    } else if h < 67 || w < 260 {
        let bottom = (h - 9).min(h * 4 / 5 + 3);
        let x = w - w / 5 - 80;
        bank(f, CREST, x + distance, bottom);
        bank(f, ROLL, x - 8 + (wave(v.t, 43.) * 7.) as i32, bottom + 9);
    } else {
        let x = w * 79 / 100 - 208;
        let base = base.max(82).min(h - 5);
        let drift = (wave(v.t, 48.) * 10.) as i32 + v.drift.0 / 4;
        if h >= 86 {
            bank(f, CROWN, x + distance, base - 4);
            bank(f, SHELF, x - 36 + drift, base + 3);
        } else {
            bank(f, CREST, x + 124 + distance, base - 14);
            bank(f, SHELF, x - 8 + drift, base + 3);
        }
        bank(f, FRONT, x + 32 + (wave(v.t, 31.) * 9.) as i32, base + 5);
    }
    sky::sun(f, v.sun, sun_y, radius);
    // A long thin streamer crosses the lower edge of the sun.
    let x = v.sun - 2 * radius + (wave(v.t, 29.3) * 6.) as i32;
    f.rect(
        x,
        sun_y + radius - 3,
        radius * 2,
        2,
        if v.dawn { WOOD_8 } else { WOOD_5 },
    );
    f.rect(
        x + radius,
        sun_y + radius + 2,
        radius * 3,
        1,
        if v.dawn { GOLD_3 } else { WOOD_8 },
    );
}

fn bank(f: &mut Frame, rows: &[&str], left: i32, bottom: i32) {
    for (j, row) in rows.iter().rev().enumerate() {
        let y = bottom - (j as i32 + 1) * 8;
        for (i, c) in row.bytes().enumerate() {
            let (ink, rim) = match c {
                b'Y' => (WOOD_8, GOLD_3),
                b'O' => (WOOD_5, WOOD_8),
                b'R' => (RED_8, WOOD_5),
                b'S' => (PINK_7, RED_8),
                b'P' => (PINK_6, PINK_7),
                b'M' => (PINK_4, PINK_6),
                _ => continue,
            };
            let x = left + i as i32 * 8;
            f.rect(x, y, 8, 8, ink);
            let above = rows.len() - j - 1;
            if above == 0 || rows[above - 1].as_bytes().get(i).is_none_or(|&b| b == b' ') {
                f.rect(x, y, 8, 1, rim | GLOW);
            }
            if i == 0 || row.as_bytes()[i - 1] == b' ' {
                f.rect(x, y, 1, 8, rim | GLOW);
            }
        }
    }
}

fn glints(f: &mut Frame, v: &View) {
    for (i, (px, py)) in [(8, 19), (31, 12), (37, 38), (53, 18), (65, 9)]
        .into_iter()
        .enumerate()
    {
        if v.small() && i % 2 == 0 {
            continue;
        }
        let x = v.w * px / 100 + v.drift.0 / 6;
        let y = v.horizon * py / 100;
        let twinkle = wave(v.t + i as f32 * 2.7, 4.7 + i as f32 * 0.43);
        if twinkle > 0.82 {
            f.rect(x - 1, y, 3, 1, VIOLET_17);
            f.rect(x, y - 1, 1, 3, VIOLET_17);
        }
        f.set(
            x,
            y,
            if twinkle > 0.4 {
                WHITE_1 | GLOW
            } else {
                VIOLET_14
            },
        );
    }
}

fn rays(f: &mut Frame, v: &View) {
    let h = v.horizon;
    for (offset, width, reach) in [
        (-36, 18, 0.31),
        (-12, 6, 0.42),
        (3, 12, 0.32),
        (22, 18, 0.50),
    ] {
        let start = (h as f32 * reach) as i32;
        for y in start..h {
            let p = span(y as f32, start as f32, h as f32);
            let x = (y - start) / 3 * 4 + offset;
            let n = (width as f32 * (0.5 + p)) as i32;
            let strength = (p.min(1. - p) * 190.) as u8;
            for u in x.max(0)..(x + n).min(v.w) {
                if strength > 30 && v.w >= 170 {
                    let light = match f.get(u, y) {
                        VIOLET_19 => PINK_11,
                        PINK_11 => WOOD_7,
                        RED_10 => WOOD_7,
                        WOOD_7 => WOOD_6,
                        other => other,
                    };
                    f.set(u, y, light);
                }
                f.light(u, y, strength);
            }
        }
    }
}
