//! Reversible, spatial cuts. No accumulated particles, alpha blending or
//! frame counter: visiting a scroll position twice gives the same seam.

use atoll_tide::{Ink, RGB, bayer, ink::*};
use std::f32::consts::TAU;

pub(super) const BLOCKS: usize = 4;
pub(super) const OPEN: usize = 8;
type Pixel = [u8; 4];

/// Show the first turned blocks immediately, then finish within 380 ms,
/// even on a display that skipped frames during the change.
pub(super) fn progress(elapsed_ms: f64) -> f32 {
    (0.18 + elapsed_ms.max(0.) as f32 * (0.82 / 380.)).min(1.)
}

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
    if kind == BLOCKS {
        tiles(pixels, next, w, h, t);
        return;
    }
    // A compact stage samples two artwork units per output pixel. Keep
    // the Bayer pattern on the real pixel grid to avoid a striped fringe.
    let unit = if w < 280 || h < 134 { 2 } else { 1 };
    let scale = unit as f32;
    let mut surface = [0; 1280];
    let mut slope = [0; 460];
    let (wf, hf) = (w as f32 * scale, h as f32 * scale);
    // The lens starts in the round window, then tracks towards the model.
    let pan = ((t - 0.10) / 0.66).clamp(0.0, 1.0);
    let window = if w > h { (0.86, 0.34) } else { (0.83, 0.31) };
    let cx = (wf * (window.0 + (0.50 - window.0) * pan)) as i32;
    let cy = (hf * (window.1 + (0.50 - window.1) * pan)) as i32;
    let radius = (t * (wf.hypot(hf) * 0.5 + 48.0) - 16.0) as i32;
    if kind == 7 {
        fog_banks(pixels, next, w, t, scale);
        return;
    }
    for (x, line) in surface[..w].iter_mut().enumerate() {
        let x = x as f32 * scale;
        let swell = (x * 0.041 + t * 6.0).sin() * 7.0
            + (x * 0.092 - t * 9.0).sin() * 3.5
            + (x * 0.24 + t * 15.0).sin() * 1.4;
        *line = match kind {
            1 => (hf + 60.0 - t * (hf + 120.0) + swell + cloud(x, t)) as i32,
            5 => (t * (hf + 84.0) - 42.0 + swell) as i32,
            6 => {
                (t * (hf + wf * 0.36 + 96.0) - 48.0 - x * 0.36 + swell + cloud(x, 0.0) * 0.55)
                    as i32
            }
            _ => (hf + 32.0 - t * (hf + 64.0) + swell) as i32,
        };
    }
    for (y, line) in slope[..h].iter_mut().enumerate() {
        let y = y as f32 * scale;
        *line = (t * (wf + hf * 0.32 + 154.0) - 32.0 - y * 0.32
            + 12.0 * (y * 0.038 + t * TAU).sin()) as i32;
    }
    for (y, (row, to)) in pixels
        .chunks_exact_mut(w)
        .zip(next.chunks_exact(w))
        .enumerate()
    {
        let iy = y as i32 * unit;
        for (x, (a, b)) in row.iter_mut().zip(to).enumerate() {
            let ix = x as i32 * unit;
            let dither = i32::from(bayer(x as i32, y as i32));
            let dy = iy - surface[x];
            let (reveal, ink) = match kind {
                1 => foam(dy, dither),
                2 => flag(slope[y] - ix, iy - h as i32 * unit / 2, dither),
                3 => iris(ix - cx, iy - cy, radius, dither),
                5 => water(-dy, dither, ix),
                6 => paper(-dy, dither, ix, iy, *a, *b),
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
        spray(pixels, w, h, &surface, kind, t, unit);
    }
}

fn cloud(x: f32, t: f32) -> f32 {
    // Silhouette of overlapping cloud puffs. The neighbouring centres
    // occlude the bottom of each arc, avoiding evenly spaced sharp points.
    let x = x + t * 46.0;
    let centre = (x / 24.0).round() as i32;
    let mut top = 0.0_f32;
    for cell in centre - 1..=centre + 1 {
        let r = 17 + (cell * 31 + cell * cell * 7).rem_euclid(15);
        let distance = x - (cell * 24 + (cell * 7).rem_euclid(9)) as f32;
        top = top.max(((r * r) as f32 - distance * distance).max(0.0).sqrt());
    }
    21.0 - top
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
    if !(0..=103).contains(&d) {
        return (d > 51, 0);
    }
    let fold = (d + y / 3).rem_euclid(39);
    let hem = d.min(103 - d);
    let dark = (19..=31).contains(&fold);
    let gold = if dark { ORANGE_3 } else { GOLD_2 };
    let x = 51 - d;
    let radius = x * x + y * y;
    let ink = match hem {
        0 => PINK_1,
        1..=2 => GOLD_3,
        3 => ORANGE_3,
        4..=6 => RED_2,
        7 => GOLD_2,
        8.. if (34 * 34..=36 * 36).contains(&radius) => gold,
        8.. if (30 * 30..=31 * 31).contains(&radius) && k < 12 => GOLD_3,
        8.. if radius < 30 * 30 => pennant(x, y, dark),
        8.. if y.abs() > 42 && x.abs() * 2 + ((y.abs() - 42).rem_euclid(48) - 24).abs() < 15 => {
            gold
        }
        8.. if y.abs() > 42 && x.abs() < 2 && (y.abs() - 42).rem_euclid(48) < 3 => GOLD_3,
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

// Stitched into the centre of the moving folds: a forked tail, crescent
// wings, a single dark eye and the orange bill of our travelling companion.
fn pennant(x: i32, y: i32, dark: bool) -> Ink {
    const TERN: [&[u8]; 18] = [
        b"                       ww",
        b"                   wwwww",
        b"                wwwwwww",
        b"              wwwwwwws",
        b"            wwwwwwwss",
        b"           wwwwwwss",
        b"          wwwwwss",
        b"    kkkk  wwwsss          www",
        b"   kkkwwwwwwwsss    wwwwwss",
        b"oooowkwwwwwwwwwwwwwwwss",
        b"    swwwwwwwwwwwwwwww",
        b"      sssswwwwwssss  ssww",
        b"           swwwww       sww",
        b"             sswwww        w",
        b"               sswwww",
        b"                 sswwww",
        b"                    swww",
        b"                        ww",
    ];
    let row = ((y + 16) / 2) as usize;
    let col = ((x + 28) / 2) as usize;
    match TERN.get(row).and_then(|line| line.get(col)) {
        Some(b'w') if dark => WHITE_1,
        Some(b'w') => WHITE_2,
        Some(b's') => VIOLET_19,
        Some(b'k') => BLUE_1,
        Some(b'o') => GOLD_1,
        _ if dark => RED_2,
        _ => RED_3,
    }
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

fn paper(d: i32, k: i32, x: i32, y: i32, sea: Pixel, map: Pixel) -> (bool, Ink) {
    if !(-20..=38).contains(&d) {
        return (d > 0, 0);
    }
    // As the nib passes, paint the actual shoal, reefs and coastline in
    // sepia. Dark silhouettes leave a narrow pool of ink against the page.
    let [r, g, b, _] = if d < 4 { sea } else { map };
    let value = (i32::from(r) * 2 + i32::from(g) * 3 + i32::from(b)) / 6;
    let grain = (x * 41 + y * 19 + x / 7 * 31).rem_euclid(47);
    let print = match value + k {
        ..=30 => WOOD_2,
        31..=50 => WOOD_3,
        51..=76 => WOOD_4,
        77..=128 if grain < 5 => WOOD_5,
        77..=128 => WOOD_6,
        _ => WHITE_2,
    };
    let ink = match d {
        -20..=-7 if k < d + 20 => print,
        -6..=-3 => print,
        -2..=0 => BLUE_1,
        1..=2 => WOOD_2,
        3..=17 => print,
        18..=38 if k > (d - 19) * 3 / 4 => print,
        _ => 0,
    };
    (d > 0, ink)
}

fn fog_banks(pixels: &mut [Pixel], next: &[Pixel], w: usize, t: f32, scale: f32) {
    let half = w as f32 * scale * 0.5;
    let spread = (half + 156.0) * t - 78.0;
    for (y, (row, to)) in pixels
        .chunks_exact_mut(w)
        .zip(next.chunks_exact(w))
        .enumerate()
    {
        let v = y as f32 * scale;
        let banks = [
            cloud(v, t) + 12.0 * (v * 0.042 + t * 4.0).sin(),
            cloud(v + 178.0, -t) + 9.0 * (v * 0.057 - t * 3.0).sin(),
        ];
        for (x, (a, b)) in row.iter_mut().zip(to).enumerate() {
            let dx = x as f32 * scale - half;
            let d = (spread - dx.abs() + banks[usize::from(dx > 0.0)]) as i32;
            let k = i32::from(bayer(x as i32, y as i32));
            let ink = match d {
                ..=-49 => continue,
                -48..=-29 if k > (d + 48) * 3 / 4 => continue,
                -48..=-29 => VIOLET_17,
                -28..=-17 if k > d + 29 => VIOLET_18,
                -28..=-12 => VIOLET_19,
                -11..=-2 if k > d + 14 => PINK_11,
                -11..=4 => WOOD_7,
                5..=9 => GOLD_3,
                10..=18 => WHITE_2,
                19..=41 if k > (d - 20) * 3 / 4 => WHITE_1,
                _ => {
                    *a = *b;
                    continue;
                }
            };
            *a = colour(ink);
        }
    }
}

fn tiles(pixels: &mut [Pixel], next: &[Pixel], w: usize, h: usize, t: f32) {
    // Each square turns a quarter turn. Its departing and arriving faces
    // share a moving vertical arris. Crop the top and bottom at the back
    // corners, using one small scratch tile to avoid overwriting the source.
    const MAX: usize = 24;
    let tile = (w / 17).clamp(10, MAX);
    // Normalise to the last tile origin so both edges start turning on
    // the first frame, including a partial tile on a narrow phone.
    let last_x = ((w - 1) / tile * tile).max(1) as f32;
    let last_y = ((h - 1) / tile * tile).max(1) as f32;
    let mut source = [[0; 4]; MAX * MAX];
    for y in (0..h).step_by(tile) {
        for x in (0..w).step_by(tile) {
            let (n, m) = (tile.min(w - x), tile.min(h - y));
            let delay = x as f32 / last_x * 0.46
                + y as f32 / last_y * 0.36
                + (((x / tile) * 31 + y / tile * 17) % 9) as f32 * 0.005;
            let p = ((t * 1.16 - delay) / 0.30).clamp(0.0, 1.0);
            if p <= 0.0 {
                continue;
            }
            for j in 0..m {
                let start = (y + j) * w + x;
                let row = &mut pixels[start..start + n];
                if p >= 1.0 {
                    row.copy_from_slice(&next[start..start + n]);
                } else {
                    source[j * tile..j * tile + n].copy_from_slice(row);
                }
            }
            if p >= 1.0 {
                continue;
            }
            let edge = (n as f32 * (1.0 - p)).round() as usize;
            let depth = (tile / 5).max(2);
            let tilt = (4.0 * p * (1.0 - p) * depth as f32).round() as usize;
            for i in 0..n {
                let arriving = i >= edge;
                let (u, span) = if arriving {
                    (i - edge, n - edge)
                } else {
                    (i, edge)
                };
                let sx = u * n / span;
                let inset = (i.abs_diff(edge) * tilt / n).min(m / 3);
                for j in 0..m {
                    let dst = &mut pixels[(y + j) * w + x + i];
                    let k = bayer((x + i) as i32, (y + j) as i32);
                    *dst = if j < inset || j >= m - inset {
                        colour(BLUE_1)
                    } else if tilt >= 2 && i == edge {
                        colour(if j < m / 2 { GOLD_3 } else { VIOLET_17 })
                    } else if tilt >= 2 && j == inset {
                        colour(if arriving { VIOLET_17 } else { INDIGO_13 })
                    } else if tilt >= 2 && j == m - inset - 1 {
                        colour(INDIGO_1)
                    } else if k < tilt as u8 && !arriving {
                        colour(INDIGO_3)
                    } else {
                        let sy = (j - inset) * m / (m - 2 * inset);
                        if arriving {
                            next[(y + sy) * w + x + sx]
                        } else {
                            source[sy * tile + sx]
                        }
                    };
                }
            }
        }
    }
}

fn spray(pixels: &mut [Pixel], w: usize, h: usize, line: &[i32], kind: usize, t: f32, unit: i32) {
    for i in 0..w / 7 {
        let age = (t * 2.0 + (i * 137 % 101) as f32 / 101.0).fract();
        let cx = ((i * 71 + 13) % w) as i32 + (age * 7.0).round() as i32;
        let offset = (age * 34.0) as i32;
        let cy = (line[cx.clamp(0, w as i32 - 1) as usize]
            + if kind == 5 { -offset } else { offset - 9 })
            / unit;
        let r = if kind == 5 {
            2 + (i % 6) as i32
        } else {
            1 + (i % 3) as i32
        };
        let r = ((r + unit - 1) / unit).max(1);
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
    fn both_directions_show_the_target_on_the_first_frame() {
        for (w, h) in [(160, 150), (427, 140), (480, 190), (854, 190), (960, 143)] {
            let from = [15, 20, 25, 255].repeat(w * h);
            let target = [70, 80, 90, 255];
            let to = target.repeat(w * h);
            let mut forward = from.clone();
            join(&mut forward, &to, w as i32, BLOCKS, progress(0.));
            assert!(forward.as_chunks::<4>().0.contains(&target));
            let mut back = to.clone();
            join(&mut back, &from, w as i32, BLOCKS, 1. - progress(0.));
            assert!(back.as_chunks::<4>().0.contains(&target));
        }
        assert_eq!(progress(381.), 1.);
    }

    #[test]
    fn all_seams_reverse_and_land_on_the_exact_source_images() {
        for (w, h) in [
            (100, 80),
            (130, 110),
            (171, 82),
            (200, 150),
            (400, 190),
            (170, 230),
            (195, 422),
            (480, 270),
            (640, 460),
        ] {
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
                assert!(first == old, "bad start for seam {kind} at {w}×{h}");
                let mut half = a.clone();
                join(&mut half, b, w as i32, kind, 0.5);
                assert!(half != old && half != new, "empty seam {kind} at {w}×{h}");
                assert!(half.as_chunks::<4>().0.iter().all(|p| p[3] == 255));
                let mut last = a.clone();
                join(&mut last, b, w as i32, kind, 1.0);
                assert!(last == new, "bad end for seam {kind} at {w}×{h}");
            }
        }
    }
}
