//! Each published item has one vanilla stand-in, including the eight powers
//! in choice order. The figure's extra pair of eyes needs a pack.

pub(super) const KEY: &str = "minecraft:tripwire_hook";
pub(super) const SICKLE: &str = "minecraft:iron_hoe";
pub(super) const CANDLESTICK: &str = "minecraft:iron_sword";
pub(super) const SKULL: &str = "minecraft:skeleton_skull";
pub(super) const HEAD: &str = "ghost_house:ghost";
pub(super) const EYES: &str = "ghost_house:eyes";

pub(super) const POWERS: [(&str, &str); 8] = [
    ("minecraft:sugar", "ghost_house:sprint"),
    ("minecraft:feather", "ghost_house:leap"),
    ("minecraft:gray_dye", "ghost_house:vanish"),
    ("minecraft:gunpowder", "ghost_house:smoke"),
    ("minecraft:prismarine_shard", "ghost_house:dash"),
    ("minecraft:blaze_powder", "ghost_house:rush"),
    ("minecraft:phantom_membrane", "ghost_house:mist"),
    ("minecraft:echo_shard", "ghost_house:shriek"),
];

pub(super) const ITEMS: [(&str, &str); 4] = [
    (SKULL, HEAD),
    (KEY, "ghost_house:key"),
    (SICKLE, "ghost_house:sickle"),
    (CANDLESTICK, "ghost_house:candlestick"),
];

pub(super) const SHRIEK: &str = "minecraft:block.sculk_shrieker.shriek";
pub(super) const HEART: &str = "minecraft:entity.warden.heartbeat";
pub(super) const SCREAM: &str = "minecraft:entity.enderman.scream";
pub(super) const RAP: &str = "minecraft:entity.zombie.attack_wooden_door";
pub(super) const CREAK: &str = "minecraft:block.wooden_door.open";
pub(super) const SLAM: &str = "minecraft:block.wooden_door.close";
pub(super) const THUNDER: &str = "minecraft:entity.lightning_bolt.thunder";
pub(super) const CLOCK: &str = "minecraft:block.bell.use";
pub(super) const BEHIND: [&str; 4] = [
    "minecraft:entity.creaking.ambient",
    "minecraft:block.wood.step",
    CREAK,
    "minecraft:block.note_block.chime",
];

pub(super) const CAUGHT: &str = "ghost_house:caught";
pub(super) const HUNT: &str = "ghost_house:sound/hunt";
pub(super) const CLOSE: &str = "ghost_house:sound/heart_near";
pub(super) const BREATH: &str = "ghost_house:sound/breath";
pub(super) const PICKUP: &str = "minecraft:entity.item.pickup";
pub(super) const LOCK: &str = "minecraft:block.iron_door.open";

// These cues work without a pack, including on the native test host.
pub(super) fn sound(name: &str, released: bool) -> &str {
    if !released {
        return name;
    }
    match name {
        HEART => "ghost_house:sound/heart_far",
        SCREAM | SHRIEK => "ghost_house:sound/shriek",
        CREAK => "ghost_house:sound/creak",
        CLOCK => "ghost_house:sound/clock",
        PICKUP => "ghost_house:sound/key",
        LOCK => "ghost_house:sound/lock",
        _ if name == BEHIND[0] => "ghost_house:sound/whisper",
        _ if name == BEHIND[3] => "ghost_house:sound/music_box",
        _ => name,
    }
}
