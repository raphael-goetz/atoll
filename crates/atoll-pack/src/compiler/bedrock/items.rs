//! Client visuals live in the resource pack. Initial item and block components
//! travel separately in the private index and contain no game permissions.

mod blocks;
mod java;

use std::collections::BTreeMap;

use atoll_content::{AssetRef, ContentId, Definition, EquipmentSlot, Item};
use atoll_model::bedrock::Baked;
use serde_json::{Value, json};

use super::{BlockDefinition, Builder, Diagnostic, DiagnosticCode, Renderer};

pub use blocks::block_state_token;

pub(super) fn java(
    source: &Renderer<'_>,
    asset: &AssetRef,
    bindings: &BTreeMap<String, AssetRef>,
    stem: &str,
) -> Result<Baked, Diagnostic> {
    Ok(java::appearance(source, asset, bindings, stem)?.model)
}

fn fallback(error: &Diagnostic) -> bool {
    matches!(
        error.code,
        DiagnosticCode::UnsupportedFeature
            | DiagnosticCode::MissingTexture
            | DiagnosticCode::Bake(_)
    )
}

pub(super) fn generate(out: &mut Builder<'_>, source: &Renderer<'_>) -> Result<(), Diagnostic> {
    let mut icons = BTreeMap::new();
    let mut terrain = BTreeMap::new();
    let mut placing = BTreeMap::new();
    for entry in &source.content.entries {
        if let Definition::Block(block) = &entry.definition {
            blocks::generate(out, source, &mut terrain, entry.id, block)?;
            if let Some(item) = block.item {
                placing.insert(item, out.index.entries[&entry.id].name.clone());
            }
        }
    }
    for entry in &source.content.entries {
        let Definition::Item(item) = &entry.definition else {
            continue;
        };
        let id = entry.id;
        let mut components = components(out, id, item);
        if let Some(block) = placing.get(&id) {
            components["minecraft:block_placer"] = json!({"block":block});
        }
        if let Some(model) = &item.model {
            let stem = format!("i{}", out.index.entries[&id].number);
            match java::appearance(source, model, &BTreeMap::new(), &stem) {
                Ok(appearance) => {
                    let wearable = item
                        .components
                        .equippable
                        .as_ref()
                        .is_some_and(|e| e.slot == EquipmentSlot::Head);
                    let icon = attachable(out, id, &stem, appearance, wearable)?;
                    let key = format!("atoll_{stem}");
                    let path = format!("textures/items/{stem}");
                    out.put(format!("{path}.png"), icon)?;
                    icons.insert(key.clone(), json!({"textures":path}));
                    components["minecraft:icon"]["textures"]["default"] = json!(key);
                }
                Err(error) if fallback(&error) => {
                    out.warn(
                        id,
                        "Bedrock shows the base item because its model needs Java resources.",
                    );
                }
                Err(error) => return Err(error),
            }
        }
        out.index.items.insert(id, components);
    }
    if !terrain.is_empty() {
        out.json(
            "textures/terrain_texture.json".into(),
            &json!({
                "resource_pack_name":"atoll","texture_name":"atlas.terrain",
                "padding":8,"num_mip_levels":4,"texture_data":terrain
            }),
        )?;
    }
    if !icons.is_empty() {
        out.json(
            "textures/item_texture.json".into(),
            &json!({
                "resource_pack_name":"atoll","texture_name":"atlas.items","texture_data":icons
            }),
        )?;
        out.json(
            "render_controllers/items.render_controllers.json".into(),
            &json!({
                "format_version":"1.8.0",
                "render_controllers":{"controller.render.atoll.item":{
                    "geometry":"Geometry.default","materials":[{"*":"Material.default"}],
                    "textures":["Texture.default"]
                },"controller.render.atoll.lit":{
                    "geometry":"Geometry.default","materials":[{"*":"Material.lit"}],
                    "textures":["Texture.lit"]
                },"controller.render.atoll.outline":{
                    "geometry":"Geometry.outline","materials":[{"*":"Material.lit"}],
                    "textures":["Texture.outline"]
                }}
            }),
        )?;
    }
    Ok(())
}

fn components(out: &mut Builder<'_>, id: ContentId, item: &Item) -> Value {
    let input = &item.components;
    let entry = &out.index.entries[&id];
    let mut components = json!({
        "minecraft:icon":{"textures":{"default":item.material.path()}},
        "minecraft:display_name":{"value":format!("item.{}.name",entry.name)},
        "minecraft:max_stack_size":item.stack_limit(),
        "minecraft:allow_off_hand":true,
        "minecraft:hand_equipped":input.tool.is_some() || item.material.path().ends_with("_sword")
    });
    if let Some(glint) = input.enchantment_glint_override {
        components["minecraft:glint"] = json!(glint);
    }
    if let Some(rarity) = input.rarity {
        components["minecraft:rarity"] = json!(rarity);
    }
    if let Some(max) = input.durability.filter(|_| !input.unbreakable) {
        components["minecraft:durability"] = json!({"max_durability":max});
    }
    if let Some(cooldown) = &input.use_cooldown {
        let category = cooldown.group.as_ref().map_or_else(
            || format!("atoll_{}", entry.number),
            |key| block_state_token(key.as_str()),
        );
        components["minecraft:cooldown"] = json!({"category":category,"duration":cooldown.seconds});
    }
    if let Some(food) = &input.food {
        components["minecraft:food"] = json!({
            "nutrition": food.nutrition,
            "saturation_modifier": food.saturation / (2.0 * food.nutrition.max(1) as f32),
            "can_always_eat":food.can_always_eat
        });
    }
    if input.consumable.is_some() || input.food.is_some() {
        let action = input.consumable.clone().unwrap_or_default();
        components["minecraft:use_animation"] = json!(action.animation);
        components["minecraft:use_modifiers"] = json!({"use_duration":action.consume_seconds});
    }
    if let Some(equip) = &input.equippable {
        let slot = match equip.slot {
            EquipmentSlot::Head => "slot.armor.head",
            EquipmentSlot::Feet => "slot.armor.feet",
            EquipmentSlot::Legs => "slot.armor.legs",
            EquipmentSlot::Chest => "slot.armor.chest",
            EquipmentSlot::Body => "slot.armor.body",
            EquipmentSlot::MainHand => "slot.weapon.mainhand",
            EquipmentSlot::OffHand => "slot.weapon.offhand",
            EquipmentSlot::Saddle => {
                out.warn(id, "Bedrock cannot show this item as a saddle.");
                return components;
            }
        };
        components["minecraft:wearable"] = json!({"slot":slot});
        if !matches!(
            equip.slot,
            EquipmentSlot::Head | EquipmentSlot::MainHand | EquipmentSlot::OffHand
        ) && item.model.is_some()
        {
            out.warn(id, "Bedrock shows the custom model in a hand or on the head, but this armor slot needs a separate model.");
        }
    }
    if input.custom_model_data.is_some() {
        out.warn(
            id,
            "Bedrock shows the default appearance without Java model selectors or tints.",
        );
    }
    components
}

// Only numeric transforms cross this boundary. In particular a Java display
// field cannot supply a Molang script. Apply the same reflection as the bake.
fn vector(settings: &Value, key: &str, default: f64, limit: f64) -> [f64; 3] {
    std::array::from_fn(|i| {
        settings[key][i]
            .as_f64()
            .unwrap_or(default)
            .clamp(-limit, limit)
    })
}

fn pose(display: &Value, context: &str, left: bool, head: bool) -> Value {
    let settings = &display[context];
    let [x, y, z] = vector(settings, "translation", 0., 80.);
    let [pitch, yaw, roll] = vector(settings, "rotation", 0., 360.);
    let scale = vector(settings, "scale", 1., 4.);
    let side = if left { -1. } else { 1. };
    // A bound model's origin is 24 units below the slot. The geometry is
    // centred on y=8. Java equips a head item at 5/8 size, four units above
    // the neck. Do not apply that correction to either hand.
    let factor = if head { 0.625 } else { 1. };
    let centre = if head { 20. } else { 16. };
    json!({
        "position":[-side*x*factor,centre+y*factor,z*factor],
        "rotation":[-pitch,-side*yaw,side*roll],
        "scale":scale.map(|v| v*factor)
    })
}

fn attachable(
    out: &mut Builder<'_>,
    id: ContentId,
    stem: &str,
    appearance: java::Appearance,
    wearable: bool,
) -> Result<Vec<u8>, Diagnostic> {
    let java::Appearance {
        mut model,
        icon,
        display,
    } = appearance;
    let icon = if let Some(gui) = display.get("gui") {
        model.icon_transformed(
            vector(gui, "rotation", 0., 360.),
            vector(gui, "translation", 0., 80.),
            vector(gui, "scale", 1., 4.),
        )
    } else if let Some(bitmap) = icon {
        Ok(bitmap)
    } else {
        model.icon()
    }
    .map_err(|_| {
        Diagnostic::error(
            DiagnosticCode::Packaging,
            "/bedrock/items",
            "Bedrock could not draw this inventory icon.",
        )
    })?;
    for warning in model.warnings.drain(..) {
        out.warn(id, warning);
    }
    if !model.clips.is_empty() {
        out.warn(id, "Bedrock shows the item in its resting pose.");
    }
    let root = &mut model.geometry["minecraft:geometry"][0]["bones"][0];
    root["binding"] =
        json!("context.item_slot == 'head' ? 'head' : q.item_slot_to_bone_name(context.item_slot)");
    root["pivot"] = json!([0, 8, 0]);
    out.json(format!("models/entity/{stem}.geo.json"), &model.geometry)?;
    let texture = format!("textures/items/{stem}_held");
    let head = wearable || display.get("head").is_some();
    if head {
        highlight(out, &model, stem)?;
    }
    out.put(format!("{texture}.png"), model.texture)?;
    let mut clips = BTreeMap::new();
    let mut animations = BTreeMap::new();
    let mut animate = Vec::new();
    for (view, slot, context) in [
        (true, "main_hand", "firstperson_righthand"),
        (true, "off_hand", "firstperson_lefthand"),
        (false, "main_hand", "thirdperson_righthand"),
        (false, "off_hand", "thirdperson_lefthand"),
        (false, "head", "head"),
        (true, "head", "hide"),
    ] {
        let animation = format!("animation.atoll.{stem}.{context}");
        let condition = format!(
            "{}context.is_first_person && context.item_slot == '{slot}'",
            if view { "" } else { "!" }
        );
        let transform = if context == "hide" {
            // Wearing a large model must not cover the player's own camera.
            json!({"scale":0})
        } else {
            let left = slot == "off_hand";
            let key = if left && display.get(context).is_none() {
                context.replace("lefthand", "righthand")
            } else {
                context.to_owned()
            };
            pose(&display, &key, left, slot == "head")
        };
        animate.push(json!({(context):condition}));
        animations.insert(context, animation.clone());
        clips.insert(animation, json!({"loop":true,"bones":{"root":transform}}));
    }
    out.json(
        format!("animations/{stem}.animation.json"),
        &json!({
            "format_version":"1.8.0","animations":clips
        }),
    )?;
    let material = if model.emissive {
        "entity_emissive_alpha"
    } else {
        "entity_alphatest"
    };
    let mut file = json!({
        "format_version":"1.10.0",
        "minecraft:attachable":{"description":{
            "identifier":out.index.entries[&id].name,
            "materials":{"default":material},
            "textures":{"default":texture},
            "geometry":{"default":format!("geometry.atoll.{stem}")},
            "animations":animations,"scripts":{"animate":animate},
            "render_controllers":["controller.render.atoll.item"]
        }}
    });
    if head {
        let desc = &mut file["minecraft:attachable"]["description"];
        desc["materials"]["lit"] = json!("entity_emissive_alpha");
        desc["textures"]["lit"] = json!(format!("textures/items/{stem}_lit"));
        desc["textures"]["outline"] = json!("textures/items/atoll_outline");
        desc["geometry"]["outline"] = json!(format!("geometry.atoll.{stem}_outline"));
        desc["render_controllers"] = json!([
            {"controller.render.atoll.item":"context.item_slot != 'head' || !(context.owning_entity -> query.mark_variant)"},
            {"controller.render.atoll.lit":"context.item_slot == 'head' && (context.owning_entity -> query.mark_variant) > 0"},
            {"controller.render.atoll.outline":"context.item_slot == 'head' && (context.owning_entity -> query.mark_variant) == 2"}
        ]);
    }
    out.json(format!("attachables/{stem}.json"), &file)?;
    Ok(icon)
}

// Mark 1 lights the original texels. Mark 2 also traces the edges of the
// worn model. Both passes use the same head binding, transforms and bones.
fn highlight(out: &mut Builder<'_>, model: &Baked, stem: &str) -> Result<(), Diagnostic> {
    use super::media::{decode_rgba, encode_rgba};

    let (width, height, mut rgba) = decode_rgba(&model.texture)?;
    for alpha in rgba.iter_mut().skip(3).step_by(4) {
        *alpha = u8::from(*alpha >= if model.emissive { 1 } else { 128 });
    }
    out.put(
        format!("textures/items/{stem}_lit.png"),
        encode_rgba(width, height, &rgba)?,
    )?;
    let path = "textures/items/atoll_outline.png";
    if !out.files.contains_key(path) {
        let mut edges = vec![0; 32 * 32 * 4];
        for (i, pixel) in edges.chunks_exact_mut(4).enumerate() {
            if matches!(i % 32, 0 | 31) || matches!(i / 32, 0 | 31) {
                pixel.copy_from_slice(&[255, 255, 255, 1]);
            }
        }
        out.put(path.into(), encode_rgba(32, 32, &edges)?)?;
    }
    let mut shell = model.geometry.clone();
    let geometry = &mut shell["minecraft:geometry"][0];
    geometry["description"]["identifier"] = json!(format!("geometry.atoll.{stem}_outline"));
    geometry["description"]["texture_width"] = json!(32);
    geometry["description"]["texture_height"] = json!(32);
    for bone in geometry["bones"].as_array_mut().into_iter().flatten() {
        let Some(cubes) = bone.get_mut("cubes").and_then(Value::as_array_mut) else {
            continue;
        };
        for cube in cubes {
            cube["inflate"] = json!(0.025);
            if let Some(faces) = cube["uv"].as_object_mut() {
                for face in faces.values_mut() {
                    *face = json!({"uv":[0,0],"uv_size":[32,32]});
                }
            }
        }
    }
    out.json(format!("models/entity/{stem}_outline.geo.json"), &shell)
}
