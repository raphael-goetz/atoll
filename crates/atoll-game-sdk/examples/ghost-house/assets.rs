//! Replace the vanilla props and noises here when the house gets a pack.
//! The item order follows the colour, weapon and ability choices in the game.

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
