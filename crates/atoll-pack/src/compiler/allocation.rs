use std::collections::{BTreeMap, BTreeSet};

use atoll_content::{
    AllocationManifest, BlockRegistry, CarrierPools, ContentId, ContentSet, Definition,
    EquipmentSlot, Key, Severity,
};
use atoll_store::BlobId;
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
    /// World that owns these reservations. Legacy builds default to the overworld.
    #[serde(default = "Key::overworld")]
    pub world: Key,
    /// Exact world-specific restriction. Omission selects the pinned target pools.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pools: Option<CarrierPools>,
    /// Active and retired block appearances.
    pub blocks: AllocationManifest,
    /// Direct item_model selectors, including pre-baked Java models.
    pub item_models: BTreeMap<ContentId, Key>,
    /// Active and retired display selectors by content ID and stable part ID.
    #[serde(default)]
    pub part_models: BTreeMap<ContentId, BTreeMap<String, Key>>,
    /// Private-use characters by font ID and local glyph name.
    pub glyphs: BTreeMap<ContentId, BTreeMap<String, char>>,
}

impl Allocations {
    fn checked_pools(&self) -> Result<CarrierPools, Diagnostic> {
        let allowed = self.target.carrier_pools();
        let Some(pools) = &self.pools else {
            return Ok(allowed);
        };
        for (family, slots) in &pools.slots {
            if !allowed
                .slots
                .get(family)
                .is_some_and(|safe| slots.is_subset(safe))
            {
                return Err(conflict(
                    "/pools",
                    &format!("{family:?} pool includes an unavailable or reserved state"),
                ));
            }
        }
        Ok(pools.clone())
    }

    pub(super) fn block_registry(&self, content: &ContentSet) -> Result<BlockRegistry, Diagnostic> {
        BlockRegistry::compile_for_world(
            self.world.clone(),
            content,
            &self.checked_pools()?,
            &self.blocks,
        )
        .map_err(|error| Diagnostic {
            severity: error.severity,
            code: DiagnosticCode::Content(error.code),
            path: error.path,
            message: error.message,
        })
    }
}

/// One namespace for retained reservations, ordinary items and baked parts.
pub(super) struct Plan {
    pub(super) allocations: Allocations,
    keys: BTreeSet<Key>,
}

impl Plan {
    pub(super) fn item(&mut self, id: ContentId, key: &Key, path: &str) -> Result<Key, Diagnostic> {
        if let Some(key) = self.allocations.item_models.get(&id) {
            return Ok(key.clone());
        }
        let selector = if key.namespace() == "minecraft" {
            format!("atoll:item/{id}")
                .to_ascii_lowercase()
                .parse()
                .map_err(archive_key_error)?
        } else {
            key.clone()
        };
        if !self.keys.insert(selector.clone()) {
            return Err(conflict(path, "Model selector is reserved for another ID"));
        }
        self.allocations.item_models.insert(id, selector.clone());
        Ok(selector)
    }

    pub(super) fn part(
        &mut self,
        id: ContentId,
        part: &str,
        path: &str,
    ) -> Result<Key, Diagnostic> {
        let parts = self.allocations.part_models.entry(id).or_default();
        if let Some(key) = parts.get(part) {
            return Ok(key.clone());
        }
        // UUIDs in editor files need not be safe resource paths. Hash identity
        // independently of geometry, editable names, sibling order and pose.
        let digest = BlobId::digest(part.as_bytes());
        let key: Key = format!("atoll:rig/{id}/{digest}")
            .to_ascii_lowercase()
            .parse()
            .map_err(archive_key_error)?;
        if !self.keys.insert(key.clone()) {
            return Err(conflict(
                path,
                "Display selector is reserved for another ID",
            ));
        }
        parts.insert(part.into(), key.clone());
        Ok(key)
    }
}

fn conflict(path: impl Into<String>, message: &str) -> Diagnostic {
    Diagnostic::error(DiagnosticCode::AllocationConflict, path, message)
}

pub(super) fn plan(
    content: &ContentSet,
    options: &CompileOptions<'_>,
    profile: &TargetProfile,
) -> Result<Plan, CompileError> {
    let world = options.world.cloned().unwrap_or_else(Key::overworld);
    let mut result = options.previous.cloned().unwrap_or_else(|| Allocations {
        target: options.target,
        world: world.clone(),
        pools: None,
        blocks: AllocationManifest::default(),
        item_models: BTreeMap::new(),
        part_models: BTreeMap::new(),
        glyphs: BTreeMap::new(),
    });
    if result.target != options.target {
        return Err(conflict(
            "/previous/target",
            "Previous allocations belong to another target",
        )
        .into());
    }
    if result.world != world {
        return Err(conflict(
            "/previous/world",
            "Previous allocations belong to another world",
        )
        .into());
    }
    if let Some(pools) = options.pools {
        result.pools = Some(pools.clone());
    }
    let pools = result.checked_pools()?;
    result.blocks = content
        .plan_carriers(&pools, &result.blocks)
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
    for (id, parts) in &result.part_models {
        for (part, key) in parts {
            if part.trim().is_empty() || key.namespace() == "minecraft" || !keys.insert(key.clone())
            {
                return Err(conflict(
                    format!("/previous/part_models/{id}/{}", escape(part)),
                    "Invalid or duplicate display selector",
                )
                .into());
            }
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
        if let Definition::Font(font) = &entry.definition {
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
    }
    Ok(Plan {
        allocations: result,
        keys,
    })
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
