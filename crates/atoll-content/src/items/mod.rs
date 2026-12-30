mod registry;
pub use registry::*;

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::LazyLock,
};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    AssetRef, ContentId, Inspect, Key, Kind, RichText, escape,
    rich_text::{MAX_CHARACTERS, normalize_locale},
};

// Only carrier names, default stack sizes and damageability cross the engine
// boundary. The pin comparison in tests/materials.rs guards the offline profile.
#[derive(Deserialize)]
struct MaterialGroup<'a> {
    max_stack_size: u8,
    damageable: bool,
    #[serde(borrow)]
    names: Vec<&'a str>,
}

fn material(key: &Key) -> Option<&'static MaterialGroup<'static>> {
    static GROUPS: LazyLock<Result<Vec<MaterialGroup<'static>>, serde_json::Error>> =
        LazyLock::new(|| serde_json::from_str(include_str!("materials.json")));
    if key.namespace() != "minecraft" {
        return None;
    }
    GROUPS
        .as_ref()
        .ok()?
        .iter()
        .find(|group| group.names.binary_search(&key.path()).is_ok())
}

/// A custom stack's appearance and behavior, separate from its permanent ID.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Item {
    /// Localizable name shown on the stack.
    #[schemars(length(min = 1))]
    pub display_name: RichText,
    /// Tooltip lines in display order.
    #[serde(default)]
    #[schemars(length(max = 256))]
    pub lore: Vec<RichText>,
    /// Complete tooltip overrides by canonical locale, such as de or de-AT.
    #[serde(default)]
    #[schemars(extend("maxProperties" = 64))]
    pub translations: BTreeMap<String, ItemTooltip>,
    /// Base item from the vanilla registry.
    pub material: Key,
    /// Static Java model or rigid Blockbench project for the pack compiler.
    /// Without one the item looks like its base material on every client and
    /// takes no part in the pack's model overrides; it keeps its identity,
    /// name, lore and behaviors.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<AssetRef>,
    /// Overrides applied to the base material.
    #[serde(default)]
    pub components: Box<ItemComponents>,
    /// Distinct server-side classification keys.
    #[serde(default)]
    #[schemars(extend("uniqueItems" = true))]
    pub tags: Vec<Key>,
    /// Readable presentation when the optional base pack is unavailable.
    pub fallback: Option<ItemFallback>,
    /// Permission node, such as `port:item.token`, that a player needs to use,
    /// hit with, consume or wear this item. The server enforces it and never
    /// sends it to clients. Without a node every player may interact.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(min = 3, max = 128))]
    pub permission: Option<String>,
}

/// One localized name and ordered lore, selected together.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ItemTooltip {
    /// Localized, styled name.
    #[schemars(length(min = 1))]
    pub display_name: RichText,
    /// Localized tooltip lines.
    #[serde(default)]
    #[schemars(length(max = 256))]
    pub lore: Vec<RichText>,
}

/// Client-only presentation requiring no downloaded resources.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ItemFallback {
    /// Vanilla item to show.
    pub material: Key,
    /// Readable plain-text label of at most 256 UTF-8 bytes.
    #[schemars(length(min = 1, max = 256))]
    pub label: String,
}

/// Vanilla tooltip rarity.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Rarity {
    /// Ordinary item.
    Common,
    /// Uncommon item.
    Uncommon,
    /// Rare item.
    Rare,
    /// Epic item.
    Epic,
}

/// Independent channels of the modern custom model data component.
/// These may parameterize a model but never identify an item.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct CustomModelData {
    /// Numeric values, in selector index order.
    pub floats: Vec<f32>,
    /// Boolean conditions.
    pub flags: Vec<bool>,
    /// String selectors.
    pub strings: Vec<String>,
    /// Packed color values.
    pub colors: Vec<i32>,
}

/// Item component overrides. Durability implies a stack size of one.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
#[schemars(extend("if" = {"required": ["durability"], "properties": {"durability": {"type": "integer"}}}))]
#[schemars(extend("then" = {"properties": {"max_stack_size": {"maximum": 1}}}))]
pub struct ItemComponents {
    /// Maximum items in a stack.
    #[schemars(range(min = 1, max = 99))]
    pub max_stack_size: Option<u8>,
    /// Force the enchanted shimmer on or off.
    pub enchantment_glint_override: Option<bool>,
    /// Tooltip rarity override.
    pub rarity: Option<Rarity>,
    /// Prevent loss of durability.
    pub unbreakable: bool,
    /// Optional tint, condition or dispatch inputs for the selected model.
    pub custom_model_data: Option<CustomModelData>,
    /// Hunger and saturation restored when consumed.
    pub food: Option<Food>,
    /// Eating or drinking action. Food defaults to ordinary eating.
    pub consumable: Option<Consumable>,
    /// Equipment slot and sound.
    pub equippable: Option<Equippable>,
    /// Mining behavior.
    pub tool: Option<Tool>,
    /// Maximum damage the item can sustain.
    #[schemars(range(min = 1))]
    pub durability: Option<i32>,
    /// Enchantability value at the enchanting table.
    #[schemars(range(min = 1))]
    pub enchantable: Option<i32>,
    /// Attribute changes while equipped.
    pub attribute_modifiers: Vec<AttributeModifier>,
    /// Delay before reuse.
    pub use_cooldown: Option<UseCooldown>,
    /// Custom item returned to the user on consumption, such as a bottle.
    pub use_remainder: Option<ContentId>,
}

/// Simple consumption without potion effects or arbitrary payloads.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Consumable {
    /// Time until the action completes.
    #[schemars(range(min = 0))]
    pub consume_seconds: f32,
    /// Client use animation and matching generic sound.
    pub animation: ConsumeAnimation,
    /// Show particles during use.
    pub consume_particles: bool,
}

impl Default for Consumable {
    fn default() -> Self {
        Self {
            consume_seconds: 1.6,
            animation: ConsumeAnimation::Eat,
            consume_particles: true,
        }
    }
}

/// Supported consumption actions.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ConsumeAnimation {
    /// Ordinary food.
    Eat,
    /// Drinking from a container.
    Drink,
}

/// Nutritional properties of an item.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Food {
    /// Hunger points restored.
    #[schemars(range(min = 0))]
    pub nutrition: i32,
    /// Saturation points restored.
    #[schemars(range(min = 0))]
    pub saturation: f32,
    /// Allow consumption at full hunger.
    #[serde(default)]
    pub can_always_eat: bool,
}

/// Equipment settings for a wearable item.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Equippable {
    /// Where the item is worn or held.
    pub slot: EquipmentSlot,
    /// Custom sound event on equip.
    pub sound: Option<ContentId>,
}

/// A single equipment slot.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EquipmentSlot {
    /// Primary hand.
    MainHand,
    /// Secondary hand.
    OffHand,
    /// Boots.
    Feet,
    /// Leggings.
    Legs,
    /// Chestplate or wings.
    Chest,
    /// Helmet.
    Head,
    /// Body armor on an animal.
    Body,
    /// Saddle on a mount.
    Saddle,
}

/// Mining defaults and ordered exceptions.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Tool {
    /// Mining speed when no rule matches.
    #[schemars(range(min = 0))]
    pub default_mining_speed: f32,
    /// Durability spent per mined block.
    #[schemars(range(min = 0))]
    pub damage_per_block: i32,
    /// Rules in descending priority.
    #[serde(default)]
    pub rules: Vec<ToolRule>,
}

/// Mining behavior for one tag from the block registry.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ToolRule {
    /// Namespaced tag without the leading hash.
    pub block_tag: Key,
    /// Mining speed for matching blocks.
    #[schemars(range(min = 0))]
    pub speed: f32,
    /// Allow harvesting blocks that require the matching tool.
    pub correct_for_drops: bool,
}

/// One named modifier on a vanilla attribute.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AttributeModifier {
    /// Modifier key, unique within this attribute.
    pub id: Key,
    /// Attribute registry key.
    pub attribute: Key,
    /// Signed amount added or used as a multiplier.
    pub amount: f64,
    /// How to combine the amount with the base value.
    pub operation: AttributeOperation,
    /// Restrict the modifier to one slot, or apply in any slot if absent.
    pub slot: Option<EquipmentSlot>,
}

/// Arithmetic used for an attribute modifier.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AttributeOperation {
    /// Add a flat amount.
    AddValue,
    /// Add a fraction of the base value.
    AddMultipliedBase,
    /// Add a fraction of the accumulated total.
    AddMultipliedTotal,
}

/// Cooldown imposed after using an item.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UseCooldown {
    /// Positive duration in seconds.
    #[schemars(extend("exclusiveMinimum" = 0))]
    pub seconds: f32,
    /// Optional group shared by multiple items.
    pub group: Option<Key>,
}

impl Item {
    /// Pieces in one full stack of this item. Editors can use the same limit
    /// as the compiled registry before a pack exists. Validate the item
    /// separately to reject an unknown material or invalid components.
    pub fn stack_limit(&self) -> u8 {
        let components = &self.components;
        components.max_stack_size.unwrap_or_else(|| {
            if components.durability.is_some() {
                1
            } else {
                material(&self.material).map_or(64, |base| base.max_stack_size)
            }
        })
    }

    pub(crate) fn inspect(&self, cx: &mut Inspect<'_>) {
        inspect_tooltip(cx, &self.display_name, &self.lore);
        if self.translations.len() > 64 {
            cx.invalid("/translations", "Use at most 64 locales");
        }
        for (locale, tooltip) in &self.translations {
            cx.at(&format!("/translations/{}", escape(locale)), |cx| {
                if normalize_locale(locale).as_ref() != Some(locale) {
                    cx.invalid("", "Choose a canonical locale such as en or de-AT");
                }
                inspect_tooltip(cx, &tooltip.display_name, &tooltip.lore);
            });
        }
        let mut tags = BTreeSet::new();
        for (index, tag) in self.tags.iter().enumerate() {
            if !tags.insert(tag) {
                cx.invalid(&format!("/tags/{index}"), "Duplicate item tag");
            }
        }
        match material(&self.material) {
            None => cx.unsupported("/material", "Choose a non-air item in the vanilla registry"),
            Some(base)
                if base.damageable
                    && self.components.durability.is_none()
                    && self.components.max_stack_size.is_some_and(|size| size > 1) =>
            {
                cx.unsupported(
                    "/components/max_stack_size",
                    "Damageable materials require a stack size of 1",
                );
            }
            _ => {}
        }
        if let Some(fallback) = &self.fallback {
            if material(&fallback.material).is_none() {
                cx.unsupported(
                    "/fallback/material",
                    "Choose a non-air item in the vanilla registry",
                );
            }
            if fallback.label.trim().is_empty()
                || fallback.label.len() > 256
                || fallback.label.chars().any(|c| c.is_control() || c == '§')
            {
                cx.invalid(
                    "/fallback/label",
                    "Use a plain nonblank label of at most 256 bytes",
                );
            }
        }
        if let Some(node) = &self.permission
            && !valid_permission(node)
        {
            cx.invalid(
                "/permission",
                "Use a namespace:node permission of at most 128 lowercase characters",
            );
        }
        if let Some(model) = &self.model {
            cx.asset("/model", model);
        }
        cx.at("/components", |cx| self.components.inspect(cx));
    }
}

/// Whether this is a `namespace:node` permission the server can look up.
// Pumpkin resolves wildcard parents per dot-separated segment after the colon.
#[must_use]
pub fn valid_permission(node: &str) -> bool {
    let Some((namespace, path)) = node.split_once(':') else {
        return false;
    };
    let segment = |part: &str| {
        !part.is_empty()
            && part
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"_-".contains(&c))
    };
    node.len() <= 128 && segment(namespace) && path.split('.').all(segment)
}

fn inspect_tooltip(cx: &mut Inspect<'_>, name: &RichText, lore: &[RichText]) {
    if !name.iter().any(|span| {
        span.translate.is_some() || span.text.as_ref().is_some_and(|s| !s.trim().is_empty())
    }) {
        cx.invalid("/display_name", "Provide a nonblank item name");
    }
    if lore.len() > 256 {
        cx.invalid("/lore", "Use at most 256 lore lines");
    }
    let lines = std::iter::once(("/display_name".to_owned(), name)).chain(
        lore.iter()
            .enumerate()
            .map(|(i, line)| (format!("/lore/{i}"), line)),
    );
    for (path, line) in lines {
        cx.rich_text(&path, line);
        let mut characters = 0;
        for (i, span) in line.iter().enumerate() {
            let (field, text) = match &span.text {
                Some(text) => ("text", text.as_str()),
                None => ("translate", span.translate.as_deref().unwrap_or_default()),
            };
            if text.chars().any(|c| c.is_control() || c == '§') {
                cx.invalid(
                    &format!("{path}/{i}/{field}"),
                    "Remove control characters and legacy formatting",
                );
            }
            characters += text.chars().count();
        }
        if characters > MAX_CHARACTERS || line.len() > MAX_CHARACTERS {
            cx.invalid(&path, "Use at most 4096 characters and spans per line");
        }
    }
}

impl ItemComponents {
    fn inspect(&self, cx: &mut Inspect<'_>) {
        if let Some(data) = &self.custom_model_data {
            for (index, number) in data.floats.iter().enumerate() {
                if !number.is_finite() {
                    cx.invalid(
                        &format!("/custom_model_data/floats/{index}"),
                        "Model data must be finite",
                    );
                }
            }
        }
        if let Some(size) = self.max_stack_size {
            if !(1..=99).contains(&size) {
                cx.invalid("/max_stack_size", "Stack size must be between 1 and 99");
            } else if size > 1 && self.durability.is_some() {
                cx.unsupported(
                    "/max_stack_size",
                    "Damageable items require a stack size of 1",
                );
            }
        }
        if self.durability.is_some_and(|value| value <= 0) {
            cx.invalid("/durability", "Durability must be positive");
        }
        if self.enchantable.is_some_and(|value| value <= 0) {
            cx.invalid("/enchantable", "Enchantability must be positive");
        }
        if let Some(food) = &self.food {
            if food.nutrition < 0 {
                cx.invalid("/food/nutrition", "Nutrition cannot be negative");
            }
            if !food.saturation.is_finite() || food.saturation < 0.0 {
                cx.invalid(
                    "/food/saturation",
                    "Saturation must be finite and nonnegative",
                );
            }
        }
        if let Some(action) = &self.consumable
            && (!action.consume_seconds.is_finite() || action.consume_seconds < 0.0)
        {
            cx.invalid(
                "/consumable/consume_seconds",
                "Consumption time must be finite and nonnegative",
            );
        }
        if let Some(sound) = self.equippable.as_ref().and_then(|equip| equip.sound) {
            cx.reference("/equippable/sound", sound, Kind::Sound);
        }
        if let Some(tool) = &self.tool {
            if !tool.default_mining_speed.is_finite() || tool.default_mining_speed < 0.0 {
                cx.invalid(
                    "/tool/default_mining_speed",
                    "Mining speed must be finite and nonnegative",
                );
            }
            if tool.damage_per_block < 0 {
                cx.invalid(
                    "/tool/damage_per_block",
                    "Damage per block cannot be negative",
                );
            }
            for (index, rule) in tool.rules.iter().enumerate() {
                if !rule.speed.is_finite() || rule.speed < 0.0 {
                    cx.invalid(
                        &format!("/tool/rules/{index}/speed"),
                        "Mining speed must be finite and nonnegative",
                    );
                }
            }
        }
        let mut modifiers = BTreeSet::new();
        for (index, modifier) in self.attribute_modifiers.iter().enumerate() {
            if !modifiers.insert((&modifier.attribute, &modifier.id)) {
                cx.unsupported(
                    &format!("/attribute_modifiers/{index}/id"),
                    "Duplicate modifier ID for this attribute",
                );
            }
            if !modifier.amount.is_finite() {
                cx.invalid(
                    &format!("/attribute_modifiers/{index}/amount"),
                    "Modifier amount must be finite",
                );
            }
        }
        if let Some(cooldown) = &self.use_cooldown
            && (!cooldown.seconds.is_finite() || cooldown.seconds <= 0.0)
        {
            cx.invalid(
                "/use_cooldown/seconds",
                "Cooldown must be finite and positive",
            );
        }
        if let Some(item) = self.use_remainder {
            cx.reference("/use_remainder", item, Kind::Item);
        }
    }
}
