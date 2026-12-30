//! Build and check the whole site in memory. Only a complete build reaches disk.

use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::Write,
    path::Path,
};

use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use sha2::{Digest, Sha384};
use tempfile::Builder;

use crate::{
    art::PICTURES,
    assets, audit,
    config::{self, Publish},
    docs, hosting, notices, numbers,
    page::{self, Page},
    press, style,
};

pub(crate) type Files = BTreeMap<String, Vec<u8>>;

fn stylesheet(root: &Path, files: &mut Files, issues: &mut Vec<String>) -> Result<String> {
    let source = atoll_ui::static_page_stylesheet();
    let mut parts = source.split("@font-face {");
    let mut css = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        let (face, rest) = part.split_once('}').context("incomplete font face")?;
        let url = face
            .split_once("url(\"")
            .and_then(|(_, tail)| tail.split_once('"'))
            .map(|(url, _)| url)
            .context("font face without a source")?;
        ensure!(
            url.starts_with("fonts/") && url.ends_with(".woff2") && !url.contains(".."),
            "expected a bundled WOFF2 font"
        );
        if !url.starts_with("fonts/notosansmono/") {
            let notice = Path::new(url).with_file_name("OFL.txt");
            for path in [Path::new(url), &notice] {
                let name = path.to_string_lossy().replace('\\', "/");
                match fs::read(root.join("design").join(path)) {
                    Ok(bytes)
                        if path == notice && !bytes.is_empty()
                            || path != notice && bytes.starts_with(b"wOF2") =>
                    {
                        files.insert(name, bytes);
                    }
                    _ => issues.push(format!("{name} is missing or unreadable.")),
                }
            }
            css.push_str("@font-face {");
            // All fonts are preloaded. A pixel font stays hidden for the moment
            // it may still need, instead of painting a wider system face. The
            // text font is large. If it is late, this visit keeps the system
            // face, because an exchange would move every line on the page.
            let late = if url == page::TEXT_FONT {
                "font-display: optional"
            } else {
                "font-display: block"
            };
            css.push_str(&face.replace("font-display: swap", late));
            css.push('}');
        }
        css.push_str(rest);
    }
    // The document explicitly selects dark mode. Neither Studio’s light
    // theme nor its system preference override can match this page.
    let light = css
        .find("[data-theme=\"light\"] {")
        .context("missing light theme")?;
    let motion = css[light..]
        .find("@media (prefers-reduced-motion: reduce)")
        .context("missing motion preferences")?;
    css.replace_range(light..light + motion, "");
    // The public page uses the same component rules as Studio. Keep whole
    // rule groups, without sending the editor or inspector to every visitor.
    let library = atoll_ui::stylesheet();
    for (first, next) in [
        (".ui-tag {", ".ui .ui-kbd {"),
        (".ui-pane-bar,.ui-pane-foot {", ".ui-pane-filters {"),
        (".ui-section-container {", ".ui-hero {"),
        (".ui-feature-grid {", ".ui-bento-media {"),
        (
            ".ui-bento-content { margin-block-start:auto;",
            ".ui-bento-link {",
        ),
        (".ui-stats-band {", ".ui-logo-wall {"),
        (".ui-footer {", ".ui-chat-bed {"),
        (".ui-field {\n    --field-extra", "/* Keep the input still"),
        (
            ".ui-field :is(input,textarea)::placeholder",
            ".ui-field-help,",
        ),
        (".ui-input-row { display:flex;", "/* Reserve the reveal"),
        (
            "\n.ui-field-box { flex:1 1 auto;",
            ".ui-field-box[data-trailing]",
        ),
        (".ui-slider {\n    --thumb-size", ".ui-slider[data-invalid]"),
        // The hotbar uses a div around a button and radio. The slot itself
        // never takes button states. Studio's frame holds a still picture.
        (".ui-item-slot {", ".ui-item-slot:enabled:hover"),
        (".ui-media-frame {", ".ui-media-frame > video"),
        (
            ":is(.ui-field,.ui-row-selector) input.ui-check {",
            ".ui-check[type=radio]::before",
        ),
        (
            "@media (prefers-reduced-motion:no-preference) {\n  .ui-reveal",
            ".ui-animated-link {",
        ),
    ] {
        let start = library
            .find(first)
            .with_context(|| format!("missing {first}"))?;
        let (rules, _) = library[start..]
            .split_once(next)
            .with_context(|| format!("missing {next}"))?;
        css.push_str(rules);
    }
    css.push_str(style::CSS);
    css.push_str(docs::EVENING_CSS);
    css.push_str(&page::positions());
    css.push_str(press::CSS);
    css.push_str(numbers::CSS);
    css.push_str(notices::CSS);
    // The shared sheets put their explanatory comments between rules.
    // Leave those in the sources, including when a comment spans lines.
    let mut parts = css.split("/*");
    let mut rules = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        let (_, rest) = part.split_once("*/").context("unfinished CSS comment")?;
        rules.push('\n');
        rules.push_str(rest);
    }
    // Line boundaries keep adjacent selectors and values separate.
    Ok(rules
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
        .replace("; ", ";")
        .replace(";\n", ";")
        .replace(" {", "{")
        .replace("{ ", "{")
        .replace(" }", "}")
        .replace(";}", "}"))
}

/// A host or a browser can keep a style sheet for a while after an update.
/// With a version in its address no page meets an older one, and an open docs
/// page notices that the next page needs a newer one.
pub(crate) fn version_sheets(files: &mut Files) -> Result<()> {
    let sheets: Vec<_> = ["site.css", "docs/docs.css"]
        .into_iter()
        .filter_map(|path| {
            let digest = Sha384::digest(files.get(path)?);
            let version: String = digest[..6].iter().map(|b| format!("{b:02x}")).collect();
            let name = path.trim_start_matches("docs/");
            Some((format!("{name}\">"), format!("{name}?v={version}\">")))
        })
        .collect();
    for (name, bytes) in files {
        if !name.ends_with(".html") {
            continue;
        }
        let (head, body) = std::str::from_utf8(bytes)?
            .split_once("</head>")
            .with_context(|| format!("{name} has no head"))?;
        let mut head = head.to_owned();
        for (plain, versioned) in &sheets {
            head = head.replace(plain, versioned);
        }
        *bytes = format!("{head}</head>{body}").into_bytes();
    }
    Ok(())
}

fn check(issues: Vec<String>) -> Result<()> {
    if !issues.is_empty() {
        bail!("The site was not written.\n- {}", issues.join("\n- "));
    }
    Ok(())
}

pub(crate) fn build(
    root: &Path,
    config: Option<&Publish>,
    mut issues: Vec<String>,
) -> Result<Files> {
    let mut files = assets::pictures(root, &mut issues);
    files.extend(assets::icons());
    for picture in PICTURES {
        files.insert(picture.file().into(), picture.svg().into_bytes());
    }
    for (name, _, colour) in press::LOGOS {
        files.insert(name.into(), press::logo(colour).into_bytes());
    }
    let css = stylesheet(root, &mut files, &mut issues)?;
    files.insert("site.css".into(), css.into_bytes());
    let mut pages = vec![Page::Home, Page::Press, Page::Numbers, Page::Licenses];
    if let Some(config) = config {
        pages.extend([Page::Privacy, Page::Missing]);
        if config.imprint.is_some() {
            pages.push(Page::Imprint);
        }
    }
    for &page in &pages {
        files.insert(
            page.file().into(),
            page::render(page, config, None)?.into_bytes(),
        );
    }
    if let Err(error) = docs::add(root, config, &mut files) {
        issues.push(format!("Could not render the docs. {error:#}"));
    }
    version_sheets(&mut files)?;
    crate::program::add(&mut files)?;
    if let Some(config) = config {
        hosting::add(&mut files, config, &pages)?;
    }
    audit::inspect(&files, config, &mut issues);
    check(issues)?;
    Ok(files)
}

pub(crate) fn directory(root: &Path, dir: &Path) -> Result<()> {
    let files = build(root, None, Vec::new())?;
    install(dir, &files, None)
}

pub(crate) fn publish(root: &Path, path: &Path, target: &Path) -> Result<()> {
    let mut issues = Vec::new();
    let config = config::read(path, &mut issues);
    let files = build(root, config.as_ref(), issues)?;
    ensure!(config.is_some(), "The publish file is required.");
    let zip = hosting::archive(&files)?;
    install(&target.join("publish"), &files, Some(&zip))
}

fn install(dir: &Path, files: &Files, zip: Option<&[u8]>) -> Result<()> {
    let target = dir.parent().context("site directory needs a parent")?;
    fs::create_dir_all(target)?;
    let guard = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(target.join(".site.lock"))?;
    guard
        .try_lock()
        .context("Another site build is installing files.")?;
    let staging = Builder::new().prefix(".site-").tempdir_in(target)?;
    let next = staging.path().join("next");
    let old = staging.path().join("previous");
    for (name, bytes) in files {
        let path = next.join(name);
        fs::create_dir_all(path.parent().context("missing asset directory")?)?;
        fs::write(&path, bytes).with_context(|| format!("writing {name}"))?;
    }
    let archive = "atoll-site.zip";
    if let Some(zip) = zip {
        fs::write(staging.path().join(archive), zip)?;
    }
    // A replacement removes stale files such as an imprint disabled by the
    // owner. If either rename fails, put the previous complete render back.
    let had_previous = dir.try_exists()?;
    if had_previous {
        ensure!(
            dir.is_dir() && !dir.is_symlink(),
            "Site output must be a directory."
        );
        fs::rename(dir, &old)?;
    }
    let result = fs::rename(&next, dir).and_then(|()| {
        if zip.is_some() {
            fs::rename(staging.path().join(archive), target.join(archive))?;
        }
        Ok(())
    });
    if let Err(error) = result {
        let restore = || -> std::io::Result<()> {
            if !next.try_exists()? {
                fs::rename(dir, &next)?;
            }
            if had_previous {
                fs::rename(&old, dir)?;
            }
            Ok(())
        };
        if let Err(restore_error) = restore() {
            let backup = staging.keep();
            bail!(
                "Could not restore the last site ({restore_error}). The backup is in {}.",
                backup.display()
            );
        }
        return Err(error).context("installing the generated site");
    }
    println!(
        "Wrote {} ({} bytes on first view, {} bytes with lazy pictures).",
        dir.display(),
        audit::weight(files, false),
        audit::weight(files, true)
    );
    if zip.is_some() {
        println!("Wrote {}", target.join(archive).display());
    }
    Ok(())
}

pub(crate) fn single(root: &Path, file: &Path) -> Result<()> {
    let files = build(root, None, Vec::new())?;
    let mut css = std::str::from_utf8(&files["site.css"])?.to_owned();
    for (name, bytes) in &files {
        if name.ends_with(".woff2") {
            css = css.replace(name, &data("font/woff2", bytes));
        } else if name.ends_with("OFL.txt") {
            let licence = std::str::from_utf8(bytes)?;
            ensure!(
                !licence.contains("*/") && !licence.to_ascii_lowercase().contains("</style"),
                "unexpected font notice"
            );
            css.push_str(&format!("\n/* {name}\n{licence}\n*/\n"));
        }
    }
    let mut html = page::render(Page::Home, None, Some(&css))?;
    for (name, bytes) in &files {
        let mime = match name.rsplit_once('.').map(|(_, ext)| ext) {
            Some("svg") => "image/svg+xml",
            Some("webp") => "image/webp",
            Some("png") => "image/png",
            Some("woff2") => "font/woff2",
            _ => continue,
        };
        for key in ["src", "srcset", "href"] {
            let attr = format!("{key}=\"{name}\"");
            if html.contains(&attr) {
                html = html.replace(&attr, &format!("{key}=\"{}\"", data(mime, bytes)));
            }
        }
    }
    let parent = file
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(parent)?;
    let mut builder = Builder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o666));
    }
    let mut tmp = builder.tempfile_in(parent)?;
    tmp.write_all(html.as_bytes())?;
    tmp.persist(file)?;
    println!("Wrote {}", file.display());
    Ok(())
}

fn data(mime: &str, bytes: &[u8]) -> String {
    format!("data:{mime};base64,{}", STANDARD.encode(bytes))
}
