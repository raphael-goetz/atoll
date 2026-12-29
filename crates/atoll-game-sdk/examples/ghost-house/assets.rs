//! The release and vanilla props live together here. Kit IDs are permanent
//! content identities, while sounds and HUDs use their namespaced keys.

pub(super) const SCOREBOARD: [&str; 5] = ["keys", "locks", "escapes", "kills", "deaths"];

pub(super) const KEY: [&str; 4] = [
    "minecraft:red_dye",
    "minecraft:blue_dye",
    "minecraft:yellow_dye",
    "minecraft:green_dye",
];
pub(super) const SWORD: &str = "minecraft:iron_sword";
pub(super) const WEAPON: [&str; 3] = [SWORD, "minecraft:iron_axe", "minecraft:iron_hoe"];
pub(super) const BOW: &str = "minecraft:bow";
pub(super) const ARROW: &str = "minecraft:arrow";
pub(super) const KNOCK: &str = "minecraft:bone";
// Distinct from the gifts in these slots, even without the pack.
pub(super) const WISH_ITEMS: [(&str, &str); 2] = [
    ("minecraft:ghast_tear", "ghost_house:haunt"),
    ("minecraft:gold_nugget", "ghost_house:be_haunted"),
];
pub(super) const KIND_ITEMS: [&str; 6] = [
    "minecraft:feather",
    "minecraft:gray_dye",
    "minecraft:echo_shard",
    "minecraft:gold_nugget",
    "minecraft:ghast_tear",
    "minecraft:string",
];
pub(super) const GHOST_ITEMS: [&str; 4] = [
    "minecraft:amethyst_shard",
    "minecraft:prismarine_crystals",
    "minecraft:blaze_powder",
    "minecraft:phantom_membrane",
];

pub(super) const HEAD: &str = "ghost_house:ghost";
pub(super) const EYES: &str = "ghost_house:eyes";
pub(super) const SKULL: &str = "minecraft:skeleton_skull";
pub(super) const ITEMS: [(&str, &str); 17] = [
    (KEY[0], "ghost_house:key_red"),
    (KEY[1], "ghost_house:key_blue"),
    (KEY[2], "ghost_house:key_yellow"),
    (KEY[3], "ghost_house:key_green"),
    (WEAPON[0], "ghost_house:poker"),
    (WEAPON[1], "ghost_house:axe"),
    (WEAPON[2], "ghost_house:sickle"),
    (KIND_ITEMS[0], "ghost_house:runner"),
    (KIND_ITEMS[1], "ghost_house:shade"),
    (KIND_ITEMS[2], "ghost_house:medium"),
    (KIND_ITEMS[3], "ghost_house:locksmith"),
    (KIND_ITEMS[4], "ghost_house:medic"),
    (KIND_ITEMS[5], "ghost_house:trapper"),
    (GHOST_ITEMS[0], "ghost_house:shriek"),
    (GHOST_ITEMS[1], "ghost_house:soul_sight"),
    (GHOST_ITEMS[2], "ghost_house:frenzy"),
    (GHOST_ITEMS[3], "ghost_house:phantom_step"),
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
