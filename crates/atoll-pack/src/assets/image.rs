use std::io::Cursor;

use flate2::{Decompress, FlushDecompress, Status};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{
    AssetKind, AssetMetadata, DeclaredKind, Diagnostics, Limits, animation, invalid, take,
};

/// Selects constraints on each sprite, including individual animation cells.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TexturePurpose {
    /// Item sprite with square power-of-two frames.
    Item,
    /// Block sprite with square power-of-two frames.
    Block,
    /// Other textures, including rectangular UI images.
    General,
}

/// Dimensions of a regular grid in glyphs.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct GlyphGrid {
    /// Glyphs across the sheet.
    pub columns: u32,
    /// Glyphs down the sheet.
    pub rows: u32,
}

/// Original PNG sample layout before palette or transparency expansion.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ColorType {
    /// Grayscale.
    Grayscale,
    /// Grayscale with alpha.
    GrayscaleAlpha,
    /// RGB.
    Rgb,
    /// RGB with alpha.
    Rgba,
    /// Palette indices.
    Indexed,
}

/// Verified properties of a single PNG.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ImageMetadata {
    /// Image width in pixels.
    pub width: u32,
    /// Image height in pixels.
    pub height: u32,
    /// Encoded color type.
    pub color_type: ColorType,
    /// True for an alpha channel or a transparency chunk, even if all pixels are opaque.
    pub has_alpha: bool,
}

pub(super) fn validate(
    bytes: &[u8],
    declared: DeclaredKind<'_>,
    limits: &Limits,
) -> Result<(AssetKind, AssetMetadata), Diagnostics> {
    let mut options = png::DecodeOptions::default();
    options.set_ignore_adler32(false);
    options.set_skip_ancillary_crc_failures(false);
    options.set_ignore_text_chunk(true);
    options.set_ignore_iccp_chunk(true);
    let mut decoder = png::Decoder::new_with_options(Cursor::new(bytes), options);
    // Allow room for the palette and small ancillary chunks even with a tiny pixel budget.
    decoder.set_limits(png::Limits {
        bytes: limits.max_decoded_bytes.saturating_add(4096),
    });
    let bad_png = |_| invalid("invalid or truncated PNG");
    let header = decoder.read_header_info().map_err(bad_png)?;
    let (width, height) = (header.width, header.height);
    if width == 0 || height == 0 || width > limits.max_dimension || height > limits.max_dimension {
        return Err(invalid("PNG dimensions out of range"));
    }
    let bytes_per_pixel = header.color_type.samples() * (header.bit_depth as usize).div_ceil(8);
    let decoded = (width as usize)
        .checked_mul(height as usize)
        .and_then(|pixels| pixels.checked_mul(bytes_per_pixel.max(4)));
    if decoded.is_none_or(|n| n > limits.max_decoded_bytes) {
        return Err(invalid("PNG exceeds the decoded byte limit"));
    }
    if limits.max_frames == 0 {
        return Err(invalid("PNG exceeds the frame limit"));
    }

    // Check layout before read_info creates the PNG row buffers.
    let animation = match declared {
        DeclaredKind::Texture { purpose, mcmeta } => {
            let animation = animation::parse(mcmeta, width, height, limits)?;
            let (w, h) = animation
                .as_ref()
                .map_or((width, height), |a| (a.frame_width, a.frame_height));
            if purpose != TexturePurpose::General && (w != h || !w.is_power_of_two()) {
                return Err(invalid(
                    "item and block frames must be square powers of two",
                ));
            }
            animation
        }
        DeclaredKind::FontBitmap(grid) => {
            if grid.columns == 0
                || grid.rows == 0
                || !width.is_multiple_of(grid.columns)
                || !height.is_multiple_of(grid.rows)
            {
                return Err(invalid("glyph grid must divide the bitmap evenly"));
            }
            None
        }
        _ => return Err(invalid("PNG does not match the declared kind")),
    };

    let mut reader = decoder.read_info().map_err(bad_png)?;
    let info = reader.info();
    if info.animation_control.is_some() || info.frame_control.is_some() {
        return Err(invalid("use a PNG frame sheet and .mcmeta instead of APNG"));
    }
    let depth = info.bit_depth as usize;
    let mut palette_size = None;
    let color_type = match info.color_type {
        png::ColorType::Grayscale => ColorType::Grayscale,
        png::ColorType::GrayscaleAlpha => ColorType::GrayscaleAlpha,
        png::ColorType::Rgb => ColorType::Rgb,
        png::ColorType::Rgba => ColorType::Rgba,
        png::ColorType::Indexed => {
            let palette = info
                .palette
                .as_ref()
                .ok_or_else(|| invalid("missing PNG palette"))?;
            let colors = palette.len() / 3;
            if colors == 0
                || !palette.len().is_multiple_of(3)
                || colors > 1 << depth
                || info.trns.as_ref().is_some_and(|t| t.len() > colors)
            {
                return Err(invalid("invalid indexed PNG palette"));
            }
            if colors < 1 << depth {
                palette_size = Some(colors);
            }
            ColorType::Indexed
        }
    };
    let has_alpha =
        info.trns.is_some() || matches!(color_type, ColorType::GrayscaleAlpha | ColorType::Rgba);
    let image = ImageMetadata {
        width,
        height,
        color_type,
        has_alpha,
    };

    // Identity transform preserves packed samples. Each scanline, including
    // each Adam7 pass, consumes one additional filter byte.
    let mut widths = scanline_widths(width, height, info.interlaced);
    let mut filtered_bytes = 0u64;
    while let Some(row) = reader.next_row().map_err(bad_png)? {
        if let Some(colors) = palette_size {
            let pixels = widths
                .next()
                .ok_or_else(|| invalid("unexpected PNG scanline"))?;
            let mask = (1 << depth) - 1;
            let indices = row.data().iter().flat_map(|byte| {
                (0..8)
                    .step_by(depth)
                    .rev()
                    .map(move |shift| (usize::from(*byte) >> shift) & mask)
            });
            if indices.take(pixels).any(|i| i >= colors) {
                return Err(invalid("PNG sample refers to a missing palette entry"));
            }
        }
        filtered_bytes += row.data().len() as u64 + 1;
    }
    reader.finish().map_err(bad_png)?;
    check_stream(&bytes[8..], filtered_bytes)
        .ok_or_else(|| invalid("invalid PNG chunks or compressed data length"))?;

    Ok(match declared {
        DeclaredKind::FontBitmap(grid) => (
            AssetKind::FontBitmap,
            AssetMetadata::FontBitmap { image, grid },
        ),
        _ => (
            AssetKind::Texture,
            AssetMetadata::Texture { image, animation },
        ),
    })
}

// Packed indices have padding at the end of each scanline. Only inspect the
// actual samples in each pass, even when the pass is less than a byte wide.
fn scanline_widths(width: u32, height: u32, interlaced: bool) -> impl Iterator<Item = usize> {
    // Adam7 origins and strides (x, y, dx, dy).
    let passes: &[_] = if interlaced {
        &[
            (0, 0, 8, 8),
            (4, 0, 8, 8),
            (0, 4, 4, 8),
            (2, 0, 4, 4),
            (0, 2, 2, 4),
            (1, 0, 2, 2),
            (0, 1, 1, 2),
        ]
    } else {
        &[(0, 0, 1, 1)]
    };
    passes.iter().flat_map(move |&(x, y, dx, dy)| {
        let pixels = width.saturating_sub(x).div_ceil(dx);
        let lines = if pixels == 0 {
            0
        } else {
            height.saturating_sub(y).div_ceil(dy)
        };
        std::iter::repeat_n(pixels as usize, lines as usize)
    })
}

// The PNG reader deliberately stops inflating after the last expected pixel.
// Require an exact zlib stream, even for an undersized IHDR hiding a large
// expansion. Use a fixed workspace and stop at the first excess byte.
fn check_stream(mut chunks: &[u8], expected: u64) -> Option<()> {
    let mut inflater = Decompress::new(true);
    let mut scratch = [0; 8192];
    let mut finished = false;
    while !chunks.is_empty() {
        let size = u32::from_be_bytes(take(&mut chunks)?) as usize;
        let kind = take::<4>(&mut chunks)?;
        let mut data = chunks.split_off(..size)?;
        chunks.split_off(..4)?; // CRC already checked by png
        match &kind {
            b"acTL" | b"fcTL" | b"fdAT" => return None,
            b"IEND" => {
                return (chunks.is_empty()
                    && size == 0
                    && finished
                    && inflater.total_out() == expected)
                    .then_some(());
            }
            b"IDAT" => {
                while !data.is_empty() {
                    if finished {
                        return None;
                    }
                    let (input, output) = (inflater.total_in(), inflater.total_out());
                    let len = (expected - output + 1).min(scratch.len() as u64) as usize;
                    let status = inflater
                        .decompress(data, &mut scratch[..len], FlushDecompress::None)
                        .ok()?;
                    let consumed = (inflater.total_in() - input) as usize;
                    if inflater.total_out() > expected
                        || (consumed == 0 && inflater.total_out() == output)
                    {
                        return None;
                    }
                    finished = status == Status::StreamEnd;
                    data = &data[consumed..];
                }
            }
            _ => {}
        }
    }
    None
}
