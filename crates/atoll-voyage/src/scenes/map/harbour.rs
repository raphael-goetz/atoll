//! Distant lamps sit on four-pixel tiles. The water mirrors the same
//! silhouettes as the camera sees, including their dark undersides.

use super::Layout;
use crate::{
    art::map::LAYER_GALAXY,
    world::{
        blocks::{self, Look},
        sea::{self, Sea},
        sky,
    },
};
use atoll_tide::{Frame, GLOW, Rng, ease::wave, ink::*};

const BEACON: &[&str] = &[
    "     rr    ",
    "    lool   ",
    "    _uu_   ",
    "     ww  L ",
    " Lrr uu LL ",
    " Lpo ww  l ",
    "ggggggggggg",
];
const HAMLET: &[&str] = &["   r   L  ", "  rrr LLL ", " Lpop  l  ", "gggggggggg"];

pub(super) fn night(f: &mut Frame, sea: &Sea, l: &Layout) {
    let (w, h) = (f.w(), f.h());
    let t = l.time;
    let horizon = h * 59 / 100;
    f.clear(BLUE_2);
    f.rect(0, horizon - 12, w, 12, BLUE_3);
    let gx = if l.wide {
        0
    } else if l.compact {
        -89
    } else {
        -66
    };
    f.draw(&LAYER_GALAXY, gx, 0);
    let mut rng = Rng::new(570);
    for i in 0..(w * h / 1050) {
        let x = rng.range(0, w);
        let y = rng.range(0, horizon);
        let strength = wave(t + i as f32, 3.3 + rng.unit() * 5.);
        let ink = if strength > 0.83 {
            WHITE_1
        } else if strength > 0.1 {
            VIOLET_17
        } else {
            INDIGO_11
        };
        f.set(x, y, ink | GLOW);
    }
    for (x, y, delay) in [(55, 17, 0.), (94, 11, 1.3), (21, 54, 2.1)] {
        let x = x + gx;
        if wave(t + delay, 5.1) > 0.7 {
            f.rect(x - 2, y, 5, 1, WOOD_7 | GLOW);
            f.rect(x, y - 2, 1, 5, WHITE_3 | GLOW);
        }
        f.lamp(x, y, 9, (85. + 70. * wave(t + delay, 5.1)) as u8);
    }
    let radius = if l.wide {
        11
    } else if l.compact {
        5
    } else {
        8
    };
    let moon_x = w - if l.compact { 12 } else { radius * 3 };
    sky::moon(f, moon_x, radius * 3, radius);
    if !l.compact {
        let (bank, offset) = if l.wide && h >= 185 {
            (2, 88)
        } else if l.wide {
            (1, 34)
        } else {
            (0, 10)
        };
        sky::cloud(
            f,
            w + offset + (wave(t, 23.) * 4.) as i32,
            horizon - 6,
            bank,
            sky::NIGHT,
            false,
        );
    }
    if l.wide {
        sky::cloud(
            f,
            15 + (wave(t, 18.) * 3.) as i32,
            horizon - 7,
            1,
            sky::NIGHT,
            true,
        );
        let look = Look {
            time: t,
            ..Look::default()
        };
        blocks::build(f, BEACON, w / 8 - 22, horizon, 4, &look);
        blocks::build(f, HAMLET, moon_x - 20, horizon, 4, &look);
        blocks::cast(f, BEACON, w / 8 - 22, horizon, 4);
        blocks::cast(f, HAMLET, moon_x - 20, horizon, 4);
    }
    sea.draw(f, horizon, sky::NIGHT, t);
    if l.wide {
        sea::shine(f, w / 8 + 2, horizon, 3, 32, GOLD_2, t);
        sea::shine(f, moon_x - 6, horizon, 3, 36, GOLD_2, t);
    } else {
        sea::shine(
            f,
            moon_x,
            horizon,
            if l.compact { 1 } else { 2 },
            h / 5,
            WHITE_1,
            t,
        );
    }
}
