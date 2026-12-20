use std::collections::{BTreeMap, BTreeSet};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{AssetRef, CarrierFamily, ContentId, Inspect, Key, Kind, RichText, escape};

/// A custom stack's appearance and behavior, separate from its permanent ID.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Item {
    /// Localizable name shown on the stack.
    pub display_name: RichText,
    /// Tooltip lines in display order.
    #[serde(default)]
    pub lore: Vec<RichText>,
    /// Base item from the vanilla registry.
    pub material: Key,
    /// Source model for the pack compiler.
    pub model: AssetRef,
    /// Overrides applied to the base material.
    #[serde(default)]
    pub components: ItemComponents,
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
    /// Hunger and saturation restored when consumed.
    pub food: Option<Food>,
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
    pub(crate) fn inspect(&self, cx: &mut Inspect<'_>) {
        cx.rich_text("/display_name", &self.display_name);
        for (index, line) in self.lore.iter().enumerate() {
            cx.rich_text(&format!("/lore/{index}"), line);
        }
        if self.material.namespace() != "minecraft" || self.material.path() == "air" {
            cx.unsupported(
                "/material",
                "Choose a non-air vanilla item as the base material",
            );
        }
        cx.asset("/model", &self.model);
        cx.at("/components", |cx| self.components.inspect(cx));
    }
}

impl ItemComponents {
    fn inspect(&self, cx: &mut Inspect<'_>) {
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

/// A probabilistic drop of a custom item from a block or mob.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DropEntry {
    /// Permanent item ID.
    pub item: ContentId,
    /// Smallest count on a successful roll.
    #[schemars(range(min = 1))]
    pub min: u16,
    /// Largest count on a successful roll, inclusive.
    #[schemars(range(min = 1))]
    pub max: u16,
    /// Probability of a successful roll.
    #[schemars(range(min = 0, max = 1))]
    pub chance: f32,
}

impl DropEntry {
    pub(crate) fn inspect(&self, cx: &mut Inspect<'_>) {
        cx.reference("/item", self.item, Kind::Item);
        if self.min == 0 {
            cx.invalid("/min", "Minimum drop count must be positive");
        }
        if self.max == 0 || self.max < self.min {
            cx.invalid(
                "/max",
                "Maximum drop count must be positive and at least the minimum",
            );
        }
        if !(0.0..=1.0).contains(&self.chance) {
            cx.invalid("/chance", "Drop probability must be between 0 and 1");
        }
    }
}

/// A logical block, independent of the vanilla state used to display it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Block {
    /// Default block model.
    pub model: AssetRef,
    /// Texture variables bound in this model and its variants.
    #[serde(default)]
    pub textures: BTreeMap<String, AssetRef>,
    /// Preferred family for an initial allocation.
    pub carrier: CarrierFamily,
    /// Resistance to mining. Zero means instant breaking.
    #[schemars(range(min = 0))]
    pub hardness: f32,
    /// Independent rolls on breaking the block.
    #[serde(default)]
    pub drops: Vec<DropEntry>,
    /// Sound event overrides.
    #[serde(default)]
    pub sounds: BlockSounds,
    /// Emitted light level.
    #[serde(default)]
    #[schemars(range(max = 15))]
    pub light: u8,
    /// Named properties and their finite sets of possible values.
    #[serde(default)]
    pub properties: BTreeMap<String, Vec<String>>,
    /// Exactly one entry per property combination, empty for stateless blocks.
    #[serde(default)]
    pub variants: Vec<BlockVariant>,
}

/// Appearance selected by one full assignment of a block's properties.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BlockVariant {
    /// Every declared property must have a single allowed value.
    pub when: BTreeMap<String, String>,
    /// Override the default model for this combination.
    pub model: Option<AssetRef>,
}

/// Custom sound events for interactions with a block.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct BlockSounds {
    /// Placement.
    pub place: Option<ContentId>,
    /// Destruction.
    pub break_sound: Option<ContentId>,
    /// Footsteps.
    pub step: Option<ContentId>,
    /// Mining hits.
    pub hit: Option<ContentId>,
    /// Landing on the block.
    pub fall: Option<ContentId>,
}

impl Block {
    pub(crate) fn inspect(&self, cx: &mut Inspect<'_>) {
        cx.asset("/model", &self.model);
        cx.textures(&self.textures);
        if !self.hardness.is_finite() || self.hardness < 0.0 {
            cx.invalid("/hardness", "Hardness must be finite and nonnegative");
        }
        if self.light > 15 {
            cx.invalid("/light", "Block light must be between 0 and 15");
        }
        for (index, drop) in self.drops.iter().enumerate() {
            cx.at(&format!("/drops/{index}"), |cx| drop.inspect(cx));
        }
        for (path, sound) in [
            ("/sounds/place", self.sounds.place),
            ("/sounds/break_sound", self.sounds.break_sound),
            ("/sounds/step", self.sounds.step),
            ("/sounds/hit", self.sounds.hit),
            ("/sounds/fall", self.sounds.fall),
        ] {
            if let Some(id) = sound {
                cx.reference(path, id, Kind::Sound);
            }
        }
        self.inspect_variants(cx);
    }

    fn inspect_variants(&self, cx: &mut Inspect<'_>) {
        // A set of distinct, valid selectors covers the product iff the counts agree.
        // Never materialize the product, even for an adversarial set of properties.
        let mut domains = BTreeMap::new();
        let mut combinations = usize::from(!self.properties.is_empty());
        for (name, values) in &self.properties {
            let path = format!("/properties/{}", escape(name));
            if name.trim().is_empty() || values.is_empty() {
                cx.invalid(&path, "A property needs a name and at least one value");
            }
            let mut domain = BTreeSet::new();
            for (index, value) in values.iter().enumerate() {
                if value.trim().is_empty() || !domain.insert(value) {
                    cx.invalid(
                        &format!("{path}/{index}"),
                        "Property values must be nonempty and unique",
                    );
                }
            }
            combinations = combinations.saturating_mul(domain.len());
            domains.insert(name, domain);
        }
        let mut covered = BTreeSet::new();
        for (index, variant) in self.variants.iter().enumerate() {
            let path = format!("/variants/{index}");
            if let Some(model) = &variant.model {
                cx.asset(&format!("{path}/model"), model);
            }
            if domains.is_empty()
                || variant.when.len() != domains.len()
                || !variant.when.iter().all(|(name, value)| {
                    domains
                        .get(name)
                        .is_some_and(|values| values.contains(value))
                })
            {
                cx.invalid(
                    &format!("{path}/when"),
                    "Select one allowed value for every declared property",
                );
            } else if !covered.insert(&variant.when) {
                cx.invalid(
                    &format!("{path}/when"),
                    "Another variant already selects this combination",
                );
            }
        }
        if covered.len() < combinations {
            cx.invalid(
                "/variants",
                "Block variants do not cover every property combination",
            );
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::{ContentSet, Definition, Diagnostic, DiagnosticCode, Entry};
    use serde_json::json;

    fn model() -> AssetRef {
        AssetRef {
            path: "test:models/tool.json".parse().unwrap(),
            hash: "a".repeat(64).parse().unwrap(),
        }
    }

    fn validate(definition: Definition) -> Vec<Diagnostic> {
        let content = ContentSet {
            entries: vec![Entry {
                id: "cnt_01J00000000000000000000000".parse().unwrap(),
                key: "test:tool".parse().unwrap(),
                schema_version: 1,
                definition,
            }],
            assets: BTreeMap::from([(model().path, model().hash)]),
            ..Default::default()
        };
        let json = serde_json::to_string(&content).unwrap();
        assert_eq!(serde_json::from_str::<ContentSet>(&json).unwrap(), content);
        content.validate()
    }

    fn item() -> Item {
        serde_json::from_value(json!({
            "display_name": [{"text": "Tool"}],
            "lore": [[{"translate": "test.hint"}]],
            "material": "minecraft:paper",
            "model": model(),
            "components": {
                "max_stack_size": 1,
                "durability": 48,
                "enchantable": 2,
                "food": {"nutrition": 1, "saturation": 0.5},
                "equippable": {"slot": "main_hand"},
                "tool": {
                    "default_mining_speed": 1.0,
                    "damage_per_block": 1,
                    "rules": [{"block_tag": "minecraft:mineable/axe", "speed": 3.0, "correct_for_drops": true}]
                },
                "attribute_modifiers": [{
                    "id": "test:modifier", "attribute": "minecraft:attack_speed", "amount": -1.5,
                    "operation": "add_value", "slot": "main_hand"
                }],
                "use_cooldown": {"seconds": 0.5, "group": "test:tools"}
            }
        })).unwrap()
    }

    #[test]
    fn item_components_preserve_data_and_report_invalid_overrides() {
        let mut item = item();
        assert!(validate(Definition::Item(item.clone())).is_empty());
        item.components.max_stack_size = Some(2);
        item.components.use_cooldown.as_mut().unwrap().seconds = 0.0;
        item.components.tool.as_mut().unwrap().rules[0].speed = -1.0;
        let diagnostics = validate(Definition::Item(item));
        for (field, code) in [
            ("max_stack_size", DiagnosticCode::UnsupportedCombination),
            ("use_cooldown/seconds", DiagnosticCode::InvalidRange),
            ("tool/rules/0/speed", DiagnosticCode::InvalidRange),
        ] {
            assert!(diagnostics.iter().any(|d| d.code == code
                && d.path == format!("/entries/0/definition/data/components/{field}")));
        }
    }

    #[test]
    fn stack_size_boundaries() {
        for size in [0, 1, 99, 100] {
            let mut item = item();
            item.components.durability = None;
            item.components.max_stack_size = Some(size);
            assert_eq!(
                validate(Definition::Item(item)).is_empty(),
                matches!(size, 1 | 99)
            );
        }
    }

    fn block() -> Block {
        serde_json::from_value(json!({
            "model": model(), "carrier": "note_block", "hardness": 0.0, "light": 15,
            "properties": {"facing": ["north", "south"], "lit": ["on", "off"]},
            "variants": [
                {"when": {"facing": "north", "lit": "on"}, "model": model()},
                {"when": {"facing": "north", "lit": "off"}},
                {"when": {"facing": "south", "lit": "on"}},
                {"when": {"facing": "south", "lit": "off"}}
            ]
        }))
        .unwrap()
    }

    #[test]
    fn selectors_must_cover_the_product_exactly_once() {
        let mut block = block();
        assert!(validate(Definition::Block(block.clone())).is_empty());
        block.variants[1] = block.variants[0].clone();
        block.variants[2]
            .when
            .insert("lit".into(), "unknown".into());
        block.variants[3].when.remove("facing");
        let diagnostics = validate(Definition::Block(block));
        for suffix in ["/1/when", "/2/when", "/3/when", ""] {
            assert!(
                diagnostics
                    .iter()
                    .any(|d| d.path == format!("/entries/0/definition/data/variants{suffix}"))
            );
        }
    }

    #[test]
    fn validation_never_expands_a_large_state_space() {
        let mut block = block();
        block.variants.clear();
        for i in 0..100 {
            block
                .properties
                .insert(i.to_string(), vec!["a".into(), "b".into()]);
        }
        let diagnostics = validate(Definition::Block(block));
        assert_eq!(diagnostics.len(), 1);
        assert!(diagnostics[0].path.ends_with("/variants"));
    }

    #[test]
    fn block_range_failures_point_to_the_specific_values() {
        let mut block = block();
        block.light = 16;
        block.hardness = -2.0;
        block.drops.push(DropEntry {
            item: "cnt_01J00000000000000000000001".parse().unwrap(),
            min: 2,
            max: 1,
            chance: 1.1,
        });
        block.properties.insert("a/b~c".into(), vec![]);
        let diagnostics = validate(Definition::Block(block));
        for field in [
            "light",
            "hardness",
            "drops/0/max",
            "drops/0/chance",
            "properties/a~1b~0c",
        ] {
            assert!(
                diagnostics
                    .iter()
                    .any(|d| d.code == DiagnosticCode::InvalidRange
                        && d.path == format!("/entries/0/definition/data/{field}"))
            );
        }
    }
}
