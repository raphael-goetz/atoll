//! Reversible, spatial cuts. No accumulated particles, alpha blending or
//! frame counter: visiting a scroll position twice gives the same seam.

use atoll_tide::{Ink, RGB, bayer, ink::*};
use std::f32::consts::TAU;

pub(super) const OPEN: usize = 8;
type Pixel = [u8; 4];

#[inline]
fn colour(ink: Ink) -> Pixel {
    let [r, g, b] = RGB[usize::from(ink)];
    [r, g, b, 255]
}

pub(super) fn join(dest: &mut [u8], other: &[u8], width: i32, kind: usize, progress: f32) {
    // At launch the old still stays in the read-only buffer; afterwards the
    // old scene is in dest, ready to be replaced progressively in place.
    let opening = kind == OPEN;
    if progress <= 0.0 || progress >= 1.0 {
        if (progress >= 1.0) != opening {
            dest.copy_from_slice(other);
        }
        return;
    }
    let pixels = dest.as_chunks_mut::<4>().0;
    let next = other.as_chunks::<4>().0;
    let w = width as usize;
    let h = pixels.len() / w;
    let t = progress * progress * (3.0 - 2.0 * progress);
    let mut surface = [0; 640];
    let mut slope = [0; 460];
    let (wf, hf) = (w as f32, h as f32);
    let (cx, cy) = ((wf * 0.52) as i32, (hf * 0.49) as i32);
    let radius = (t
        * ((cx * cx + (h as i32 - cy).pow(2)) as f32)
            .sqrt()
            .mul_add(1.0, 48.0)
        - 22.0) as i32;
    for (x, line) in surface[..w].iter_mut().enumerate() {
        let x = x as f32;
        let swell = (x * 0.041 + t * 6.0).sin() * 7.0
            + (x * 0.092 - t * 9.0).sin() * 3.5
            + (x * 0.24 + t * 15.0).sin() * 1.4;
        *line = match kind {
            1 | 7 => (hf + 60.0 - t * (hf + 120.0) + swell + cloud(x, t)) as i32,
            5 => (t * (hf + 84.0) - 42.0 + swell) as i32,
            6 => {
                (t * (hf + wf * 0.36 + 96.0) - 48.0 - x * 0.36 + swell + cloud(x, 0.0) * 0.55)
                    as i32
            }
            _ => (hf + 32.0 - t * (hf + 64.0) + swell) as i32,
        };
    }
    for (y, line) in slope[..h].iter_mut().enumerate() {
        let y = y as f32;
        *line = (t * (wf + hf * 0.32 + 154.0) - 32.0 - y * 0.32
            + 12.0 * (y * 0.038 + t * TAU).sin()) as i32;
    }
    if kind == 4 {
        tiles(pixels, next, w, h, t);
        return;
    }
    for (y, (row, to)) in pixels
        .chunks_exact_mut(w)
        .zip(next.chunks_exact(w))
        .enumerate()
    {
        let iy = y as i32;
        for (x, (a, b)) in row.iter_mut().zip(to).enumerate() {
            let ix = x as i32;
            let dither = i32::from(bayer(ix, iy));
            let dy = iy - surface[x];
            let (reveal, ink) = match kind {
                1 => foam(dy, dither),
                2 => flag(slope[y] - ix, iy, dither),
                3 => iris(ix - cx, iy - cy, radius, dither),
                5 => water(-dy, dither, ix),
                6 => paper(-dy, dither, ix, iy),
                7 => mist(dy, dither),
                _ => water(dy, dither, ix),
            };
            if ink != 0 {
                *a = colour(ink);
            } else if reveal != opening {
                *a = *b;
            }
        }
    }
    if matches!(kind, 0 | 1 | 5 | OPEN) {
        spray(pixels, w, h, &surface, kind, t);
    }
}

fn cloud(x: f32, t: f32) -> f32 {
    let billow = |period: f32, offset: f32| {
        let a = (x / period + offset).rem_euclid(1.0) * 2.0 - 1.0;
        (1.0 - a * a).sqrt() - 0.5
    };
    -30.0 * billow(78.0, t * 0.6) - 12.0 * billow(31.0, -t)
}

fn water(d: i32, k: i32, x: i32) -> (bool, Ink) {
    let ink = match d {
        -3..=-2 if k < 5 => SKY_10,
        -1..=0 => {
            if (x / 7) % 5 == 0 {
                SKY_10
            } else {
                WHITE_3
            }
        }
        1..=2 => TEAL_3,
        3..=4 => {
            if k < 6 {
                SKY_9
            } else {
                SKY_8
            }
        }
        5..=7 => BLUE_14,
        8..=15 if k > 2 * (d - 8) => BLUE_8,
        _ => 0,
    };
    (d >= 0, ink)
}

fn foam(d: i32, k: i32) -> (bool, Ink) {
    let ink = match d {
        -19..=-7 if k < d + 19 => SKY_10,
        -6..=-3 => SKY_10,
        -2..=3 => WHITE_3,
        4..=8 => {
            if k < 2 * (d - 3) {
                SKY_9
            } else {
                SKY_10
            }
        }
        9..=25 if k > d - 10 => BLUE_19,
        _ => 0,
    };
    (d >= 0, ink)
}

fn flag(d: i32, y: i32, k: i32) -> (bool, Ink) {
    let fold = (d + y / 3).rem_euclid(39);
    let hem = d.min(103 - d);
    let ink = match hem {
        0 => PINK_1,
        1..=2 => GOLD_3,
        3 => ORANGE_3,
        4..=6 => RED_2,
        7 => GOLD_2,
        8.. if (d - 51).abs() + ((y + 8).rem_euclid(48) - 24).abs() / 2 < 7 => GOLD_2,
        8.. => match fold {
            0..=3 => RED_8,
            4..=11 => RED_7,
            12..=16 if k < 7 => RED_7,
            12..=21 => RED_4,
            22..=27 => RED_3,
            28..=30 => RED_2,
            _ => RED_5,
        },
        _ => 0,
    };
    (d > 51, ink)
}

fn iris(x: i32, y: i32, r: i32, k: i32) -> (bool, Ink) {
    let sq = x * x + y * y;
    if r < 0 || sq > (r + 13).pow(2) {
        return (false, 0);
    }
    if r > 2 && sq < (r - 2).pow(2) {
        return (true, 0);
    }
    let rim = (sq as f32).sqrt() as i32 - r;
    let lit = x + y < 0;
    let ink = match rim {
        -2..=-1 if k < 8 => SKY_10,
        0..=1 | 11..=12 => WOOD_1,
        2 | 9 => {
            if lit {
                GOLD_3
            } else {
                ORANGE_3
            }
        }
        3..=8
            if (x.abs().min(y.abs()) < 2 || (x.abs() - y.abs()).abs() < 3)
                && (rim - 5).abs() < 2 =>
        {
            WHITE_2
        }
        3..=8 => {
            if lit {
                WOOD_5
            } else {
                WOOD_3
            }
        }
        10 => WOOD_2,
        _ => 0,
    };
    (rim <= 0, ink)
}

fn paper(d: i32, k: i32, x: i32, y: i32) -> (bool, Ink) {
    let grain = (x * 41 + y * 19 + x / 7 * 31).rem_euclid(47);
    let ink = match d {
        -9..=-3 if k < d + 10 => SKY_1,
        -2..=2 => BLUE_1,
        3..=4 => WOOD_2,
        5..=8 => WOOD_4,
        9..=17 => {
            if grain < 4 {
                WOOD_5
            } else {
                WOOD_6
            }
        }
        18..=34 if k > d - 19 => WOOD_6,
        _ => 0,
    };
    (d > 0, ink)
}

fn mist(d: i32, k: i32) -> (bool, Ink) {
    let ink = match d {
        -37..=-18 if k < (d + 37) * 3 / 4 => VIOLET_19,
        -17..=-5 => {
            if k < d + 18 {
                WHITE_1
            } else {
                VIOLET_19
            }
        }
        -4..=5 => WHITE_2,
        6..=19 => {
            if k < d - 5 {
                SKY_10
            } else {
                WHITE_3
            }
        }
        20..=40 if k > (d - 20) * 3 / 4 => SKY_10,
        _ => 0,
    };
    (d > 0, ink)
}

fn tiles(pixels: &mut [Pixel], next: &[Pixel], w: usize, h: usize, t: f32) {
    const TILE: usize = 18;
    let mut source = [[0; 4]; TILE];
    for y in 0..h {
        for x in (0..w).step_by(TILE) {
            let n = TILE.min(w - x);
            let delay = (x as f32 / w as f32 * 0.45 + (y / TILE * TILE) as f32 / h as f32 * 0.35)
                + (((x / TILE) * 31 + y / TILE * 17) % 9) as f32 * 0.006;
            let phase = ((t * 1.12 - delay) / 0.26).clamp(0.0, 1.0);
            let start = y * w + x;
            let row = &mut pixels[start..start + n];
            if phase <= 0.0 {
                continue;
            }
            if phase >= 1.0 {
                row.copy_from_slice(&next[start..start + n]);
                continue;
            }
            source[..n].copy_from_slice(if phase < 0.5 {
                row
            } else {
                &next[start..start + n]
            });
            let width = ((1.0 - 2.0 * phase).abs() * n as f32).round() as usize;
            let left = (n - width) / 2;
            for (i, pixel) in row.iter_mut().enumerate() {
                *pixel = if i < left || i >= left + width {
                    colour(INDIGO_1)
                } else if (i == left || i + 1 == left + width) && width < n {
                    colour(if phase < 0.5 { BLUE_17 } else { GOLD_3 })
                } else {
                    source[(i - left) * n / width]
                };
            }
        }
    }
}

fn spray(pixels: &mut [Pixel], w: usize, h: usize, line: &[i32], kind: usize, t: f32) {
    for i in 0..w / 7 {
        let age = (t * 2.0 + (i * 137 % 101) as f32 / 101.0).fract();
        let cx = ((i * 71 + 13) % w) as i32 + (age * 7.0).round() as i32;
        let offset = (age * 34.0) as i32;
        let cy =
            line[cx.clamp(0, w as i32 - 1) as usize] + if kind == 5 { -offset } else { offset - 9 };
        let r = if kind == 5 {
            2 + (i % 6) as i32
        } else {
            1 + (i % 3) as i32
        };
        for y in -r..=r {
            for x in -r..=r {
                let d = x * x + y * y;
                let (px, py) = ((cx + x) as usize, (cy + y) as usize);
                if px >= w || py >= h || d > r * r || d < (r - 1).pow(2) {
                    continue;
                }
                if x + y <= 0 || x > 0 && y > 0 {
                    pixels[py * w + px] = colour(if x + y < -r / 2 { WHITE_3 } else { SKY_9 });
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn all_seams_reverse_and_land_on_the_exact_source_images() {
        for (w, h) in [(170, 230), (195, 422), (480, 270), (640, 460)] {
            let old = [15, 20, 25, 255].repeat(w * h);
            let new = [70, 80, 90, 255].repeat(w * h);
            for kind in 0..=OPEN {
                let (a, b) = if kind == OPEN {
                    (&new, &old)
                } else {
                    (&old, &new)
                };
                let mut first = a.clone();
                join(&mut first, b, w as i32, kind, 0.0);
                assert_eq!(first, old);
                let mut half = a.clone();
                join(&mut half, b, w as i32, kind, 0.5);
                assert_ne!(half, old);
                assert_ne!(half, new);
                assert!(half.as_chunks::<4>().0.iter().all(|p| p[3] == 255));
                let mut last = a.clone();
                join(&mut last, b, w as i32, kind, 1.0);
                assert_eq!(last, new);
            }
        }
    }
}
