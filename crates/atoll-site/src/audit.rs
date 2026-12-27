//! Inspect the bytes that will go into the archive, before installing anything.
//! The renderer emits quoted attributes and only local, unescaped filenames.

use std::collections::BTreeSet;

use url::Url;

use crate::{
    config::{self, Publish},
    export::Files,
    page::{Page, escape},
};

const CSS_LIMIT: usize = 60_000;
const PAGE_LIMIT: usize = 600_000;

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

// An absolute invitation can point back into the published directory. Check
// its fragment just as we do for the relative links in the navigation.
fn same_site(base: &Url, href: &str) -> Option<String> {
    let url = Url::parse(href).ok()?;
    if url.origin() != base.origin() {
        return None;
    }
    let prefix = base.path().trim_end_matches('/');
    let path = url.path().strip_prefix(prefix)?;
    let file = match path {
        "" | "/" => "index.html",
        path => path.strip_prefix('/')?,
    };
    Some(match url.fragment() {
        Some(fragment) => format!("{file}#{fragment}"),
        None => file.to_string(),
    })
}

fn inspect_html(
    files: &Files,
    config: Option<&Publish>,
    page: &str,
    html: &str,
    issues: &mut Vec<String>,
) {
    let base = config.and_then(|c| Url::parse(&c.address).ok());
    let root = base
        .as_ref()
        .map(|url| format!("{}/", url.path().trim_end_matches('/')));
    for tag in tags(html) {
        if tag.starts_with("script") || tag.starts_with("style") || tag.contains(" style=") {
            issues.push(format!(
                "{page} must use the shared stylesheet and no scripts."
            ));
        }
        let external_link = tag.starts_with("a ");
        let (key, target) = if external_link || tag.starts_with("link ") {
            ("href", attr(tag, "href"))
        } else if tag.starts_with("img ") {
            if attr(tag, "alt").is_none_or(|alt| alt.trim().is_empty()) {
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
            if let Some(local) = base.as_ref().and_then(|base| same_site(base, target))
                && !local_target(files, page, &local)
            {
                issues.push(format!("{page} has a broken link within the site."));
            }
            continue;
        }
        let relative = match root.as_deref() {
            Some(prefix) if page == Page::Missing.file() => {
                target.strip_prefix(prefix).unwrap_or(target)
            }
            _ => target,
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
}

/// Count actual files once, including all icons and CSS fonts. The conservative
/// total also counts lazy drawings and screenshots. Social card metadata, links
/// to other pages and downloads do not cause image or font requests.
pub(crate) fn weight(files: &Files, include_lazy: bool) -> usize {
    let mut names = BTreeSet::from(["index.html"]);
    for tag in tags(text(files, "index.html").unwrap_or_default()) {
        if tag.starts_with("img ") && (include_lazy || attr(tag, "loading") != Some("lazy")) {
            names.extend(attr(tag, "src"));
        }
        if tag.starts_with("link ") && attr(tag, "rel") != Some("canonical") {
            names.extend(attr(tag, "href"));
        }
    }
    names.extend(fonts(text(files, "site.css").unwrap_or_default()));
    names
        .iter()
        .filter_map(|name| files.get(*name))
        .map(Vec::len)
        .sum()
}

/// Include navigation, labels, terminal output, collapsed answers and the footer.
/// Standalone punctuation (for example the shell prompt) is not a word.
pub(crate) fn words(files: &Files) -> usize {
    text(files, "index.html")
        .and_then(|html| html.split_once("<body"))
        .map_or(0, |(_, body)| {
            body.split('<')
                .filter_map(|chunk| chunk.split_once('>').map(|(_, copy)| copy))
                .flat_map(str::split_whitespace)
                .filter(|word| word.contains(char::is_alphanumeric))
                .count()
        })
}

pub(crate) fn inspect(files: &Files, publish: Option<&Publish>, issues: &mut Vec<String>) {
    for (name, bytes) in files {
        if name.ends_with(".woff2") || name.ends_with(".webp") || name.ends_with(".png") {
            continue;
        }
        let Ok(body) = std::str::from_utf8(bytes) else {
            issues.push(format!("{name} needs valid UTF-8."));
            continue;
        };
        if publish.is_some() {
            let lower = body.to_ascii_lowercase();
            if lower.contains("noindex") {
                issues.push(format!("{name} still contains noindex."));
            }
            if config::has_todo(body) {
                issues.push(format!("{name} still contains TODO."));
            }
            if config::local_path(body) {
                issues.push(format!("{name} contains a local path."));
            }
        }
        if name.ends_with(".html") {
            inspect_html(files, publish, name, body, issues);
        }
    }
    if !files.contains_key("index.html") {
        issues.push("index.html is missing.".into());
    }
    if let Some(css) = text(files, "site.css") {
        if css.len() > CSS_LIMIT {
            issues.push("site.css is larger than 60 KB.".into());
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
        issues.push("index.html needs more than 600 KB for its first view.".into());
    }
}
