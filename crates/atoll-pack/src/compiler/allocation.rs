use std::collections::{BTreeMap, BTreeSet};

use atoll_content::{
    AllocationManifest, ContentId, ContentSet, Definition, EquipmentSlot, Key, Severity,
};
use serde::{Deserialize, Serialize};

use super::{
    CompileError, CompileOptions, Diagnostic, DiagnosticCode, Target, TargetProfile, escape,
};

/// Retained reservations for a single world and target. Missing IDs and glyphs
/// keep their slots for restoration. Active IDs are listed in the manifest.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Allocations {
    /// Never reuse allocations from another profile.
    pub target: Target,
    /// Active and retired block appearances.
    pub blocks: AllocationManifest,
    /// Direct item_model selectors, including furniture and rig roots.
    pub item_models: BTreeMap<ContentId, Key>,
    /// Private-use characters by font ID and local glyph name.
    pub glyphs: BTreeMap<ContentId, BTreeMap<String, char>>,
}

fn conflict(path: impl Into<String>, message: &str) -> Diagnostic {
    Diagnostic::error(DiagnosticCode::AllocationConflict, path, message)
}

pub(super) fn plan(
    content: &ContentSet,
    options: &CompileOptions<'_>,
    profile: &TargetProfile,
) -> Result<Allocations, CompileError> {
    let mut result = options.previous.cloned().unwrap_or_else(|| Allocations {
        target: options.target,
        blocks: AllocationManifest::default(),
        item_models: BTreeMap::new(),
        glyphs: BTreeMap::new(),
    });
    if result.target != options.target {
        return Err(conflict(
            "/previous/target",
            "Previous allocations belong to another target",
        )
        .into());
    }
    let allowed = options.target.carrier_pools();
    let pools = options.pools.unwrap_or(&allowed);
    for (family, slots) in &pools.slots {
        if !allowed
            .slots
            .get(family)
            .is_some_and(|safe| slots.is_subset(safe))
        {
            return Err(conflict(
                "/pools",
                "Carrier pool includes an unavailable or reserved state",
            )
            .into());
        }
    }
    result.blocks = content
        .plan_carriers(pools, &result.blocks)
        .map_err(|errors| CompileError {
            diagnostics: errors
                .into_iter()
                .map(|d| Diagnostic {
                    severity: d.severity,
                    code: DiagnosticCode::Content(d.code),
                    path: d.path.replacen("/previous/", "/previous/blocks/", 1),
                    message: d.message,
                })
                .collect(),
        })?;

    let mut keys = BTreeSet::new();
    for (id, key) in &result.item_models {
        if key.namespace() == "minecraft" || !keys.insert(key.clone()) {
            return Err(conflict(
                format!("/previous/item_models/{id}"),
                "Duplicate or vanilla model selector",
            )
            .into());
        }
    }
    let [start, end] = profile.glyph_range;
    for (id, glyphs) in &result.glyphs {
        let mut used = BTreeSet::new();
        for (name, &ch) in glyphs {
            if name.trim().is_empty() || !(start..=end).contains(&ch) || !used.insert(ch) {
                return Err(conflict(
                    format!("/previous/glyphs/{id}/{}", escape(name)),
                    "Invalid or duplicate glyph reservation",
                )
                .into());
            }
        }
    }
    let mut entries: Vec<_> = content.entries.iter().enumerate().collect();
    entries.sort_by_key(|(_, entry)| entry.id);
    for (index, entry) in entries {
        match &entry.definition {
            Definition::Item(_) | Definition::Rig(_) | Definition::Furniture(_) => {
                if result.item_models.contains_key(&entry.id) {
                    continue;
                }
                // Do not replace a vanilla material's item definition.
                let key = if entry.key.namespace() == "minecraft" {
                    format!("atoll:item/{}", entry.id)
                        .to_ascii_lowercase()
                        .parse()
                        .map_err(archive_key_error)?
                } else {
                    entry.key.clone()
                };
                if !keys.insert(key.clone()) {
                    return Err(conflict(
                        format!("/entries/{index}/key"),
                        "Model selector is reserved for another ID",
                    )
                    .into());
                }
                result.item_models.insert(entry.id, key);
            }
            Definition::Font(font) => {
                let glyphs = result.glyphs.entry(entry.id).or_default();
                let used: BTreeSet<_> = glyphs.values().copied().collect();
                let mut free = (start..=end).filter(|ch| !used.contains(ch));
                for name in font.glyphs.keys() {
                    if !glyphs.contains_key(name) {
                        let ch = free.next().ok_or_else(|| {
                            Diagnostic::error(
                                DiagnosticCode::GlyphExhausted,
                                format!("/entries/{index}/definition/data/glyphs/{}", escape(name)),
                                "No free private-use characters in this font",
                            )
                        })?;
                        glyphs.insert(name.clone(), ch);
                    }
                }
            }
            _ => {}
        }
    }
    Ok(result)
}

fn archive_key_error(_: atoll_content::ParseKeyError) -> Diagnostic {
    conflict(
        "/entries",
        "Cannot form a model selector from this content ID",
    )
}

pub(super) fn capabilities(
    content: &ContentSet,
    profile: &TargetProfile,
    severity: Severity,
) -> Result<Vec<Diagnostic>, CompileError> {
    if profile.saddle_slot {
        return Ok(vec![]);
    }
    let mut findings = Vec::new();
    for (index, entry) in content.entries.iter().enumerate() {
        let Definition::Item(item) = &entry.definition else {
            continue;
        };
        let mut report = |field: &str| {
            findings.push(Diagnostic {
                severity,
                code: DiagnosticCode::UnsupportedFeature,
                path: format!("/entries/{index}/definition/data/components/{field}/slot"),
                message: "The saddle equipment slot is unavailable on java-1.21.4".into(),
            })
        };
        if item
            .components
            .equippable
            .as_ref()
            .is_some_and(|e| e.slot == EquipmentSlot::Saddle)
        {
            report("equippable");
        }
        for (i, modifier) in item.components.attribute_modifiers.iter().enumerate() {
            if modifier.slot == Some(EquipmentSlot::Saddle) {
                report(&format!("attribute_modifiers/{i}"));
            }
        }
    }
    if severity == Severity::Error && !findings.is_empty() {
        return Err(CompileError {
            diagnostics: findings,
        });
    }
    Ok(findings)
}
