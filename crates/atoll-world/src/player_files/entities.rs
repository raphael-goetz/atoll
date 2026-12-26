//! Visit only entity channels in the engine's dimension layouts. Never scan
//! arbitrary NBT, terrain metadata, region filenames or prose for identities.

use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

use atoll_store::BlobId;
use serde::{Deserialize, Serialize};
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
    Ok(window(root, who, action, rows, None, usize::MAX)?.0)
}

/// Private resume point for a read-only survey. Never store a server path.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegionCursor {
    channel: usize,
    region: usize,
    consumed: usize,
    layout: BlobId,
}

pub(super) fn window(
    root: &Path,
    who: Selector,
    action: Action,
    rows: &mut Vec<Value>,
    cursor: Option<RegionCursor>,
    mut budget: usize,
) -> Result<(bool, Option<RegionCursor>)> {
    let mut links = Links::default();
    let mut dirs = channels(root)?;
    dirs.sort_unstable();
    let start = cursor.map_or(0, |c| c.channel);
    if cursor.is_some() && start >= dirs.len() {
        return Err(damaged());
    }
    let mut next = None;
    for (channel, dir) in dirs.into_iter().enumerate().skip(start) {
        let erase = action == Action::Erase;
        if temporary::files(&dir, erase)? && action == Action::Find {
            // An abandoned rewrite can still contain an older snapshot.
            return Ok((true, None));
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
        regions.sort_unstable();
        let resume = cursor.filter(|c| c.channel == channel);
        let index = resume.map_or(0, |c| c.region);
        let mut consumed = resume.map_or(0, |c| c.consumed);
        let count = sidecars.len();
        let end = index.saturating_add(budget).min(regions.len());
        if resume.is_some() || end < regions.len() {
            let layout =
                BlobId::digest(&serde_json::to_vec(&(&regions, &sidecars)).map_err(|_| damaged())?);
            if resume.is_some_and(|c| c.layout != layout) || index > end {
                return Err(damaged());
            }
            if end < regions.len() {
                next = Some(RegionCursor {
                    channel,
                    region: end,
                    consumed,
                    layout,
                });
            }
        }
        for path in &regions[index..end] {
            let region = tree::parse_region(path, true)?;
            region.player_links(root, path, &mut sidecars, who, &mut links, erase)?;
            if action == Action::Find && links.any() {
                return Ok((true, None));
            }
        }
        budget -= end - index;
        consumed += count - sidecars.len();
        if let Some(cursor) = &mut next {
            cursor.consumed = consumed;
            break;
        }
        if consumed != count {
            return Err(damaged());
        }
    }
    if action == Action::Export && links.any() {
        rows.push(json!({"entity_links":links}));
    }
    Ok((links.any(), next))
}
