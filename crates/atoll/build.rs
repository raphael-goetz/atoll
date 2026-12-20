//! Generate a table of static byte slices only for self-contained releases.

use std::{env, fs::File, io::Write, path::Path};

#[path = "src/assets.rs"]
mod assets;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-changed=src/assets.rs");
    if cfg!(feature = "embed-studio") {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/studio");
        println!("cargo::rerun-if-changed={}", dir.display());
        let files = assets::names(&dir)
            .map_err(|_| "Run `cargo xtask studio` before building with embed-studio")?;
        let mut table = File::create(Path::new(&env::var("OUT_DIR")?).join("studio.rs"))?;
        writeln!(table, "&[")?;
        for name in files {
            let path = dir.join(&name);
            writeln!(table, "({name:?}, include_bytes!({path:?})),")?;
        }
        writeln!(table, "]")?;
    }
    Ok(())
}
