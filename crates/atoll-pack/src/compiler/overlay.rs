//! Ordered, already-expanded pack layers. Paths are ZIP member names, never host paths.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use serde_json::{Value, json};

use super::{Diagnostic, DiagnosticCode, Files, canonical_json, escape};
use crate::assets::{Limits, json::parse};

/// How to resolve conflicting resources in this layer. Identical resources
/// coalesce. Earlier layers become part of the generated side of the next merge.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ConflictPolicy {
    /// Stop on ambiguous ownership.
    #[default]
    Error,
    /// Give the incoming layer priority.
    PreferOverlay,
    /// Keep the compiler's output or the earlier layer.
    PreferGenerated,
}

/// An imported pack, expanded and size-checked by the caller.
///
/// Layers are applied in slice order. Sound alternatives append unless the
/// incoming event sets `replace`. Font providers retain priority order, with
/// the preferred side first. Atlas sources retain encounter order. Both lists
/// deduplicate identical entries. Model and shader ownership is per file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Overlay {
    /// Relative paths using forward slashes and ASCII resource name segments.
    pub files: BTreeMap<String, Vec<u8>>,
    /// Resolution for this layer's conflicts with the accumulated pack.
    pub conflict: ConflictPolicy,
}

type Problem = (DiagnosticCode, &'static str);
const INVALID: Problem = (DiagnosticCode::InvalidOverlay, "Invalid overlay resource");
const CONFLICT: Problem = (
    DiagnosticCode::OverlayConflict,
    "Conflicting overlay resource",
);

#[cfg(test)]
fn merge(files: &mut Files, overlays: &[Overlay]) -> Result<(), Diagnostic> {
    merge_where(files, overlays, &BTreeSet::new(), |_| true)
}

pub(super) fn merge_where(
    files: &mut Files,
    overlays: &[Overlay],
    measured_fonts: &BTreeSet<String>,
    include: impl Fn(&str) -> bool,
) -> Result<(), Diagnostic> {
    let limits = Limits::default();
    for (index, overlay) in overlays.iter().enumerate() {
        for (path, bytes) in &overlay.files {
            if !include(path) {
                continue;
            }
            let error = |(code, message): Problem| {
                let key = escape(path);
                Diagnostic::error(code, format!("/overlays/{index}/files/{key}"), message)
            };
            if path.split('/').any(|part| {
                part.bytes().all(|b| b == b'.')
                    || !part
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
            }) {
                return Err(error((
                    DiagnosticCode::InvalidOverlay,
                    "Unsafe overlay path",
                )));
            }

            let prior = files.get(path);
            let merged = if path.ends_with(".json") || path.ends_with(".mcmeta") {
                let incoming = parse(bytes, &limits, limits.max_json_nodes).map_err(|_| {
                    error((
                        DiagnosticCode::InvalidOverlay,
                        "Invalid or oversized overlay JSON",
                    ))
                })?;
                // Existing files were generated here or parsed on an earlier pass.
                let current = prior
                    .map(|data| serde_json::from_slice(data))
                    .transpose()
                    .map_err(|_| error(INVALID))?;
                // Generated mappings are authoritative. Allow disjoint imports,
                // but never put them before measured providers or shadow a slot.
                let policy = if measured_fonts.contains(path) {
                    ConflictPolicy::Error
                } else {
                    overlay.conflict
                };
                let value = merge_json(path, current, incoming, policy).map_err(error)?;
                canonical_json(&value)?
            } else {
                if let Some(current) = prior
                    && (current == bytes || !use_overlay(overlay.conflict).map_err(error)?)
                {
                    continue;
                }
                bytes.clone()
            };
            files.insert(path.clone(), merged);
        }
    }
    Ok(())
}

fn use_overlay(policy: ConflictPolicy) -> Result<bool, Problem> {
    match policy {
        ConflictPolicy::Error => Err(CONFLICT),
        ConflictPolicy::PreferOverlay => Ok(true),
        ConflictPolicy::PreferGenerated => Ok(false),
    }
}

fn merge_json(
    path: &str,
    current: Option<Value>,
    mut incoming: Value,
    policy: ConflictPolicy,
) -> Result<Value, Problem> {
    let asset = path
        .strip_prefix("assets/")
        .and_then(|path| path.split_once('/'));
    if let Some((_, name)) = asset
        && name.ends_with(".json")
    {
        if name == "sounds.json" {
            return sounds(current.unwrap_or_else(|| json!({})), incoming, policy);
        }
        let field = match name.split_once('/') {
            Some(("font", _)) => Some("providers"),
            Some(("atlases", _)) => Some("sources"),
            _ => None,
        };
        if let Some(field) = field {
            let current = current.unwrap_or_else(|| json!({(field): []}));
            return ordered_list(current, incoming, field, policy);
        }
    }

    if let Some(prior) = &current {
        if prior == &incoming || !use_overlay(policy)? {
            return Ok(prior.clone());
        }
        // An overlay can customize metadata but cannot retarget the archive.
        if path == "pack.mcmeta"
            && ["pack_format", "min_format", "max_format"]
                .iter()
                .any(|field| prior["pack"].get(field) != incoming["pack"].get(field))
        {
            return Err((
                DiagnosticCode::InvalidOverlay,
                "Pack metadata changes the selected target",
            ));
        }
    }

    // Keep an existing vanilla definition (including conditionals) as the
    // fallback. Guessing a flat model from the filename would break tools.
    if path.starts_with("assets/minecraft/items/")
        && matches!(
            incoming["model"]["type"].as_str(),
            Some("minecraft:select" | "select" | "minecraft:range_dispatch" | "range_dispatch")
        )
        && incoming["model"]["fallback"].is_null()
    {
        let prior = current
            .as_ref()
            .and_then(|v| v.get("model"))
            .filter(|v| v.is_object())
            .ok_or((
                DiagnosticCode::InvalidOverlay,
                "Vanilla item selector needs a fallback or base model",
            ))?;
        incoming["model"]["fallback"] = prior.clone();
    }
    Ok(incoming)
}

fn sounds(mut current: Value, incoming: Value, policy: ConflictPolicy) -> Result<Value, Problem> {
    let events = current.as_object_mut().ok_or(INVALID)?;
    for (name, event) in incoming.as_object().ok_or(INVALID)? {
        let variants = event["sounds"].as_array().ok_or(INVALID)?;
        let replace = match event.get("replace") {
            Some(Value::Bool(value)) => *value,
            None => false,
            _ => return Err(INVALID),
        };
        let Some(prior) = events.get_mut(name) else {
            events.insert(name.clone(), event.clone());
            continue;
        };
        if prior == event {
            continue;
        }
        if replace {
            if policy != ConflictPolicy::PreferGenerated {
                *prior = event.clone();
            }
            continue;
        }
        if let Some(subtitle) = event.get("subtitle")
            && prior.get("subtitle") != Some(subtitle)
            && (prior.get("subtitle").is_none() || use_overlay(policy)?)
        {
            prior["subtitle"] = subtitle.clone();
        }
        prior["sounds"]
            .as_array_mut()
            .ok_or(INVALID)?
            .extend_from_slice(variants);
    }
    Ok(current)
}

fn ordered_list(
    mut current: Value,
    incoming: Value,
    field: &str,
    policy: ConflictPolicy,
) -> Result<Value, Problem> {
    // Conflicts within the existing pack have already been resolved. A later
    // strict layer must check only the providers it introduces.
    let mut layers = [
        (current[field].as_array().ok_or(INVALID)?, false),
        (
            incoming[field].as_array().ok_or(INVALID)?,
            policy == ConflictPolicy::Error,
        ),
    ];
    if field == "providers" && policy == ConflictPolicy::PreferOverlay {
        layers.reverse();
    }
    // Sets are for membership only. The output follows the input arrays.
    let mut seen = HashSet::new();
    let mut glyphs = HashSet::new();
    let mut values = Vec::new();
    for (entries, reject_collisions) in layers {
        for value in entries {
            if !seen.insert(value) {
                continue;
            }
            if field == "providers" {
                check_glyphs(value, &mut glyphs, reject_collisions)?;
            }
            values.push(value.clone());
        }
    }
    current[field] = Value::Array(values);
    for (key, value) in incoming.as_object().ok_or(INVALID)? {
        if key != field
            && current.get(key) != Some(value)
            && (current.get(key).is_none() || use_overlay(policy)?)
        {
            current[key] = value.clone();
        }
    }
    Ok(current)
}

// Only bitmap and space providers explicitly enumerate code points. Other
// types (references, TTF, Unihex) retain their authored priority.
fn check_glyphs(
    provider: &Value,
    used: &mut HashSet<char>,
    reject_collisions: bool,
) -> Result<(), Problem> {
    let mut reserve = |c| {
        if c != '\0' && !used.insert(c) && reject_collisions {
            return Err((DiagnosticCode::OverlayConflict, "Conflicting font glyph"));
        }
        Ok(())
    };
    match provider["type"].as_str().ok_or(INVALID)? {
        "bitmap" | "minecraft:bitmap" => {
            for row in provider["chars"].as_array().ok_or(INVALID)? {
                for c in row.as_str().ok_or(INVALID)?.chars() {
                    reserve(c)?;
                }
            }
        }
        "space" | "minecraft:space" => {
            for key in provider["advances"].as_object().ok_or(INVALID)?.keys() {
                let mut chars = key.chars();
                reserve(chars.next().ok_or(INVALID)?)?;
                if chars.next().is_some() {
                    return Err(INVALID);
                }
            }
        }
        _ => {}
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::ConflictPolicy::*;
    use super::*;

    fn layer(path: &str, value: &Value, conflict: ConflictPolicy) -> Overlay {
        Overlay {
            files: BTreeMap::from([(path.into(), serde_json::to_vec(value).unwrap())]),
            conflict,
        }
    }

    fn result(path: &str, layers: &[Overlay]) -> Result<Value, Diagnostic> {
        let mut files = BTreeMap::new();
        merge(&mut files, layers)?;
        Ok(serde_json::from_slice(&files[path]).unwrap())
    }

    #[test]
    fn unsafe_paths_and_ambiguous_json_fail_at_source() {
        for path in [
            "../bad",
            "/absolute",
            "a//b",
            "a/./b",
            "a/..",
            "a\\b",
            "c:/path",
            "zero\0",
        ] {
            let error = result(path, &[layer(path, &json!({}), PreferOverlay)]).unwrap_err();
            assert_eq!(error.code, DiagnosticCode::InvalidOverlay);
        }
        let path = "assets/test/models/coin.json";
        let overlay = Overlay {
            files: BTreeMap::from([(path.to_owned(), br#"{"x":0,"x":1}"#.to_vec())]),
            conflict: PreferOverlay,
        };
        let error = result(path, &[overlay]).unwrap_err();
        assert_eq!(
            error.path,
            "/overlays/0/files/assets~1test~1models~1coin.json"
        );
        assert_eq!(error.code, DiagnosticCode::InvalidOverlay);
    }

    #[test]
    fn shader_ownership_requires_explicit_resolution() {
        let path = "assets/test/shaders/core/text.vsh";
        let mut files = Files::from([(path.to_owned(), b"first".to_vec())]);
        let mut layer = Overlay {
            files: Files::from([(path.to_owned(), b"second".to_vec())]),
            conflict: Error,
        };
        let error = merge(&mut files, std::slice::from_ref(&layer)).unwrap_err();
        assert_eq!(error.code, DiagnosticCode::OverlayConflict);
        layer.conflict = PreferGenerated;
        merge(&mut files, std::slice::from_ref(&layer)).unwrap();
        assert_eq!(files[path], b"first");
        layer.conflict = PreferOverlay;
        merge(&mut files, &[layer]).unwrap();
        assert_eq!(files[path], b"second");
    }

    #[test]
    fn sound_alternatives_append_in_order_and_replace_is_explicit() {
        let path = "assets/test/sounds.json";
        let base = layer(path, &json!({"hit":{"sounds":["a","b"]}}), Error);
        let extend = layer(
            path,
            &json!({"hit":{"sounds":["c"]}, "miss":{"sounds":["d"]}}),
            Error,
        );
        let replace = layer(
            path,
            &json!({"hit":{"replace":true, "sounds":["e"]}}),
            Error,
        );
        let mut layers = vec![base, extend];
        assert_eq!(
            result(path, &layers).unwrap()["hit"]["sounds"],
            json!(["a", "b", "c"])
        );
        layers.push(replace);
        let events = result(path, &layers).unwrap();
        assert_eq!(events["hit"], json!({"replace":true,"sounds":["e"]}));
        assert_eq!(events["miss"]["sounds"], json!(["d"]));
        layers[2].conflict = PreferGenerated;
        assert_eq!(
            result(path, &layers).unwrap()["hit"]["sounds"],
            json!(["a", "b", "c"])
        );
    }

    #[test]
    fn deduplicates_atlas_sources_preserving_order_and_detects_glyph_conflicts() {
        let path = "assets/minecraft/atlases/blocks.json";
        let a = json!({"type":"single", "resource":"test:a"});
        let b = json!({"type":"single", "resource":"test:b"});
        let layers = [
            layer(path, &json!({"sources":[b]}), Error),
            layer(path, &json!({"sources":[a,b]}), Error),
        ];
        assert_eq!(result(path, &layers).unwrap()["sources"], json!([b, a]));

        let path = "assets/test/font/hud.json";
        let bitmap = json!({"type":"bitmap", "chars":["x\0\0"]});
        let space = json!({"type":"minecraft:space","advances":{"x":-3}});
        let mut layers = vec![
            layer(path, &json!({"providers":[bitmap]}), Error),
            layer(path, &json!({"providers":[space,bitmap]}), Error),
        ];
        assert_eq!(
            result(path, &layers).unwrap_err().code,
            DiagnosticCode::OverlayConflict
        );
        layers[1].conflict = PreferGenerated;
        assert_eq!(
            result(path, &layers).unwrap()["providers"],
            json!([bitmap, space])
        );
        layers[1].conflict = PreferOverlay;
        assert_eq!(
            result(path, &layers).unwrap()["providers"],
            json!([space, bitmap])
        );
        let other = json!({"type":"space","advances":{"y":2}});
        layers.push(layer(path, &json!({"providers":[other]}), Error));
        assert_eq!(
            result(path, &layers).unwrap()["providers"],
            json!([space, bitmap, other])
        );
    }

    #[test]
    fn vanilla_selectors_keep_the_base_model_and_cannot_retarget_pack_metadata() {
        let path = "assets/minecraft/items/paper.json";
        let model = json!({"type":"minecraft:model", "model":"minecraft:item/paper"});
        let base = layer(path, &json!({"model":model}), Error);
        let selector = layer(
            path,
            &json!({"model":{"type":"minecraft:select","cases":[]}}),
            PreferOverlay,
        );
        assert!(result(path, std::slice::from_ref(&selector)).is_err());
        assert_eq!(
            result(path, &[base, selector]).unwrap()["model"]["fallback"],
            model
        );

        let path = "pack.mcmeta";
        let base = layer(path, &json!({"pack":{"pack_format":46}}), Error);
        let other = layer(path, &json!({"pack":{"pack_format":104}}), PreferOverlay);
        assert_eq!(
            result(path, &[base, other]).unwrap_err().code,
            DiagnosticCode::InvalidOverlay
        );
    }
}
