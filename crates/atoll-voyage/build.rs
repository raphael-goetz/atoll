//! Validate the shared palette and embed the artwork in deterministic order.

#[path = "build/pack.rs"]
mod pack;
#[path = "build/png.rs"]
mod picture;

use atoll_tide::{GLOW, Ink, RGB};
use picture::Image;
use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    error::Error,
    fmt::Write,
    fs,
    path::{Path, PathBuf},
};
type Result<T> = std::result::Result<T, Box<dyn Error>>;

fn main() -> Result<()> {
    println!("cargo:rerun-if-changed=art");
    let out = PathBuf::from(env::var("OUT_DIR")?);
    let palette = RGB
        .iter()
        .enumerate()
        .skip(1)
        .map(|(i, &rgb)| (rgb, i as Ink))
        .collect();
    let mut source = String::new();
    let mut sizes = Vec::new();
    let mut modules = BTreeSet::new();
    for dir in children(Path::new("art"))?
        .into_iter()
        .filter(|p| p.is_dir())
    {
        let owner = stem(&dir)?;
        let module = identifier(owner)?.to_ascii_lowercase();
        if !modules.insert(module.clone()) {
            return Err(format!("duplicate artwork folder {owner}").into());
        }
        writeln!(source, "/// Artwork for {owner}.\npub mod {module} {{")?;
        let mut names = BTreeSet::new();
        let mut masks = BTreeSet::new();
        let files = children(&dir)?;
        for path in &files {
            if path.extension().is_none_or(|s| s != "png") {
                continue;
            }
            let stem = stem(path)?;
            if stem.ends_with(".glow") {
                continue;
            }
            let (base, count) = parse_name(stem).map_err(|e| format!("{}: {e}", path.display()))?;
            let name = identifier(base)?.to_ascii_uppercase();
            if !names.insert(name.clone()) {
                return Err(format!("{}: duplicate art name {name}", path.display()).into());
            }
            let image = picture::read(path)?;
            let mut ink =
                indices(&image, &palette).map_err(|e| format!("{}: {e}", path.display()))?;
            for mask in [
                dir.join(format!("{stem}.glow.png")),
                dir.join(format!("{base}.glow.png")),
            ] {
                if mask.is_file() {
                    let glow = picture::read(&mask)?;
                    apply_mask(&mut ink, &image, &glow)
                        .map_err(|e| format!("{}: {e}", mask.display()))?;
                    masks.insert(mask);
                    break;
                }
            }
            let frames = count.unwrap_or(1);
            if !image.width.is_multiple_of(frames) {
                return Err(format!(
                    "{}: width {} does not divide into {frames} frames",
                    path.display(),
                    image.width
                )
                .into());
            }
            let (w, h) = (image.width / frames, image.height);
            let (ax, ay) = if base.starts_with("layer-") {
                (0, 0)
            } else {
                (w / 2, h - 1)
            };
            let mut packed = 0;
            writeln!(source, "/// {stem}, {w} by {h} pixels per picture.")?;
            if count.is_some() {
                writeln!(
                    source,
                    "pub static {name}: atoll_tide::Strip = {{ static FRAMES:[atoll_tide::Sprite;{frames}] = ["
                )?;
            } else {
                write!(source, "pub static {name}: atoll_tide::Sprite = ")?;
            }
            for i in 0..frames {
                let pixels: Vec<_> = ink
                    .chunks_exact(image.width)
                    .flat_map(|row| row[i * w..(i + 1) * w].iter().copied())
                    .collect();
                let bytes = pack::pack(&pixels);
                let file = format!("{module}-{name}-{i}.ink");
                fs::write(out.join(&file), &bytes)?;
                packed += bytes.len();
                let end = if count.is_some() { ',' } else { ';' };
                writeln!(
                    source,
                    "atoll_tide::Sprite::packed({w},{h},{ax},{ay},include_bytes!({file:?})){end}"
                )?;
            }
            if count.is_some() {
                writeln!(source, "]; atoll_tide::Strip::new(&FRAMES) }};")?;
            }
            sizes.push((format!("{owner}/{stem}"), ink.len(), packed));
        }
        for file in files {
            if file.to_string_lossy().ends_with(".glow.png") && !masks.contains(&file) {
                return Err(format!("{}: glow mask has no matching image", file.display()).into());
            }
        }
        writeln!(source, "}}")?;
    }
    writeln!(
        source,
        "/// File, original ink bytes and packed bytes.\n#[cfg(not(target_arch=\"wasm32\"))]\npub const SIZES:&[(&str,usize,usize)]=&{sizes:?};"
    )?;
    fs::write(out.join("art.rs"), source)?;
    Ok(())
}

fn children(dir: &Path) -> Result<Vec<PathBuf>> {
    if !dir.try_exists()? {
        return Ok(Vec::new());
    }
    let mut paths = Vec::new();
    for item in fs::read_dir(dir)? {
        let item = item?;
        if !item.file_name().to_string_lossy().starts_with('.') {
            paths.push(item.path());
        }
    }
    paths.sort();
    Ok(paths)
}

fn stem(path: &Path) -> Result<&str> {
    path.file_stem()
        .and_then(|s| s.to_str())
        .ok_or_else(|| format!("{}: expected a UTF-8 name", path.display()).into())
}

fn identifier(name: &str) -> Result<String> {
    if name.is_empty()
        || name.starts_with(|c: char| c.is_ascii_digit())
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
    {
        return Err(format!("invalid art name {name:?}, use letters, numbers, underscores and hyphens starting with a letter").into());
    }
    Ok(name.replace('-', "_"))
}
fn parse_name(stem: &str) -> Result<(&str, Option<usize>)> {
    if let Some((base, count)) = stem.rsplit_once('@') {
        let n = count.parse().map_err(|_| "expected frame count after @")?;
        if n == 0 {
            return Err("frame count must be positive".into());
        }
        Ok((base, Some(n)))
    } else {
        Ok((stem, None))
    }
}
fn indices(image: &Image, palette: &BTreeMap<[u8; 3], Ink>) -> Result<Vec<Ink>> {
    image
        .pixels
        .iter()
        .enumerate()
        .map(|(i, &[r, g, b, a])| {
            match a {
                0 => return Ok(0),
                255 => {
                    if let Some(&ink) = palette.get(&[r, g, b]) {
                        return Ok(ink);
                    }
                }
                _ => {}
            }
            let reason = if a == 255 {
                "colour outside palette"
            } else {
                "alpha must be 0 or 255"
            };
            Err(format!(
                "pixel ({}, {}) #{r:02X}{g:02X}{b:02X} alpha {a}: {reason}",
                i % image.width,
                i / image.width
            )
            .into())
        })
        .collect()
}
fn apply_mask(ink: &mut [Ink], image: &Image, mask: &Image) -> Result<()> {
    if (image.width, image.height) != (mask.width, mask.height) {
        return Err(format!(
            "expected {}x{}, got {}x{}",
            image.width, image.height, mask.width, mask.height
        )
        .into());
    }
    let use_alpha = mask.pixels.iter().any(|p| p[3] == 0);
    for (i, (ink, &[r, g, b, a])) in ink.iter_mut().zip(&mask.pixels).enumerate() {
        if !matches!(a, 0 | 255) {
            return Err(format!(
                "pixel ({}, {}) #{r:02X}{g:02X}{b:02X} alpha {a}: expected hard edges",
                i % mask.width,
                i / mask.width
            )
            .into());
        }
        if *ink != 0 && a == 255 && (use_alpha || r | g | b != 0) {
            *ink |= GLOW;
        }
    }
    Ok(())
}
