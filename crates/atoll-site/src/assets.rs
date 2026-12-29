//! Owner-supplied pictures and pixel-aligned versions of the Studio mark.

use std::{collections::BTreeMap, fs, io::Cursor, path::Path};

use anyhow::{Result, ensure};
use atoll_ui::{ISLAND_MARK_RECTS, IslandMark};
use dioxus::prelude::*;

// Tight crops keep the live controls legible on a phone. Keep their true
// dimensions alongside their descriptions in both the gallery and press kit.
pub(crate) const SHOTS: [(&str, &str, u32, u32); 3] = [
    (
        "studio-home.webp",
        "Studio Home with a support request, a report and a backup reminder",
        1440,
        476,
    ),
    (
        "studio-new-game.webp",
        "Capture, Ring and Parkour templates in the New game dialog",
        606,
        248,
    ),
    (
        "studio-map.webp",
        "Studio map tools for movement, markers, comparison, cuts, comments and fitting the map",
        628,
        72,
    ),
];

const CARD: (u32, u32) = (1200, 630);

/// Keep the bytes we checked, so a replacement mid-build cannot change the output.
pub(crate) fn pictures(root: &Path, issues: &mut Vec<String>) -> BTreeMap<String, Vec<u8>> {
    let dir = root.join("crates/atoll-site/pictures");
    let mut files = BTreeMap::new();
    for (name, _, width, height) in SHOTS
        .into_iter()
        .chain([("preview.png", "", CARD.0, CARD.1)])
    {
        let bytes = match fs::read(dir.join(name)) {
            Ok(bytes) => bytes,
            Err(error) => {
                if error.kind() == std::io::ErrorKind::NotFound {
                    issues.push(format!("{name} is missing."));
                } else {
                    issues.push(format!("{name} could not be read."));
                }
                continue;
            }
        };
        let (size, kind) = if name == "preview.png" {
            (png_size(&bytes), "PNG")
        } else {
            (webp_size(&bytes), "WebP")
        };
        if size == Some((width, height)) {
            files.insert(name.to_owned(), bytes);
        } else {
            issues.push(format!(
                "{name} must be a valid {width} × {height} {kind} image without metadata such as dates, places or text."
            ));
        }
    }
    files
}

/// The blocks a published PNG may contain. Text, EXIF, time and blocks we do
/// not know can hold a place, a name or a file path.
const PNG_BLOCKS: [&[u8]; 13] = [
    b"IHDR", b"PLTE", b"IDAT", b"IEND", b"tRNS", b"bKGD", b"sBIT", b"pHYs", b"gAMA", b"cHRM",
    b"sRGB", b"iCCP", b"cICP",
];

/// The dimensions of a complete PNG without metadata.
fn png_size(bytes: &[u8]) -> Option<(u32, u32)> {
    let mut blocks = bytes.get(8..)?;
    while !blocks.is_empty() {
        let (head, rest) = blocks.split_at_checked(8)?;
        let length = u32::from_be_bytes(head[..4].try_into().ok()?) as usize;
        if !PNG_BLOCKS.contains(&&head[4..]) {
            return None;
        }
        blocks = rest.get(length.checked_add(4)?..)?;
        if &head[4..] == b"IEND" && !blocks.is_empty() {
            return None;
        }
    }
    let mut options = png::DecodeOptions::default();
    options.set_ignore_adler32(false);
    options.set_skip_ancillary_crc_failures(false);
    options.set_ignore_iccp_chunk(true);
    let mut decoder = png::Decoder::new_with_options(Cursor::new(bytes), options);
    let header = decoder.read_header_info().ok()?;
    let size = (header.width, header.height);
    if size == CARD {
        let mut reader = decoder.read_info().ok()?;
        while reader.next_row().ok()?.is_some() {}
        reader.finish().ok()?;
    }
    Some(size)
}

/// The dimensions of a WebP file with one image block and nothing else. EXIF
/// and XMP need the extended format, which this refuses as a whole.
fn webp_size(bytes: &[u8]) -> Option<(u32, u32)> {
    fn le32(bytes: &[u8]) -> Option<u32> {
        Some(u32::from_le_bytes(bytes.try_into().ok()?))
    }
    let (header, data) = bytes.split_at_checked(20)?;
    let length = le32(&header[16..])? as usize;
    if &header[..4] != b"RIFF"
        || le32(&header[4..8])? as usize != bytes.len() - 8
        || &header[8..12] != b"WEBP"
        || data.len() != length.checked_add(length % 2)?
    {
        return None;
    }
    match &header[12..16] {
        b"VP8 " => {
            let (key, payload) = data.split_at_checked(10)?;
            let tag = u32::from_le_bytes([key[0], key[1], key[2], 0]);
            if tag & 1 != 0 || &key[3..6] != b"\x9d\x01\x2a" || (tag >> 5) as usize >= payload.len()
            {
                return None;
            }
            let size = le32(&key[6..])?;
            Some((size & 0x3fff, (size >> 16) & 0x3fff))
        }
        b"VP8L" if length > 5 && data[0] == 0x2f => {
            let size = le32(&data[1..5])?;
            (size >> 29 == 0).then_some((1 + (size & 0x3fff), 1 + ((size >> 14) & 0x3fff)))
        }
        _ => None,
    }
}

pub(crate) fn icons() -> Result<BTreeMap<String, Vec<u8>>> {
    let mark = dioxus::ssr::render_element(rsx! { IslandMark { size: 32 } });
    let svg = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32" viewBox="0 0 32 32" color="#FAFAFA" role="img"><title>Atoll</title><rect width="32" height="32" fill="#000000"/>{mark}</svg>"##
    );
    Ok(BTreeMap::from([
        ("icon.svg".into(), svg.into_bytes()),
        ("favicon.png".into(), icon_png(32, 2)?),
        // Leave the palm clear of the rounded home-screen mask.
        ("apple-touch-icon.png".into(), icon_png(180, 9)?),
    ]))
}

fn icon_png(side: usize, scale: usize) -> Result<Vec<u8>> {
    let margin = (side - 16 * scale) / 2;
    let mut pixels = vec![[0_u8; 3]; side * side];
    for &(x, y, width, height) in ISLAND_MARK_RECTS {
        let [x, y, width, height] = [x, y, width, height].map(usize::from);
        ensure!(
            x + width <= 16 && y + height <= 16,
            "IslandMark exceeds its grid"
        );
        let left = margin + x * scale;
        let top = margin + y * scale;
        for row in top..top + height * scale {
            let start = row * side + left;
            pixels[start..start + width * scale].fill([250; 3]);
        }
    }
    let mut bytes = Vec::new();
    let size = u32::try_from(side)?;
    let mut encoder = png::Encoder::new(&mut bytes, size, size);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(pixels.as_flattened())?;
    writer.finish()?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_corrupt_and_wrong_size_pictures_are_reported_together() -> Result<()> {
        let root = tempfile::tempdir()?;
        let dir = root.path().join("crates/atoll-site/pictures");
        fs::create_dir_all(&dir)?;
        fs::write(dir.join(SHOTS[0].0), b"RIFF")?;
        fs::write(dir.join("preview.png"), icon_png(32, 2)?)?;
        let mut issues = Vec::new();
        assert!(pictures(root.path(), &mut issues).is_empty());
        assert_eq!(issues.len(), 4);
        for (file, ..) in SHOTS {
            assert!(issues.iter().any(|issue| issue.starts_with(file)));
        }
        assert!(issues.iter().any(|issue| issue.contains("1200 × 630")));
        Ok(())
    }

    #[test]
    fn screenshot_size_requires_a_complete_webp_frame() -> Result<()> {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("pictures");
        let bytes = fs::read(dir.join(SHOTS[0].0))?;
        assert_eq!(webp_size(&bytes), Some((SHOTS[0].2, SHOTS[0].3)));
        assert!(webp_size(&bytes[..bytes.len() - 1]).is_none());
        let card = fs::read(dir.join("preview.png"))?;
        assert_eq!(png_size(&card), Some(CARD));
        assert!(png_size(&card[..card.len() - 1]).is_none());
        Ok(())
    }

    #[test]
    fn pictures_with_metadata_are_refused() -> Result<()> {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("pictures");
        let photo = fs::read(dir.join(SHOTS[0].0))?;
        let mut tagged = photo.clone();
        tagged.extend_from_slice(b"EXIF\x04\0\0\0here");
        let size = u32::try_from(tagged.len() - 8)?.to_le_bytes();
        tagged[4..8].copy_from_slice(&size);
        assert!(webp_size(&photo).is_some() && webp_size(&tagged).is_none());

        for text in [false, true] {
            let mut bytes = Vec::new();
            let mut encoder = png::Encoder::new(&mut bytes, 1, 1);
            if text {
                encoder.add_text_chunk("Comment".into(), "a place".into())?;
            }
            let mut writer = encoder.write_header()?;
            writer.write_image_data(&[0])?;
            writer.finish()?;
            assert_eq!(png_size(&bytes), (!text).then_some((1, 1)));
            bytes.extend_from_slice(b"a note after the end");
            assert!(png_size(&bytes).is_none());
        }
        Ok(())
    }

    #[test]
    fn icons_use_the_studio_mark_on_a_whole_pixel_grid() -> Result<()> {
        let images = icons()?;
        let svg = std::str::from_utf8(&images["icon.svg"])?;
        assert!(svg.contains("ui-mark") && svg.contains("<title>Atoll</title>"));
        for (name, side, scale) in [("favicon.png", 32, 2), ("apple-touch-icon.png", 180, 9)] {
            let mut reader = png::Decoder::new(Cursor::new(&images[name])).read_info()?;
            let mut rgb = vec![0; side * side * 3];
            let info = reader.next_frame(&mut rgb)?;
            assert_eq!(info.width as usize, side);
            assert_eq!(info.height as usize, side);
            let margin = (side - scale * 16) / 2;
            for (i, pixel) in rgb.as_chunks::<3>().0.iter().enumerate() {
                let (x, y) = (i % side, i / side);
                let ink = ISLAND_MARK_RECTS.iter().any(|&(left, top, w, h)| {
                    let [left, top, w, h] = [left, top, w, h].map(usize::from);
                    (margin + left * scale..margin + (left + w) * scale).contains(&x)
                        && (margin + top * scale..margin + (top + h) * scale).contains(&y)
                });
                assert_eq!(pixel, if ink { &[250; 3] } else { &[0; 3] });
            }
        }
        Ok(())
    }
}
