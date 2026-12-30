//! Cut out, resample and map original artwork to the shared palette.

use super::{Image, Result, args, help, picture, write};
use atoll_tide::RGB;
use std::{collections::HashMap, path::Path};

pub(crate) fn ink(args: &[String]) -> Result<()> {
    if help(args) {
        return Ok(());
    }
    if args.len() < 2 {
        return Err("expected look ink IN.png OUT.png".into());
    }
    let mut image = picture::read(Path::new(&args[0]))?;
    let (mut size, mut key, mut crop) = (None, None, None);
    let (mut trim, mut average, mut clean) = (false, false, true);
    let mut iter = args[2..].iter().map(String::as_str);
    while let Some(flag) = iter.next() {
        let mut value = || {
            iter.next()
                .ok_or_else(|| format!("{flag} requires a value"))
        };
        match flag {
            "--size" => size = Some(args::size(value()?)?),
            "--key" => {
                let hex = value()?.trim_start_matches('#');
                if hex.len() != 6 {
                    return Err("--key expects rrggbb".into());
                }
                let [_, r, g, b] = u32::from_str_radix(hex, 16)?.to_be_bytes();
                key = Some([r, g, b]);
            }
            "--crop" => {
                let numbers: Vec<usize> = value()?
                    .split(',')
                    .map(str::parse)
                    .collect::<std::result::Result<_, _>>()?;
                let [x, y, w, h] = numbers[..] else {
                    return Err("--crop expects x,y,w,h".into());
                };
                crop = Some((x, y, w, h));
            }
            "--trim" => trim = true,
            "--box" => average = true,
            "--keep-dots" => clean = false,
            _ => return Err(format!("unknown ink option {flag}").into()),
        }
    }
    if let Some(key) = key {
        for pixel in &mut image.pixels {
            let d = (0..3)
                .map(|i| (i32::from(key[i]) - i32::from(pixel[i])).pow(2))
                .sum::<i32>();
            if d <= 53 * 53 {
                pixel[3] = 0;
            }
        }
    }
    if let Some((x, y, w, h)) = crop {
        image = region(&image, x, y, w, h)?;
    }
    if trim {
        image = trim_edges(&image)?;
    }
    let (width, height) = size.map_or((image.width, image.height), |(w, h)| {
        (w as usize, h as usize)
    });
    let mut result = Image {
        width,
        height,
        pixels: Vec::with_capacity(width * height),
    };
    let palette: Vec<_> = RGB.iter().copied().map(oklab).collect();
    let mut cache = HashMap::new();
    for y in 0..height {
        for x in 0..width {
            let [r, g, b, a] = if average {
                sample_box(&image, x, y, width, height)
            } else {
                let u = (2 * x + 1) * image.width / (2 * width);
                let v = (2 * y + 1) * image.height / (2 * height);
                image.pixels[v * image.width + u]
            };
            let pixel = if a < 128 {
                [0; 4]
            } else {
                let rgb = [r, g, b];
                let [r, g, b] = *cache.entry(rgb).or_insert_with(|| nearest(rgb, &palette));
                [r, g, b, 255]
            };
            result.pixels.push(pixel);
        }
    }
    if clean {
        remove_dots(&mut result);
    }
    write(Path::new(&args[1]), &result)
}

fn region(image: &Image, x: usize, y: usize, w: usize, h: usize) -> Result<Image> {
    if w == 0 || h == 0 || x.saturating_add(w) > image.width || y.saturating_add(h) > image.height {
        return Err(format!(
            "crop {x},{y},{w},{h} outside {}x{}",
            image.width, image.height
        )
        .into());
    }
    let pixels = (y..y + h)
        .flat_map(|v| {
            let start = v * image.width + x;
            image.pixels[start..start + w].iter().copied()
        })
        .collect();
    Ok(Image {
        width: w,
        height: h,
        pixels,
    })
}
fn trim_edges(image: &Image) -> Result<Image> {
    let (mut left, mut top, mut right, mut bottom) = (image.width, image.height, 0, 0);
    for (i, p) in image.pixels.iter().enumerate() {
        if p[3] < 128 {
            continue;
        }
        let (x, y) = (i % image.width, i / image.width);
        left = left.min(x);
        top = top.min(y);
        right = right.max(x + 1);
        bottom = bottom.max(y + 1);
    }
    if left >= right {
        return Err("empty image after keying and trim".into());
    }
    region(image, left, top, right - left, bottom - top)
}

// Accumulate premultiplied samples so the colour of the key cannot bleed into a contour.
fn sample_box(image: &Image, x: usize, y: usize, w: usize, h: usize) -> [u8; 4] {
    let (x0, x1) = (x * image.width, (x + 1) * image.width);
    let (y0, y1) = (y * image.height, (y + 1) * image.height);
    let mut rgb = [0u64; 3];
    let mut alpha = 0u64;
    for v in y0 / h..y1.div_ceil(h) {
        let dy = y1.min((v + 1) * h) - y0.max(v * h);
        for u in x0 / w..x1.div_ceil(w) {
            let dx = x1.min((u + 1) * w) - x0.max(u * w);
            let sample = image.pixels[v * image.width + u];
            let weight = (dx * dy) as u64 * u64::from(sample[3]);
            alpha += weight;
            for i in 0..3 {
                rgb[i] += weight * u64::from(sample[i]);
            }
        }
    }
    if alpha == 0 {
        return [0; 4];
    }
    let area = (image.width * image.height) as u64;
    let [r, g, b] = rgb.map(|c| ((c + alpha / 2) / alpha) as u8);
    [r, g, b, ((alpha + area / 2) / area) as u8]
}

fn remove_dots(image: &mut Image) {
    // Deleting an isolated dot cannot affect a neighbour, so no scratch image is needed.
    for i in 0..image.pixels.len() {
        if image.pixels[i][3] == 0 {
            continue;
        }
        let (x, y) = (i % image.width, i / image.width);
        let connected = (y.saturating_sub(1)..=(y + 1).min(image.height - 1)).any(|v| {
            (x.saturating_sub(1)..=(x + 1).min(image.width - 1))
                .any(|u| (u, v) != (x, y) && image.pixels[v * image.width + u][3] != 0)
        });
        if !connected {
            image.pixels[i] = [0; 4];
        }
    }
}
fn nearest(rgb: [u8; 3], palette: &[[f32; 3]]) -> [u8; 3] {
    let lab = oklab(rgb);
    let mut best = (f32::INFINITY, 1);
    for (i, sample) in palette.iter().enumerate().skip(1) {
        let distance = (lab[0] - sample[0]).powi(2)
            + (lab[1] - sample[1]).powi(2)
            + (lab[2] - sample[2]).powi(2);
        if distance < best.0 {
            best = (distance, i);
        }
    }
    RGB[best.1]
}

fn oklab(rgb: [u8; 3]) -> [f32; 3] {
    let [r, g, b] = rgb.map(|byte| {
        let c = f32::from(byte) / 255.;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    });
    let l = (0.41222146 * r + 0.53633255 * g + 0.051445995 * b).cbrt();
    let m = (0.2119035 * r + 0.6806995 * g + 0.10739696 * b).cbrt();
    let s = (0.08830246 * r + 0.28171885 * g + 0.6299787 * b).cbrt();
    [
        0.21045426 * l + 0.7936178 * m - 0.004072047 * s,
        1.9779985 * l - 2.4285922 * m + 0.4505937 * s,
        0.025904037 * l + 0.78277177 * m - 0.80867577 * s,
    ]
}
