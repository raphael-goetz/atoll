//! Client colors for the biome saved at a block. Sample the same climate
//! maps as the client, without a world seed or blending across biomes.
use super::{Assets, Resources};
use serde::Deserialize;

type Rgb = [u8; 3];

#[derive(Default, Clone, Copy)]
pub(crate) struct Tints {
    pub plants: Rgb,
    pub water: Rgb,
}

#[derive(Clone, Copy)]
pub(super) struct Colors {
    grass: Option<Rgb>,
    foliage: Option<Rgb>,
    water: Option<Rgb>,
}

#[derive(Deserialize)]
struct Climate {
    temperature: f32,
    downfall: f32,
    effects: Effects,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Effects {
    grass_color: String,
    foliage_color: String,
    water_color: String,
    grass_color_modifier: String,
}

fn rgb(text: &str) -> Option<Rgb> {
    let hex = text.strip_prefix('#')?;
    if hex.len() != 6 {
        return None;
    }
    let [_, r, g, b] = u32::from_str_radix(hex, 16).ok()?.to_be_bytes();
    Some([r, g, b])
}

fn load(assets: &mut Assets, id: &str) -> Option<Colors> {
    let file = assets.get(&format!("data/minecraft/worldgen/biome/{id}.json"))?;
    let climate: Climate = serde_json::from_slice(&file.bytes).ok()?;
    let heat = climate.temperature.clamp(0., 1.);
    let wet = climate.downfall.clamp(0., 1.) * heat;
    let mut sample = |kind| {
        let map = assets.sprite(&format!("assets/minecraft/textures/colormap/{kind}.png"))?;
        let x = ((1. - heat) * f32::from(map.width - 1)) as usize;
        let y = ((1. - wet) * f32::from(map.height - 1)) as usize;
        let offset = (y * usize::from(map.width) + x) * 4;
        map.rgba.get(offset..offset + 3)?.try_into().ok()
    };
    let effects = climate.effects;
    let mut grass = rgb(&effects.grass_color).or_else(|| sample("grass"));
    match effects.grass_color_modifier.as_str() {
        "dark_forest" => {
            grass = grass.map(|color| {
                std::array::from_fn(|i| ((u16::from(color[i] & 254) + [40, 52, 10][i]) / 2) as u8)
            })
        }
        "swamp" => grass = Some([106, 112, 57]),
        _ => {}
    }
    Some(Colors {
        grass,
        foliage: rgb(&effects.foliage_color).or_else(|| sample("foliage")),
        water: rgb(&effects.water_color),
    })
}

impl Resources {
    pub(crate) fn tints(&mut self, biome: &str, block: &str, fallback: Tints) -> Tints {
        if self.palette {
            return fallback;
        }
        let id = biome.strip_prefix("minecraft:").unwrap_or(biome);
        let id = if id.is_empty() { "plains" } else { id };
        if id.len() > 128 || id.contains([':', '/', '\\']) {
            return fallback;
        }
        if self.biomes.len() >= 128 && !self.biomes.contains_key(id) {
            return fallback;
        }
        let colors = if let Some(colors) = self.biomes.get(id) {
            *colors
        } else {
            let colors = load(&mut self.assets, id);
            self.biomes.insert(id.to_owned(), colors);
            colors
        };
        let Some(colors) = colors else {
            return fallback;
        };
        let plants = if block.ends_with("_leaves") || block == "minecraft:vine" {
            colors.foliage
        } else {
            colors.grass
        };
        Tints {
            plants: plants.unwrap_or(fallback.plants),
            water: colors.water.unwrap_or(fallback.water),
        }
    }
}
