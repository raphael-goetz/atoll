//! Checks for the pictures that travel without the browser program.
use super::{BANNER, BLACK, Image, PERIOD, Poster, Result, WHITE, picture};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

#[test]
fn the_stills_match_the_opening_frame_at_each_public_size() -> Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for (name, size) in [
        ("design/banner.png", BANNER),
        ("design/social.png", (1280, 640)),
        ("crates/atoll-site/pictures/preview.png", (1200, 630)),
    ] {
        let path = root.join(name);
        let image = picture::read(&path)?;
        assert_eq!((image.width, image.height), size, "{name}");
        assert!(fs::metadata(path)?.len() < 200_000);
        let poster = Poster::new(size)?;
        assert!(
            image.pixels == poster.paint(0.).pixels,
            "{name} needs a fresh export"
        );
        check_layout(&image);
    }
    Ok(())
}

// Measure the actual ink, independently of the placement math in the renderer.
fn check_layout(image: &Image) {
    let (w, h) = (image.width, image.height);
    let mut bounds = [(w, 0, h, 0); 2];
    for (n, &rgba) in image.pixels.iter().enumerate() {
        assert_eq!(rgba[3], 255);
        if rgba == BLACK {
            continue;
        }
        let (x, y) = (n % w, n / w);
        let caption = y >= h * 3 / 4;
        if caption {
            assert_eq!(rgba, WHITE);
        }
        let (left, right, top, bottom) = &mut bounds[usize::from(caption)];
        *left = (*left).min(x);
        *right = (*right).max(x + 1);
        *top = (*top).min(y);
        *bottom = (*bottom).max(y + 1);
    }
    let [(left, right, top, foot), (start, end, cap, bottom)] = bounds;
    assert_eq!((left, right), (start, end));
    assert_eq!(left, w - right);
    assert_eq!(top, h - bottom);
    assert!(top >= 48 && cap >= foot + 32);
    check_glyphs(image, cap, bottom);
}

// Fractional scaling of a whole line can give the same letter different
// shapes in different words. Compare the rendered glyphs, including counters.
fn check_glyphs(image: &Image, top: usize, bottom: usize) {
    let columns: Vec<_> = (0..image.width).collect();
    let painted = |x: usize| (top..bottom).any(|y| image.pixels[y * image.width + x] == WHITE);
    let mut glyphs = columns
        .chunk_by(|&a, &b| painted(a) == painted(b))
        .filter(|run| painted(run[0]));
    let mut seen = BTreeMap::new();
    for ch in "Make Minecraft networks affordable again"
        .chars()
        .filter(|&ch| ch != ' ')
    {
        let run = glyphs.next().expect("missing slogan glyph");
        let bits: Vec<_> = (top..bottom)
            .flat_map(|y| {
                run.iter()
                    .map(move |x| image.pixels[y * image.width + x] == WHITE)
            })
            .collect();
        if let Some(first) = seen.get(&ch) {
            assert!(first == &bits, "inconsistent shape for {ch}");
        } else {
            seen.insert(ch, bits);
        }
    }
    assert!(glyphs.next().is_none());
}

#[test]
fn only_the_wordmark_moves_and_the_loop_repeats() -> Result<()> {
    let poster = Poster::new(BANNER)?;
    let first = poster.paint(0.);
    let middle = poster.paint(PERIOD / 2.);
    assert!(first.pixels == poster.paint(PERIOD).pixels);
    assert!(first.pixels != middle.pixels);
    let caption = first.width * 310;
    assert!(first.pixels[caption..] == middle.pixels[caption..]);
    Ok(())
}

#[test]
fn all_lighting_phases_fit_one_gif_palette() {
    let word = super::letters::Word::new();
    let mut palette = BTreeSet::from([BLACK, WHITE, [0; 4]]);
    for frame in 0..64 {
        word.draw(frame as f32 * 0.1, |_, _, colour| {
            palette.insert(colour);
        });
    }
    assert!(palette.len() <= 256, "loop needs {} colours", palette.len());
}

#[test]
fn only_turf_and_lamplight_carry_colour() {
    let word = super::letters::Word::new();
    for frame in 0..64 {
        word.draw(frame as f32 * 0.1, |x, y, [r, g, b, _]| {
            if x.abs_diff(100).pow(2) + y.abs_diff(57).pow(2) < 440 {
                return; // Warm light reaches the underside of the t.
            }
            if r == g && g == b {
                assert!(matches!(r, 0x1c..=0x37 | 150..=250));
            } else {
                assert!(y < 45 && g > b, "unexpected tint at {x},{y}");
            }
        });
    }
}

#[test]
fn reject_unsupported_layouts_and_mislabeled_images() {
    for args in [
        ["banner", "--size", "170x230"],
        ["social", "--size", "1280x400"],
        ["social", "--film", "2"],
        ["banner", "--out", "loop.gif"],
    ] {
        assert!(super::preview(&args.map(String::from)).is_err());
    }
}

#[test]
fn page_icons_have_their_public_sizes_and_no_transparent_gaps() -> Result<()> {
    let site = Path::new(env!("CARGO_MANIFEST_DIR")).join("../atoll-site/pictures");
    for (name, side) in [
        ("favicon-16.png", 16),
        ("favicon.png", 32),
        ("apple-touch-icon.png", 180),
        ("icon-512.png", 512),
    ] {
        let image = picture::read(&site.join(name))?;
        assert_eq!((image.width, image.height), (side, side), "{name}");
        assert_eq!(image.pixels[0], BLACK, "{name}");
        assert!(image.pixels.iter().all(|pixel| pixel[3] == 255), "{name}");
    }
    let svg = fs::read_to_string(site.join("icon.svg"))?;
    assert!(svg.contains("<title>Atoll</title>") && svg.contains("crispEdges"));
    assert!(svg.contains("fill=\"#000000\""));
    Ok(())
}

#[test]
fn readme_pairs_the_loop_with_a_reduced_motion_still() -> Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let gif = fs::read(root.join("design/banner.gif"))?;
    assert!(gif.starts_with(b"GIF89a") && (10..400_000).contains(&gif.len()));
    assert_eq!(&gif[6..8], &1280u16.to_le_bytes());
    assert_eq!(&gif[8..10], &400u16.to_le_bytes());
    let repeat_forever = b"NETSCAPE2.0\x03\x01\x00\x00";
    assert!(
        gif.windows(repeat_forever.len())
            .any(|data| data == repeat_forever)
    );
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
    assert!(
        fallback.contains("design/banner.gif")
            && fallback.contains("alt=\"Atoll. Make Minecraft networks affordable again.\"")
    );
    Ok(())
}
