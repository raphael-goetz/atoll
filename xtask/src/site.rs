//! Build the optional browser layer before the native renderer stages the site.

use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use anyhow::{Context, Result, ensure};
use serde_json::Value;

use crate::studio;

pub(super) fn build(root: &Path, args: &[&str]) -> Result<()> {
    // A handout needs neither wasm32 nor the binding generator. Keep the
    // renderer a separate process, so xtask itself doesn't depend on Dioxus.
    let mut render = Command::new(env!("CARGO"));
    render
        .args(["run", "--locked", "-p", "atoll-site", "--"])
        .args(args)
        .env_remove("ATOLL_SITE_PROGRAM");
    let staging = tempfile::tempdir()?;
    if matches!(args, [] | ["--publish", _]) {
        let bindings = staging.path().join("bindings");
        let bundle = staging.path().join("program");
        let bindgen = studio::bindgen_cli(root)?;
        let wasm = compile(root)?;
        // As in Studio, this mode emits a self-starting ES module. No second
        // script, bundler, or Deno executable needs to accompany the page.
        let status = Command::new(bindgen)
            .args([
                "--target",
                "deno",
                "--no-typescript",
                "--remove-name-section",
                "--out-name",
                "voyage",
                "--out-dir",
            ])
            .arg(&bindings)
            .arg(wasm)
            .status()
            .context("generating voyage bindings")?;
        ensure!(status.success(), "wasm-bindgen exited with {status}");
        package(&bindings, &bundle)?;
        render.env("ATOLL_SITE_PROGRAM", bundle);
    }
    let status = render
        .status()
        .context("running the static site renderer")?;
    ensure!(status.success(), "site renderer exited with {status}");
    Ok(())
}

fn compile(root: &Path) -> Result<PathBuf> {
    let build = Command::new(env!("CARGO"))
        .args([
            "build",
            "--locked",
            "--profile",
            "studio-wasm",
            "--config",
            "profile.studio-wasm.opt-level=\"s\"",
            "--config",
            "profile.studio-wasm.package.atoll-tide.opt-level=3",
            "--target",
            "wasm32-unknown-unknown",
            "-p",
            "atoll-voyage",
            "--lib",
            "--message-format=json-render-diagnostics",
        ])
        .current_dir(root)
        .stderr(Stdio::inherit())
        .output()
        .context("building the voyage for wasm32-unknown-unknown")?;
    ensure!(
        build.status.success(),
        "voyage build exited with {}",
        build.status
    );
    // Library artifacts have no executable field. Use Cargo's paths, which
    // also work with a shared target directory or a cross build.
    for line in build
        .stdout
        .split(|b| *b == b'\n')
        .filter(|s| !s.is_empty())
    {
        let message: Value = serde_json::from_slice(line)?;
        if message["reason"] == "compiler-artifact"
            && message["target"]["name"] == "atoll_voyage"
            && let Some(files) = message["filenames"].as_array()
            && let Some(path) = files
                .iter()
                .filter_map(Value::as_str)
                .find(|s| s.ends_with(".wasm"))
        {
            return Ok(path.into());
        }
    }
    anyhow::bail!("Cargo did not report the voyage WebAssembly library")
}

fn asset(dir: &Path, extension: &str, data: &[u8]) -> Result<(String, usize)> {
    let name = format!("voyage-{}.{extension}", blake3::hash(data).to_hex());
    fs::write(dir.join(&name), data)?;
    // Hosts that negotiate precompressed siblings can serve these. Static
    // file hosts still have the original bytes at every URL in the module.
    let size = if let Some(gzip) = crate::gzip::smaller(data)? {
        fs::write(dir.join(format!("{name}.gz")), &gzip)?;
        gzip.len()
    } else {
        data.len()
    };
    Ok((name, size))
}

fn package(bindings: &Path, bundle: &Path) -> Result<()> {
    let wasm = fs::read(bindings.join("voyage_bg.wasm"))?;
    let glue = fs::read_to_string(bindings.join("voyage.js"))?;
    ensure!(
        wasm.starts_with(b"\0asm")
            && glue.contains("voyage_bg.wasm")
            && glue.contains("WebAssembly.instantiateStreaming(")
            && glue.contains("wasm.__wbindgen_start()")
            && !glue.contains("Deno.")
            && !glue
                .lines()
                .any(|line| line.trim_start().starts_with("import ")),
        "expected a self-starting browser module with no external imports"
    );
    fs::create_dir(bundle)?;
    let (binary, compressed) = asset(bundle, "wasm", &wasm)?;
    let module = glue.replace("voyage_bg.wasm", &binary);
    let (_, script) = asset(bundle, "js", module.as_bytes())?;
    let transfer = compressed + script;
    println!(
        "Voyage: {} bytes of WASM, {compressed} gzipped + {script} loader = {transfer} bytes",
        wasm.len()
    );
    ensure!(
        transfer <= 1_600_000,
        "voyage exceeds the 1.6 MB transfer budget"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loader_resolves_hashed_sibling_and_compression_round_trips() -> Result<()> {
        use std::io::Read;
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let data = b"\0asm".repeat(512);
        fs::write(root.join("voyage_bg.wasm"), &data)?;
        let original =
            "WebAssembly.instantiateStreaming('voyage_bg.wasm'); wasm.__wbindgen_start()";
        fs::write(root.join("voyage.js"), original)?;
        let bundle = root.join("output");
        package(root, &bundle)?;
        let wasm = format!("voyage-{}.wasm", blake3::hash(&data));
        let module = original.replace("voyage_bg.wasm", &wasm);
        let js = format!("voyage-{}.js", blake3::hash(module.as_bytes()));
        assert_eq!(fs::read_to_string(bundle.join(js))?, module);
        assert_eq!(fs::read(bundle.join(&wasm))?, data);
        let gz = fs::File::open(bundle.join(format!("{wasm}.gz")))?;
        let mut decoded = Vec::new();
        flate2::read::GzDecoder::new(gz).read_to_end(&mut decoded)?;
        assert_eq!(decoded, data);
        fs::write(
            root.join("voyage.js"),
            format!("import 'other';\n{original}"),
        )?;
        assert!(package(root, &root.join("bad")).is_err());
        Ok(())
    }
}
