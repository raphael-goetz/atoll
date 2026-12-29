//! Offline renderer for `cargo xtask site`. No client runtime is needed.

mod art;
mod assets;
mod audit;
mod config;
mod docs;
mod export;
mod facts;
mod home;
mod hosting;
mod islands;
mod notices;
mod numbers;
mod page;
mod press;
mod program;
mod style;
#[cfg(test)]
mod tests;

use std::path::Path;

use anyhow::{Context, Result, bail};

fn main() -> Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .context("missing workspace root")?;
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    match args.as_slice() {
        [] => export::directory(root, &root.join("target/site")),
        [flag, file] if flag == "--single" && !file.is_empty() => {
            export::single(root, Path::new(file))
        }
        [flag, file] if flag == "--publish" && !file.is_empty() => {
            export::publish(root, Path::new(file), &root.join("target"))
        }
        _ => bail!("usage: cargo xtask site [--single FILE | --publish FILE]"),
    }
}
