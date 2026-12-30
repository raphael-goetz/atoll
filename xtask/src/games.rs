//! Build the components that Atoll's game templates ship with.

use std::{fs, path::Path, process::Command};

use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub(super) const TEMPLATES: [&str; 4] = ["capture", "ring", "parkour", "ghost-house"];
pub(super) const TARGET: &str = "wasm32-wasip2";

/// Compile the reference games of the SDK into `target/games`. Returns their
/// digests for the release manifest.
pub(super) fn build(root: &Path) -> Result<Vec<Value>> {
    // A target directory of its own: this also runs next to other builds.
    let target = root.join("target/game-templates");
    let mut command = Command::new(env!("CARGO"));
    command
        .args(["build", "--release", "--locked", "-p", "atoll-game-sdk"])
        .args(["--target", TARGET, "--target-dir"])
        .arg(&target);
    for name in TEMPLATES {
        command.args(["--example", name]);
    }
    let status = command
        .current_dir(root)
        .status()
        .context("building the game templates")?;
    ensure!(
        status.success(),
        "the game templates did not build: {status}"
    );

    let out = root.join("target/games");
    fs::create_dir_all(&out)?;
    let mut built = Vec::new();
    for name in TEMPLATES {
        let file = format!("{name}.wasm");
        // Use the example name for distribution even when the cdylib
        // artifact carries the Rust crate name.
        let examples = target.join(TARGET).join("release/examples");
        let library = examples.join(file.replace('-', "_"));
        let artifact = if library.is_file() {
            library
        } else {
            examples.join(&file)
        };
        let bytes = fs::read(artifact).with_context(|| format!("reading {file}"))?;
        // An identical component keeps its file time, so a build that embeds
        // it does not compile the executable again.
        let path = out.join(&file);
        if fs::read(&path).ok().as_deref() != Some(bytes.as_slice()) {
            fs::write(&path, &bytes)?;
        }
        // A build from source checks the component against this digest.
        let digest = format!("{}\n", blake3::hash(&bytes).to_hex());
        fs::write(out.join(format!("{name}.blake3")), digest)?;
        built.push(json!({
            "file": file,
            "size": bytes.len(),
            "sha256": crate::dist::hex(&Sha256::digest(&bytes)),
        }));
    }
    println!("Built target/games");
    Ok(built)
}
