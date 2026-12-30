//! StartGame uses runtime components for both the base and each permutation.
//! Preserve NBT numeric types, especially byte light levels and float bounds.
use super::{Block, NbtCompound, NbtTag, Value, compound, invalid, io, json, tag};

pub(super) fn definition(number: u32, block: &Block) -> io::Result<NbtCompound> {
    let properties: Vec<_> = block
        .properties
        .iter()
        .map(|(name, values)| json!({"name":name,"enum":values}))
        .collect();
    let mut definition = compound(&json!({
        "properties":properties,
        "menu_category":{"category":"none","group":"","is_hidden_in_commands":true},
        "molangVersion":13, "vanilla_block_data":{"block_id":number,"material":"solid"}
    }))?;
    definition.put_compound("components", components(&block.components)?);
    let permutations = block
        .permutations
        .iter()
        .map(|state| {
            let mut override_data = NbtCompound::new();
            override_data.put("condition", tag(&state["condition"])?);
            override_data.put_compound("components", components(&state["components"])?);
            Ok(NbtTag::Compound(override_data))
        })
        .collect::<io::Result<_>>()?;
    definition.put_list("permutations", permutations);
    Ok(definition)
}

fn components(input: &Value) -> io::Result<NbtCompound> {
    let mut out = NbtCompound::new();
    for (name, value) in input.as_object().ok_or_else(invalid)? {
        let component = match name.as_str() {
            "minecraft:collision_box" => bounds(value, true)?,
            "minecraft:selection_box" => bounds(value, false)?,
            "minecraft:light_emission" => {
                let mut light = NbtCompound::new();
                let level = value.as_u64().filter(|v| *v <= 15).ok_or_else(invalid)?;
                light.put_byte("lightLevel", level as i8);
                light
            }
            "minecraft:destructible_by_mining" => {
                // The runtime stores hardness. The author-facing component
                // expresses bare-hand seconds (30 ticks per hardness point).
                let seconds = value["seconds_to_destroy"].as_f64().ok_or_else(invalid)?;
                compound(&json!({"value":seconds / 1.5}))?
            }
            "minecraft:display_name" => compound(&json!({"value":value}))?,
            "minecraft:transformation" => {
                let mut transform = NbtCompound::new();
                for (i, axis) in ["X", "Y", "Z"].into_iter().enumerate() {
                    let degrees = value["rotation"][i].as_i64().ok_or_else(invalid)?;
                    transform.put_int(&format!("R{axis}"), (degrees.rem_euclid(360) / 90) as i32);
                    transform.put_float(&format!("S{axis}"), 1.);
                    for prefix in ["R", "S"] {
                        transform.put_float(&format!("{prefix}{axis}P"), 0.);
                    }
                    transform.put_float(&format!("T{axis}"), 0.);
                }
                transform.put_bool("hasJsonVersionBeforeValidation", false);
                transform
            }
            "minecraft:material_instances" => {
                let mut materials = NbtCompound::new();
                for (face, material) in value.as_object().ok_or_else(invalid)? {
                    let mut data = compound(material)?;
                    data.put_float("ambient_occlusion", 1.);
                    data.put_byte("packed_bools", 5);
                    data.put_string("tint_method", "none".into());
                    materials.put_compound(face, data);
                }
                let mut instances = NbtCompound::new();
                instances.put_compound("materials", materials);
                instances.put_compound("mappings", NbtCompound::new());
                instances
            }
            "minecraft:geometry" => {
                let mut geometry = compound(value)?;
                geometry.put_compound("bone_visibility", NbtCompound::new());
                geometry.put_string("culling", String::new());
                geometry.put_string("culling_layer", "minecraft:culling_layer.undefined".into());
                geometry.put_string("culling_shape", String::new());
                geometry
            }
            _ => compound(value)?,
        };
        out.put_compound(name, component);
    }
    Ok(out)
}

fn bounds(value: &Value, collision: bool) -> io::Result<NbtCompound> {
    let enabled = value.as_bool().unwrap_or(true);
    let (origin, size): ([f32; 3], [f32; 3]) = if value.is_boolean() {
        ([-8., 0., -8.], [16.; 3])
    } else {
        (
            serde_json::from_value(value["origin"].clone()).map_err(|_| invalid())?,
            serde_json::from_value(value["size"].clone()).map_err(|_| invalid())?,
        )
    };
    let mut data = NbtCompound::new();
    data.put_bool("enabled", enabled);
    if collision {
        // Collision uses corners relative to the minimum corner of a cell.
        // Selection uses the authored origin relative to its bottom centre.
        let mut shape = NbtCompound::new();
        for (i, axis) in ["X", "Y", "Z"].into_iter().enumerate() {
            let min = origin[i] + if i == 1 { 0. } else { 8. };
            shape.put_float(&format!("min{axis}"), min);
            shape.put_float(&format!("max{axis}"), min + size[i]);
        }
        let boxes = if enabled {
            vec![NbtTag::Compound(shape)]
        } else {
            Vec::new()
        };
        data.put_list("boxes", boxes);
        data.put_string("shape", String::new());
        data.put_bool("useVoxelShapes", false);
    } else {
        data.put_list("origin", origin.into_iter().map(NbtTag::Float).collect());
        data.put_list("size", size.into_iter().map(NbtTag::Float).collect());
    }
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slab_bounds_turns_and_light_use_network_units() -> io::Result<()> {
        let data = components(&json!({
            "minecraft:collision_box":{"origin":[-8,0,-8],"size":[16,8,16]},
            "minecraft:light_emission":13,
            "minecraft:transformation":{"rotation":[0,-90,0]},
            "minecraft:destructible_by_mining":{"seconds_to_destroy":0.75}
        }))?;
        let get = |key| data.get_compound(key).ok_or_else(invalid);
        let shape = get("minecraft:collision_box")?
            .get_list("boxes")
            .and_then(|list| list.first())
            .and_then(NbtTag::extract_compound)
            .ok_or_else(invalid)?;
        assert_eq!(shape.get_float("minX"), Some(0.));
        assert_eq!(shape.get_float("maxY"), Some(8.));
        assert_eq!(
            get("minecraft:light_emission")?.get_byte("lightLevel"),
            Some(13)
        );
        assert_eq!(get("minecraft:transformation")?.get_int("RY"), Some(3));
        assert_eq!(
            get("minecraft:destructible_by_mining")?.get_float("value"),
            Some(0.5)
        );
        assert!(
            bounds(&Value::Bool(false), true)?
                .get_list("boxes")
                .is_some_and(<[_]>::is_empty)
        );
        Ok(())
    }
}
