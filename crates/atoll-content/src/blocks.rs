mod chunk;
mod definition;
mod registry;

pub use chunk::*;
pub use definition::*;
pub use registry::*;

use std::collections::{BTreeMap, BTreeSet};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{AssetRef, CarrierFamily, ContentId, Inspect, Kind, escape};

/// Encode an authored property name or value without injecting it into Molang.
/// Prefix the result with `atoll:` for names only. The reserved escape prefix
/// prevents a literal name from impersonating an encoded one.
pub fn block_state_token(value: &str) -> String {
    if (1..=64).contains(&value.len())
        && !value.starts_with("z_")
        && value
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
    {
        value.to_owned()
    } else {
        format!("z_{}", &blake3::hash(value.as_bytes()).to_hex()[..32])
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
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Block {
    /// Default block model.
    pub model: AssetRef,
    /// Java blockstate rotations, inherited by variants unless overridden.
    #[serde(default)]
    pub rotation: BlockRotation,
    /// Texture variables bound in this model and its variants.
    #[serde(default)]
    pub textures: BTreeMap<String, AssetRef>,
    /// Required carrier family, retained across releases.
    pub carrier: CarrierFamily,
    /// Physical collision required of every appearance and fallback.
    pub collision: CollisionClass,
    /// Select a property from the placement context.
    #[serde(default)]
    pub orientation: BlockOrientation,
    /// Preferred tool tag and the condition for rolling loot.
    pub tool: Option<ToolRequirement>,
    /// Collision-compatible presentation when the pack is unavailable.
    pub fallback: Option<BlockFallback>,
    /// Resistance to mining. Zero means instant breaking.
    #[schemars(range(min = 0))]
    pub hardness: f32,
    /// Custom item that places this block. An item places at most one block.
    pub item: Option<ContentId>,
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
    /// Replace the default rotation, independently of the model.
    pub rotation: Option<BlockRotation>,
}

impl BlockVariant {
    /// Whether this selector reserves a separate carrier.
    pub fn has_override(&self) -> bool {
        self.model.is_some() || self.rotation.is_some()
    }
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
    /// Successful custom interaction.
    pub interact: Option<ContentId>,
    /// Landing on the block.
    pub fall: Option<ContentId>,
}

impl Block {
    pub(crate) fn inspect(&self, cx: &mut Inspect<'_>) {
        cx.asset("/model", &self.model);
        cx.textures(&self.textures);
        self.inspect_physics(cx);
        cx.at("/rotation", |cx| self.rotation.inspect(self.carrier, cx));
        if !self.hardness.is_finite() || self.hardness < 0.0 {
            cx.invalid("/hardness", "Hardness must be finite and nonnegative");
        }
        if self.light > 15 {
            cx.invalid("/light", "Block light must be between 0 and 15");
        }
        if let Some(item) = self.item {
            cx.reference("/item", item, Kind::Item);
        }
        for (index, drop) in self.drops.iter().enumerate() {
            cx.at(&format!("/drops/{index}"), |cx| drop.inspect(cx));
        }
        for (path, sound) in [
            ("/sounds/place", self.sounds.place),
            ("/sounds/break_sound", self.sounds.break_sound),
            ("/sounds/step", self.sounds.step),
            ("/sounds/hit", self.sounds.hit),
            ("/sounds/interact", self.sounds.interact),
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
            if let Some(rotation) = variant.rotation {
                cx.at(&format!("{path}/rotation"), |cx| {
                    if self.carrier == CarrierFamily::DisplayEntity {
                        cx.unsupported("", "Display variants only support model overrides");
                    } else {
                        rotation.inspect(self.carrier, cx);
                    }
                });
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
    use crate::{ContentSet, Definition, Diagnostic, DiagnosticCode, Entry, Item};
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

    #[test]
    fn legacy_defaults_are_resolved_once_and_exact_collision_is_required() {
        let mut block: Block = serde_json::from_value(json!({
            "model":model(), "carrier":"tripwire", "hardness":0
        }))
        .unwrap();
        assert_eq!(block.collision, CollisionClass::None);
        assert_eq!(serde_json::to_value(&block).unwrap()["collision"], "none");
        let mut invalid = serde_json::to_value(&block).unwrap();
        invalid["collision"] = json!(null);
        assert!(serde_json::from_value::<Block>(invalid).is_err());
        block.fallback = Some(BlockFallback::Air);
        assert!(validate(Definition::Block(block.clone())).is_empty());
        block.carrier = CarrierFamily::Slab;
        assert_eq!(block.analyze().1[0].path, "/collision");
        block.collision = CollisionClass::Custom {
            min: [0; 3],
            max: [16, 8, 16],
        };
        assert_eq!(block.analyze().1[0].path, "/fallback");
        block.fallback = Some(BlockFallback::StoneSlab);
        assert!(validate(Definition::Block(block.clone())).is_empty());
        assert_eq!(
            BlockFallback::StoneSlab.state(),
            ("minecraft:stone_slab", "type=bottom,waterlogged=false")
        );
        for (min, max) in [
            ([0; 3], [16, 9, 16]),
            ([0, 8, 0], [16; 3]),
            ([0; 3], [16; 3]),
            ([0; 3], [0; 3]),
        ] {
            block.collision = CollisionClass::Custom { min, max };
            let diagnostics = block.analyze().1;
            assert_eq!(diagnostics[0].code, DiagnosticCode::UnsupportedCombination);
            assert_eq!(diagnostics[0].path, "/collision");
        }
        block.carrier = CarrierFamily::Mushroom;
        block.collision = CollisionClass::Custom {
            min: [0; 3],
            max: [16; 3],
        };
        block.fallback = Some(BlockFallback::Stone);
        assert!(validate(Definition::Block(block)).is_empty());
    }

    #[test]
    fn placement_uses_declared_domains_and_defaults_and_validates_rotations() {
        let mut block: Block = serde_json::from_value(json!({
            "model":model(), "carrier":"note_block", "hardness":2.5,
            "collision":"full", "orientation":"facing", "rotation":{"x":90},
            "tool":{"tag":"minecraft:pickaxes","required_for_drops":true},
            "properties":{"facing":["east","north","south","west"]},
            "variants":[
                {"when":{"facing":"north"}},
                {"when":{"facing":"east"},"rotation":{"y":90}},
                {"when":{"facing":"south"},"rotation":{"y":180}},
                {"when":{"facing":"west"},"rotation":{"y":270}}
            ]
        }))
        .unwrap();
        assert!(validate(Definition::Block(block.clone())).is_empty());
        assert!(!block.variants[0].has_override());
        assert!(block.variants[1].has_override());
        assert_eq!(
            block.placement_properties(HorizontalFacing::West, BlockAxis::Z),
            block.variants[3].when
        );
        block.orientation = BlockOrientation::None;
        assert_eq!(
            block.placement_properties(HorizontalFacing::West, BlockAxis::Z),
            block.variants[1].when
        );
        block.orientation = BlockOrientation::Axis;
        assert_eq!(block.analyze().1[0].path, "/properties/axis");
        block.properties =
            BTreeMap::from([("axis".into(), vec!["x".into(), "y".into(), "z".into()])]);
        block.variants = serde_json::from_value(json!([
            {"when":{"axis":"x"}},{"when":{"axis":"y"}},{"when":{"axis":"z"}}
        ]))
        .unwrap();
        assert!(validate(Definition::Block(block.clone())).is_empty());
        assert_eq!(
            block.placement_properties(HorizontalFacing::West, BlockAxis::Z),
            block.variants[2].when
        );
        block.rotation.x = 45;
        block.variants[1].rotation = Some(BlockRotation { x: 90, y: 360 });
        let diagnostics = block.analyze().1;
        assert_eq!(diagnostics[0].path, "/rotation/x");
        assert_eq!(diagnostics[1].path, "/variants/1/rotation/y");
        block.carrier = CarrierFamily::DisplayEntity;
        block.collision = CollisionClass::None;
        block.rotation.x = 90;
        assert_eq!(
            block.analyze().1[0].code,
            DiagnosticCode::UnsupportedCombination
        );
        block.rotation = BlockRotation::default();
        block.variants[1].rotation = Some(BlockRotation::default());
        assert_eq!(block.analyze().1[0].path, "/variants/1/rotation");
    }
}
