//! Record build metadata for `--version` and generate a table of static byte
//! slices only for self-contained releases.

use std::{env, fs::File, io::Write, path::Path};

#[path = "src/assets.rs"]
mod assets;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-changed=src/assets.rs");
    // `cargo xtask dist` supplies the source revision and commit date. Other
    // builds report them as unknown instead of reading Git state here.
    for (name, fallback) in [
        ("ATOLL_BUILD_REVISION", "unknown"),
        ("ATOLL_BUILD_DATE", "unknown"),
    ] {
        println!("cargo::rerun-if-env-changed={name}");
        let value = env::var(name)
            .ok()
            .filter(|v| {
                !v.is_empty()
                    && v.len() <= 64
                    && v.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            })
            .unwrap_or_else(|| fallback.to_owned());
        println!("cargo::rustc-env={name}={value}");
    }
    println!(
        "cargo::rustc-env=ATOLL_BUILD_TARGET={}",
        env::var("TARGET")?
    );
    let studio = if cfg!(feature = "embed-studio") {
        "embedded"
    } else {
        "directory"
    };
    println!("cargo::rustc-env=ATOLL_BUILD_STUDIO={studio}");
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
    if cfg!(feature = "embed-games") {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/games");
        println!("cargo::rerun-if-changed={}", dir.display());
        let mut table = File::create(Path::new(&env::var("OUT_DIR")?).join("games.rs"))?;
        writeln!(table, "&[")?;
        for name in ["capture", "ring", "parkour", "ghost-house"] {
            let path = dir.join(format!("{name}.wasm"));
            let bytes = std::fs::read(&path)
                .map_err(|_| "Run `cargo xtask games` before building with embed-games")?;
            let digest = blake3::hash(&bytes).to_hex();
            writeln!(
                table,
                "({name:?}, {:?}, include_bytes!({path:?})),",
                digest.as_str()
            )?;
        }
        writeln!(table, "]")?;
    }
    Ok(())
}
