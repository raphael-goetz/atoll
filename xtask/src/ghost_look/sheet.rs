//! Larger, nearest-neighbour proofs. Output goes only to the chosen directory.
use std::path::Path;

use anyhow::Result;

use super::{ICONS, KEYS, TOOLS, art::*, face, ghost, icons, props, save, view::render};

fn enlarge(src: &Image, factor: i32) -> Image {
    Image::draw(src.w * factor, src.h * factor, |x, y| {
        src.at(x / factor, y / factor)
    })
}

fn grid(tiles: &[Image], columns: i32, width: i32) -> Image {
    let rows = (tiles.len() as i32 + columns - 1) / columns;
    Image::draw(columns * width, rows * width, |x, y| {
        let row = columns * (y / width);
        let count = (tiles.len() as i32 - row).min(columns);
        let x = x - (columns - count) * width / 2;
        if !(0..count * width).contains(&x) {
            return rgb(0x070810);
        }
        let tile = &tiles[(row + x / width) as usize];
        let u = (x % width) * tile.w / width;
        let v = (y % width) * tile.h / width;
        let c = tile.at(u, v);
        if c[3] == 0 { rgb(0x121823) } else { c }
    })
}

pub(super) fn write(dir: &Path) -> Result<()> {
    let png = |key: &str, img: &Image| save(&dir.join(format!("{key}.png")), &img.png()?);
    let ghost = ghost::mourner();
    let cloth = ghost::atlas();
    let metal = props::atlas();
    png("shroud", &enlarge(&cloth, 5))?;
    png("ironwork", &enlarge(&metal, 8))?;
    png("face", &enlarge(&face::face(), 3))?;
    let mut views = vec![];
    for (name, yaw) in [("front", 0.), ("side", 90.), ("back", 180.)] {
        let image = render(&ghost, &cloth, 624, yaw, true);
        png(&format!("ghost-{name}"), &image)?;
        views.push(image);
    }
    png("ghost", &grid(&views, 3, 420))?;
    png("ghost-night", &super::view::distances(&ghost, &cloth))?;
    let mut gear = vec![];
    for (i, &(key, _)) in KEYS.iter().enumerate() {
        let img = render(&props::key(i), &metal, 352, 12., false);
        png(key, &img)?;
        gear.push(img);
    }
    for (i, &(key, _, _)) in TOOLS.iter().enumerate() {
        let img = render(&props::implement(i), &metal, 352, 12., false);
        png(key, &img)?;
        gear.push(img);
    }
    png("tools", &grid(&gear, 4, 270))?;
    let mut icons = vec![];
    for &(key, _) in ICONS {
        let icon = icons::icon(key)?;
        png(key, &enlarge(&icon, 12))?;
        icons.push(icon);
    }
    png("abilities", &grid(&icons, 5, 192))?;
    for cue in super::sound::CUES {
        let plot = super::spectrum::plot(&cue.samples());
        png(&format!("sound-{}", cue.key), &plot)?;
    }
    Ok(())
}
