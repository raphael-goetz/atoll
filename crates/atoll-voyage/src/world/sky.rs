//! Paint the air down to (but excluding) the first water row.
//! Day runs from dusk through blue hour, night and first light to sunrise.
//! Place a sun or moon separately so it lines up with its reflection.
//!
//! ```
//! use atoll_voyage::world::sky;
//! let mut f = atoll_tide::Frame::new(480, 270);
//! sky::draw(&mut f, 144, sky::DUSK, 2.5);
//! sky::sun(&mut f, 35, 145, 13);
//! ```

use atoll_tide::{Frame, GLOW, How, Ink, Rng, bayer, ink::*};

use crate::art::world::{BILLOW, THUNDERHEAD, WISP};

/// Coral sunset.
pub const DUSK: f32 = 0.0;
/// Cobalt afterglow.
pub const BLUE: f32 = 1.0;
/// Deep night.
pub const NIGHT: f32 = 2.0;
/// The light before sunrise.
pub const FIRST: f32 = 3.0;
/// Peach sunrise.
pub const DAWN: f32 = 4.0;

// Repeated stops make broad quiet fields above, thin bands of light below.
const AIR: [[Ink; 12]; 5] = [
    [
        INDIGO_6, INDIGO_6, VIOLET_3, VIOLET_3, VIOLET_5, VIOLET_5, VIOLET_7, PINK_4, PINK_6,
        PINK_7, RED_8, RED_8,
    ],
    [
        BLUE_5, BLUE_5, BLUE_6, BLUE_6, BLUE_6, BLUE_10, BLUE_10, BLUE_12, BLUE_12, INDIGO_12,
        INDIGO_12, INDIGO_13,
    ],
    [
        BLUE_2, BLUE_3, BLUE_3, BLUE_3, BLUE_4, BLUE_4, BLUE_7, BLUE_7, BLUE_9, BLUE_9, INDIGO_9,
        INDIGO_12,
    ],
    [
        INDIGO_4, INDIGO_4, INDIGO_5, INDIGO_6, INDIGO_6, INDIGO_8, INDIGO_8, VIOLET_5, VIOLET_7,
        PINK_4, PINK_6, PINK_8,
    ],
    [
        VIOLET_17, VIOLET_17, VIOLET_19, VIOLET_19, VIOLET_19, PINK_11, PINK_11, PINK_11, RED_10,
        WOOD_7, WOOD_7, WOOD_8,
    ],
];

const CLOUDS: [[Ink; 5]; 5] = [
    [PINK_4, PINK_7, RED_8, WOOD_5, WOOD_8],
    [BLUE_12, INDIGO_12, INDIGO_13, VIOLET_15, MAGENTA_6],
    [INDIGO_9, INDIGO_10, VIOLET_9, VIOLET_13, MAGENTA_6],
    [VIOLET_5, VIOLET_7, PINK_6, RED_8, WOOD_5],
    [VIOLET_18, PINK_10, PINK_11, WOOD_7, GOLD_3],
];

/// Choose each stop once per frame. Keep the shadow and rim of a single
/// cloud on the same clock, including while the camera crosses a scene.
pub(super) fn colors<const N: usize>(ramp: &[[Ink; N]; 5], day: f32) -> [Ink; N] {
    let day = day.clamp(DUSK, DAWN);
    let from = day as usize;
    let to = (from + 1).min(4);
    let t = day.fract();
    std::array::from_fn(|i| {
        let a = ramp[from][i];
        let b = ramp[to][i];
        if t == 0.0 || a == b {
            return a;
        }
        let start = RGB[a as usize];
        let end = RGB[b as usize];
        let target: [i32; 3] = std::array::from_fn(|c| {
            (start[c] as f32 * (1.0 - t) + end[c] as f32 * t).round() as i32
        });
        let mut best = a;
        let mut distance = i32::MAX;
        for (index, rgb) in RGB.iter().enumerate().take(WHITE_3 as usize + 1).skip(1) {
            let d = (rgb[0] as i32 - target[0]).pow(2)
                + (rgb[1] as i32 - target[1]).pow(2)
                + (rgb[2] as i32 - target[2]).pow(2);
            if d < distance {
                best = index as Ink;
                distance = d;
            }
        }
        best
    })
}

/// Paint the gradient, stars and default cloud composition, in that order.
pub fn draw(frame: &mut Frame, horizon: i32, day: f32, time: f32) {
    gradient(frame, horizon, day);
    stars(frame, horizon, day, time);
    clouds(frame, horizon, day, time);
}

/// Flat bands with a few regular checker rows at each change of color.
pub fn gradient(frame: &mut Frame, horizon: i32, day: f32) {
    let sky = air(day);
    for y in 0..horizon.min(frame.h()) {
        let band = (11 * 256 * y / horizon).min(11 * 256 - 1);
        let i = (band >> 8) as usize;
        let blend = band & 255;
        let row = frame.row(y);
        if sky[i] == sky[i + 1] || blend < 83 {
            row.fill(sky[i]);
        } else if blend > 173 {
            row.fill(sky[i + 1]);
        } else {
            let coverage = if blend < 113 {
                4
            } else if blend < 143 {
                8
            } else {
                12
            };
            for (x, pixel) in row.iter_mut().enumerate() {
                *pixel = sky[i + usize::from(bayer(x as i32, y) < coverage)];
            }
        }
    }
}

/// A fixed star field with independent periods, and an occasional falling star.
pub fn stars(frame: &mut Frame, horizon: i32, day: f32, time: f32) {
    if horizon <= 4 || day > FIRST + 0.65 {
        return;
    }
    let night = (1.0 - (day - NIGHT).abs() * 0.47).clamp(0.0, 1.0);
    // Keep the first little constellation in every crop. It sits above the
    // left shoulder of the cloud even in the smallest framed scenes.
    let mut rng = Rng::new(452);
    for _ in 0..(frame.w() * horizon / 1650).max(10) {
        let x = rng.range(3, frame.w() - 3);
        let y = rng.range(3, horizon * 3 / 4);
        let phase = rng.unit() * std::f32::consts::TAU;
        let rate = 0.6 + rng.unit() * 1.8;
        let weight = rng.unit();
        if weight > night * night + 0.045 {
            continue;
        }
        let light = (time * rate + phase).sin() - weight * 0.7;
        let color = if light > 0.81 {
            WHITE_1 | GLOW
        } else if light > 0.0 {
            VIOLET_19 | GLOW
        } else {
            INDIGO_14
        };
        let size = if light > 0.76 { 2 } else { 1 };
        frame.rect(x, y, size, size, color);
    }
    let cycle = (time + 7.3) / 31.7;
    let p = cycle.fract() * 42.0;
    if night > 0.35 && (0.0..1.0).contains(&p) {
        let x = frame.w() * (3 + (cycle as i32 % 3)) / 6 - (p * 89.0) as i32;
        let y = horizon / 9 + (p * 35.0) as i32;
        let tail = (p * 100.0).min(24.0).min((1.0 - p) * 90.0) as i32;
        for i in 0..tail {
            let color = [WHITE_3, VIOLET_19, INDIGO_14, INDIGO_13][(4 * i / tail) as usize];
            frame.set(x + i, y - i * 2 / 5, color | GLOW);
        }
    }
}

/// Default billows, moving on three deep, slow tracks. The crown stays
/// composed at the right even if the visitor spends minutes here.
pub fn clouds(frame: &mut Frame, horizon: i32, day: f32, time: f32) {
    let w = frame.w();
    let drift = |period: f32, reach: f32| ((time / period).sin() * reach).round() as i32;
    let base = horizon * 4 / 5;
    let small = w < 320 || horizon < 106;
    if w < 166 || horizon < 54 {
        cloud(frame, w * 3 / 4 + drift(25., 11.), base, 0, day, false);
        slab(frame, w / 5 + drift(18., 9.), base - 9, 24, cloud_inks(day));
        return;
    }
    let x = if small { w * 4 / 5 } else { w - 134 };
    cloud(
        frame,
        x + drift(36.0, 27.0),
        base,
        if small { 1 } else { 2 },
        day,
        false,
    );
    cloud(
        frame,
        w - 18 + drift(23.0, 31.0),
        base + horizon / 13,
        if small { 0 } else { 1 },
        day,
        true,
    );
    cloud(
        frame,
        w / 3 + drift(17.0, 19.0),
        horizon * 9 / 10,
        0,
        day,
        false,
    );
    let colors = cloud_inks(day);
    slab(frame, w / 4 + drift(20., 15.), base - 13, 32, colors);
    if !small {
        slab(frame, w / 7 + drift(32., 12.), base + 3, 48, colors);
    }
}

fn slab(frame: &mut Frame, x: i32, y: i32, width: i32, colors: [Ink; 5]) {
    frame.rect(x - width / 2, y, width, 4, colors[1]);
    frame.rect(x - width / 2, y, width - 8, 1, colors[3] | GLOW);
    frame.rect(x - width / 2 + 8, y + 3, width - 8, 1, colors[0]);
}

/// A cloud centered on x, its lowest wisp at y. Size 0, 1 or 2 selects
/// the wisp, billow or great thunderhead. Flip mirrors the drawing.
pub fn cloud(frame: &mut Frame, x: i32, y: i32, size: usize, day: f32, flip: bool) {
    let sprite = match size {
        0 => &WISP,
        1 => &BILLOW,
        _ => &THUNDERHEAD,
    };
    let mut swap = [0; 256];
    for (source, target) in CLOUDS[0].into_iter().zip(colors(&CLOUDS, day)) {
        swap[source as usize] = if matches!(source, WOOD_5 | WOOD_8) {
            target | GLOW
        } else {
            target
        };
    }
    frame.draw_with(
        sprite,
        x,
        y,
        &How {
            flip,
            swap: Some(&swap),
            ..How::default()
        },
    );
}

/// A low square sun with two bands of glowing haze. Draw the water last.
pub fn sun(frame: &mut Frame, x: i32, y: i32, radius: i32) {
    let r = half_size(frame, radius);
    let warm = matches!(
        frame.get(x, y - r) & !GLOW,
        PINK_10 | PINK_11 | WOOD_7 | WOOD_8 | RED_10
    );
    let rings = if warm {
        [WOOD_7, WOOD_8]
    } else {
        [RED_8, WOOD_5]
    };
    corona(frame, x, y, r, rings);
    frame.rect(x - r, y - r, 2 * r, 2 * r, GOLD_3 | GLOW);
    frame.rect(x - r + 1, y - r + 1, 2 * r - 2, 2 * r - 2, WHITE_2 | GLOW);
    if r >= 6 {
        frame.rect(x - r, y + r - 3, 2 * r, 3, WOOD_8 | GLOW);
    }
}

/// A full square moon with a tiled lunar sea and a pale checker halo.
pub fn moon(frame: &mut Frame, x: i32, y: i32, radius: i32) {
    let r = half_size(frame, radius);
    corona(frame, x, y, r, [INDIGO_9, INDIGO_13]);
    frame.rect(x - r, y - r, 2 * r, 2 * r, GOLD_3 | GLOW);
    if r >= 6 {
        let q = (r / 4).max(1);
        for (u, v, size) in [
            (-3, -2, 2),
            (-2, 0, 1),
            (1, -3, 1),
            (2, -2, 1),
            (0, 1, 2),
            (-2, 2, 1),
        ] {
            frame.rect(x + u * q, y + v * q, size * q, size * q, WOOD_8 | GLOW);
        }
        frame.rect(x - r, y - r, 2 * r, 1, WHITE_2 | GLOW);
        frame.rect(x - r, y - r, 1, 2 * r, WHITE_2 | GLOW);
    }
}

fn half_size(frame: &Frame, radius: i32) -> i32 {
    if radius >= 12 && frame.w() >= 350 {
        radius.max(16)
    } else {
        radius.max(1)
    }
}

fn corona(f: &mut Frame, x: i32, y: i32, r: i32, colors: [Ink; 2]) {
    let edge = (r / 2).max(2);
    let reach = r + edge * 2;
    for v in (y - reach).max(0)..(y + reach).min(f.h()) {
        for u in (x - reach).max(0)..(x + reach).min(f.w()) {
            let d = (x - u).max(u - x + 1).max(y - v).max(v - y + 1);
            if d <= r {
                continue;
            }
            let inner = d <= r + edge;
            let density = if inner { 8 } else { 4 };
            if bayer(u, v) < density {
                f.set(u, v, colors[usize::from(inner)]);
            }
            f.light(u, v, if inner { 112 } else { 52 });
        }
    }
}

pub(super) fn air(day: f32) -> [Ink; 12] {
    colors(&AIR, day)
}

pub(super) fn cloud_inks(day: f32) -> [Ink; 5] {
    colors(&CLOUDS, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bands_repeat_in_checker_pairs_and_leave_the_sea_clear() {
        let mut frame = Frame::new(110, 80);
        for day in [DUSK, 0.5, BLUE, NIGHT, FIRST, DAWN] {
            frame.clear(0);
            gradient(&mut frame, 73, day);
            for y in 0..73 {
                let row = frame.row(y);
                assert!(!row.contains(&0));
                assert!(row.windows(3).all(|p| p[0] == p[2]));
            }
            assert!(frame.row(73).iter().all(|&ink| ink == 0));
        }
    }

    #[test]
    fn square_lights_have_two_fainter_halos() {
        for paint in [sun, moon] {
            let mut frame = Frame::new(400, 190);
            paint(&mut frame, 80, 60, 16);
            for y in 44..76 {
                assert!(frame.row(y)[64..96].iter().all(|ink| ink & GLOW != 0));
            }
            assert!(frame.light_at(60, 60) > frame.light_at(52, 60));
            assert!(frame.light_at(52, 60) > 0);
            assert_eq!(frame.light_at(47, 60), 0);
        }
    }
}
