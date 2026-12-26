//! Keep just the names from the block catalog used by the pinned engine.

use std::{env, fs, path::Path};

use serde::Deserialize;

#[derive(Deserialize)]
struct Catalog {
    blocks: Vec<Block>,
}

#[derive(Deserialize)]
struct Block {
    name: String,
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let catalog = "../../vendor/pumpkin/assets/blocks.json";
    println!("cargo::rerun-if-changed={catalog}");
    let catalog: Catalog = serde_json::from_slice(&fs::read(catalog)?)?;
    let mut names: Vec<_> = catalog.blocks.into_iter().map(|block| block.name).collect();
    names.sort_unstable();
    let output = env::var("OUT_DIR")?;
    fs::write(
        Path::new(&output).join("block_names.rs"),
        format!("&{names:?}"),
    )?;
    Ok(())
}
