//! Studio pictures, the social preview and the island icons.

use std::{collections::BTreeMap, fs, io::Cursor, path::Path};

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

const ICONS: [(&str, &[u8]); 5] = [
    ("icon.svg", include_bytes!("../pictures/icon.svg")),
    (
        "favicon-16.png",
        include_bytes!("../pictures/favicon-16.png"),
    ),
    ("favicon.png", include_bytes!("../pictures/favicon.png")),
    (
        "apple-touch-icon.png",
        include_bytes!("../pictures/apple-touch-icon.png"),
    ),
    ("icon-512.png", include_bytes!("../pictures/icon-512.png")),
];

pub(crate) fn icons() -> BTreeMap<String, Vec<u8>> {
    ICONS
        .into_iter()
        .map(|(name, bytes)| (name.to_owned(), bytes.to_vec()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::Result;

    #[test]
    fn missing_corrupt_and_wrong_size_pictures_are_reported_together() -> Result<()> {
        let root = tempfile::tempdir()?;
        let dir = root.path().join("crates/atoll-site/pictures");
        fs::create_dir_all(&dir)?;
        fs::write(dir.join(SHOTS[0].0), b"RIFF")?;
        fs::write(dir.join("preview.png"), &icons()["favicon.png"])?;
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
    fn icons_keep_their_grid_and_dimensions() -> Result<()> {
        let images = icons();
        let svg = std::str::from_utf8(&images["icon.svg"])?;
        assert!(svg.contains("viewBox=\"0 0 16 16\"") && svg.contains("<title>Atoll</title>"));
        assert!(svg.contains("crispEdges") && !svg.contains("href=") && !svg.contains("<script"));
        for (name, side) in [
            ("favicon-16.png", 16),
            ("favicon.png", 32),
            ("apple-touch-icon.png", 180),
            ("icon-512.png", 512),
        ] {
            assert_eq!(png_size(&images[name]), Some((side, side)));
            let mut reader = png::Decoder::new(Cursor::new(&images[name])).read_info()?;
            let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
            reader.next_frame(&mut pixels)?;
            reader.finish()?;
            assert!(pixels.windows(2).any(|p| p[0] != p[1]));
        }
        Ok(())
    }
}
