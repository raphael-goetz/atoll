//! Root-level files for static hosts. Only this site's SVG animations receive
//! style hashes. All HTML styles live in the single same-origin stylesheet.

use std::{
    collections::BTreeSet,
    io::{Cursor, Write},
};

use anyhow::Result;
use base64::{Engine, engine::general_purpose::STANDARD};
use sha2::{Digest, Sha256};
use zip::{CompressionMethod, DateTime, System, ZipWriter, write::SimpleFileOptions};

use crate::{
    config::Publish,
    export::Files,
    page::{Page, escape},
};

pub(crate) fn add(files: &mut Files, config: &Publish, pages: &[Page]) -> Result<()> {
    let mut sitemap = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">\n",
    );
    // robots.txt must not block the personal pages. A search engine that
    // cannot read them never sees that they ask to be left out.
    for page in pages
        .iter()
        .filter(|page| **page != Page::Missing && !page.personal())
    {
        sitemap.push_str(&format!(
            "  <url><loc>{}</loc></url>\n",
            escape(&page.canonical(config))
        ));
    }
    for file in files
        .keys()
        .filter(|name| name.starts_with("docs/") && name.ends_with(".html"))
    {
        let url = crate::page::canonical(file, config);
        sitemap.push_str(&format!("  <url><loc>{}</loc></url>\n", escape(&url)));
    }
    sitemap.push_str("</urlset>\n");
    files.insert("sitemap.xml".into(), sitemap.into_bytes());
    files.insert(
        "robots.txt".into(),
        format!(
            "User-agent: *\nAllow: /\nSitemap: {}/sitemap.xml\n",
            config.address
        )
        .into_bytes(),
    );
    files.insert(
        "_headers".into(),
        headers(files, &config.site_path()?).into_bytes(),
    );
    Ok(())
}

fn headers(files: &Files, root: &str) -> String {
    let mut hashes = BTreeSet::new();
    for (name, bytes) in files {
        if !name.ends_with(".svg") {
            continue;
        }
        for block in String::from_utf8_lossy(bytes).split("<style>").skip(1) {
            if let Some((css, _)) = block.split_once("</style>") {
                hashes.insert(format!(
                    " 'sha256-{}'",
                    STANDARD.encode(Sha256::digest(css))
                ));
            }
        }
    }
    let hashes: String = hashes.into_iter().collect();
    let scripts = if crate::program::loader(files).is_some() {
        "script-src 'self' 'wasm-unsafe-eval'; connect-src 'self'"
    } else {
        "script-src 'none'"
    };
    let mut text = format!(
        "/*\n  Content-Security-Policy: default-src 'none'; {scripts}; style-src 'self'{hashes}; font-src 'self'; img-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'\n  X-Content-Type-Options: nosniff\n  Referrer-Policy: no-referrer\n"
    );
    // Matching cache directives are joined on some hosts, so each URL gets
    // exactly one rule. Include extensionless versions used by static hosts.
    let mut cache = |path: &str, rule: &str| {
        text.push_str(&format!(
            "\n{root}{path}\n  Cache-Control: public, max-age={rule}\n"
        ));
        if let Some(mime) = crate::program::mime(path) {
            text.push_str(&format!("  Content-Type: {mime}\n"));
            if path.ends_with(".gz") {
                text.push_str("  Content-Encoding: gzip\n");
            }
        }
    };
    // no-transform keeps a host from hiding email addresses behind a script,
    // which the content policy would block.
    const PAGE: &str = "300, no-transform";
    // A changed module or binary always has a new URL.
    cache("", PAGE);
    cache("docs/", PAGE);
    cache("fonts/*", "604800");
    for name in files.keys().filter(|name| !name.starts_with("fonts/")) {
        if let Some(slug) = name.strip_suffix(".html") {
            cache(slug, PAGE);
            cache(name, PAGE);
        } else if crate::program::mime(name).is_some() {
            cache(name, "31536000, immutable");
        } else {
            cache(name, "300");
        }
    }
    text
}

/// A stable archive without a containing folder, local paths or timestamps.
pub(crate) fn archive(files: &Files) -> Result<Vec<u8>> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::DEFAULT
        .system(System::Unix)
        .unix_permissions(0o644)
        .last_modified_time(DateTime::DEFAULT)
        .compression_method(CompressionMethod::Deflated);
    for (name, bytes) in files {
        zip.start_file(name.as_str(), options)?;
        zip.write_all(bytes)?;
    }
    Ok(zip.finish()?.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_content_addressed_assets_get_immutable_rules() {
        let js = format!("voyage/voyage-{}.js", "a".repeat(64));
        let wasm = format!("voyage/voyage-{}.wasm", "b".repeat(64));
        let files = Files::from([
            (js.clone(), vec![]),
            (format!("voyage/tools-{}.js", "c".repeat(64)), vec![]),
            (format!("voyage/tools-{}.wasm", "d".repeat(64)), vec![]),
            (wasm.clone(), vec![]),
            (format!("{wasm}.gz"), vec![]),
            ("voyage/title-hero.png".into(), vec![]),
        ]);
        let rules = headers(&files, "/project/");
        assert!(rules.contains("script-src 'self' 'wasm-unsafe-eval'; connect-src 'self';"));
        assert!(!rules.contains("'unsafe-inline'") && !rules.contains("'unsafe-eval'"));
        assert_eq!(rules.matches("31536000, immutable").count(), 5);
        assert!(rules.contains("Content-Type: text/javascript"));
        assert_eq!(rules.matches("Content-Type: application/wasm").count(), 3);
        assert_eq!(rules.matches("Content-Encoding: gzip").count(), 1);
        assert!(
            rules
                .contains("/project/voyage/title-hero.png\n  Cache-Control: public, max-age=300\n")
        );
        assert!(headers(&Files::new(), "/").contains("script-src 'none'"));
    }
}
