//! Run the golden traces of the pose sampler and the animation runtime as
//! browser-target WASM (CT-041). `cargo test` runs the same programs natively.
//! Both compare every value bit by bit through one digest, so the tolerance
//! between Studio and the server is zero.

use std::{
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use anyhow::{Context, Result, ensure};
use serde_json::Value;

const TRACES: [&str; 2] = ["rig_trace", "animation_trace"];

pub(super) fn run(root: &Path) -> Result<()> {
    let bindgen = super::studio::bindgen_cli(root)?;
    let build = Command::new(env!("CARGO"))
        .args(["test", "--locked", "--no-run", "-p", "atoll-model"])
        .args(["--target", "wasm32-unknown-unknown"])
        .args(TRACES.iter().flat_map(|name| ["--test", name]))
        .arg("--message-format=json-render-diagnostics")
        .current_dir(root)
        .stderr(Stdio::inherit())
        .output()
        .context("building the traces for wasm32-unknown-unknown")?;
    ensure!(build.status.success(), "the traces do not build for WASM");
    let bindings = tempfile::tempdir()?;
    for name in TRACES {
        let wasm = executable(&build.stdout, name)?
            .with_context(|| format!("Cargo did not report the program {name}"))?;
        let status = Command::new(&bindgen)
            .args(["--target", "nodejs", "--out-name", name, "--out-dir"])
            .arg(bindings.path())
            .arg(wasm)
            .status()
            .context("generating the loader of a trace")?;
        ensure!(status.success(), "wasm-bindgen exited with {status}");
        // A failed assertion traps, which ends Node with an error.
        let status = Command::new("node")
            .arg(bindings.path().join(format!("{name}.js")))
            .status()
            .context("starting node, which runs the traces")?;
        ensure!(
            status.success(),
            "{name} differs between WASM and native code"
        );
        println!("{name}: WASM gives the native digest");
    }
    Ok(())
}

/// The program that Cargo reported for one test target.
fn executable(messages: &[u8], name: &str) -> Result<Option<PathBuf>> {
    for line in messages.split(|byte| *byte == b'\n') {
        if line.is_empty() {
            continue;
        }
        let message: Value = serde_json::from_slice(line)?;
        if message["reason"] == "compiler-artifact"
            && message["target"]["name"] == name
            && let Some(path) = message["executable"].as_str()
        {
            return Ok(Some(path.into()));
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_program_of_a_trace_is_found_in_cargos_messages() -> Result<()> {
        let messages =
            br#"{"reason":"compiler-artifact","target":{"name":"rig_trace"},"executable":null}
{"reason":"compiler-artifact","target":{"name":"rig_trace"},"executable":"/t/rig.wasm"}
{"reason":"build-finished","success":true}
"#;
        assert_eq!(
            executable(messages, "rig_trace")?,
            Some(PathBuf::from("/t/rig.wasm"))
        );
        assert_eq!(executable(messages, "animation_trace")?, None);
        Ok(())
    }
}
