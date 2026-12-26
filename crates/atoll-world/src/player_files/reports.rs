//! Derived views are readable only through their typed operations. Remove the
//! entire view on drain, including stale pages beyond a shortened first page.

use std::{
    fs,
    path::{Path, PathBuf},
};

use super::{Selector, json_file, sync};
use crate::{Result, tree};

/// Reserved workspace names, including previously generated page numbers.
pub fn live_report(name: &str) -> bool {
    let name = name.trim_end_matches(['.', ' ']).to_ascii_lowercase();
    name == "item-deliveries-v1.json"
        || name
            .strip_prefix("furniture-v1-")
            .and_then(|s| s.strip_suffix(".json"))
            .is_some_and(|page| !page.is_empty() && page.bytes().all(|c| c.is_ascii_digit()))
}

fn reports(root: &Path) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        if entry
            .file_name()
            .to_str()
            .is_some_and(|s| live_report(s) && !s.eq_ignore_ascii_case("item-deliveries-v1.json"))
        {
            files.push(entry.path());
        }
    }
    Ok(files)
}

/// Whether a server retains derived reports even if its world is gone.
pub fn has_live_reports(root: &Path) -> Result<bool> {
    Ok(!reports(root)?.is_empty())
}

pub(super) fn mentions(root: &Path, who: Selector) -> Result<bool> {
    for path in reports(root)? {
        let page = json_file(&path)?;
        if page["pieces"].as_array().is_some_and(|pieces| {
            pieces
                .iter()
                .any(|piece| piece["owner"].as_str().is_some_and(|s| who.matches(s)))
        }) {
            return Ok(true);
        }
    }
    Ok(false)
}

// The caller holds the instance writer lease. An active server never loses
// a view that it only republishes after a change.
pub(super) fn clear(root: &Path) -> Result<()> {
    let paths = reports(root)?;
    for path in &paths {
        tree::regular(path)?;
        fs::remove_file(path)?;
    }
    if !paths.is_empty() {
        sync(root)?;
    }
    Ok(())
}
