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
    if !v.arena() {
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
    let depth = if v.panorama() {
        (v.h - 40 - (y + 8)).clamp(0, 27)
    } else {
        27
    };
    lagoon::mirror(f, v, (x, y + 8), 64, depth.min(23));
    lagoon::shine(
        f,
        v,
        (x, y + 8),
        4,
        (depth as f32 * lit) as i32,
        Light::Lamp,
    );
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
    if !v.wide() && !v.channel() && !v.closing() {
        return;
    }
    let (x, y) = v.yard;
    let lights = span(v.open, 0.61, 0.93);
    yard::draw(f, v, lights);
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
