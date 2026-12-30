//! Draw with the same renderer as the browser. Preserve exact colours when
//! possible, reducing only the additional shades created by scene lighting.

use std::collections::BTreeMap;

use anyhow::{Context, Result, bail};
use atoll_tide::{Frame, GLOW, RGB, Screen};
use atoll_voyage::folk;
use atoll_voyage::{Input, Out, SCENES, Side, scene};

use crate::export::Files;

const LIMIT: usize = 60_000;
const SIZES: [(&str, i32, i32); 3] = [("hero", 400, 190), ("half", 200, 150), ("small", 130, 110)];
const FIGURES: [&str; 6] = [
    "runner-red",
    "painter",
    "helper",
    "tern-perch",
    "cat",
    "chest",
];

/// A responsive title starts at the same camera and instant as the live
/// scene. Keep the existing calm artwork for the standalone illustrations.
fn crops(name: &str) -> impl Iterator<Item = (String, i32, i32, bool)> {
    let ordinary = SIZES
        .into_iter()
        .filter(move |&(shape, _, _)| match shape {
            "hero" => name == "dawn" || crate::home::STAGE.iter().any(|entry| entry.0 == name),
            "half" => matches!(
                name,
                "raise" | "arena" | "workshop" | "map" | "tern" | "deep"
            ),
            "small" => name == "chart",
            _ => false,
        })
        .map(|(shape, w, h)| (shape.to_owned(), w, h, true));
    let panorama = [342, 427, 480, 640, 854]
        .into_iter()
        .flat_map(|w| [100, 120, 140, 150, 160, 190].map(|h| (w, h)))
        .chain([
            (160, 150),
            (195, 150),
            (195, 180),
            (384, 150),
            (384, 240),
            (640, 143),
            (960, 143),
        ])
        .filter(move |_| name == "title")
        .map(|(w, h)| (format!("{w}x{h}"), w, h, false));
    ordinary.chain(panorama)
}

pub(super) fn render() -> Result<Files> {
    let mut files = Files::new();
    let mut screen = Screen::new();
    for name in SCENES {
        for (shape, w, h, calm) in crops(name) {
            let path = format!("voyage/{name}-{shape}.png");
            let side = Side::Middle;
            let mut scene = scene(name).context("unknown voyage scene")?;
            scene.resize(w, h, side);
            let input = Input {
                at: 0.5,
                side,
                calm,
                ..Input::default()
            };
            scene.step(&input, &mut Out::default());
            let mut frame = Frame::new(w, h);
            scene.draw(&mut frame, &input);
            let mut rgba = vec![0; (w * h * 4) as usize];
            screen.show(&frame, &scene.mood(&input), &mut rgba);
            let bytes =
                indexed(w as u32, h as u32, &rgba).with_context(|| format!("rendering {path}"))?;
            files.insert(path, bytes);
        }
    }
    for name in FIGURES {
        let path = format!("voyage/figures/{name}.png");
        let (w, h) = folk::figure_size(name).context("unknown figure")?;
        let mut frame = Frame::new(w, h);
        folk::figure(&mut frame, name, 0., None, false);
        let bytes = figure_png(&mut frame)?;
        anyhow::ensure!(bytes.len() < LIMIT, "{path} exceeds 60 KB");
        files.insert(path, bytes);
    }
    Ok(files)
}

/// Figures are painted directly on a transparent ground. Preserve ink zero
/// as the sole transparent palette entry, without a matte or colour reduction.
fn figure_png(frame: &mut Frame) -> Result<Vec<u8>> {
    let (w, h) = (frame.w(), frame.h());
    let mut indices = Vec::with_capacity((w * h) as usize);
    for y in 0..h {
        indices.extend(frame.row(y).iter().map(|ink| ink & !GLOW));
    }
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, w as u32, h as u32);
    encoder.set_color(png::ColorType::Indexed);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_palette(RGB.as_flattened());
    encoder.set_trns([0].as_slice());
    encoder.set_compression(png::Compression::High);
    encoder.set_filter(png::Filter::NoFilter);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(&indices)?;
    writer.finish()?;
    Ok(bytes)
}

type Colour = [u8; 3];

/// Weighted median cut. Split along the largest colour range in each box.
/// A square-root weight gives tiny lamps and highlights a share of the palette.
fn reduce(samples: &mut [(Colour, u32)], slots: usize, palette: &mut Vec<Colour>) {
    if samples.len() <= slots {
        palette.extend(samples.iter().map(|&(rgb, _)| rgb));
        return;
    }
    let mut low = [255; 3];
    let mut high = [0; 3];
    let mut sum = [0; 3];
    let mut total = 0;
    for &(rgb, count) in samples.iter() {
        for i in 0..3 {
            low[i] = low[i].min(rgb[i]);
            high[i] = high[i].max(rgb[i]);
            sum[i] += u32::from(rgb[i]) * count;
        }
        total += count;
    }
    if slots == 1 {
        palette.push(sum.map(|value| ((value + total / 2) / total) as u8));
        return;
    }
    let axis = (0..3).max_by_key(|&i| high[i] - low[i]).unwrap_or_default();
    samples.sort_unstable_by_key(|&(rgb, _)| (rgb[axis], rgb));
    let mut weight = 0;
    let mid = samples
        .iter()
        .position(|&(_, count)| {
            weight += count;
            weight * 2 >= total
        })
        .unwrap_or_default()
        + 1;
    let (a, b) = samples.split_at_mut(mid.clamp(slots / 2, samples.len() - slots / 2));
    reduce(a, slots / 2, palette);
    reduce(b, slots / 2, palette);
}

fn indexed(w: u32, h: u32, rgba: &[u8]) -> Result<Vec<u8>> {
    let pixels = rgba.as_chunks::<4>().0;
    let mut colours = BTreeMap::<Colour, u32>::new();
    for &[r, g, b, _] in pixels {
        *colours.entry([r, g, b]).or_default() += 1;
    }
    let mut samples: Vec<_> = colours.iter().map(|(&rgb, &n)| (rgb, n.isqrt())).collect();
    for slots in [256, 128, 64, 32] {
        let mut palette = Vec::with_capacity(slots);
        reduce(&mut samples, slots, &mut palette);
        for (rgb, index) in &mut colours {
            *index = palette
                .iter()
                .enumerate()
                .min_by_key(|&(_, candidate)| {
                    (0..3)
                        .map(|i| (i32::from(rgb[i]) - i32::from(candidate[i])).pow(2))
                        .sum::<i32>()
                })
                .context("empty still palette")?
                .0 as u32;
        }
        let indices: Vec<_> = pixels
            .iter()
            .map(|&[r, g, b, _]| colours[&[r, g, b]] as u8)
            .collect();
        let mut bytes = Vec::new();
        let mut encoder = png::Encoder::new(&mut bytes, w, h);
        encoder.set_color(png::ColorType::Indexed);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_palette(palette.as_flattened());
        encoder.set_compression(png::Compression::High);
        encoder.set_filter(png::Filter::NoFilter);
        let mut writer = encoder.write_header()?;
        writer.write_image_data(&indices)?;
        writer.finish()?;
        if bytes.len() < LIMIT {
            return Ok(bytes);
        }
    }
    bail!("still exceeds the 60 KB budget")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn every_scene_and_panorama_decodes_as_a_small_indexed_image() -> Result<()> {
        let mut files = Files::new();
        super::super::add(&mut files)?;
        // Fourteen scene stills, 37 responsive title crops and six figures.
        assert_eq!(
            files.keys().filter(|path| path.ends_with(".png")).count(),
            57
        );
        for name in SCENES {
            for (shape, w, h, _) in crops(name) {
                let png = &files[&format!("voyage/{name}-{shape}.png")];
                assert!(png.len() < LIMIT);
                let mut reader = png::Decoder::new(Cursor::new(png)).read_info()?;
                let mut pixels = vec![0; (w * h) as usize];
                let info = reader.next_frame(&mut pixels)?;
                assert_eq!(
                    (info.width, info.height, info.color_type),
                    (w as u32, h as u32, png::ColorType::Indexed)
                );
                assert!(pixels.iter().any(|&v| v != pixels[0]));
            }
        }
        Ok(())
    }

    #[test]
    fn figures_keep_their_dimensions_and_transparent_ground() -> Result<()> {
        let mut files = Files::new();
        super::super::add(&mut files)?;
        for name in FIGURES {
            let (w, h) = folk::figure_size(name).context("figure size")?;
            let png = &files[&format!("voyage/figures/{name}.png")];
            let mut reader = png::Decoder::new(Cursor::new(png)).read_info()?;
            assert_eq!(reader.info().trns.as_deref(), Some([0].as_slice()));
            let mut pixels = vec![0; (w * h) as usize];
            let info = reader.next_frame(&mut pixels)?;
            assert_eq!((info.width, info.height), (w as u32, h as u32));
            assert!(
                pixels.contains(&0) && pixels.iter().any(|&v| v > 0),
                "{name}"
            );
        }
        Ok(())
    }

    #[test]
    fn lit_gradients_quantize_deterministically() -> Result<()> {
        let pixels: Vec<_> = (0u16..1024)
            .flat_map(|i| [i as u8, (i >> 2) as u8, (i >> 1) as u8, 255])
            .collect();
        let bytes = indexed(32, 32, &pixels)?;
        assert_eq!(indexed(32, 32, &pixels)?, bytes);
        Ok(())
    }
}
