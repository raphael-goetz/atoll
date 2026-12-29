//! Embed the voyage artwork.
use std::{env, fs, path::PathBuf};
fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-changed=art");
    fs::write(PathBuf::from(env::var("OUT_DIR")?).join("art.rs"), "")?;
    Ok(())
}
