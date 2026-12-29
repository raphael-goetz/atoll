//! Generate named inks and their display colours from the artist's palette.

use std::{env, error::Error, fmt::Write, fs, path::PathBuf};

fn main() -> Result<(), Box<dyn Error>> {
    println!("cargo:rerun-if-changed=palette.txt");
    let mut source = String::new();
    let mut rgb = vec![[0u8; 3]];
    let mut names = vec!["transparent"];
    for line in include_str!("palette.txt").lines() {
        let (name, hex) = line.split_once(" #").ok_or("expected name #rrggbb")?;
        let [_, r, g, b] = u32::from_str_radix(hex, 16)?.to_be_bytes();
        if hex.len() != 6 || names.contains(&name) || rgb.len() >= 128 {
            return Err(format!("invalid palette entry {line}").into());
        }
        let ident = name.to_ascii_uppercase().replace('-', "_");
        writeln!(
            source,
            "/// {name} (#{hex}).\npub const {ident}: super::Ink = {};",
            rgb.len()
        )?;
        names.push(name);
        rgb.push([r, g, b]);
    }
    writeln!(
        source,
        "/// Display colours in ink order, including transparent zero.\npub const RGB: [[u8; 3]; {}] = {rgb:?};",
        rgb.len()
    )?;
    writeln!(
        source,
        "/// Palette names in ink order.\npub const NAMES: [&str; {}] = {names:?};",
        names.len()
    )?;
    fs::write(PathBuf::from(env::var("OUT_DIR")?).join("ink.rs"), source)?;
    Ok(())
}
