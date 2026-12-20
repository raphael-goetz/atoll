//! Rust development automation invoked through `cargo xtask`.

mod tokens;

use std::{path::Path, process::Command};

use anyhow::{Context, Result, bail, ensure};

fn main() -> Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .context("missing workspace root")?;
    let args: Vec<_> = std::env::args().skip(1).collect();
    match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["--version"] => println!("{} {}", env!("CARGO_PKG_NAME"), env!("CARGO_PKG_VERSION")),
        ["ui-gallery"] => {
            // Only the SSR target depends on atoll-ui. The token generator must
            // still build when the stylesheet embedded by atoll-ui is missing.
            let status = Command::new(env!("CARGO"))
                .args([
                    "run",
                    "--quiet",
                    "--locked",
                    "-p",
                    "xtask",
                    "--example",
                    "ui-gallery",
                ])
                .current_dir(root)
                .status()
                .context("running the native UI gallery renderer")?;
            ensure!(status.success(), "gallery renderer exited with {status}");
        }
        ["tokens"] => tokens::run(&root.join("design"), false)?,
        ["tokens", "--check"] => tokens::run(&root.join("design"), true)?,
        _ => bail!("usage: cargo xtask <tokens [--check] | ui-gallery | --version>"),
    }
    Ok(())
}
