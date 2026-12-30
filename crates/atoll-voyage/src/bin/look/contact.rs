//! Draw captions and gutters at the same pixel scale as the artwork.

use super::{Image, Result, args::Options, write};
use atoll_tide::{Font, Frame, RGB, ink};
use std::path::Path;

#[derive(Default)]
pub(super) struct Sheet(Vec<(String, Image)>);

impl Sheet {
    pub(super) fn push(&mut self, label: String, image: Image) {
        self.0.push((label, image));
    }

    pub(super) fn save(self, options: &Options<'_>, art: bool) -> Result<()> {
        let scale = if options.raw {
            1
        } else {
            options
                .scale
                .unwrap_or(if art || self.0.len() == 1 { 3 } else { 2 })
        };
        let gap = if options.raw { 0 } else { 6 };
        let caption = if options.raw { 0 } else { 13 };
        let width = |item: &(String, Image)| {
            if options.raw {
                item.1.width
            } else {
                item.1.width.max(Font::Small.width(&item.0) as usize + 12)
            }
        };
        let row_width =
            |row: &[(String, Image)]| gap + row.iter().map(|item| width(item) + gap).sum::<usize>();
        let row_height = |row: &[(String, Image)]| {
            gap + caption
                + row
                    .iter()
                    .map(|item| item.1.height)
                    .max()
                    .unwrap_or_default()
        };
        let columns = options.cols.unwrap_or_else(|| {
            let target = if art { 1.4 } else { 1.7 };
            let mut best = (f64::MAX, 1);
            for cols in 1..=self.0.len().min(12) {
                let w = self.0.chunks(cols).map(row_width).max().unwrap_or_default();
                let h = gap + self.0.chunks(cols).map(row_height).sum::<usize>();
                let aspect = w as f64 / h as f64;
                let score = (aspect / target).ln().abs()
                    + if self.0.len().is_multiple_of(cols) {
                        0.0
                    } else {
                        0.25
                    };
                if score < best.0 {
                    best = (score, cols);
                }
            }
            best.1
        });
        let w = self
            .0
            .chunks(columns)
            .map(row_width)
            .max()
            .unwrap_or_default();
        let h = gap + self.0.chunks(columns).map(row_height).sum::<usize>();
        if w == 0 || h == 0 || w.saturating_mul(h).saturating_mul(scale * scale) > 64_000_000 {
            return Err("sheet too large or empty, try fewer frames or a smaller --scale".into());
        }
        let mut out = Image {
            width: w * scale,
            height: h * scale,
            pixels: vec![[0; 4]; w * h * scale * scale],
        };
        if !options.raw {
            out.pixels.fill(colour(ink::STONE_1));
        }
        let mut y = gap;
        for row in self.0.chunks(columns) {
            let mut x = gap + (w - row_width(row)) / 2;
            for item in row {
                let (label, image) = item;
                let tile_width = width(item);
                if !options.raw {
                    let mut bar = Frame::new(tile_width as i32, caption as i32);
                    bar.clear(ink::STONE_2);
                    bar.rect(0, 4, 2, 5, ink::GOLD_2);
                    bar.text(Font::Small, 6, 4, label, ink::WHITE_1);
                    for v in 0..bar.h() {
                        for (u, &ink) in bar.row(v).iter().enumerate() {
                            put(&mut out, x + u, y + v as usize, scale, colour(ink));
                        }
                    }
                }
                let left = x + (tile_width - image.width) / 2;
                for (i, &rgba) in image.pixels.iter().enumerate() {
                    let (u, v) = (i % image.width, i / image.width);
                    let pixel = if art && !options.raw {
                        let check = if (u / 4 + v / 4) % 2 == 0 {
                            ink::INDIGO_2
                        } else {
                            ink::STONE_2
                        };
                        over(rgba, colour(check))
                    } else {
                        rgba
                    };
                    put(&mut out, left + u, y + caption + v, scale, pixel);
                }
                x += tile_width + gap;
            }
            y += row_height(row);
        }
        if options.grey {
            for [r, g, b, _] in &mut out.pixels {
                let grey = ((54 * u32::from(*r) + 183 * u32::from(*g) + 19 * u32::from(*b) + 128)
                    >> 8) as u8;
                [*r, *g, *b] = [grey; 3];
            }
        }
        write(Path::new(&options.out), &out)
    }
}
fn colour(ink: u8) -> [u8; 4] {
    let [r, g, b] = RGB[ink as usize];
    [r, g, b, 255]
}
fn over(src: [u8; 4], mut dst: [u8; 4]) -> [u8; 4] {
    let a = u16::from(src[3]);
    for i in 0..3 {
        dst[i] = ((u16::from(src[i]) * a + u16::from(dst[i]) * (255 - a) + 127) / 255) as u8;
    }
    dst
}
fn put(image: &mut Image, x: usize, y: usize, scale: usize, rgba: [u8; 4]) {
    let start = (y * image.width + x) * scale;
    for row in 0..scale {
        let at = start + row * image.width;
        image.pixels[at..at + scale].fill(rgba);
    }
}
