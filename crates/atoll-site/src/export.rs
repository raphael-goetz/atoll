//! Publish assets before their pages. A failed write never truncates the
//! previous copy and a reader never gets half a file.

use std::{fs, io::Write, path::Path};

use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use tempfile::Builder;

use crate::{art::PICTURES, page, press, style};

fn write(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
    let mut builder = Builder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // Use the ordinary document mode, subject to the caller's umask.
        builder.permissions(fs::Permissions::from_mode(0o666));
    }
    let mut tmp = builder.tempfile_in(parent)?;
    tmp.write_all(bytes)
        .with_context(|| format!("writing {}", path.display()))?;
    tmp.persist(path)
        .with_context(|| format!("installing {}", path.display()))?;
    Ok(())
}

pub(crate) fn directory(root: &Path, dir: &Path) -> Result<()> {
    let css = stylesheet(root, Some(dir))?;
    let photo = root.join("site/preview.webp");
    let has_photo = photo.try_exists()?;
    if has_photo {
        write(&dir.join("preview.webp"), &fs::read(photo)?)?;
    }
    for picture in PICTURES {
        write(&dir.join(picture.file()), picture.svg().as_bytes())?;
    }
    for (name, _, ink) in press::LOGOS {
        write(&dir.join(name), press::logo(ink).as_bytes())?;
    }
    write(&dir.join("site.css"), css.as_bytes())?;
    let home = page::render(page::Page::Home, None, has_photo);
    ensure!(
        home.len() + css.len() < 300_000,
        "landing page and CSS exceed 300 KB"
    );
    write(
        &dir.join("preview.html"),
        page::render(page::Page::Preview, None, false).as_bytes(),
    )?;
    write(
        &dir.join("press.html"),
        page::render(page::Page::Press, None, has_photo).as_bytes(),
    )?;
    write(&dir.join("index.html"), home.as_bytes())?;
    println!("Wrote {}", dir.display());
    Ok(())
}

pub(crate) fn single(root: &Path, file: &Path) -> Result<()> {
    let css = stylesheet(root, None)?;
    let mut html = page::render(page::Page::Home, Some(&css), false);
    for picture in PICTURES {
        let embedded = STANDARD.encode(picture.svg());
        html = html.replace(
            &format!("src=\"{}\"", picture.file()),
            &format!("src=\"data:image/svg+xml;base64,{embedded}\""),
        );
    }
    write(file, html.as_bytes())?;
    println!("Wrote {}", file.display());
    Ok(())
}

fn stylesheet(root: &Path, dir: Option<&Path>) -> Result<String> {
    let mut css = atoll_ui::stylesheet();
    css.push_str(style::CSS);
    if dir.is_some() {
        css.push_str(press::CSS);
    }
    // Follow the generated token sheet, including every font's own OFL.
    let design = root.join("design");
    let tokens = include_str!("../../../design/tokens.css");
    for face in tokens.split("@font-face {").skip(1) {
        let url = face
            .split_once("url(\"")
            .and_then(|(_, s)| s.split_once('"'))
            .map(|(url, _)| url)
            .context("font face without a source")?;
        ensure!(
            url.starts_with("fonts/") && url.ends_with(".woff2") && !url.contains(".."),
            "expected a bundled WOFF2 font"
        );
        let font = fs::read(design.join(url)).with_context(|| format!("reading {url}"))?;
        let notice = Path::new(url).with_file_name("OFL.txt");
        let licence = fs::read_to_string(design.join(&notice))?;
        if let Some(dir) = dir {
            write(&dir.join(url), &font)?;
            write(&dir.join(notice), licence.as_bytes())?;
        } else {
            css = css.replace(
                url,
                &format!("data:font/woff2;base64,{}", STANDARD.encode(font)),
            );
            ensure!(
                !licence.contains("*/") && !licence.contains("</style"),
                "unexpected font notice"
            );
            css.push_str(&format!("\n/* {url}\n{licence}\n*/\n"));
        }
    }
    Ok(css)
}
