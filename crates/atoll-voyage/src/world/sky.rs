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

/// Only the bands of sky. The light spreads farther up the sky near the
/// sun. Dither the joins, keeping the large fields between them quiet.
pub fn gradient(frame: &mut Frame, horizon: i32, day: f32) {
    let sky = air(day);
    let w = frame.w().max(1);
    let source = if (0.65..=3.0).contains(&day) {
        w * 4 / 5
    } else {
        w / 8
    };
    for y in 0..horizon.min(frame.h()) {
        let band = (11 * 256 * y / horizon).min(11 * 256 - 1);
        let i = (band >> 8) as usize;
        let blend = band & 255;
        let row = frame.row(y);
        if sky[i] == sky[i + 1] || blend < 8 {
            row.fill(sky[i]);
        } else if blend > 248 {
            row.fill(sky[i + 1]);
        } else {
            for (k, strip) in row.chunks_mut(8).enumerate() {
                let distance = (k as i32 * 8 - source).abs() * 128 / w;
                let coverage = (blend - 12 - distance) / 8;
                if coverage <= 0 {
                    strip.fill(sky[i]);
                } else if coverage >= 16 {
                    strip.fill(sky[i + 1]);
                } else {
                    for (x, pixel) in strip.iter_mut().enumerate() {
                        *pixel = sky[i + usize::from(bayer(x as i32, y) < coverage as u8)];
                    }
                }
            }
        }
    }
}

/// A fixed star field with independent periods, and an occasional falling star.
pub fn stars(frame: &mut Frame, horizon: i32, day: f32, time: f32) {
    let night = (1.0 - (day - NIGHT).abs() * 0.47).clamp(0.0, 1.0);
    let mut rng = Rng::new(0x13c5);
    for _ in 0..(frame.w() * horizon / 1650).max(0) {
        let x = rng.range(0, frame.w());
        let y = rng.range(0, horizon * 3 / 4);
        let phase = rng.unit() * std::f32::consts::TAU;
        let rate = 0.6 + rng.unit() * 1.8;
        let weight = rng.unit();
        if weight > night * night + 0.045 || day > FIRST + 0.65 {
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
        frame.set(x, y, color);
        if light > 0.92 {
            frame.rect(x - 1, y, 3, 1, VIOLET_17);
            frame.rect(x, y - 1, 1, 3, VIOLET_19);
            frame.set(x, y, color);
        }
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
    let small = w < 320 || horizon < 110;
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

/// A low sun with bands of hot air. Paint the water over its lower edge.
pub fn sun(frame: &mut Frame, x: i32, y: i32, radius: i32) {
    let r = radius.max(1);
    frame.lamp(x, y, r * 5, 245);
    frame.disc(x, y, r, WOOD_8 | GLOW);
    frame.disc(x, y + 1, r - 1, GOLD_3 | GLOW);
    for (dy, offset, width) in [(-3, -9, 15), (0, -6, 14), (3, -4, 17)] {
        frame.rect(
            x + offset * r / 6,
            y + dy * r / 9,
            width * r / 6,
            1,
            WOOD_8 | GLOW,
        );
    }
}

/// A full moon with a soft corona and a few clustered lunar seas.
pub fn moon(frame: &mut Frame, x: i32, y: i32, radius: i32) {
    let r = radius.max(1);
    frame.lamp(x, y, r * 3, 184);
    frame.disc(x, y, r, WOOD_7 | GLOW);
    frame.disc(x, y, r - 1, GOLD_3 | GLOW);
    if r >= 6 {
        for (u, v, size) in [
            (-6, -2, 3),
            (-4, -5, 2),
            (-4, 0, 2),
            (3, -4, 2),
            (5, -2, 2),
            (6, 1, 1),
            (-1, 5, 2),
            (-4, 4, 1),
        ] {
            frame.disc(x + u * r / 10, y + v * r / 10, size * r / 12, WOOD_8 | GLOW);
        }
        frame.rect(x - r / 4, y - r + 1, r / 2, 1, WHITE_2 | GLOW);
    }
}

pub(super) fn air(day: f32) -> [Ink; 12] {
    colors(&AIR, day)
}

pub(super) fn cloud_inks(day: f32) -> [Ink; 5] {
    colors(&CLOUDS, day)
}
