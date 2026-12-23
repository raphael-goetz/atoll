//! Registry-dependent and nested Java item components.

use atoll_content::{
    AttributeModifier, AttributeOperation, EquipmentSlot, ItemComponents, ItemRegistry, Tool,
};
use pumpkin_data::{Block, data_component::DataComponent, tag::Taggable};
use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};

use super::{ComponentEntry, ItemError, decoded, encode_inner};

const EQUIPPABLE: &str = "minecraft:equippable";
const TOOL: &str = "minecraft:tool";
const MODIFIERS: &str = "minecraft:attribute_modifiers";

fn slot_name(slot: EquipmentSlot) -> &'static str {
    match slot {
        EquipmentSlot::MainHand => "mainhand",
        EquipmentSlot::OffHand => "offhand",
        EquipmentSlot::Feet => "feet",
        EquipmentSlot::Legs => "legs",
        EquipmentSlot::Chest => "chest",
        EquipmentSlot::Head => "head",
        EquipmentSlot::Body => "body",
        EquipmentSlot::Saddle => "saddle",
    }
}

fn tool_component(tool: &Tool) -> Result<ComponentEntry, ItemError> {
    let mut rules = Vec::with_capacity(tool.rules.len());
    for rule in &tool.rules {
        let tag = rule.block_tag.to_string();
        // Pumpkin accepts arbitrary tag strings, including tags that can never match.
        if Block::get_tag_values(&tag).is_none() {
            return Err(ItemError::Unsupported(TOOL));
        }
        let mut data = NbtCompound::new();
        data.put_string("blocks", format!("#{tag}"));
        data.put_float("speed", rule.speed);
        data.put_bool("correct_for_drops", rule.correct_for_drops);
        rules.push(NbtTag::Compound(data));
    }
    let mut data = NbtCompound::new();
    data.put_float("default_mining_speed", tool.default_mining_speed);
    data.put_int("damage_per_block", tool.damage_per_block);
    data.put_list("rules", rules);
    decoded(DataComponent::Tool, TOOL, NbtTag::Compound(data))
}

fn attributes(modifiers: &[AttributeModifier]) -> Result<ComponentEntry, ItemError> {
    // Match the pinned Java attribute modifier decoder's collection bound.
    if modifiers.len() > 256 {
        return Err(ItemError::Unsupported(MODIFIERS));
    }
    let mut entries = Vec::with_capacity(modifiers.len());
    for modifier in modifiers {
        let operation = match modifier.operation {
            AttributeOperation::AddValue => "add_value",
            AttributeOperation::AddMultipliedBase => "add_multiplied_base",
            AttributeOperation::AddMultipliedTotal => "add_multiplied_total",
        };
        let mut data = NbtCompound::new();
        data.put_string("type", modifier.attribute.to_string());
        data.put_string("id", modifier.id.to_string());
        data.put_double("amount", modifier.amount);
        data.put_string("operation", operation.into());
        if let Some(slot) = modifier.slot {
            data.put_string("slot", slot_name(slot).into());
        }
        entries.push(NbtTag::Compound(data));
    }
    decoded(
        DataComponent::AttributeModifiers,
        MODIFIERS,
        NbtTag::List(entries),
    )
}

pub(super) fn components(
    registry: &ItemRegistry,
    locale: &str,
    patch: &ItemComponents,
    depth: usize,
    out: &mut Vec<ComponentEntry>,
) -> Result<(), ItemError> {
    if let Some(equip) = &patch.equippable {
        let mut data = NbtCompound::new();
        data.put_string("slot", slot_name(equip.slot).into());
        if let Some(id) = equip.sound {
            let key = registry
                .sound(id)
                .ok_or(ItemError::Unsupported(EQUIPPABLE))?;
            // String IDs select a built-in sound. Inline events preserve custom keys.
            let mut sound = NbtCompound::new();
            sound.put_string("sound_id", key.to_string());
            data.put_compound("equip_sound", sound);
        } else {
            data.put_string("equip_sound", "minecraft:item.armor.equip_generic".into());
        }
        out.push(decoded(
            DataComponent::Equippable,
            EQUIPPABLE,
            NbtTag::Compound(data),
        )?);
    }
    if let Some(tool) = &patch.tool {
        out.push(tool_component(tool)?);
    }
    if !patch.attribute_modifiers.is_empty() {
        out.push(attributes(&patch.attribute_modifiers)?);
    }
    if let Some(remainder) = patch.use_remainder {
        let stack = encode_inner(
            registry,
            locale,
            &registry.stack(remainder, 1, locale)?,
            depth + 1,
        )?;
        out.push(decoded(
            DataComponent::UseRemainder,
            "minecraft:use_remainder",
            stack.write_item_stack_template(),
        )?);
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use atoll_content::{ContentId, ContentSet};
    use pumpkin_data::{
        data_component_impl::{
            AttributeModifiersImpl, EquippableImpl, IdOr, Operation, UseRemainderImpl,
        },
        item::Item,
        item_stack::ItemStack,
        sound::Sound,
    };
    use serde_json::json;

    use super::*;
    use crate::items::same_stack;

    fn id(n: u8) -> ContentId {
        format!("cnt_{n:026}").parse().unwrap()
    }

    fn registry() -> ItemRegistry {
        let set: ContentSet = serde_json::from_value(json!({
            "assets": {"port:model.json": "a".repeat(64), "port:chime.ogg": "b".repeat(64)},
            "entries": [
                {"id": id(1), "key": "port:cup", "schema_version": 1,
                 "definition": {"kind": "item", "data": {
                    "display_name": [{"text": "Cup"}], "material": "minecraft:paper",
                    "model": {"path": "port:model.json", "hash": "a".repeat(64)}
                 }}},
                {"id": id(2), "key": "port:chime", "schema_version": 1,
                 "definition": {"kind": "sound", "data": {"variants": [{"source": {
                    "kind": "file", "asset": {"path": "port:chime.ogg", "hash": "b".repeat(64)}
                 }}]}}}
            ]
        }))
        .unwrap();
        let selectors = [(id(1), "port:cup".parse().unwrap())].into();
        ItemRegistry::compile(&set, &selectors).unwrap()
    }

    fn stack(registry: &ItemRegistry, patch: &ItemComponents) -> Result<ItemStack, ItemError> {
        let mut out = Vec::new();
        components(registry, "en", patch, 0, &mut out)?;
        Ok(ItemStack::new_with_component(1, &Item::PAPER, out))
    }

    #[test]
    fn save_preserves_equipment_tool_modifiers_and_custom_remainder() {
        let registry = registry();
        let patch = serde_json::from_value(json!({
            "equippable": {"slot": "off_hand", "sound": id(2)},
            "tool": {"default_mining_speed": 1.5, "damage_per_block": 2, "rules": [
                {"block_tag": "minecraft:mineable/pickaxe", "speed": 5.0, "correct_for_drops": true}
            ]},
            "attribute_modifiers": [{
                "attribute": "minecraft:armor", "id": "port:boost", "amount": -0.25,
                "operation": "add_multiplied_base", "slot": "main_hand"
            }],
            "use_remainder": id(1)
        }))
        .unwrap();
        let original = stack(&registry, &patch).unwrap();
        let saved = ItemStack::read_item_stack(&original.to_nbt().unwrap()).unwrap();
        assert!(same_stack(&saved, &original));
        let equip = saved.get_data_component::<EquippableImpl>().unwrap();
        assert_eq!(equip.slot.to_name().as_ref(), "offhand");
        assert!(
            matches!(&equip.equip_sound, Some(IdOr::Value(event)) if event.sound_name == "port:chime")
        );
        assert_eq!(saved.get_speed(&Block::STONE), 5.0);
        assert!(saved.is_correct_for_drops(&Block::STONE));
        let modifiers = saved
            .get_data_component::<AttributeModifiersImpl>()
            .unwrap();
        let modifier = &modifiers.attribute_modifiers[0];
        assert_eq!(modifier.amount, -0.25);
        assert_eq!(modifier.operation, Operation::AddMultipliedBase);
        assert!(matches!(
            modifier.slot,
            pumpkin_data::AttributeModifierSlot::MainHand
        ));
        let remainder = saved.get_data_component::<UseRemainderImpl>().unwrap();
        let cup = registry.stack(id(1), 1, "en").unwrap();
        let expected = encode_inner(&registry, "en", &cup, 0).unwrap();
        assert!(same_stack(remainder.remainder.as_ref().unwrap(), &expected));
    }

    #[test]
    fn movement_checks_the_whole_stack_and_creative_writes_reject_nested_copies() {
        use crate::items::{Hook, Installed, ItemHook, ItemRuntime};
        use pumpkin_data::data_component_impl::{BundleContentsImpl, ItemModelImpl};
        use std::sync::{Arc, RwLock};

        let release = Installed::prepare(None, Arc::new(registry()), "en").unwrap();
        let original = release.stack(id(1), 1).unwrap();
        let hook = Hook(Arc::new(ItemRuntime {
            registry: RwLock::new(Some(Arc::new(release))),
            ..ItemRuntime::default()
        }));
        assert!(hook.allow_move(&original));
        assert!(!hook.allow_creative(&original));
        let mut extra = original.clone();
        extra.set_damage(1);
        let mut missing = original.clone();
        missing
            .patch
            .retain(|(kind, _)| *kind != DataComponent::CustomData);
        let mut model = original.clone();
        model.set_data_component(ItemModelImpl {
            id: "port:other".into(),
        });
        for forged in [
            original.copy_with_count(65),
            original.transmute_copy(&Item::STONE, 1),
            extra,
            missing,
            model,
        ] {
            assert!(!hook.allow_move(&forged));
        }
        let mut bundle = ItemStack::new(1, &Item::BUNDLE);
        assert!(hook.allow_creative(&bundle));
        bundle.set_data_component(BundleContentsImpl {
            items: vec![original],
            selected_item: -1,
        });
        assert!(!hook.allow_creative(&bundle));
    }

    #[test]
    fn a_crossbow_keeps_only_a_load_that_the_engine_makes() {
        use crate::items::Installed;
        use atoll_content::ItemIdentity;
        use pumpkin_data::data_component_impl::ChargedProjectilesImpl;
        use std::{collections::BTreeMap, sync::Arc};

        let set: ContentSet = serde_json::from_value(json!({
            "assets": {"port:model.json": "a".repeat(64)},
            "entries": [{"id": id(1), "key": "port:bow", "schema_version": 1, "definition": {
                "kind": "item", "data": {
                    "material": "minecraft:crossbow", "display_name": [{"text": "Bow"}],
                    "model": {"path": "port:model.json", "hash": "a".repeat(64)}
                }
            }}]
        }))
        .unwrap();
        let selectors = BTreeMap::from([(id(1), "port:bow".parse().unwrap())]);
        let registry = ItemRegistry::compile(&set, &selectors).unwrap();
        let release = Installed::prepare(None, Arc::new(registry), "en").unwrap();
        let identity = ItemIdentity {
            id: id(1),
            schema_version: 1,
        };
        let empty = release.stack(id(1), 1).unwrap();
        let load = |projectiles: &[ItemStack]| {
            let mut stack = empty.clone();
            stack.set_data_component(ChargedProjectilesImpl {
                projectiles: projectiles.iter().filter_map(ItemStack::to_nbt).collect(),
            });
            stack
        };
        for projectile in [&Item::ARROW, &Item::FIREWORK_ROCKET] {
            let mut stack = load(&[ItemStack::new(1, projectile)]);
            assert!(release.matches(identity, &stack));
            stack.set_damage(3);
            assert!(release.matches(identity, &stack));
        }
        let arrow = || ItemStack::new(1, &Item::ARROW);
        for forged in [
            load(&[ItemStack::new(1, &Item::STONE)]),
            load(&[ItemStack::new(2, &Item::ARROW)]),
            load(&[arrow(), arrow()]),
        ] {
            assert!(!release.matches(identity, &forged));
            let refreshed = release.canonical(identity, &forged).unwrap();
            assert!(same_stack(&refreshed, &empty));
        }
    }

    #[test]
    fn default_sound_is_explicit_and_unresolvable_fields_are_rejected() {
        let registry = registry();
        let patch = serde_json::from_value(json!({"equippable": {"slot": "head"}})).unwrap();
        let equipped = stack(&registry, &patch).unwrap();
        let equip = equipped.get_data_component::<EquippableImpl>().unwrap();
        assert!(matches!(
            &equip.equip_sound,
            Some(IdOr::Id(Sound::ItemArmorEquipGeneric))
        ));
        for invalid in [
            json!({"equippable": {"slot": "head", "sound": id(1)}}),
            json!({"tool": {"default_mining_speed": 1.0, "damage_per_block": 1, "rules": [
                {"block_tag": "port:unknown", "speed": 2.0, "correct_for_drops": false}
            ]}}),
            json!({"attribute_modifiers": [{
                "attribute": "port:unknown", "id": "port:boost", "amount": 1.0, "operation": "add_value"
            }]}),
        ] {
            let patch = serde_json::from_value(invalid).unwrap();
            assert!(matches!(
                stack(&registry, &patch),
                Err(ItemError::Unsupported(_))
            ));
        }
    }
}
