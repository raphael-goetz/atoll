//! `cargo xtask docs`: build the mdBook in `docs/` and check every link.
//!
//! The book includes the existing Markdown files in place. Links that leave
//! the book, such as crate READMEs and source files, must name an existing
//! repository path. Images need the raw file at the current revision, while
//! links open the file view. Other unresolved links or fragments fail the build.

use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    path::{Component, Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result, bail, ensure};

/// mdBook is installed with `cargo install` at this exact version when the
/// one on `~/.cargo/bin` differs. Only HTML output and search are needed.
const MDBOOK: &str = "0.5.4";

pub(crate) fn build(root: &Path) -> Result<()> {
    let mdbook = mdbook(root)?;
    let out = root.join("target/book");
    if out.exists() {
        // Pages removed from the summary must not linger in the output.
        fs::remove_dir_all(&out).context("clearing target/book")?;
    }
    let status = Command::new(mdbook)
        .args(["build", "docs", "--dest-dir"])
        .arg(&out)
        .current_dir(root)
        .status()
        .context("running mdbook")?;
    ensure!(status.success(), "mdbook build exited with {status}");
    let repository = repository(root)?;
    let revision = Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(root)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_owned())
        .unwrap_or_else(|| "main".to_owned());
    let links = Links {
        book: &out,
        root,
        blob: format!("{repository}/blob/{revision}"),
        raw: format!("{repository}/raw/{revision}"),
        tree: format!("{repository}/tree/{revision}"),
    };
    let stats = links.check()?;
    println!(
        "Built target/book/index.html: {} pages, {} book links and {} repository links checked",
        stats.pages, stats.internal, stats.repository
    );
    Ok(())
}

fn mdbook(root: &Path) -> Result<PathBuf> {
    let home = env::home_dir()
        .context("missing home directory")?
        .join(".cargo");
    let cli = home
        .join("bin")
        .join(format!("mdbook{}", env::consts::EXE_SUFFIX));
    let matches = || {
        Command::new(&cli).arg("--version").output().is_ok_and(|o| {
            o.status.success()
                && String::from_utf8_lossy(&o.stdout).trim() == format!("mdbook v{MDBOOK}")
        })
    };
    if !matches() {
        println!("Installing mdBook {MDBOOK} with cargo install");
        let status = Command::new(env!("CARGO"))
            .args(["install", "--locked", "mdbook", "--version"])
            .arg(format!("={MDBOOK}"))
            .args(["--no-default-features", "--features", "search", "--root"])
            .arg(home)
            .current_dir(root)
            .status()
            .context("installing mdBook")?;
        ensure!(
            status.success() && matches(),
            "could not install mdBook {MDBOOK}"
        );
    }
    Ok(cli)
}

fn repository(root: &Path) -> Result<String> {
    let manifest: toml::Table = fs::read_to_string(root.join("Cargo.toml"))?.parse()?;
    manifest
        .get("workspace")
        .and_then(|w| w.get("package"))
        .and_then(|p| p.get("repository"))
        .and_then(toml::Value::as_str)
        .map(|url| url.trim_end_matches('/').to_owned())
        .context("missing workspace.package.repository")
}

struct Links<'a> {
    book: &'a Path,
    root: &'a Path,
    blob: String,
    raw: String,
    tree: String,
}

#[derive(Debug, Default)]
struct Stats {
    pages: usize,
    internal: usize,
    repository: usize,
}

impl Links<'_> {
    fn check(&self) -> Result<Stats> {
        let mut pages = Vec::new();
        walk(self.book, &mut pages)?;
        pages.retain(|p| p.extension().is_some_and(|e| e == "html"));
        pages.sort();
        let mut ids = BTreeMap::new();
        let mut stats = Stats {
            pages: pages.len(),
            ..Stats::default()
        };
        let mut broken = Vec::new();
        for page in &pages {
            let relative = page.strip_prefix(self.book)?.to_owned();
            let html = fs::read_to_string(page)?;
            let rewritten = rewrite(&html, |link, image| {
                self.resolve(&relative, link, image, &mut ids, &mut stats)
                    .map_err(|error| {
                        broken.push(format!("{}: {link} ({error})", relative.display()))
                    })
                    .ok()
                    .flatten()
            });
            if rewritten != html {
                fs::write(page, rewritten)?;
            }
        }
        if !broken.is_empty() {
            bail!("broken links in the book:\n  {}", broken.join("\n  "));
        }
        Ok(stats)
    }

    /// Return a replacement for links into the repository, nothing for valid
    /// links, or an error for a broken link.
    fn resolve(
        &self,
        page: &Path,
        link: &str,
        image: bool,
        ids: &mut BTreeMap<PathBuf, BTreeSet<String>>,
        stats: &mut Stats,
    ) -> Result<Option<String>> {
        if link.is_empty() || external(link) {
            return Ok(None);
        }
        ensure!(
            !link.starts_with('/'),
            "absolute paths do not work in the book"
        );
        let (path, fragment) = match link.split_once('#') {
            Some((path, fragment)) => (path, Some(fragment)),
            None => (link, None),
        };
        let path = path.split_once('?').map_or(path, |(p, _)| p);
        let path = decode(path);
        let dir = page.parent().unwrap_or(Path::new(""));
        let target = if path.is_empty() {
            Some(page.to_owned())
        } else {
            normalize(&dir.join(&path))
        };
        if let Some(target) = target {
            let file = self.book.join(&target);
            let file = if file.is_dir() {
                file.join("index.html")
            } else {
                file
            };
            if file.is_file() {
                stats.internal += 1;
                if let Some(fragment) = fragment.filter(|f| !f.is_empty())
                    && file.extension().is_some_and(|e| e == "html")
                {
                    if !ids.contains_key(&file) {
                        let found = anchors(&fs::read_to_string(&file)?);
                        ids.insert(file.clone(), found);
                    }
                    ensure!(
                        ids.get(&file)
                            .is_some_and(|known| known.contains(&decode(fragment))),
                        "missing fragment"
                    );
                }
                return Ok(None);
            }
        }
        // Outside the book: the link must name a repository file or directory.
        let source =
            normalize(&Path::new("docs").join(dir).join(&path)).context("leaves the repository")?;
        let markdown = source.with_extension("md");
        let (url, found) = if image {
            ensure!(
                self.root.join(&source).is_file(),
                "no such repository image"
            );
            (&self.raw, source)
        } else if source.extension().is_some_and(|e| e == "html")
            && self.root.join(&markdown).is_file()
        {
            (&self.blob, markdown)
        } else if self.root.join(&source).is_file() {
            (&self.blob, source)
        } else if self.root.join(&source).is_dir() {
            (&self.tree, source)
        } else {
            bail!("no such book page or repository path");
        };
        stats.repository += 1;
        let mut url = format!("{url}/{}", found.to_string_lossy().replace('\\', "/"));
        if let Some(fragment) = fragment {
            url.push('#');
            url.push_str(fragment);
        }
        Ok(Some(url))
    }
}

fn walk(dir: &Path, files: &mut Vec<PathBuf>) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            walk(&entry.path(), files)?;
        } else {
            files.push(entry.path());
        }
    }
    Ok(())
}

fn external(link: &str) -> bool {
    link.starts_with("//")
        || link.split_once(':').is_some_and(|(scheme, _)| {
            !scheme.is_empty() && !scheme.contains('/') && !scheme.contains('#')
        })
}

/// Resolve `.` and `..` without touching the file system. `None` means the
/// path climbs above its base.
fn normalize(path: &Path) -> Option<PathBuf> {
    let mut parts = Vec::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => parts.push(part),
            Component::ParentDir => {
                parts.pop()?;
            }
            Component::CurDir => {}
            Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    Some(parts.iter().collect())
}

/// Percent-decode a link path or fragment.
fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let Some(hex) = text.get(i + 1..i + 3)
            && let Ok(byte) = u8::from_str_radix(hex, 16)
        {
            out.push(byte);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).replace("&amp;", "&")
}

/// Every `id` attribute value in an HTML page.
fn anchors(html: &str) -> BTreeSet<String> {
    let mut ids = BTreeSet::new();
    for (index, _) in html.match_indices(" id=\"") {
        let rest = &html[index + 5..];
        if let Some(end) = rest.find('"') {
            ids.insert(decode(&rest[..end]));
        }
    }
    ids
}

/// Apply `replace` to every `href` and `src` attribute value outside a
/// `<base>` element. The second argument identifies an image source.
fn rewrite(html: &str, mut replace: impl FnMut(&str, bool) -> Option<String>) -> String {
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(index) = [" href=\"", " src=\""]
        .iter()
        .filter_map(|needle| rest.find(needle).map(|i| (i, needle.len())))
        .min()
    {
        let (start, len) = index;
        let value_start = start + len;
        out.push_str(&rest[..value_start]);
        let Some(end) = rest[value_start..].find('"') else {
            rest = &rest[value_start..];
            break;
        };
        let value = &rest[value_start..value_start + end];
        let tag = rest[..start]
            .rfind('<')
            .map_or("", |open| &rest[open..start]);
        let image = tag.split_ascii_whitespace().next() == Some("<img")
            && rest[start..].starts_with(" src=\"");
        match (!tag.starts_with("<base"))
            .then(|| replace(value, image))
            .flatten()
        {
            Some(new) => out.push_str(&new.replace('&', "&amp;").replace('"', "&quot;")),
            None => out.push_str(value),
        }
        rest = &rest[value_start + end..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_resolve_inside_the_book_or_the_repository() -> Result<()> {
        let repo = tempfile::tempdir()?;
        let book = repo.path().join("book");
        fs::create_dir_all(book.join("guide"))?;
        fs::create_dir_all(repo.path().join("crates/demo/src"))?;
        fs::create_dir_all(repo.path().join("docs/guide"))?;
        fs::write(repo.path().join("crates/demo/README.md"), "# Demo")?;
        fs::write(repo.path().join("crates/demo/src/lib.rs"), "")?;
        fs::write(repo.path().join("crates/demo/map.webp"), "image")?;
        fs::write(book.join("index.html"), r#"<h1 id="top">Top</h1>"#)?;
        let page = r##"<base href="/"><a href="../index.html#top">ok</a>
<a href="#here">self</a><h2 id="here">x</h2>
<a href="https://example.org/x">external</a>
<a href="../../crates/demo/README.html#run">readme</a>
<a href="../../crates/demo/src">dir</a>
<a href="../../crates/demo/map.webp"><img alt="Map" src="../../crates/demo/map.webp"></a>
<img src="../../crates/demo/map.webp" alt="Map">"##;
        fs::write(book.join("guide/page.html"), page)?;
        let links = Links {
            book: &book,
            root: repo.path(),
            blob: "https://forge.test/blob/abc".into(),
            raw: "https://forge.test/raw/abc".into(),
            tree: "https://forge.test/tree/abc".into(),
        };
        let stats = links.check()?;
        assert_eq!((stats.pages, stats.internal, stats.repository), (2, 2, 5));
        let html = fs::read_to_string(book.join("guide/page.html"))?;
        assert!(html.contains(r#"href="https://forge.test/blob/abc/crates/demo/README.md#run""#));
        assert!(html.contains(r#"href="https://forge.test/tree/abc/crates/demo/src""#));
        assert!(html.contains(r#"href="https://forge.test/blob/abc/crates/demo/map.webp""#));
        assert_eq!(
            html.matches(r#"src="https://forge.test/raw/abc/crates/demo/map.webp""#)
                .count(),
            2
        );
        assert!(html.contains(r#"<base href="/">"#));

        for bad in [
            r#"<img src="../../crates/demo/missing.webp">"#,
            r#"<a href="../missing.html">"#,
            r#"<a href="../index.html#nowhere">"#,
            r#"<a href="../../../../outside.md">"#,
            r#"<a href="/root.html">"#,
        ] {
            fs::write(book.join("guide/page.html"), bad)?;
            let error = links.check().err().context(bad)?.to_string();
            assert!(error.contains("guide/page.html"), "{error}");
        }
        Ok(())
    }

    #[test]
    fn helpers_normalize_and_decode() {
        assert_eq!(
            normalize(Path::new("a/./b/../c")),
            Some(PathBuf::from("a/c"))
        );
        assert_eq!(normalize(Path::new("../a")), None);
        assert_eq!(decode("a%20b&amp;c"), "a b&c");
        assert!(external("mailto:x@example.org"));
        assert!(!external("guide/page.html#a:b"));
    }
}
