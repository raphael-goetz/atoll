//! Waveform and short-time spectrum. A Hann window limits leakage between
//! bands. Frequencies are log-spaced, amplitude uses a 76 dB range.
use super::{art::*, sound::RATE};
use std::f64::consts::TAU;

const N: usize = 2048;
const WIDTH: i32 = 768;
const LEFT: i32 = 48;
const BASE: i32 = 390;
const HEIGHT: i32 = 234;

// In-place radix-2 transform of one real window, zero-padded at the ends.
fn spectrum(samples: &[f32], centre: usize) -> [f64; N / 2] {
    let mut bins = [(0., 0.); N];
    for i in 0..N {
        let Some(&v) = (centre + i)
            .checked_sub(N / 2)
            .and_then(|pos| samples.get(pos))
        else {
            continue;
        };
        let j = i.reverse_bits() >> (usize::BITS - N.ilog2());
        bins[j].0 = f64::from(v) * (0.5 - 0.5 * (TAU * i as f64 / N as f64).cos());
    }
    for exp in 1..=N.ilog2() {
        let size = 1 << exp;
        let (s, c) = (-TAU / size as f64).sin_cos();
        for group in bins.chunks_exact_mut(size) {
            let (mut re, mut im) = (1., 0.);
            for i in 0..size / 2 {
                let (a, b) = group[i];
                let (x, y) = group[i + size / 2];
                let (u, v) = (re * x - im * y, re * y + im * x);
                group[i] = (a + u, b + v);
                group[i + size / 2] = (a - u, b - v);
                (re, im) = (re * c - im * s, re * s + im * c);
            }
        }
    }
    std::array::from_fn(|i| bins[i].0.hypot(bins[i].1) * 4. / N as f64)
}

// A tiny hand-cut numeral set for Hz and millisecond ticks.
fn number(img: &mut Image, right: i32, y: i32, n: u32) {
    let digits = [
        0x7b6f, 0x2492, 0x73e7, 0x73cf, 0x5bc9, 0x79cf, 0x79ef, 0x7249, 0x7bef, 0x7bcf,
    ];
    for (i, d) in n.to_string().bytes().rev().enumerate() {
        let bits = digits[(d - b'0') as usize];
        for b in 0..15 {
            if bits & (1 << (14 - b)) != 0 {
                let x = right - 6 - 8 * i as i32 + 2 * (b % 3);
                let top = y + 2 * (b / 3);
                for dx in 0..2 {
                    for dy in 0..2 {
                        img.set(x + dx, top + dy, BONE);
                    }
                }
            }
        }
    }
}

fn freq(row: i32) -> f64 {
    32. * 625_f64.powf(row as f64 / HEIGHT as f64)
}

pub(super) fn plot(samples: &[f32]) -> Image {
    let base = rgb(0x090d16);
    let mut img = Image::draw(LEFT + WIDTH + 28, 428, |_, _| base);
    for x in 0..WIDTH {
        let left = x as usize * samples.len() / WIDTH as usize;
        let right = (x + 1) as usize * samples.len() / WIDTH as usize;
        let (mut low, mut high) = (0.0_f32, 0.0_f32);
        for &s in &samples[left..right] {
            low = low.min(s);
            high = high.max(s);
        }
        for y in (78. - high * 72.) as i32..=(78. - low * 72.) as i32 {
            img.set(LEFT + x, y, if y == 78 { BRIGHT } else { PALE });
        }
        if x % 2 == 1 {
            continue;
        }
        let bins = spectrum(samples, left);
        for row in 0..HEIGHT {
            let bin = |r| (freq(r) * N as f64 / RATE as f64).round() as usize;
            let band = &bins[bin(row)..=bin(row + 1)];
            let level = band.iter().copied().fold(0., f64::max);
            let t = (1. + 20. * level.log10() / 76.).clamp(0., 1.);
            let colour = if t < 0.6 {
                mix(base, PATINA, t / 0.6)
            } else {
                mix(PATINA, CANDLE, (t - 0.6) / 0.4)
            };
            for dx in 0..2 {
                img.set(LEFT + x + dx, BASE - row, colour);
            }
        }
    }
    for hz in [50, 100, 200, 400, 800, 1600, 3200, 6400, 12800] {
        let y = BASE - ((hz as f64 / 32.).log(625.) * HEIGHT as f64) as i32;
        number(&mut img, LEFT - 6, y - 5, hz);
        for x in (LEFT..LEFT + WIDTH).step_by(5) {
            img.set(x, y, mix(img.at(x, y), BONE, 0.26));
        }
    }
    for mark in 0..=4 {
        let x = LEFT + mark * WIDTH / 4;
        let ms = samples.len() as u64 * 250 * mark as u64 / u64::from(RATE);
        number(&mut img, x + 11, 402, ms as u32);
        for y in (16..=BASE).step_by(4) {
            img.set(x, y, mix(img.at(x, y), BONE, 0.22));
        }
    }
    img
}

const PALE: Ink = rgb(0xbde5cc);
const BRIGHT: Ink = rgb(0x52847c);
