//! Rust development automation invoked through `cargo xtask`.

mod dist;
mod docs;
mod games;
mod ghost_look;
mod inventory;
#[cfg(test)]
mod packaging;
mod studio;
mod tarball;
mod tokens;
mod traces;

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
        ["studio"] => {
            tokens::run(&root.join("design"), true)?;
            studio::build(root)?;
        }
        ["games"] => {
            games::build(root)?;
        }
        ["ghost-look", rest @ ..] => ghost_look::run(root, rest)?,
        ["site", rest @ ..] => {
            // Keep Dioxus out of the token generator's build graph, as for the gallery.
            let status = Command::new(env!("CARGO"))
                .args(["run", "--locked", "-p", "atoll-site", "--"])
                .args(rest)
                .status()
                .context("running the static site renderer")?;
            ensure!(status.success(), "site renderer exited with {status}");
        }
        ["ui-gallery"] => {
            // Only the examples depend on atoll-ui. The token generator must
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
        ["bench", rest @ ..] => bench(root, rest)?,
        ["dist", rest @ ..] => dist::run(root, dist::parse(rest)?)?,
        ["source-inventory"] | ["source-inventory", _] => {
            dist::source_inventory(root, args.get(1).map_or("HEAD", String::as_str))?;
        }
        ["docs"] => docs::build(root)?,
        ["wasm-traces"] => traces::run(root)?,
        ["tokens"] => tokens::run(&root.join("design"), false)?,
        ["tokens", "--check"] => tokens::run(&root.join("design"), true)?,
        _ => bail!(
            "usage: cargo xtask <tokens [--check] | ui-gallery | site [--single FILE | --publish FILE] | studio | games | ghost-look [--sounds | --sheet DIR] | source-inventory [COMMIT] | dist [--release] [--dry-run] [--target TRIPLE] [--out DIR] [--max-glibc X.Y] | docs | wasm-traces | bench [options] | --version>"
        ),
    }
    Ok(())
}

/// Build the shipped release binaries and the bot driver, then run the CPU
/// benchmark with the remaining arguments. See docs/architecture/benchmarks.md.
fn bench(root: &Path, args: &[&str]) -> Result<()> {
    let mut programs = vec!["atoll-server", "atoll-proxy", "atoll-testkit"];
    // The network on one host also needs `atoll` and the game templates.
    let named = |arg: &&str| arg.split(',').any(|name| name == "host");
    if args.iter().any(named) {
        programs.push("atoll");
        games::build(root)?;
    }
    let status = Command::new(env!("CARGO"))
        .args(["build", "--release", "--locked", "--bins"])
        .args(programs.iter().flat_map(|program| ["-p", program]))
        .current_dir(root)
        .status()
        .context("building release binaries")?;
    ensure!(status.success(), "release build exited with {status}");
    let target = std::env::var_os("CARGO_TARGET_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| root.join("target"));
    let release = target.join("release");
    let status = Command::new(release.join("atoll-bench"))
        .arg("--bin-dir")
        .arg(&release)
        .args(args)
        .current_dir(root)
        .status()
        .context("running atoll-bench")?;
    ensure!(status.success(), "atoll-bench exited with {status}");
    Ok(())
}
