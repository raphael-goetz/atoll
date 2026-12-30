//! Translate the compiler's item components to ItemRegistry network NBT.
//! The client reads the icon and held-item flags from item_properties.
use super::{Entry, Nbt, NbtCompound, Value, compound, invalid, io, json, tag};

pub(super) fn definition(entry: &Entry, input: &Value) -> io::Result<Vec<u8>> {
    let mut root = NbtCompound::new();
    root.put_string("name", entry.name.clone());
    root.put_int("id", entry.number.try_into().map_err(|_| invalid())?);
    root.put_compound("components", components(input)?);
    let mut out = Vec::new();
    Nbt::new(String::new(), root).write_to_writer_bedrock(&mut out)?;
    Ok(out)
}

fn components(input: &Value) -> io::Result<NbtCompound> {
    let mut properties = compound(&json!({
        "can_destroy_in_creative":true, "creative_category":0, "creative_group":"",
        "frame_count":1, "should_despawn":true, "mining_speed":1.0,
        "enchantable_slot":"none", "enchantable_value":0
    }))?;
    let mut components = NbtCompound::new();
    for (name, value) in input.as_object().ok_or_else(invalid)? {
        match name.as_str() {
            "minecraft:icon" => properties.put(name, tag(value)?),
            "minecraft:max_stack_size" => {
                let size =
                    i8::try_from(value.as_i64().ok_or_else(invalid)?).map_err(|_| invalid())?;
                properties.put_int("max_stack_size", i32::from(size));
                let mut limit = NbtCompound::new();
                limit.put_byte("value", size);
                components.put_compound(name, limit);
            }
            "minecraft:hand_equipped" => {
                properties.put("hand_equipped", tag(value)?);
                components.put_compound(name, compound(&json!({"value":value}))?);
            }
            "minecraft:allow_off_hand" => properties.put("allow_off_hand", tag(value)?),
            "minecraft:glint" => {
                properties.put("foil", tag(value)?);
                components.put("minecraft:foil", tag(value)?);
            }
            "minecraft:use_animation" | "minecraft:rarity" => {
                components.put_compound(name, compound(&json!({"value":value}))?);
            }
            "minecraft:block_placer" => {
                // Keep the authored inventory icon, independent of the block.
                let mut placer = compound(value)?;
                placer.put_bool("canUseBlockAsIcon", false);
                placer.put_bool("replaceBlockItem", false);
                placer.put_bool("alignedPlacement", false);
                placer.put_list("use_on", Vec::new());
                components.put_compound(name, placer);
            }
            _ => components.put(name, tag(value)?),
        }
    }
    components.put_compound("item_properties", properties);
    Ok(components)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_placing_item_keeps_its_own_icon_and_stack_limit() -> io::Result<()> {
        let data = components(&json!({
            "minecraft:icon":{"textures":{"default":"atoll_lamp"}},
            "minecraft:block_placer":{"block":"atoll:light"},
            "minecraft:max_stack_size":16,
            "minecraft:hand_equipped":true
        }))?;
        let props = data.get_compound("item_properties").ok_or_else(invalid)?;
        assert_eq!(props.get_bool("hand_equipped"), Some(true));
        assert_eq!(props.get_int("max_stack_size"), Some(16));
        assert_eq!(
            props
                .get_compound("minecraft:icon")
                .and_then(|icon| icon.get_compound("textures"))
                .and_then(|textures| textures.get_string("default")),
            Some("atoll_lamp")
        );
        let placer = data
            .get_compound("minecraft:block_placer")
            .ok_or_else(invalid)?;
        assert_eq!(placer.get_string("block"), Some("atoll:light"));
        assert_eq!(placer.get_bool("canUseBlockAsIcon"), Some(false));
        Ok(())
    }
}
