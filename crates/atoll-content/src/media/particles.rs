//! Scene bursts carry only a name, position and count. Keep the names that
//! work without extra options available to both Studio and the pack compiler.

use crate::Key;

pub(super) fn supported(key: &Key) -> bool {
    key.namespace() == "minecraft" && NAMES.binary_search(&key.path()).is_ok()
}

const NAMES: &[&str] = &[
    "angry_villager",
    "ash",
    "bubble",
    "bubble_column_up",
    "bubble_pop",
    "campfire_cosy_smoke",
    "campfire_signal_smoke",
    "cherry_leaves",
    "cloud",
    "composter",
    "copper_fire_flame",
    "crimson_spore",
    "crit",
    "damage_indicator",
    "dolphin",
    "dragon_breath",
    "dripping_dripstone_lava",
    "dripping_dripstone_water",
    "dripping_honey",
    "dripping_lava",
    "dripping_obsidian_tear",
    "dripping_water",
    "dust_plume",
    "effect",
    "egg_crack",
    "elder_guardian",
    "electric_spark",
    "enchant",
    "enchanted_hit",
    "end_rod",
    "explosion",
    "explosion_emitter",
    "falling_dripstone_lava",
    "falling_dripstone_water",
    "falling_honey",
    "falling_lava",
    "falling_nectar",
    "falling_obsidian_tear",
    "falling_spore_blossom",
    "falling_water",
    "firefly",
    "firework",
    "fishing",
    "flame",
    "freezing",
    "glow",
    "glow_squid_ink",
    "gust",
    "gust_emitter_large",
    "gust_emitter_small",
    "happy_villager",
    "heart",
    "infested",
    "instant_effect",
    "item_cobweb",
    "item_slime",
    "landing_honey",
    "landing_lava",
    "landing_obsidian_tear",
    "large_smoke",
    "lava",
    "mycelium",
    "nautilus",
    "note",
    "noxious_gas",
    "noxious_gas_cloud",
    "ominous_spawning",
    "orange_poplar_leaves",
    "pale_oak_leaves",
    "pause_mob_growth",
    "poof",
    "portal",
    "raid_omen",
    "rain",
    "red_poplar_leaves",
    "reset_mob_growth",
    "reverse_portal",
    "scrape",
    "sculk_charge_pop",
    "sculk_soul",
    "small_flame",
    "small_gust",
    "smoke",
    "sneeze",
    "snowflake",
    "sonic_boom",
    "soul",
    "soul_fire_flame",
    "spit",
    "splash",
    "spore_blossom_air",
    "squid_ink",
    "sulfur_bubbles",
    "sulfur_cube_goo",
    "sweep_attack",
    "totem_of_undying",
    "trial_omen",
    "trial_spawner_detection",
    "trial_spawner_detection_ominous",
    "underwater",
    "vault_connection",
    "warped_spore",
    "wax_off",
    "wax_on",
    "white_ash",
    "white_smoke",
    "witch",
    "yellow_poplar_leaves",
];

#[test]
fn scene_particles_match_the_pinned_client_defaults() -> Result<(), serde_json::Error> {
    #[derive(serde::Deserialize)]
    struct Particle<'a> {
        name: &'a str,
        fields: Vec<serde::de::IgnoredAny>,
        default_options: Option<serde::de::IgnoredAny>,
    }
    let registry: Vec<Particle<'_>> = serde_json::from_str(include_str!(
        "../../../../vendor/pumpkin/assets/particle_options.json"
    ))?;
    let mut names: Vec<_> = registry
        .into_iter()
        .filter(|p| p.fields.is_empty() || p.default_options.is_some())
        .map(|p| p.name)
        .collect();
    names.sort_unstable();
    assert_eq!(names, NAMES);
    Ok(())
}
