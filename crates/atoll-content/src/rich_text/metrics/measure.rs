//! Optional regeneration test using the unpacked, pinned assets. Only column
//! counts and provider selection survive. No pixel masks leave this test.
#![allow(clippy::unwrap_used)]

use std::{fs, path::Path};

use serde_json::Value;

use super::UNIHEX;

fn provider_json(dir: &Path, name: &str) -> Value {
    serde_json::from_slice(&fs::read(dir.join(name)).unwrap()).unwrap()
}

fn measure_unihex(dir: &Path, columns: &mut [u8]) {
    let hex = fs::read_to_string(dir.join("unifont.hex")).unwrap();
    for line in hex.lines() {
        let (point, rows) = line.split_once(':').unwrap();
        let point = usize::from_str_radix(point, 16).unwrap();
        // Unihex trims both margins over the union of 16 scanlines.
        let stride = rows.len() / 16;
        let mut mask = 0_u32;
        for i in 0..16 {
            mask |= u32::from_str_radix(&rows[i * stride..(i + 1) * stride], 16).unwrap();
        }
        let width = if mask == 0 {
            stride * 4 + 1
        } else {
            (32 - mask.leading_zeros() - mask.trailing_zeros()) as usize
        };
        columns[point] = UNIHEX | width as u8;
    }
    let source = provider_json(dir, "unifont.json");
    let provider = source["providers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["hex_file"] == "minecraft:font/unifont.zip")
        .unwrap();
    for range in provider["size_overrides"].as_array().unwrap() {
        let point = |key: &str| range[key].as_str().unwrap().chars().next().unwrap() as usize;
        let width = range["right"].as_u64().unwrap() - range["left"].as_u64().unwrap() + 1;
        for value in &mut columns[point("from")..=point("to")] {
            if *value & UNIHEX != 0 {
                *value = UNIHEX | width as u8;
            }
        }
    }
}

fn measure_bitmaps(dir: &Path, columns: &mut [u8]) {
    let source = provider_json(dir, "default.json");
    // Process in reverse order so earlier providers take precedence.
    for provider in source["providers"].as_array().unwrap().iter().rev() {
        let file = provider["file"]
            .as_str()
            .unwrap()
            .strip_prefix("minecraft:font/")
            .unwrap();
        let sheet = image::open(dir.join(file)).unwrap().into_rgba8();
        let rows = provider["chars"].as_array().unwrap();
        let h = sheet.height() / rows.len() as u32;
        assert_eq!(u64::from(h), provider["height"].as_u64().unwrap_or(8));
        for (row, chars) in rows.iter().enumerate() {
            let chars = chars.as_str().unwrap();
            let w = sheet.width() / chars.chars().count() as u32;
            for (col, c) in chars.chars().enumerate() {
                if c == '\0' {
                    continue;
                }
                let occupied = (0..w).rev().find(|&x| {
                    (0..h).any(|y| sheet.get_pixel(w * col as u32 + x, h * row as u32 + y)[3] != 0)
                });
                columns[c as usize] = occupied.map_or(0, |x| (x + 1) as u8);
            }
        }
    }
}

#[test]
fn measured_font_matches_vanilla_when_assets_are_supplied() {
    let Some(dir) = std::env::var_os("ATOLL_FONT_ASSETS") else {
        return;
    };
    let dir = Path::new(&dir);
    assert_eq!(
        provider_json(dir, "space.json")["providers"][0]["advances"],
        serde_json::json!({" ":4, "\u{200c}":0})
    );
    // The Java missing glyph spans five columns.
    let mut columns = vec![5; 0x110000];
    measure_unihex(dir, &mut columns);
    measure_bitmaps(dir, &mut columns);
    let ascii = &mut columns[usize::from(b'!')..=usize::from(b'~')];
    let json = serde_json::to_string(ascii).unwrap() + "\n";
    ascii.fill(5);
    let mut unicode = Vec::new();
    let mut previous = None;
    for (point, width) in columns.into_iter().enumerate() {
        if previous != Some(width) {
            unicode.extend_from_slice(&(point as u32).to_be_bytes()[1..]);
            unicode.push(width);
            previous = Some(width);
        }
    }
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("data");
    let ascii = path.join("ascii_columns.json");
    let ranges = path.join("unicode_columns.bin");
    if std::env::var("ATOLL_BLESS_FONT").as_deref() == Ok("1") {
        fs::write(&ascii, &json).unwrap();
        fs::write(&ranges, &unicode).unwrap();
    }
    assert_eq!(fs::read_to_string(ascii).unwrap(), json);
    assert_eq!(fs::read(ranges).unwrap(), unicode);
}
