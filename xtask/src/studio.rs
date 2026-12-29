//! Build the Studio static distribution without a JavaScript build toolchain.

#[path = "../../crates/atoll-studio/src/style.rs"]
mod style;

#[path = "../../crates/atoll/src/studio_gzip.rs"]
mod gzip;

// Exercise the exact allowlist used by directory hosting and embed-studio
// without bringing the server runtime into the UI build.
#[cfg(test)]
#[path = "../../crates/atoll/src/assets.rs"]
mod host_assets;

// Every scroll container in the shipped stylesheet must contain its
// absolutely positioned descendants, or they stretch the document.
#[cfg(test)]
#[path = "../../crates/atoll-ui/src/css_audit.rs"]
mod css_audit;

use std::{
    collections::BTreeSet,
    env, fs,
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
};

use anyhow::{Context, Result, ensure};
use serde_json::Value;

pub(super) fn build(root: &Path) -> Result<()> {
    let stylesheet = Command::new(env!("CARGO"))
        .args([
            "run",
            "--locked",
            "--quiet",
            "-p",
            "xtask",
            "--example",
            "studio-css",
        ])
        .current_dir(root)
        .stderr(Stdio::inherit())
        .output()
        .context("rendering the Studio stylesheet")?;
    ensure!(
        stylesheet.status.success(),
        "Studio stylesheet generation failed"
    );
    let bindgen = bindgen_cli(root)?;
    let wasm = build_app(root)?;
    let target = root.join("target");
    fs::create_dir_all(&target)?;
    let staging = tempfile::tempdir_in(&target)?;
    let bindings = staging.path().join("bindings");
    // This bindgen mode emits a self-starting ES module using only browser
    // APIs (fetch and instantiateStreaming). No Deno executable is involved.
    // The web mode would require a separate hand-written JS entry point.
    let status = Command::new(bindgen)
        .args([
            "--target",
            "deno",
            "--no-typescript",
            "--remove-name-section",
            "--out-name",
            "studio",
            "--out-dir",
        ])
        .arg(&bindings)
        .arg(wasm)
        .status()
        .context("generating Studio bindings")?;
    ensure!(status.success(), "wasm-bindgen exited with {status}");
    let bytes = fs::metadata(bindings.join("studio_bg.wasm"))?.len();
    println!("Studio WASM is {bytes} bytes after binding generation");

    let site = staging.path().join("site");
    fs::create_dir(&site)?;
    package(&bindings, &site, std::str::from_utf8(&stylesheet.stdout)?)?;
    let destination = target.join("studio");
    // An identical bundle keeps its file times, so release builds that embed
    // it (`cargo xtask dist`) do not recompile the executable.
    if same_files(&site, &destination)? {
        println!("target/studio/index.html is up to date");
        return Ok(());
    }
    // Publish only after every asset has built. Never embed abandoned hashes
    // from a previous build in the release executable.
    let old = staging.path().join("previous");
    if destination.exists() {
        fs::rename(&destination, &old)?;
    }
    if let Err(error) = fs::rename(site, &destination) {
        if old.exists() {
            fs::rename(old, &destination)?;
        }
        return Err(error).context("publishing target/studio");
    }
    println!("Built target/studio/index.html");
    Ok(())
}

/// Whether two flat directories hold the same file names and bytes.
fn same_files(new: &Path, old: &Path) -> Result<bool> {
    if !old.is_dir() {
        return Ok(false);
    }
    let read = |dir: &Path| -> Result<std::collections::BTreeMap<_, _>> {
        let mut files = std::collections::BTreeMap::new();
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            files.insert(entry.file_name(), fs::read(entry.path())?);
        }
        Ok(files)
    };
    Ok(read(new)? == read(old)?)
}

fn locked_version(lock: &str) -> Result<String> {
    let table = lock.parse::<toml::Table>()?;
    let mut versions = table
        .get("package")
        .and_then(toml::Value::as_array)
        .context("missing Cargo.lock packages")?
        .iter()
        .filter(|p| p.get("name").and_then(toml::Value::as_str) == Some("wasm-bindgen"))
        .filter_map(|p| p.get("version")?.as_str());
    let version = versions.next().context("wasm-bindgen not in Cargo.lock")?;
    ensure!(
        versions.next().is_none(),
        "multiple wasm-bindgen versions in Cargo.lock"
    );
    Ok(version.to_owned())
}

pub(super) fn bindgen_cli(root: &Path) -> Result<PathBuf> {
    let version = locked_version(&fs::read_to_string(root.join("Cargo.lock"))?)?;
    let home = env::home_dir()
        .context("missing home directory")?
        .join(".cargo");
    let cli = home
        .join("bin")
        .join(format!("wasm-bindgen{}", env::consts::EXE_SUFFIX));
    let matches = || {
        Command::new(&cli)
            .arg("--version")
            .output()
            .is_ok_and(|output| {
                output.status.success()
                    && String::from_utf8_lossy(&output.stdout).trim()
                        == format!("wasm-bindgen {version}")
            })
    };
    if !matches() {
        let status = Command::new(env!("CARGO"))
            .args([
                "install",
                "--locked",
                "--bin",
                "wasm-bindgen",
                "wasm-bindgen-cli",
                "--version",
                &format!("={version}"),
                "--root",
            ])
            .arg(home)
            .current_dir(root)
            .status()
            .context("installing the locked wasm-bindgen CLI")?;
        ensure!(
            status.success() && matches(),
            "could not install wasm-bindgen {version}"
        );
    }
    Ok(cli)
}

pub(super) const TARGET: &str = "wasm32-unknown-unknown";

fn build_app(root: &Path) -> Result<PathBuf> {
    // Ask Cargo for the actual artifact. This also covers a shared or custom
    // CARGO_TARGET_DIR and leaves its contents under Cargo's control.
    let build = Command::new(env!("CARGO"))
        .args([
            "build",
            "--locked",
            "--profile",
            "studio-wasm",
            "--target",
            TARGET,
            "-p",
            "atoll-studio",
            "--bin",
            "atoll-studio",
            "--message-format=json-render-diagnostics",
        ])
        .current_dir(root)
        .stderr(Stdio::inherit())
        .output()
        .context("building Studio for wasm32-unknown-unknown")?;
    ensure!(
        build.status.success(),
        "Studio build exited with {}",
        build.status
    );
    for line in build
        .stdout
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty())
    {
        let message: Value = serde_json::from_slice(line)?;
        if message["reason"] == "compiler-artifact"
            && message["target"]["name"] == "atoll-studio"
            && let Some(path) = message["executable"].as_str()
        {
            return Ok(PathBuf::from(path));
        }
    }
    anyhow::bail!("Cargo did not report the Studio executable")
}

fn write_asset(path: &Path, data: &[u8]) -> Result<()> {
    fs::write(path, data)?;
    if let Some(encoded) = gzip::smaller(data)? {
        fs::write(path.with_added_extension("gz"), encoded)?;
    }
    Ok(())
}

fn asset(site: &Path, extension: &str, data: &[u8]) -> Result<String> {
    let name = format!("studio-{}.{extension}", blake3::hash(data).to_hex());
    write_asset(&site.join(&name), data)?;
    Ok(name)
}

// Gallery and specimen stylesheets use relative URLs. Studio's immutable
// assets live at the origin root, so hash fonts before hashing the CSS.
fn bundle_fonts(site: &Path, stylesheet: &str) -> Result<String> {
    let fonts = Path::new(env!("CARGO_MANIFEST_DIR")).join("../design/fonts");
    let mut licenses = BTreeSet::new();
    let mut parts = stylesheet.split("url(\"fonts/");
    let mut css = String::from(parts.next().unwrap_or_default());
    let mut faces = 0;
    for part in parts {
        let (source, rest) = part.split_once("\")").context("unterminated font URL")?;
        let path = Path::new(source);
        ensure!(
            source.ends_with(".woff2")
                && path.components().all(|c| matches!(c, Component::Normal(_))),
            "unexpected font path"
        );
        let data = fs::read(fonts.join(path)).with_context(|| format!("reading font {source}"))?;
        let name = asset(site, "woff2", &data)?;
        css.push_str(&format!("url(\"/{name}\")"));
        css.push_str(rest);
        licenses.insert(path.with_file_name("OFL.txt"));
        faces += 1;
    }
    ensure!(
        faces > 0 && faces == stylesheet.matches("@font-face").count(),
        "each Studio font face needs a local WOFF2 source"
    );
    // Keep the copyright and license in both directory and embedded builds.
    for path in licenses {
        let license = fs::read_to_string(fonts.join(&path))
            .with_context(|| format!("reading font license {}", path.display()))?;
        ensure!(
            !license.contains("*/"),
            "invalid CSS comment in font license"
        );
        css.push_str("\n/*!\n");
        css.push_str(&license);
        css.push_str("\n*/\n");
    }
    Ok(css)
}

fn package(bindings: &Path, site: &Path, stylesheet: &str) -> Result<()> {
    let stylesheet = bundle_fonts(site, stylesheet)?;
    let css = format!("{stylesheet}\n{}", style::STUDIO_CSS);
    let css = asset(site, "css", css.as_bytes())?;
    let wasm = asset(site, "wasm", &fs::read(bindings.join("studio_bg.wasm"))?)?;
    let glue = fs::read_to_string(bindings.join("studio.js"))?;
    ensure!(
        glue.contains("studio_bg.wasm")
            && glue.contains("WebAssembly.instantiateStreaming(")
            && glue.contains("wasm.__wbindgen_start()")
            && !glue.contains("Deno."),
        "expected self-starting browser bindings from wasm-bindgen"
    );
    let mut preloads = BTreeSet::new();
    let mut module = String::new();
    for line in glue.lines() {
        // Only rewrite ES imports. Keys in the WASM import object must keep
        // their original module names, even when they look like file paths.
        if line.starts_with("import ") {
            let (_, source) = line
                .rsplit_once(" from ")
                .context("unexpected bindgen import")?;
            let specifier = source.trim_end_matches(';').trim_matches(['\'', '"']);
            let path = specifier
                .strip_prefix("./")
                .context("non-local bindgen import")?;
            ensure!(
                path.starts_with("snippets/")
                    && path.ends_with(".js")
                    && Path::new(path)
                        .components()
                        .all(|c| matches!(c, Component::Normal(_))),
                "unexpected bindgen snippet path"
            );
            let data = fs::read(bindings.join(path)).context("reading a bindgen snippet")?;
            let name = asset(site, "js", &data)?;
            module.push_str(&line.replace(specifier, &format!("./{name}")));
            preloads.insert(format!("<link rel=\"modulepreload\" href=\"/{name}\">\n"));
        } else {
            module.push_str(&line.replace("studio_bg.wasm", &wasm));
        }
        module.push('\n');
    }
    let script = asset(site, "js", module.as_bytes())?;
    let preloads = preloads.into_iter().collect::<String>();
    let index = format!(
        r#"<!doctype html>
<html lang="en"><head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Atoll Studio</title>
<link rel="stylesheet" href="/{css}">
<link rel="preload" href="/{wasm}" as="fetch" type="application/wasm" crossorigin>
{preloads}<script type="module" src="/{script}"></script>
</head><body class="ui">
<div id="main"></div>
<noscript>Enable JavaScript and WebAssembly to open Atoll Studio.</noscript>
</body></html>
"#
    );
    write_asset(&site.join("index.html"), index.as_bytes())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_cli_version_comes_from_the_bindgen_package() -> Result<()> {
        let lock = r#"
            [[package]]
            name = "wasm-bindgen-futures"
            version = "0.4.1"

            [[package]]
            name = "wasm-bindgen"
            version = "0.2.1"
        "#;
        assert_eq!(locked_version(lock)?, "0.2.1");
        assert!(locked_version(&lock.repeat(2)).is_err());
        assert!(locked_version("version = 4").is_err());
        Ok(())
    }

    #[test]
    fn unchanged_bundles_are_detected_by_name_and_content() -> Result<()> {
        let (new, old) = (tempfile::tempdir()?, tempfile::tempdir()?);
        assert!(!same_files(new.path(), &old.path().join("missing"))?);
        fs::write(new.path().join("index.html"), "a")?;
        fs::write(old.path().join("index.html"), "a")?;
        assert!(same_files(new.path(), old.path())?);
        fs::write(old.path().join("index.html"), "b")?;
        assert!(!same_files(new.path(), old.path())?);
        fs::write(old.path().join("index.html"), "a")?;
        fs::write(old.path().join("studio-x.js"), "")?;
        assert!(!same_files(new.path(), old.path())?);
        Ok(())
    }

    #[test]
    fn bundle_requires_local_font_sources() -> Result<()> {
        let site = tempfile::tempdir()?;
        for css in [
            r#"@font-face { src: local("Example") }"#,
            r#"@font-face { src: url("fonts/../example.woff2") }"#,
            r#"@font-face { src: url("fonts/example.ttf") }"#,
        ] {
            assert!(bundle_fonts(site.path(), css).is_err());
        }
        Ok(())
    }

    #[test]
    fn distribution_hashes_every_import_and_preserves_wasm_keys() -> Result<()> {
        let input = tempfile::tempdir()?;
        let site = tempfile::tempdir()?;
        let snippet = "snippets/example/inline0.js";
        fs::create_dir_all(input.path().join("snippets/example"))?;
        fs::write(input.path().join(snippet), b"snippet")?;
        fs::write(input.path().join("studio_bg.wasm"), b"binary")?;
        fs::write(
            input.path().join("studio.js"),
            r#"import * as import1 from "./snippets/example/inline0.js"
import { other } from './snippets/example/inline0.js';
"./snippets/example/inline0.js": import1,
studio_bg.wasm WebAssembly.instantiateStreaming( wasm.__wbindgen_start()
"#,
        )?;
        package(input.path(), site.path(), &atoll_ui::stylesheet())?;
        let html = fs::read_to_string(site.path().join("index.html"))?;
        assert!(html.contains("Atoll Studio"));
        assert!(!html.contains("<style"));
        assert_eq!(html.matches("modulepreload").count(), 1);
        let mut count = 0;
        let mut fonts = BTreeSet::new();
        let mut stylesheet = String::new();
        let served = host_assets::names(site.path())?;
        assert!(served.iter().any(|name| name == "index.html.gz"));
        assert!(!served.iter().any(|name| name.ends_with(".wasm.gz")));
        for entry in fs::read_dir(site.path())? {
            let path = entry?.path();
            if path.ends_with("index.html") {
                continue;
            }
            let data = fs::read(&path)?;
            let digest = blake3::hash(&data).to_hex();
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .context("asset name")?;
            assert!(
                served.iter().any(|asset| asset == name),
                "host skips {name}"
            );
            if let Some(plain) = name.strip_suffix(".gz") {
                use std::io::Read;
                let source = fs::read(site.path().join(plain))?;
                assert!(data.len() < source.len());
                assert_eq!(gzip::smaller(&source)?.as_ref(), Some(&data));
                let mut decoded = Vec::new();
                flate2::read::GzDecoder::new(data.as_slice()).read_to_end(&mut decoded)?;
                assert_eq!(decoded, source);
                assert!(!html.contains(name));
                continue;
            }
            assert!(name.starts_with(&format!("studio-{digest}.")));
            if name.ends_with(".woff2") {
                assert_eq!(host_assets::content_type(name), Some("font/woff2"));
                assert!(data.starts_with(b"wOF2"));
                fonts.insert(name.to_owned());
                continue;
            }
            count += 1;
            assert!(html.contains(&format!("\"/{name}\"")));
            if data.starts_with(b"import ") {
                let script = String::from_utf8(data)?;
                assert_eq!(script.matches("from ").count(), 2);
                assert_eq!(
                    script
                        .matches(&format!("studio-{}.js", blake3::hash(b"snippet")))
                        .count(),
                    2
                );
                assert!(script.contains("\"./snippets/example/inline0.js\": import1"));
                assert!(script.contains(&format!("studio-{}.wasm", blake3::hash(b"binary"))));
            } else if name.ends_with(".css") {
                stylesheet = String::from_utf8(data)?;
                assert!(stylesheet.contains("prefers-reduced-motion"));
                assert!(stylesheet.contains(style::STUDIO_CSS));
            }
        }
        assert_eq!(count, 4);
        assert_eq!(fonts.len(), 4);
        assert!(!stylesheet.contains("url(\"fonts/"));
        assert_eq!(css_audit::violations(&stylesheet), Vec::<String>::new());
        assert_eq!(stylesheet.matches("SIL OPEN FONT LICENSE").count(), 4);
        for name in fonts {
            assert!(stylesheet.contains(&format!("url(\"/{name}\")")));
        }
        Ok(())
    }
}
