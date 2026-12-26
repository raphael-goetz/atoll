//! Visit only entity channels in the engine's dimension layouts. Never scan
//! arbitrary NBT, terrain metadata, region filenames or prose for identities.

use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

use serde_json::{Value, json};

use super::{Action, Selector, damaged, directory, temporary};
use crate::{Result, chunk::links::Links, tree};

fn channels(root: &Path) -> Result<Vec<PathBuf>> {
    let mut result = Vec::new();
    for dimension in ["", "DIM1", "DIM-1"] {
        let folder = root.join(dimension);
        let entities = folder.join("entities");
        if directory(&folder)? && directory(&entities)? {
            result.push(entities);
        }
    }
    let dimensions = root.join("dimensions");
    if !directory(&dimensions)? {
        return Ok(result);
    }
    let mut stack = vec![(dimensions, 0)];
    while let Some((dir, depth)) = stack.pop() {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            if kind.is_symlink() {
                return Err(damaged());
            }
            if !kind.is_dir() {
                continue;
            }
            if depth >= 2 && entry.file_name() == "entities" {
                result.push(entry.path());
            } else if depth < 2
                || !matches!(entry.file_name().to_str(), Some("region" | "poi" | "data"))
            {
                stack.push((entry.path(), depth + 1));
            }
        }
    }
    Ok(result)
}

pub(super) fn scan(
    root: &Path,
    who: Selector,
    action: Action,
    rows: &mut Vec<Value>,
) -> Result<bool> {
    let mut links = Links::default();
    for dir in channels(root)? {
        let erase = action == Action::Erase;
        if temporary::files(&dir, erase)? && action == Action::Find {
            // An abandoned rewrite can still contain an older snapshot.
            return Ok(true);
        }
        let mut sidecars = BTreeSet::new();
        let mut regions = Vec::new();
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let file = entry.path();
            let extension = file.extension().and_then(|s| s.to_str());
            if !matches!(extension, Some("mca" | "pump" | "mcc" | "linear")) {
                continue;
            }
            tree::regular(&file)?;
            let relative = file
                .strip_prefix(root)
                .map_err(|_| damaged())?
                .to_str()
                .ok_or_else(damaged)?
                .replace(std::path::MAIN_SEPARATOR, "/");
            if extension == Some("mcc") {
                sidecars.insert(relative);
            } else {
                regions.push(relative);
            }
        }
        for path in regions {
            let region = tree::parse_region(&path, true)?;
            region.player_links(root, &path, &mut sidecars, who, &mut links, erase)?;
            if action == Action::Find && links.any() {
                return Ok(true);
            }
        }
        if !sidecars.is_empty() {
            return Err(damaged());
        }
    }
    if action == Action::Export && links.any() {
        rows.push(json!({"entity_links":links}));
    }
    Ok(links.any())
}
