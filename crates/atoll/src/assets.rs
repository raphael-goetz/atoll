//! Shared allowlist for the development directory and the release build script.

use std::{fs, io, path::Path};

pub(super) fn content_type(name: &str) -> Option<&'static str> {
    if name == "index.html" {
        return Some("text/html; charset=utf-8");
    }
    let (digest, extension) = name.strip_prefix("studio-")?.split_once('.')?;
    if digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    match extension {
        "css" => Some("text/css; charset=utf-8"),
        "js" => Some("text/javascript; charset=utf-8"),
        "wasm" => Some("application/wasm"),
        "woff2" => Some("font/woff2"),
        _ => None,
    }
}

pub(super) fn names(dir: &Path) -> io::Result<Vec<String>> {
    let mut files = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_type()?.is_file()
            && let Ok(name) = entry.file_name().into_string()
            && content_type(name.strip_suffix(".gz").unwrap_or(&name)).is_some()
        {
            files.push(name);
        }
    }
    for suffix in [".html", ".js", ".css", ".wasm"] {
        if !files.iter().any(|name| name.ends_with(suffix)) {
            return Err(io::Error::other("Incomplete Studio bundle"));
        }
    }
    files.sort_unstable();
    for name in &files {
        if let Some(base) = name.strip_suffix(".gz")
            && files
                .binary_search_by(|file| file.as_str().cmp(base))
                .is_err()
        {
            return Err(io::Error::other("Missing uncompressed Studio asset"));
        }
    }
    Ok(files)
}
