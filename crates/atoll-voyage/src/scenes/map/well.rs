//! The cartographers' instrument. The moving points on the dial feed
//! the unfinished layer while its light spills onto the paving.

use atoll_tide::{
    Frame, GLOW, Ink, bayer,
    ease::{lerp, smooth, span, wave},
    ink::*,
    voxel::Renderer,
};

use super::Layout;

pub(super) fn spill(f: &mut Frame, l: &Layout, radius: i32, foot: i32) {
    // Relight the paving in its own perspective, retaining all mortar lines.
    let y0 = l.table + foot - 14;
    let r = radius + 43;
    for y in y0.max(0)..f.h() {
        let centre = l.x;
        let depth = y - y0;
        for x in (centre - r).max(0)..(centre + r).min(f.w()) {
            let dx = x - centre;
            let fall = (dx * dx + 2 * (depth - 13).pow(2)) as f32 / (r * r) as f32;
            let level = ((1. - fall) * 4.5 + f32::from(bayer(x, y)) / 32.) as i32;
            let stone = f.get(x, y);
            let ink = match stone {
                INDIGO_7 | INDIGO_8 | VIOLET_8 => [INDIGO_8, BLUE_12, BLUE_17, SKY_8, SKY_9],
                INDIGO_4 | INDIGO_5 => [INDIGO_5, BLUE_10, BLUE_13, BLUE_18, SKY_8],
                INDIGO_1 | INDIGO_3 | BLUE_1 => [stone, BLUE_4, BLUE_6, BLUE_10, BLUE_11],
                _ => continue,
            };
            if level > 0 {
                f.set(x, y, ink[level.min(4) as usize]);
            }
        }
    }
}

pub(super) fn dial(f: &mut Frame, l: &Layout, r: i32) {
    let (x, y) = (l.x, l.table);
    let sweep = (l.time * 16.) as i32;
    let scale = 10. / r as f32;
    for dy in -10_i32..=10 {
        for dx in -r..=r {
            let u = dx as f32 * scale;
            let distance = (u * u + (dy * dy) as f32).sqrt();
            if distance > 10. {
                continue;
            }
            let pulse = (distance * 5. - l.time * 13.).rem_euclid(16.);
            let mut ink = match (distance * 10.) as i32 {
                96.. => SKY_10,
                89.. => BLUE_16,
                81.. => SKY_9,
                76.. => SKY_4,
                0..=17 => WHITE_3,
                _ if pulse < 3. => SKY_10,
                _ if pulse < 8. => SKY_9,
                _ => SKY_6,
            };
            // Long compass needles cross the expanding rings.
            if (dy == 0 && u.abs() < 6.8) || (dx.abs() < 3 && dy.abs() < 7) {
                ink = if dx.abs() < 14 && dy.abs() < 2 {
                    WHITE_3
                } else {
                    SKY_10
                };
            }
            f.set(x + dx, y + dy, ink | GLOW);
        }
    }
    for i in 0..28 {
        let angle = i as f32 * std::f32::consts::TAU / 28.;
        let (s, c) = angle.sin_cos();
        let tick = if (i - sweep / 3).rem_euclid(7) == 0 {
            WHITE_3
        } else if i % 2 == 0 {
            SKY_10
        } else {
            SKY_8
        };
        f.line(
            x + (c * (r - 8) as f32) as i32,
            y + (s * 8.) as i32,
            x + (c * (r - 2) as f32) as i32,
            y + (s * 9.) as i32,
            tick | GLOW,
        );
    }
    f.lamp(x, y, r + 8, 160);
}

pub(super) fn rays(f: &mut Frame, l: &Layout) {
    let open = smooth(span(l.at, 0., 0.09)) * (1. - l.flight);
    let height = ((if l.compact { 65. } else { 42. }) * open) as i32;
    for h in 1..=height {
        let half = 6 + h;
        let y = l.table - h;
        let fade = (height - h) * 8 / height;
        for dx in -half..=half {
            let edge = (dx.abs() * 13 / half).min(12);
            let ink = if edge > 10 {
                SKY_8
            } else if edge > 6 {
                BLUE_15
            } else {
                SKY_6
            };
            if i32::from(bayer(l.x + dx, y)) < fade {
                f.set(l.x + dx, y, ink | GLOW);
            }
        }
    }
}

const CUBE: [[Ink; 7]; 7] = {
    let a = WHITE_3 | GLOW;
    let b = SKY_10 | GLOW;
    let c = SKY_9 | GLOW;
    let d = SKY_4 | GLOW;
    [
        [0, 0, b, a, b, 0, 0],
        [b, a, a, b, b, b, b],
        [b, b, b, a, b, c, d],
        [b, c, c, b, d, d, d],
        [b, c, c, b, d, d, d],
        [b, c, c, b, d, d, d],
        [0, 0, c, b, d, 0, 0],
    ]
};

pub(super) fn assemble(f: &mut Frame, l: &Layout, r: &Renderer, built: f32) {
    if l.at >= 0.41 {
        return;
    }
    // Pieces spiral inward along helical paths, coming to rest on
    // progressively smaller rings as the masonry reaches the lantern.
    let progress = span(l.at, 0.07, 0.4);
    let lift = smooth(span(l.at, 0., 0.11));
    let tower = smooth(span(built, 21., 29.));
    let t = l.time;
    for i in 0..8 {
        let age = (i as f32 * 0.371 + t * 0.35 + progress * 3.).fract();
        let angle = i as f32 * 2.4 + age * 1.6 + t * 0.36;
        let (s, c) = angle.sin_cos();
        let ring = lerp(24., 7., tower) * (1.1 - age.powi(3) * 0.43);
        let point = [
            lerp(24.5, 17.5, tower) + c * ring,
            built + 1.5 + wave(t + i as f32, 2.4),
            lerp(24.5, 13.5, tower) + s * ring,
        ];
        let [tx, ty] = r.project(point);
        let phase = smooth(age) * lift;
        let x = lerp(l.x as f32 + 11. * c, tx as f32, phase).round() as i32;
        let y = lerp(l.table as f32 - 2., ty as f32, phase).round() as i32;
        if !(0.24..=0.86).contains(&age) || l.at > 0.386 || lift < 0.4 {
            f.set(x, y, SKY_10 | GLOW);
        } else if i % 3 == 0 {
            for (j, row) in CUBE.iter().enumerate() {
                for (k, &ink) in row.iter().enumerate() {
                    if ink != 0 {
                        f.set(x + k as i32 - 3, y + j as i32 - 3, ink);
                    }
                }
            }
        } else {
            f.rect(x, y, 2, 2, SKY_9 | GLOW);
            f.set(x, y, WHITE_3 | GLOW);
        }
    }
}
