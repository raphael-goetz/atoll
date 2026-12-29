//! The cartographers' instrument. The moving points on the dial feed
//! the unfinished layer while its light spills onto the paving.

use atoll_tide::{
    Frame, GLOW, Ink,
    ease::{lerp, smooth, span, wave},
    ink::*,
    voxel::Renderer,
};

use super::Layout;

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
    if l.at >= 0.36 {
        return;
    }
    // Pieces spiral inward along helical paths, coming to rest on
    // progressively smaller rings as the masonry reaches the lantern.
    let progress = span(l.at, 0.07, 0.36);
    let lift = smooth(span(l.at, 0., 0.11));
    let tower = smooth(span(built, 21., 29.));
    let t = l.time;
    for i in 0..8 {
        let age = (i as f32 * 0.371 + t * 0.35 + progress * 3.).fract();
        let angle = i as f32 * 2.4 + age * 1.6 + t * 0.36;
        let (s, c) = angle.sin_cos();
        let ring = lerp(23., 6., tower) * (1.1 - age.powi(3) * 0.43);
        let point = [
            lerp(24.5, 17.5, tower) + c * ring,
            built + 1.5 + wave(t + i as f32, 2.4),
            lerp(24.5, 13.5, tower) + s * ring,
        ];
        let [tx, ty] = r.project(point);
        let phase = smooth(age) * lift;
        let x = lerp(l.x as f32 + 11. * c, tx as f32, phase).round() as i32;
        let y = lerp(l.table as f32 - 2., ty as f32, phase).round() as i32;
        if !(0.24..=0.86).contains(&age) || l.at > 0.35 || lift < 0.4 {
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
