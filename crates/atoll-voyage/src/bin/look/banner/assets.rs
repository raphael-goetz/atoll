//! Checks for the pictures that travel without the browser program.

use super::super::{Result, picture};
use std::{fs, path::Path};

#[test]
fn shared_images_have_their_public_sizes_and_no_transparent_gaps() -> Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let site = root.join("crates/atoll-site/pictures");
    for (path, width, height) in [
        (root.join("design/banner.png"), 960, 400),
        (root.join("design/social.png"), 1280, 640),
        (site.join("preview.png"), 1200, 630),
        (site.join("favicon-16.png"), 16, 16),
        (site.join("favicon.png"), 32, 32),
        (site.join("apple-touch-icon.png"), 180, 180),
        (site.join("icon-512.png"), 512, 512),
    ] {
        let image = picture::read(&path)?;
        assert_eq!(
            (image.width, image.height),
            (width, height),
            "{}",
            path.display()
        );
        assert!(
            image.pixels.iter().all(|pixel| pixel[3] == 255),
            "{}",
            path.display()
        );
        if width == 960 {
            assert!(fs::metadata(path)?.len() < 200_000);
            for rows in image.pixels.chunks_exact(2 * width) {
                let (top, bottom) = rows.split_at(width);
                assert!(
                    top == bottom && top.as_chunks::<2>().0.iter().all(|p| p[0] == p[1]),
                    "banner lost its two-pixel grid"
                );
            }
        }
    }
    let svg = fs::read_to_string(site.join("icon.svg"))?;
    assert!(svg.contains("<title>Atoll</title>") && svg.contains("crispEdges"));
    Ok(())
}

#[test]
fn readme_pairs_the_loop_with_a_reduced_motion_still() -> Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let gif = fs::read(root.join("design/banner.gif"))?;
    assert!(gif.starts_with(b"GIF89a") && (10..3_500_000).contains(&gif.len()));
    assert_eq!(&gif[6..8], &960u16.to_le_bytes());
    assert_eq!(&gif[8..10], &400u16.to_le_bytes());
    assert!(gif.windows(11).any(|name| name == b"NETSCAPE2.0"));
    let readme = fs::read_to_string(root.join("README.md"))?;
    let picture = readme
        .split_once("<picture>")
        .and_then(|(_, s)| s.split_once("</picture>"))
        .ok_or("missing README picture")?
        .0;
    let (source, fallback) = picture
        .split_once("<img ")
        .ok_or("missing README fallback")?;
    assert!(
        source.contains("(prefers-reduced-motion: reduce)") && source.contains("design/banner.png")
    );
    assert!(fallback.contains("design/banner.gif") && fallback.contains("alt=\"Atoll"));
    Ok(())
}
