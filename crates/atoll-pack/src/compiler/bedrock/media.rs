//! Reuse the files checked by the source renderer. Nothing here resolves an
//! authored path against a filesystem or reads a recording a second time.

mod sounds;
mod texts;

use std::{collections::BTreeMap, io::Cursor};

use atoll_content::{AssetRef, Definition, Glyph};

use super::{Builder, Diagnostic, DiagnosticCode, Renderer};
use crate::compiler::{
    archive::packaging,
    render::{file, location},
};

pub(super) fn generate(out: &mut Builder<'_>, source: &Renderer<'_>) -> Result<(), Diagnostic> {
    pictures(out, source)?;
    sounds::generate(out, source)?;
    texts::generate(out, source)
}

fn resource<'a>(
    source: &'a Renderer<'_>,
    asset: &AssetRef,
    directory: &str,
    suffix: &str,
) -> Result<&'a [u8], Diagnostic> {
    let name = location(&asset.path, &format!("{directory}/"), suffix);
    source
        .files
        .get(&file(&name, directory, suffix))
        .map(Vec::as_slice)
        .ok_or_else(|| {
            Diagnostic::error(
                DiagnosticCode::MissingAsset,
                "/assets",
                "Bedrock could not find a checked pack file.",
            )
        })
}

// Decode only checked PNGs. ALPHA expands palettes and tRNS and adds opaque
// alpha to RGB or grayscale sources without a transparency channel.
pub(super) fn decode_rgba(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), Diagnostic> {
    let bad = || {
        Diagnostic::error(
            DiagnosticCode::InvalidAsset,
            "/assets",
            "Bedrock could not read this picture.",
        )
    };
    let mut options = png::DecodeOptions::default();
    options.set_ignore_text_chunk(true);
    options.set_ignore_iccp_chunk(true);
    let mut decoder = png::Decoder::new_with_options(Cursor::new(bytes), options);
    decoder.set_transformations(png::Transformations::ALPHA | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().map_err(|_| bad())?;
    let size = reader.output_buffer_size().ok_or_else(bad)?;
    let limit = crate::assets::Limits::default().max_decoded_bytes;
    if u64::from(reader.info().width) * u64::from(reader.info().height) > (limit / 4) as u64 {
        return Err(bad());
    }
    let mut pixels = vec![0; size];
    let frame = reader.next_frame(&mut pixels).map_err(|_| bad())?;
    match frame.color_type {
        png::ColorType::Rgba => {}
        png::ColorType::GrayscaleAlpha => {
            pixels.resize(size * 2, 0);
            for i in (0..size / 2).rev() {
                let (gray, alpha) = (pixels[2 * i], pixels[2 * i + 1]);
                pixels[4 * i..4 * i + 4].copy_from_slice(&[gray, gray, gray, alpha]);
            }
        }
        _ => return Err(bad()),
    }
    Ok((frame.width, frame.height, pixels))
}

pub(super) fn encode_rgba(width: u32, height: u32, pixels: &[u8]) -> Result<Vec<u8>, Diagnostic> {
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, width, height);
    encoder.set_color(png::ColorType::Rgba);
    let mut writer = encoder.write_header().map_err(packaging)?;
    writer.write_image_data(pixels).map_err(packaging)?;
    writer.finish().map_err(packaging)?;
    Ok(bytes)
}

// The last two hexadecimal digits select a row and a column. Scale to fit
// one cell, preserving aspect ratio and nearest-neighbour pixel edges.
const CELL: usize = 16;
const PAGE: usize = 16 * CELL;

fn stamp(sheet: &mut [u8], slot: usize, w: usize, h: usize, pixels: &[u8]) {
    let side = w.max(h);
    let fit = |n: usize| ((n * CELL + side / 2) / side).max(1);
    let (width, height) = (fit(w), fit(h));
    let left = slot % 16 * CELL + (CELL - width) / 2;
    let top = slot / 16 * CELL + (CELL - height) / 2;
    for y in 0..height {
        let row = (2 * y + 1) * h / (2 * height);
        for x in 0..width {
            let col = (2 * x + 1) * w / (2 * width);
            let dst = ((top + y) * PAGE + left + x) * 4;
            let src = (row * w + col) * 4;
            sheet[dst..dst + 4].copy_from_slice(&pixels[src..src + 4]);
        }
    }
}

fn pictures(out: &mut Builder<'_>, source: &Renderer<'_>) -> Result<(), Diagnostic> {
    let mut pages = BTreeMap::new();
    for entry in &source.content.entries {
        let Definition::Font(font) = &entry.definition else {
            continue;
        };
        let mut adjusted = false;
        for (name, glyph) in &font.glyphs {
            let Glyph::Bitmap {
                source: asset,
                height,
                ascent,
                ..
            } = glyph
            else {
                adjusted = true;
                continue;
            };
            let code = out.index.pictures[&entry.id][name].character as usize;
            let page = pages
                .entry(code >> 8)
                .or_insert_with(|| vec![0; PAGE * PAGE * 4]);
            let (w, h, rgba) = decode_rgba(resource(source, asset, "textures", ".png")?)?;
            stamp(page, code & 255, w as usize, h as usize, &rgba);
            adjusted |= w.max(h) > CELL as u32 || *height != 8 || *ascent != 8;
        }
        if adjusted {
            out.warn(
                entry.id,
                "Bedrock fits icons into fixed cells and ignores custom spacing and height.",
            );
        }
    }
    for (page, pixels) in pages {
        out.put(
            format!("font/glyph_{page:02x}.png"),
            encode_rgba(PAGE as u32, PAGE as u32, &pixels)?,
        )?;
    }
    Ok(())
}
