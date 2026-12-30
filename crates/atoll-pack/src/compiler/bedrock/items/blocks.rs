use std::collections::btree_map::Entry;

use atoll_content::{Block, BlockRotation, CollisionClass};
use atoll_store::BlobId;

use super::{
    BTreeMap, BlockDefinition, Builder, ContentId, Diagnostic, Renderer, Value, java, json,
};
use crate::compiler::bedrock::media::{decode_rgba, encode_rgba};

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
        format!("z_{}", &BlobId::digest(value.as_bytes()).to_string()[..32])
    }
}

fn appearance_components(geometry: &str, texture: &str, rotation: BlockRotation) -> Value {
    // Java turns a north-facing block to the east with +90 degrees.
    // Bedrock's transformation turns it to the west with +90 degrees.
    let turn = |angle: u16| match angle {
        90 => -90,
        180 => 180,
        270 => 90,
        _ => 0,
    };
    json!({
        "minecraft:geometry": {"identifier":geometry},
        "minecraft:material_instances": {
            "*": {"texture":texture,"render_method":"alpha_test"}
        },
        "minecraft:transformation": {"rotation":[turn(rotation.x),turn(rotation.y),0]}
    })
}

// Bedrock also rotates collision and selection boxes. For an X rotation,
// start with the inverse-rotated slab so the result stays on the floor.
// Y is applied last and has no effect on a horizontal slab.
fn collision(class: CollisionClass, rotation: BlockRotation) -> Value {
    match class.supported() {
        Some(CollisionClass::Full) => json!(true),
        Some(CollisionClass::Slab) => match rotation.x {
            90 => json!({"origin":[-8,0,-8],"size":[16,16,8]}),
            180 => json!({"origin":[-8,8,-8],"size":[16,8,16]}),
            270 => json!({"origin":[-8,0,0],"size":[16,16,8]}),
            _ => json!({"origin":[-8,0,-8],"size":[16,8,16]}),
        },
        _ => json!(false),
    }
}

pub(super) fn generate(
    out: &mut Builder<'_>,
    source: &Renderer<'_>,
    atlas: &mut BTreeMap<String, Value>,
    id: ContentId,
    block: &Block,
) -> Result<(), Diagnostic> {
    let entry = &out.index.entries[&id];
    let label = format!("tile.{}.name", entry.name);
    let stem = format!("b{}", entry.number);
    // Geometry belongs to the source model, not to the state. Many states
    // can share it, differing only by a quarter turn.
    let mut models = BTreeMap::new();
    let mut appearance = |asset: &atoll_content::AssetRef, rotation| -> Result<Value, Diagnostic> {
        let next = models.len();
        let (geometry, texture) = match models.entry(asset.hash.clone()) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => {
                let model = format!("{stem}_{next}");
                let pair = match java(source, asset, &block.textures, &model) {
                    Ok(baked) => {
                        for warning in baked.warnings {
                            out.warn(id, warning);
                        }
                        let texture = format!("textures/blocks/{model}");
                        let key = format!("atoll_{model}");
                        out.json(format!("models/blocks/{model}.geo.json"), &baked.geometry)?;
                        // The entity atlas uses nonzero alpha to store light.
                        // A terrain material would discard the brightest faces.
                        let pixels = if baked.emissive {
                            out.warn(id, "Bedrock lights this block as a whole instead of lighting individual cubes.");
                            let (w, h, mut pixels) = decode_rgba(&baked.texture)?;
                            for alpha in pixels.iter_mut().skip(3).step_by(4) {
                                if *alpha != 0 {
                                    *alpha = 255;
                                }
                            }
                            encode_rgba(w, h, &pixels)?
                        } else {
                            baked.texture
                        };
                        out.put(format!("{texture}.png"), pixels)?;
                        atlas.insert(key.clone(), json!({"textures":texture}));
                        (format!("geometry.atoll.{model}"), key)
                    }
                    Err(error) if super::fallback(&error) => {
                        out.warn(id, "Bedrock shows stone for this block because its model needs Java resources.");
                        ("minecraft:geometry.full_block".into(), "stone".into())
                    }
                    Err(error) => return Err(error),
                };
                entry.insert(pair)
            }
        };
        let mut result = appearance_components(geometry, texture, rotation);
        result["minecraft:collision_box"] = collision(block.collision, rotation);
        result["minecraft:selection_box"] = if block.collision == CollisionClass::None {
            json!(true)
        } else {
            result["minecraft:collision_box"].clone()
        };
        Ok(result)
    };

    let mut components = appearance(&block.model, block.rotation)?;
    components["minecraft:display_name"] = json!(label);
    components["minecraft:light_emission"] = json!(block.light);
    // Standard bare-hand mining takes 30 ticks per hardness point. Tool
    // checks and drops remain authoritative on the game server.
    components["minecraft:destructible_by_mining"] =
        json!({"seconds_to_destroy":f64::from(block.hardness) * 1.5});

    let mut properties = BTreeMap::new();
    let mut permutations = Vec::new();
    if block.properties.values().any(|values| values.len() > 16) || block.variants.len() > 65_536 {
        out.warn(id, "Bedrock shows only the base block because a state has more than 16 values or the block has more than 65,536 variants.");
    } else {
        for (name, domain) in &block.properties {
            properties.insert(
                format!("atoll:{}", block_state_token(name)),
                domain
                    .iter()
                    .map(|value| block_state_token(value))
                    .collect(),
            );
        }
        let mut variants: Vec<_> = block.variants.iter().collect();
        variants.sort_by_key(|v| &v.when);
        for variant in variants {
            let condition = variant
                .when
                .iter()
                .map(|(key, value)| {
                    format!(
                        "q.block_state('atoll:{}') == '{}'",
                        block_state_token(key),
                        block_state_token(value)
                    )
                })
                .collect::<Vec<_>>()
                .join(" && ");
            let overrides = appearance(
                variant.model.as_ref().unwrap_or(&block.model),
                variant.rotation.unwrap_or(block.rotation),
            )?;
            permutations.push(json!({"condition":condition,"components":overrides}));
        }
    }
    out.index.blocks.insert(
        id,
        BlockDefinition {
            properties,
            components,
            permutations,
        },
    );
    Ok(())
}
