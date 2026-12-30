//! Build the optional browser layer before the native renderer stages the site.

use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use anyhow::{Context, Result, ensure};
use serde_json::Value;

use crate::studio;

fn workspace<'a>(cwd: &'a Path, compiled: &'a Path) -> &'a Path {
    // A cached xtask can have been built in a different checkout. Resolve
    // the lockfile and WASM from the same tree as the native cargo run.
    cwd.ancestors()
        .find(|dir| dir.join("crates/atoll-site/Cargo.toml").is_file())
        .unwrap_or(compiled)
}

pub(super) fn build(root: &Path, args: &[&str]) -> Result<()> {
    let cwd = std::env::current_dir().context("locating the site workspace")?;
    let root = workspace(&cwd, root);
    // A handout needs neither wasm32 nor the binding generator. Keep the
    // renderer a separate process, so xtask itself doesn't depend on Dioxus.
    let mut render = Command::new(env!("CARGO"));
    render
        .args(["run", "--locked", "-p", "atoll-site", "--"])
        .args(args)
        .env_remove("ATOLL_SITE_PROGRAM");
    let staging = tempfile::tempdir()?;
    if matches!(args, [] | ["--publish", _]) {
        let bundle = staging.path().join("program");
        let bindgen = studio::bindgen_cli(root)?;
        let mut transfer = 0;
        // The home page and the guide never load each other's modules.
        // Build them together but budget each visit independently.
        for (prefix, wasm) in compile(root)? {
            let bindings = staging.path().join(prefix);
            let status = Command::new(&bindgen)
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
            let size = package(&bindings, &bundle, prefix)?;
            if prefix == "reader" {
                ensure!(
                    size <= 60_000,
                    "guide reader exceeds the 60 KB transfer budget"
                );
            } else {
                transfer += size;
            }
        }
        println!("Voyage: {transfer} bytes compressed including tools and bindings");
        ensure!(
            transfer <= 1_600_000,
            "voyage exceeds the 1.6 MB transfer budget"
        );
        render.env("ATOLL_SITE_PROGRAM", bundle);
    }
    let status = render
        .status()
        .context("running the static site renderer")?;
    ensure!(status.success(), "site renderer exited with {status}");
    Ok(())
}

fn compile(root: &Path) -> Result<[(&'static str, PathBuf); 3]> {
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
            "--bin",
            "voyage-tools",
            "--bin",
            "voyage-reader",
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
    let mut renderer = None;
    let mut tools = None;
    let mut reader = None;
    for line in build
        .stdout
        .split(|b| *b == b'\n')
        .filter(|s| !s.is_empty())
    {
        let message: Value = serde_json::from_slice(line)?;
        if message["reason"] == "compiler-artifact"
            && let Some(files) = message["filenames"].as_array()
            && let Some(path) = files
                .iter()
                .filter_map(Value::as_str)
                .find(|s| s.ends_with(".wasm"))
        {
            match message["target"]["name"].as_str() {
                Some("atoll_voyage") => renderer = Some(PathBuf::from(path)),
                Some("voyage-tools") => tools = Some(PathBuf::from(path)),
                Some("voyage-reader") => reader = Some(PathBuf::from(path)),
                _ => {}
            }
        }
    }
    Ok([
        ("tools", tools.context("missing page controls binary")?),
        ("voyage", renderer.context("missing voyage renderer")?),
        ("reader", reader.context("missing guide reader binary")?),
    ])
}

fn asset(dir: &Path, prefix: &str, extension: &str, data: &[u8]) -> Result<(String, usize)> {
    let name = format!("{prefix}-{}.{extension}", blake3::hash(data).to_hex());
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

fn package(bindings: &Path, bundle: &Path, prefix: &str) -> Result<usize> {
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
    fs::create_dir_all(bundle)?;
    let (binary, compressed) = asset(bundle, prefix, "wasm", &wasm)?;
    let module = glue.replace("voyage_bg.wasm", &binary);
    let (_, script) = asset(bundle, prefix, "js", module.as_bytes())?;
    let transfer = compressed + script;
    println!(
        "{prefix}: {} bytes of WASM, {compressed} gzipped + {script} loader = {transfer} bytes",
        wasm.len()
    );
    Ok(transfer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cached_xtask_uses_the_callers_site_checkout() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let compiled = temp.path().join("previous");
        let project = temp.path().join("current");
        let site = project.join("crates/atoll-site");
        fs::create_dir_all(&site)?;
        fs::write(site.join("Cargo.toml"), "")?;
        assert_eq!(workspace(&site, &compiled), project);
        assert_eq!(workspace(&project, &compiled), project);
        assert_eq!(workspace(temp.path(), &compiled), compiled);
        Ok(())
    }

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
        let transfer = package(root, &bundle, "voyage")?;
        assert!(transfer > 0 && transfer < data.len());
        package(root, &bundle, "tools")?;
        package(root, &bundle, "reader")?;
        let reader = format!("reader-{}.wasm", blake3::hash(&data));
        let glue = original.replace("voyage_bg.wasm", &reader);
        let loader = format!("reader-{}.js", blake3::hash(glue.as_bytes()));
        assert_eq!(fs::read_to_string(bundle.join(loader))?, glue);
        assert_eq!(fs::read(bundle.join(reader))?, data);
        assert!(
            bundle
                .join(format!("tools-{}.wasm", blake3::hash(&data)))
                .is_file()
        );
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
        assert!(package(root, &root.join("bad"), "voyage").is_err());
        Ok(())
    }
}
