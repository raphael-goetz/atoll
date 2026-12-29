use atoll_tide::{Frame, GLOW, Rect, Rng, ease::wave, ink::*};

use super::Layout;
use crate::{
    art::map::*,
    world::{
        sea::{self, Sea},
        sky,
    },
};

pub(super) fn night(f: &mut Frame, sea: &Sea, l: &Layout) {
    let (w, h) = (f.w(), f.h());
    let t = l.time;
    let horizon = h * 51 / 100 + (l.flight * h as f32 * 0.26) as i32;
    f.clear(BLUE_2);
    f.rect(0, horizon - 16, w, 16, BLUE_3);
    let galaxy_x = if l.compact { -104 } else { -6 };
    let galaxy_y = if l.compact { -9 } else { -2 };
    f.draw(&LAYER_GALAXY, galaxy_x, galaxy_y);
    let mut random = Rng::new(57);
    for i in 0..(w * h / 1320) {
        let x = random.range(0, w);
        let y = random.range(0, horizon);
        if (x - w / 2).abs() < w * 28 / 100 && y < h * 29 / 100 {
            continue;
        }
        let strength = wave(t + i as f32, 3.3 + random.unit() * 5.);
        let ink = if strength > 0.83 {
            WHITE_1
        } else if strength > 0.1 {
            VIOLET_17
        } else {
            INDIGO_11
        };
        f.set(x, y, ink | GLOW);
        if strength > 0.95 && i % 5 == 0 {
            sparkle(f, x, y);
        }
    }
    for (x, y, delay) in [(85, 29, 0.), (149, 16, 1.3), (28, 83, 2.1), (197, 19, 3.8)] {
        let x = x + galaxy_x;
        let y = y + galaxy_y;
        if wave(t + delay, 5.1) > 0.72 {
            sparkle(f, x, y);
        }
        f.lamp(x, y, 9, (85. + 70. * wave(t + delay, 5.1)) as u8);
    }
    let moon_x = w - if l.compact { 17 } else { 38 };
    let moon_y = if l.compact { 30 } else { h / 9 };
    sky::moon(f, moon_x, moon_y, if l.compact { 7 } else { 11 });
    f.draw(&CLOUDLET, 53 + (wave(t, 18.) * 4.) as i32, horizon - 11);
    f.draw(&CLOUD, w - 69 + (wave(t, 23.) * 6.) as i32, horizon - 10);

    // Distant arc, behind the two near islands and their longer reflections.
    for (percent, offset) in [(21, 4), (30, 2), (39, 0), (58, 0), (68, 1), (81, 4)] {
        let x = w * percent / 100;
        f.draw(&ISLE, x, horizon - offset);
    }
    sea.band(f, horizon, (l.table + 30).min(h), sky::NIGHT, t);
    for (x, y, sprite, window) in [
        (w * 26 / 100, horizon + 6, &HAMLET, -6),
        (w * 81 / 100, horizon + 8, &CASTLE, 0),
        (w * 96 / 100, horizon + 12, &HAMLET, 6),
        (w * 12 / 100, horizon + 18, &BEACON, 6),
    ] {
        f.draw(sprite, x, y);
        let water = y + 1;
        sea.reflect(
            f,
            Rect::new(
                x - sprite.w() / 2,
                water - sprite.h(),
                sprite.w(),
                sprite.h(),
            ),
            sky::NIGHT,
            t,
        );
        sea::shine(f, x + window, water, 3, 32, GOLD_2, t);
        f.lamp(x + window, y - 7, 10, 160);
    }
    sea::shine(f, moon_x, horizon + 6, 3, 35, WHITE_1, t);
}

pub(super) fn sparkle(f: &mut Frame, x: i32, y: i32) {
    f.line(x, y - 2, x, y + 2, WOOD_7 | GLOW);
    f.line(x - 2, y, x + 2, y, WOOD_7 | GLOW);
    f.set(x, y, WHITE_3 | GLOW);
}
