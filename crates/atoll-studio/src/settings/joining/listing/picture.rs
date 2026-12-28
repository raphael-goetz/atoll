//! The server list takes a PNG of exactly 64 × 64 pixels. Cut and scale any
//! picture to that size here, so that nobody needs another program.
use crate::content::{model::decode_png, raster::Frame};

pub(super) const SIDE: u32 = 64;

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Picture {
    pub png: Vec<u8>,
    /// What happened to the chosen file, if that is worth a sentence.
    pub note: Option<String>,
}

/// Cover the target pixel `at` with source pixels: position and weight.
fn covered(at: u32, side: u32) -> impl Iterator<Item = (u32, u64)> {
    let (start, end) = (at * side, (at + 1) * side);
    (start / SIDE..end.div_ceil(SIDE)).map(move |from| {
        let weight = end.min((from + 1) * SIDE) - start.max(from * SIDE);
        (from, weight.into())
    })
}

fn scale(rgba: &[u8], width: u32, left: u32, top: u32, side: u32) -> Option<Vec<u8>> {
    let pixel = |x: u32, y: u32| {
        let at = (((top + y) as usize) * width as usize + (left + x) as usize) * 4;
        rgba.get(at..at + 4)
    };
    let mut out = Vec::with_capacity((SIDE * SIDE * 4) as usize);
    for y in 0..SIDE {
        for x in 0..SIDE {
            if side <= SIDE {
                // Keep the hard edges of small pixel art.
                out.extend_from_slice(pixel(x * side / SIDE, y * side / SIDE)?);
                continue;
            }
            // Average by coverage. Weigh colours by their opacity, or hidden
            // colours of transparent pixels would darken every edge.
            let (mut color, mut opacity, mut area) = ([0u64; 3], 0u64, 0u64);
            for (from_y, high) in covered(y, side) {
                for (from_x, wide) in covered(x, side) {
                    let source = pixel(from_x, from_y)?;
                    let weight = high * wide;
                    let alpha = weight * u64::from(source[3]);
                    for (sum, channel) in color.iter_mut().zip(source) {
                        *sum += alpha * u64::from(*channel);
                    }
                    opacity += alpha;
                    area += weight;
                }
            }
            let round = |sum: u64, by: u64| ((sum + by / 2) / by.max(1)) as u8;
            out.extend(color.map(|sum| round(sum, opacity)));
            out.push(round(opacity, area));
        }
    }
    Some(out)
}

fn encode(rgba: &[u8]) -> Option<Vec<u8>> {
    let opaque = rgba.as_chunks::<4>().0.iter().all(|p| p[3] == u8::MAX);
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, SIDE, SIDE);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(png::Compression::High);
    encoder.set_color(if opaque {
        png::ColorType::Rgb
    } else {
        png::ColorType::Rgba
    });
    let mut writer = encoder.write_header().ok()?;
    if opaque {
        let rgb: Vec<u8> = rgba
            .as_chunks::<4>()
            .0
            .iter()
            .flat_map(|p| [p[0], p[1], p[2]])
            .collect();
        writer.write_image_data(&rgb).ok()?;
    } else {
        writer.write_image_data(rgba).ok()?;
    }
    writer.finish().ok()?;
    Some(out)
}

/// Make a server list picture of any PNG, or say what to choose instead.
pub(super) fn cut(bytes: &[u8]) -> Result<Picture, String> {
    let bad = || "Choose a PNG picture of at most 4096 × 4096 pixels.".to_owned();
    let image = decode_png(bytes).ok_or_else(bad)?;
    let (width, height) = (image.width, image.height);
    let side = width.min(height);
    let (left, top) = ((width - side) / 2, (height - side) / 2);
    let rgba = scale(&image.rgba, width, left, top, side).ok_or_else(bad)?;
    let mut notes = Vec::new();
    if width != height {
        notes.push("The picture is not square, so players see its middle.".to_owned());
    }
    if side < SIDE {
        notes.push(format!(
            "The picture has only {width} × {height} pixels and looks coarse. {SIDE} × {SIDE} or more looks better."
        ));
    }
    Ok(Picture {
        png: encode(&rgba).ok_or_else(bad)?,
        note: (!notes.is_empty()).then(|| notes.join(" ")),
    })
}

/// The pixels of a picture for a canvas. Players only see this exact size.
pub(super) fn frame(png: &[u8]) -> Option<Frame> {
    let image = decode_png(png).filter(|image| image.width == SIDE && image.height == SIDE)?;
    Some(Frame {
        width: SIDE as usize,
        height: SIDE as usize,
        rgba: image.rgba,
    })
}
