//! Release-local item identity, stack construction and inventory validation.
//! See `docs/development/custom-items.md` for the engine boundary.

use std::collections::{BTreeMap, BTreeSet};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{Item, ItemComponents, ItemFallback, material};
use crate::{
    AssetRef, ContentId, ContentSet, Definition, Diagnostic, DiagnosticCode, Key, RichText,
    Severity, rich_text::normalize_locale,
};

/// An authored item plus its release-specific model and normalized overrides.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct RegisteredItem {
    /// Permanent logical identity.
    pub id: ContentId,
    /// Editable lookup key at this revision.
    pub key: Key,
    /// Payload schema understood by this release.
    pub schema_version: u32,
    /// Authored definition, including all translations and server-side tags.
    pub item: Item,
    /// Retained, target-specific item definition selector. Absent for an
    /// item without a model, which uses the look of its base material.
    pub item_model: Option<Key>,
    /// Component patch with an explicit effective stack limit.
    pub patch: ItemComponents,
}

/// The exact fields owned by Atoll in `minecraft:custom_data`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ItemIdentity {
    /// Permanent content ID. No key, material or model participates in identity.
    #[serde(rename = "atoll:id")]
    pub id: ContentId,
    /// Definition schema, independent of the release and authoring revision.
    #[serde(rename = "atoll:schema_version")]
    pub schema_version: u32,
}

/// A Java text component with a neutral parent to isolate sibling styles.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ItemText {
    /// Empty root text in canonical tooltips.
    #[schemars(extend("const" = ""))]
    pub text: String,
    /// Ordered, resolved runs.
    pub extra: Vec<ItemRun>,
}

/// A non-interactive Java component. Font references have been resolved.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ItemRun {
    /// Literal text.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// Client translation key, mutually exclusive with literal text.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub translate: Option<String>,
    /// Optional RGB foreground.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    /// Bold decoration.
    pub bold: bool,
    /// Italic decoration.
    pub italic: bool,
    /// Resolved font resource.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font: Option<Key>,
}

/// Localized presentation and the source and client model references.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, JsonSchema)]
pub struct ItemPreview {
    /// Frozen Java or Blockbench asset, absent for an item that uses the
    /// look of its base material.
    pub model: Option<AssetRef>,
    /// Allocated item definition selector, absent without a model.
    pub item_model: Option<Key>,
    /// Rendered name.
    pub display_name: ItemText,
    /// Rendered lore in display order.
    pub lore: Vec<ItemText>,
}

/// Complete engine-independent custom stack. Deserialization grants no rights.
/// Validate the full patch before using any field to authorize a write.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ItemStack {
    /// Persisted identity component.
    pub custom_data: ItemIdentity,
    /// Non-air vanilla base.
    pub material: Key,
    /// Number of identical items in this stack.
    #[schemars(range(min = 1, max = 99))]
    pub count: u8,
    /// Value of `minecraft:item_model`. Absent for an item without a
    /// custom model, which then renders as its base material.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_model: Option<Key>,
    /// All overrides other than identity, model, name and lore.
    pub patch: ItemComponents,
    /// Localized, styled `minecraft:custom_name`.
    pub display_name: ItemText,
    /// Localized `minecraft:lore`.
    pub lore: Vec<ItemText>,
}

/// Safe, data-free rejection reasons for a pre-write hook.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum StackError {
    /// Not active in this release.
    #[error("Unknown or retired item ID")]
    UnknownId,
    /// Unknown version, requiring migration.
    #[error("Item schema version does not match the definition")]
    Schema,
    /// Malformed locale tag.
    #[error("Use a locale such as en or de-AT")]
    InvalidLocale,
    /// Empty or larger than the effective maximum.
    #[error("Count is outside this item's stack limit")]
    Count,
    /// Different carrier.
    #[error("Stack material does not match the definition")]
    Material,
    /// Different selector.
    #[error("Stack model does not match the allocation")]
    Model,
    /// Missing, changed or extra overrides.
    #[error("Stack component patch does not match the definition")]
    Components,
    /// Includes every run, style and font in the selected locale.
    #[error("Stack name or lore does not match the definition")]
    Tooltip,
}

/// A storage decision. Only the active variant is eligible for an inventory
/// write. Preserve inert data with its original release and locale for retry.
#[derive(Clone, Debug, PartialEq)]
pub enum RestoredItem {
    /// Fully validated and rebuilt against the current release.
    Active(ItemStack),
    /// Absent or incompatible definition. Never dispatch behavior for this data.
    Inert(ItemStack),
}

/// A viewer-specific representation. The fallback is never an inventory input.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ItemView<'a> {
    /// The client has applied the matching base pack.
    Packed(&'a ItemStack),
    /// Show only this vanilla material and plain label, retaining the count.
    Vanilla(&'a ItemFallback, u8),
    /// No safe representation. Withhold the item.
    Hidden,
}

/// A validated, immutable projection of a single target's release. Build from
/// the verified pack manifest and retain it with that release's identity.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ItemRegistry {
    items: BTreeMap<ContentId, RegisteredItem>,
    fonts: BTreeMap<ContentId, Key>,
    sounds: BTreeMap<ContentId, Key>,
}

impl ItemRegistry {
    /// Compile definitions and the retained selector table. Retired assignments
    /// participate in collision checks but cannot become active items.
    pub fn compile(
        set: &ContentSet,
        selectors: &BTreeMap<ContentId, Key>,
    ) -> Result<Self, Diagnostic> {
        if let Some(error) = set
            .validate()
            .into_iter()
            .find(|d| d.severity == Severity::Error)
        {
            return Err(error);
        }
        let mut reserved = BTreeSet::new();
        for (id, selector) in selectors {
            if selector.namespace() == "minecraft" || !reserved.insert(selector) {
                return Err(Diagnostic::error(
                    DiagnosticCode::CarrierConflict,
                    format!("/allocations/item_models/{id}"),
                    "Choose a unique, non-vanilla item selector",
                ));
            }
        }
        let mut registry = Self {
            items: BTreeMap::new(),
            fonts: BTreeMap::new(),
            sounds: BTreeMap::new(),
        };
        for (index, entry) in set.entries.iter().enumerate() {
            match &entry.definition {
                Definition::Font(_) => {
                    registry.fonts.insert(entry.id, entry.key.clone());
                }
                Definition::Sound(_) => {
                    registry.sounds.insert(entry.id, entry.key.clone());
                }
                Definition::Item(item) => {
                    let item_model = match &item.model {
                        Some(_) => Some(selectors.get(&entry.id).cloned().ok_or_else(|| {
                            Diagnostic::error(
                                DiagnosticCode::CarrierConflict,
                                format!("/entries/{index}/id"),
                                "Missing item model allocation",
                            )
                        })?),
                        None => None,
                    };
                    let base = material(&item.material).ok_or_else(|| {
                        Diagnostic::error(
                            DiagnosticCode::UnsupportedCombination,
                            format!("/entries/{index}/definition/data/material"),
                            "Unknown vanilla item",
                        )
                    })?;
                    let mut patch = item.components.as_ref().clone();
                    patch
                        .max_stack_size
                        .get_or_insert(if patch.durability.is_some() {
                            1
                        } else {
                            base.max_stack_size
                        });
                    if patch.food.is_some() {
                        patch.consumable.get_or_insert_default();
                    }
                    registry.items.insert(
                        entry.id,
                        RegisteredItem {
                            id: entry.id,
                            key: entry.key.clone(),
                            schema_version: entry.schema_version,
                            item: item.clone(),
                            item_model,
                            patch,
                        },
                    );
                }
                _ => {}
            }
        }
        Ok(registry)
    }

    /// All active items in permanent ID order.
    pub fn iter(&self) -> impl Iterator<Item = &RegisteredItem> {
        self.items.values()
    }

    /// Look up a server-selected ID. For incoming stacks use [Self::validate].
    pub fn get(&self, id: ContentId) -> Option<&RegisteredItem> {
        self.items.get(&id)
    }

    /// Resolve an equippable's custom sound from this same frozen release.
    pub fn sound(&self, id: ContentId) -> Option<&Key> {
        self.sounds.get(&id)
    }

    fn text(&self, spans: &RichText) -> ItemText {
        ItemText {
            text: String::new(),
            extra: spans
                .iter()
                .map(|span| ItemRun {
                    text: span.text.clone(),
                    translate: span.translate.clone(),
                    color: span.color.clone(),
                    bold: span.bold,
                    italic: span.italic,
                    // ContentSet validation guarantees that every reference resolves.
                    font: span.font.map(|id| self.fonts[&id].clone()),
                })
                .collect(),
        }
    }

    /// Try the exact locale, its language, then the packaged tooltip. Java
    /// translation keys remain client-resolved components in every variant.
    pub fn preview(&self, id: ContentId, locale: &str) -> Result<ItemPreview, StackError> {
        let registered = self.get(id).ok_or(StackError::UnknownId)?;
        let item = &registered.item;
        let locale = normalize_locale(locale).ok_or(StackError::InvalidLocale)?;
        let localized = item.translations.get(&locale).or_else(|| {
            let (language, _) = locale.split_once('-')?;
            item.translations.get(language)
        });
        let (name, lore) = localized.map_or((&item.display_name, &item.lore), |translation| {
            (&translation.display_name, &translation.lore)
        });
        Ok(ItemPreview {
            model: item.model.clone(),
            item_model: registered.item_model.clone(),
            display_name: self.text(name),
            lore: lore.iter().map(|line| self.text(line)).collect(),
        })
    }

    /// Construct a single stack from a server-selected ID, quantity and locale.
    pub fn stack(&self, id: ContentId, count: u8, locale: &str) -> Result<ItemStack, StackError> {
        let item = self.get(id).ok_or(StackError::UnknownId)?;
        if count == 0 || item.patch.max_stack_size.is_none_or(|limit| count > limit) {
            return Err(StackError::Count);
        }
        let preview = self.preview(id, locale)?;
        Ok(ItemStack {
            custom_data: ItemIdentity {
                id,
                schema_version: item.schema_version,
            },
            material: item.item.material.clone(),
            count,
            item_model: preview.item_model,
            patch: item.patch.clone(),
            display_name: preview.display_name,
            lore: preview.lore,
        })
    }

    /// Pure pre-write check for creative, move, craft, drop, pickup and restore.
    /// Reject mismatches instead of repairing untrusted input. Only the newly
    /// built result may be committed, after separate ownership and action checks.
    pub fn validate(&self, incoming: &ItemStack, locale: &str) -> Result<ItemStack, StackError> {
        let expected = self.stack(incoming.custom_data.id, incoming.count, locale)?;
        if incoming.custom_data != expected.custom_data {
            Err(StackError::Schema)
        } else if incoming.material != expected.material {
            Err(StackError::Material)
        } else if incoming.item_model != expected.item_model {
            Err(StackError::Model)
        } else if incoming.patch != expected.patch {
            Err(StackError::Components)
        } else if incoming.display_name != expected.display_name || incoming.lore != expected.lore {
            Err(StackError::Tooltip)
        } else {
            Ok(expected)
        }
    }

    /// Validate trusted storage against the registry and locale that produced
    /// the save, then refresh it using the current release. Missing definitions
    /// stay quarantined. Never take the source release or locale from a client.
    pub fn restore(
        &self,
        saved: &ItemStack,
        source: &Self,
        saved_locale: &str,
        locale: &str,
    ) -> Result<RestoredItem, StackError> {
        let identity = saved.custom_data;
        if source
            .get(identity.id)
            .is_none_or(|item| item.schema_version != identity.schema_version)
        {
            return Ok(RestoredItem::Inert(saved.clone()));
        }
        let verified = source.validate(saved, saved_locale)?;
        if self
            .get(identity.id)
            .is_none_or(|item| item.schema_version != identity.schema_version)
        {
            return Ok(RestoredItem::Inert(verified));
        }
        match self.stack(verified.custom_data.id, verified.count, locale) {
            // A balance change can lower the maximum. Preserve the verified
            // original for migration instead of truncating or splitting it.
            Err(StackError::Count) => Ok(RestoredItem::Inert(verified)),
            result => result.map(RestoredItem::Active),
        }
    }

    /// Select a client view of a validated stack. Call only once session policy
    /// allows play. Supply the matching release's base-pack readiness.
    pub fn view<'a>(&'a self, stack: &'a ItemStack, models_usable: bool) -> ItemView<'a> {
        let Some(item) = self.get(stack.custom_data.id) else {
            return ItemView::Hidden;
        };
        // An item without a model needs nothing from the pack.
        if models_usable || item.item_model.is_none() {
            ItemView::Packed(stack)
        } else if let Some(fallback) = &item.item.fallback {
            ItemView::Vanilla(fallback, stack.count)
        } else {
            ItemView::Hidden
        }
    }
}
