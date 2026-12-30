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

/// Only the content-addressed assets and their compressed siblings get
/// immutable caching. A still has a stable name and must revalidate sooner.
pub(crate) fn mime(name: &str) -> Option<&'static str> {
    let name = name.strip_suffix(".gz").unwrap_or(name);
    let leaf = name
        .strip_prefix("voyage/voyage-")
        .or_else(|| name.strip_prefix("voyage/reader-"))
        .or_else(|| name.strip_prefix("voyage/tools-"))?;
    let (digest, extension) = leaf.rsplit_once('.')?;
    if digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    match extension {
        "wasm" => Some("application/wasm"),
        "js" => Some("text/javascript"),
        _ => None,
    }
}

fn module<'a>(files: &'a Files, prefix: &str) -> Option<(&'a str, String)> {
    let mut scripts = files.iter().filter(|(name, _)| {
        name.starts_with(prefix) && name.ends_with(".js") && mime(name).is_some()
    });
    let (name, bytes) = scripts.next()?;
    if scripts.next().is_some() {
        return None;
    }
    Some((name, STANDARD.encode(Sha384::digest(bytes))))
}

/// Opening tag contents for a page one directory below the site root.
pub(crate) fn reader(files: &Files) -> Option<String> {
    let (script, integrity) = module(files, "voyage/reader-")?;
    Some(format!(
        r#"script type="module" src="../{script}" integrity="sha384-{integrity}""#
    ))
}

pub(crate) fn loader(files: &Files) -> Option<String> {
    let (boot, integrity) = module(files, "voyage/tools-")?;
    let (renderer, hash) = module(files, "voyage/voyage-")?;
    Some(format!(
        r#"script type="module" src="{boot}" fetchpriority="low" integrity="sha384-{integrity}" data-renderer="{renderer}" data-integrity="sha384-{hash}""#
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
    for prefix in ["voyage/tools-", "voyage/voyage-", "voyage/reader-"] {
        ensure!(
            files
                .keys()
                .filter(|s| s.starts_with(prefix) && s.ends_with(".wasm") && mime(s).is_some())
                .count()
                == 1,
            "expected one {prefix}*.wasm asset"
        );
    }
    let guide = reader(files).context("expected one guide reader module")?;
    let script = loader(files).context("expected one controls module and one renderer")?;
    let home = files.get_mut("index.html").context("missing front page")?;
    append_module(home, &script)?;
    for (name, bytes) in files {
        if name.starts_with("docs/") && name.ends_with(".html") {
            append_module(bytes, &guide).with_context(|| format!("adding reader to {name}"))?;
        }
    }
    Ok(())
}

fn append_module(bytes: &mut Vec<u8>, script: &str) -> Result<()> {
    let mut html = String::from_utf8(std::mem::take(bytes))?;
    let end = html
        .rfind("</body>")
        .context("page has no closing body tag")?;
    html.insert_str(end, &format!("<{script}></script>"));
    *bytes = html.into_bytes();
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
        assert!(install(&mut files, dir.path()).is_err());
        let tools = format!("tools-{}.js", "c".repeat(64));
        fs::write(dir.path().join(&tools), b"tools")?;
        fs::write(
            dir.path().join(format!("tools-{}.wasm", "d".repeat(64))),
            b"\0asm",
        )?;
        assert!(install(&mut files, dir.path()).is_err());
        assert!(reader(&files).is_none());
        let guide = format!("reader-{}.js", "e".repeat(64));
        fs::write(dir.path().join(&guide), b"guide")?;
        fs::write(
            dir.path().join(format!("reader-{}.wasm", "f".repeat(64))),
            b"\0asm",
        )?;
        for page in ["docs/index.html", "docs/restart.html", "press.html"] {
            files.insert(page.into(), b"<body></body>".to_vec());
        }
        install(&mut files, dir.path())?;
        let integrity = STANDARD.encode(Sha384::digest(b"guide"));
        assert_eq!(
            reader(&files),
            Some(format!(
                r#"script type="module" src="../voyage/{guide}" integrity="sha384-{integrity}""#
            ))
        );
        let home = std::str::from_utf8(&files["index.html"])?;
        assert!(!home.contains(&guide));
        for page in ["docs/index.html", "docs/restart.html"] {
            assert_eq!(
                std::str::from_utf8(&files[page])?,
                format!("<body><{}></script></body>", reader(&files).unwrap())
            );
        }
        assert_eq!(files["press.html"], b"<body></body>");
        assert!(home.contains(&format!(
            "</picture><script type=\"module\" src=\"voyage/{tools}\""
        )));
        assert!(home.contains(&format!("data-renderer=\"voyage/{js}\"")));
        assert_eq!(home.matches("sha384-").count(), 2);
        assert!(home.ends_with("</script></body>") && home.contains("integrity=\"sha384-"));
        assert_eq!(mime(&format!("voyage/{wasm}.gz")), Some("application/wasm"));
        assert!(mime("voyage/voyage-../x.js").is_none());
        assert!(mime("voyage/title-hero.png").is_none());
        Ok(())
    }
}
