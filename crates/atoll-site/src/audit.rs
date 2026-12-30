//! Inspect the bytes that will go into the archive, before installing anything.
//! The renderer emits quoted attributes and only local, unescaped filenames.

use std::collections::BTreeSet;

use crate::{
    config::{self, Publish},
    export::Files,
    page::{Page, escape},
};

const CSS_LIMIT: usize = 60_000;
const PAGE_LIMIT: usize = 400_000;

fn attr<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    tag.split_once(&format!(" {name}=\""))?
        .1
        .split_once('"')
        .map(|(value, _)| value)
}

fn tags(html: &str) -> impl Iterator<Item = &str> {
    html.split('<')
        .skip(1)
        .filter_map(|s| s.split_once('>').map(|(tag, _)| tag))
}

fn text<'a>(files: &'a Files, name: &str) -> Option<&'a str> {
    std::str::from_utf8(files.get(name)?).ok()
}

fn fonts(css: &str) -> impl Iterator<Item = &str> {
    css.split("url(\"")
        .skip(1)
        .filter_map(|tail| tail.split_once('"').map(|(url, _)| url))
}

/// Style sheets carry a version in their address. The file has the plain name.
fn unversioned(address: &str) -> &str {
    address.split_once("?v=").map_or(address, |(file, _)| file)
}

fn local_target(files: &Files, page: &str, reference: &str) -> bool {
    let (path, id) = reference
        .split_once('#')
        .map_or((reference, None), |(path, id)| (path, Some(id)));
    let name = if path.is_empty() { page } else { path };
    if reference.is_empty() || !files.contains_key(name) {
        return false;
    }
    match id {
        None => true,
        Some(id) => {
            !id.is_empty()
                && text(files, name).is_some_and(|html| {
                    tags(html).filter(|tag| attr(tag, "id") == Some(id)).count() == 1
                })
        }
    }
}

fn inspect_html(
    files: &Files,
    config: Option<&Publish>,
    page: &str,
    html: &str,
    issues: &mut Vec<String>,
) {
    let root = config.and_then(|c| c.site_path().ok());
    let mut loader = if page == Page::Home.file() {
        crate::program::loader(files)
    } else if page.starts_with("docs/") {
        crate::program::reader(files)
    } else {
        None
    };
    for tag in tags(html) {
        if loader.as_deref() == Some(tag) {
            loader = None;
            continue;
        }
        if tag.starts_with("script") || tag.starts_with("style") || tag.contains(" style=") {
            issues.push(format!(
                "{page} must use shared stylesheets and only its generated module."
            ));
        }
        let external_link = tag.starts_with("a ");
        let (key, target) = if external_link {
            ("href", attr(tag, "href"))
        } else if tag.starts_with("link ") {
            ("href", attr(tag, "href").map(unversioned))
        } else if tag.starts_with("source ") {
            ("srcset", attr(tag, "srcset"))
        } else if tag.starts_with("input ") && attr(tag, "data-find").is_some() {
            ("data-index", attr(tag, "data-index"))
        } else if tag.starts_with("img ") {
            if !matches!(attr(tag, "alt"), Some("") if attr(tag, "aria-hidden") == Some("true"))
                && attr(tag, "alt").is_none_or(|alt| alt.trim().is_empty())
            {
                issues.push(format!("{page} has a picture without alternative text."));
            }
            ("src", attr(tag, "src"))
        } else {
            continue;
        };
        let Some(target) = target.filter(|s| !s.trim().is_empty()) else {
            issues.push(format!("{page} has an empty {key}."));
            continue;
        };
        if attr(tag, "rel") == Some("canonical") {
            if !config.is_some_and(|c| {
                let name = if page == Page::Home.file() { "" } else { page };
                target == escape(&format!("{}/{name}", c.address))
            }) {
                issues.push(format!("{page} needs its own canonical address."));
            }
            continue;
        }
        if external_link && config.is_some_and(|c| target == format!("mailto:{}", c.email)) {
            continue;
        }
        if external_link && config::https(target) {
            // In SSR output the # in a character reference is not a fragment.
            let href = target
                .replace("&#39;", "'")
                .replace("&amp;", "&")
                .replace("&#38;", "&");
            if let Some(config) = config
                && let Some(local) = config.local_reference(&href)
                && !local_target(files, page, &local)
            {
                let source = if config.join.as_ref().is_some_and(|join| join.link == href) {
                    "join.link"
                } else if config.repository.as_ref() == Some(&href) {
                    "repository"
                } else {
                    page
                };
                let issue = format!("{source} has a broken link within the site.");
                if !issues.contains(&issue) {
                    issues.push(issue);
                }
            }
            continue;
        }
        let relative = match root.as_deref() {
            Some(prefix) if page == Page::Missing.file() => {
                target.strip_prefix(prefix).unwrap_or(target)
            }
            _ => target,
        };
        // A guide page has local siblings and uses ../ for the site's shared assets.
        let nested;
        let relative = if page.starts_with("docs/") && !relative.starts_with('#') {
            if let Some(root_path) = relative.strip_prefix("../") {
                root_path
            } else {
                nested = format!("docs/{relative}");
                &nested
            }
        } else {
            relative
        };
        if target.starts_with("//") || !local_target(files, page, relative) {
            if target.contains(':') || config::local_path(target) {
                issues.push(format!(
                    "{page} has a {key} that is neither local nor an allowed https link."
                ));
            } else {
                issues.push(format!("{page} has a broken {key} to {target}."));
            }
        }
    }
    if loader.is_some() {
        issues.push(format!("The generated module is missing from {page}."));
    }
}

/// Count actual files once, including all icons and CSS fonts. The conservative
/// total also counts lazy drawings and screenshots. Social card metadata, links
/// to other pages and downloads do not cause image or font requests.
pub(crate) fn weight(files: &Files, include_lazy: bool) -> usize {
    let mut names = BTreeSet::from(["index.html"]);
    let mut alternate = None;
    for tag in tags(text(files, "index.html").unwrap_or_default()) {
        if tag.starts_with("source ") {
            alternate = alternate
                .into_iter()
                .chain(attr(tag, "srcset"))
                .max_by_key(|name| files.get(*name).map(Vec::len));
        }
        if tag.starts_with("img ") {
            let candidate = alternate.take();
            if !include_lazy && attr(tag, "loading") == Some("lazy") {
                continue;
            }
            let image = attr(tag, "src");
            // A picture selects one source. Budget its heaviest possible crop,
            // including the fallback used by browsers without picture support.
            names.extend(
                image
                    .into_iter()
                    .chain(candidate)
                    .max_by_key(|name| files.get(*name).map(Vec::len)),
            );
        }
        if tag.starts_with("link ") && attr(tag, "rel") != Some("canonical") {
            names.extend(attr(tag, "href").map(unversioned));
        }
    }
    names.extend(fonts(text(files, "site.css").unwrap_or_default()));
    names
        .iter()
        .filter_map(|name| files.get(*name))
        .map(Vec::len)
        .sum()
}

pub(crate) fn inspect(files: &Files, publish: Option<&Publish>, issues: &mut Vec<String>) {
    for (name, bytes) in files {
        if name.ends_with(".woff2")
            || name.ends_with(".webp")
            || name.ends_with(".png")
            || (crate::program::mime(name).is_some() && !name.ends_with(".js"))
        {
            continue;
        }
        let Ok(body) = std::str::from_utf8(bytes) else {
            issues.push(format!("{name} needs valid UTF-8."));
            continue;
        };
        if publish.is_some() {
            let lower = body.to_ascii_lowercase();
            let personal = [Page::Imprint, Page::Privacy]
                .iter()
                .any(|page| page.file() == name);
            match (personal, lower.contains("noindex")) {
                (false, true) => issues.push(format!("{name} still contains noindex.")),
                (true, false) => issues.push(format!("{name} needs noindex.")),
                _ => {}
            }
            if config::has_todo(body) {
                issues.push(format!("{name} still contains TODO."));
            }
            if config::local_path(body) {
                issues.push(format!("{name} contains a local path."));
            }
        }
        if name.ends_with(".html") {
            if name.starts_with("docs/") && bytes.len() >= 60_000 {
                issues.push(format!("{name} must be smaller than 60 KB."));
            }
            inspect_html(files, publish, name, body, issues);
        }
        if name == "docs/docs.css" && bytes.len() >= 24_000 {
            issues.push("docs/docs.css must be smaller than 24 KB.".into());
        }
    }
    if !files.contains_key("index.html") {
        issues.push("index.html is missing.".into());
    }
    if let Some(css) = text(files, "site.css") {
        if css.len() > CSS_LIMIT {
            issues.push(format!(
                "site.css is larger than 60 KB ({} bytes).",
                css.len()
            ));
        }
        for font in fonts(css) {
            if !files.contains_key(font) {
                issues.push(format!("site.css refers to a missing font at {font}."));
            }
        }
    } else {
        issues.push("site.css is missing.".into());
    }
    if weight(files, false) > PAGE_LIMIT {
        issues.push("index.html needs more than 400 KB for its first view.".into());
    }
}
