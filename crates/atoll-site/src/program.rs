//! Native stills and the optional, independently cacheable browser program.

mod stills;

use std::{env, fs, path::Path, sync::LazyLock};

use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use sha2::{Digest, Sha384};

use crate::export::Files;

pub(crate) fn add(files: &mut Files) -> Result<()> {
    // Several checks can render the site in the same process. The pictures
    // depend only on artwork compiled into the binary.
    static STILLS: LazyLock<Result<Files>> = LazyLock::new(stills::render);
    files.extend(
        STILLS
            .as_ref()
            .map_err(|error| anyhow::anyhow!("{error:#}"))?
            .clone(),
    );
    // The one-file handout and direct native renders do not need a WASM toolchain.
    if let Some(dir) = env::var_os("ATOLL_SITE_PROGRAM") {
        install(files, Path::new(&dir))?;
    }
    Ok(())
}

/// Only the two content-addressed assets and their compressed siblings get
/// immutable caching. A still has a stable name and must revalidate sooner.
pub(crate) fn mime(name: &str) -> Option<&'static str> {
    let name = name.strip_suffix(".gz").unwrap_or(name);
    let (digest, extension) = name.strip_prefix("voyage/voyage-")?.rsplit_once('.')?;
    if digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    match extension {
        "wasm" => Some("application/wasm"),
        "js" => Some("text/javascript"),
        _ => None,
    }
}

pub(crate) fn loader(files: &Files) -> Option<String> {
    let (name, bytes) = files
        .iter()
        .find(|(name, _)| name.ends_with(".js") && mime(name).is_some())?;
    let hash = STANDARD.encode(Sha384::digest(bytes));
    Some(format!(
        r#"script type="module" src="{name}" fetchpriority="low" integrity="sha384-{hash}""#
    ))
}

fn install(files: &mut Files, dir: &Path) -> Result<()> {
    for entry in fs::read_dir(dir).context("reading the voyage bundle")? {
        let path = entry?.path();
        let file = path
            .file_name()
            .and_then(|v| v.to_str())
            .context("invalid program filename")?;
        let name = format!("voyage/{file}");
        ensure!(
            mime(&name).is_some(),
            "unexpected file in the voyage bundle"
        );
        files.insert(name, fs::read(path)?);
    }
    for extension in [".js", ".wasm"] {
        ensure!(
            files
                .keys()
                .filter(|s| s.ends_with(extension) && mime(s).is_some())
                .count()
                == 1,
            "expected one {extension} asset"
        );
    }
    let script = loader(files).context("missing voyage module")?;
    let home = files.get_mut("index.html").context("missing front page")?;
    let mut html = String::from_utf8(std::mem::take(home))?;
    let end = html
        .rfind("</body>")
        .context("front page has no closing body tag")?;
    // The eager first picture precedes this low-priority, deferred module.
    html.insert_str(end, &format!("<{script}></script>"));
    *home = html.into_bytes();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_complete_local_bundle_gets_a_late_integrity_checked_loader() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let js = format!("voyage-{}.js", "a".repeat(64));
        let wasm = format!("voyage-{}.wasm", "b".repeat(64));
        let mut files = Files::from([(
            "index.html".into(),
            b"<body><picture></picture></body>".to_vec(),
        )]);
        fs::write(dir.path().join(&js), b"module")?;
        assert!(install(&mut files, dir.path()).is_err());
        fs::write(dir.path().join(&wasm), b"\0asm")?;
        install(&mut files, dir.path())?;
        let home = std::str::from_utf8(&files["index.html"])?;
        assert!(home.contains(&format!(
            "</picture><script type=\"module\" src=\"voyage/{js}\""
        )));
        assert!(home.ends_with("</script></body>") && home.contains("integrity=\"sha384-"));
        assert_eq!(mime(&format!("voyage/{wasm}.gz")), Some("application/wasm"));
        assert!(mime("voyage/voyage-../x.js").is_none());
        assert!(mime("voyage/title-wide.png").is_none());
        Ok(())
    }
}
