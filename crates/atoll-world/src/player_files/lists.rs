//! Native name cache, grants and enforcement files live apart from terrain.
//! A UUID ban works without its name and free text. An address restriction
//! cannot be attributed to an account and is never part of a player archive.

use super::{Action, Selector, damaged, directory, json_file, present, replace_json};
use crate::Result;
use atoll_store::BlobId;
use atoll_types::{NetworkId, PlayerId, Timestamp};
use serde_json::{Value, json};
use std::path::Path;

const BANS: &str = "banned-players.json";
const ADDRESSES: &str = "banned-ips.json";
const CACHE: &str = "usercache.json";
const RESTRICTED: &str = "Access restricted";

fn ends(entry: &Value) -> Result<Option<Timestamp>> {
    match entry["expires"].as_str().ok_or_else(damaged)? {
        "forever" => Ok(None),
        // The engine uses a space in place of the RFC 3339 separator.
        date => date
            .replacen(' ', "T", 1)
            .parse()
            .map(Some)
            .map_err(|_| damaged()),
    }
}

fn expired(name: &str, entry: &Value, now: Timestamp) -> Result<bool> {
    Ok(match name {
        CACHE => entry["expiresOn"]
            .as_str()
            .and_then(|date| date.parse::<Timestamp>().ok())
            .is_none_or(|date| date <= now),
        BANS | ADDRESSES => ends(entry)?.is_some_and(|date| date <= now),
        _ => false,
    })
}

pub(super) fn scan(
    instance: &Path,
    who: Option<Selector>,
    now: Option<Timestamp>,
    action: Action,
    rows: &mut Vec<Value>,
) -> Result<(bool, usize)> {
    let root = instance.join("data");
    if !directory(&root)? {
        return Ok((false, 0));
    }
    if action == Action::Erase {
        super::temporary::files(&root, true)?;
    }
    let mut found = false;
    let mut due = 0;
    for name in [CACHE, "ops.json", "whitelist.json", BANS, ADDRESSES] {
        let path = root.join(name);
        if !present(&path)? {
            continue;
        }
        let mut data = json_file(&path)?;
        let entries = data.as_array_mut().ok_or_else(damaged)?;
        let mut changed = false;
        for mut entry in std::mem::take(entries) {
            let selected = name != ADDRESSES
                && entry["uuid"]
                    .as_str()
                    .is_some_and(|id| who.is_some_and(|w| w.matches(id)));
            let expired = match now {
                Some(at) => expired(name, &entry, at)?,
                None => false,
            };
            due += usize::from(expired);
            found |= selected;
            if selected && !expired && action == Action::Export {
                rows.push(json!({"membership":match name {
                    CACHE => "recent_player", "ops.json" => "operator",
                    BANS => "restricted", _ => "allowlist",
                }}));
            }
            if action == Action::Erase {
                if expired || (selected && name != BANS) {
                    changed = true;
                    continue;
                }
                if selected && !anonymized(&entry) {
                    entry["name"] = json!("");
                    entry["source"] = json!("");
                    entry["reason"] = json!(RESTRICTED);
                    changed = true;
                }
            }
            entries.push(entry);
        }
        if changed {
            replace_json(&path, &data)?;
        }
    }
    Ok((found, due))
}

/// Entries that the next exclusive writer can remove from native lists.
pub fn expired_lists(instance: &Path, now: Timestamp) -> Result<usize> {
    Ok(scan(instance, None, Some(now), Action::Find, &mut Vec::new())?.1)
}

fn anonymized(entry: &Value) -> bool {
    entry["name"] == "" && entry["source"] == "" && entry["reason"] == RESTRICTED
}

/// Opaque review keys for active restrictions retained through an erasure.
/// An expiry change forms a new decision. Restoring a display name cannot be
/// used to make an old, independently issued hold apply to a new ban.
pub fn held_bans(
    instance: &Path,
    network: NetworkId,
    now: Timestamp,
) -> Result<Vec<(BlobId, Option<Timestamp>)>> {
    let root = instance.join("data");
    let path = root.join(BANS);
    let mut active = Vec::new();
    if directory(&root)? && present(&path)? {
        let data = json_file(&path)?;
        for entry in data.as_array().ok_or_else(damaged)? {
            if !anonymized(entry) {
                continue;
            }
            let until = ends(entry)?;
            if until.is_some_and(|end| end <= now) {
                continue;
            }
            let player = entry["uuid"]
                .as_str()
                .ok_or_else(damaged)?
                .parse::<PlayerId>()
                .map_err(|_| damaged())?;
            let key = serde_json::to_vec(&(network, player, until)).map_err(|_| damaged())?;
            active.push((BlobId::digest(&key), until));
        }
    }
    Ok(active)
}
