//! Waiting-room packets. Use the same item table, hashed block IDs and
//! definitions as Pumpkin's World::spawn_bedrock_player, without opening a level.

use std::{io, sync::LazyLock};

use pumpkin_data::item::{BedrockItem, BedrockItemVersion};
use pumpkin_nbt::{nbt_compress::read_gzip_compound_tag, tag::NbtTag};
use pumpkin_protocol::{
    bedrock::client::{
        Ability, BlockProperty, CBiomeDefinitionList, CChunkRadiusUpdated, CCreakingPropertySchema,
        CItemRegistry, CJigsawStructureData, CNetworkChunkPublisherUpdate, CPlayStatus,
        CResourcePackStackPacket, CResourcePacksInfo, CStartGame, CUpdateAbilities, CVoxelShapes,
        CommandPermissionLevel, Experiments, GamePublishSetting, GameType, ItemData, LevelSettings,
        PackIdVersion, PlayerPermissionLevel, SerializedAbilitiesData,
        SerializedAbilitiesDataSerializedLayer, ServerTelemetryData,
    },
    codec::{var_int::VarInt, var_long::VarLong, var_uint::VarUInt, var_ulong::VarULong},
    serial::PacketWrite,
};
use pumpkin_util::math::position::BlockPos;
use uuid::Uuid;

use super::{Spawn, encode, invalid};
use crate::bedrock::login::VERSION;

/// Complete edge authentication and offer the empty pack list.
pub fn login() -> io::Result<Vec<Vec<u8>>> {
    Ok(vec![
        encode(&CPlayStatus::LoginSuccess)?,
        encode(&CResourcePacksInfo {
            resource_pack_required: false,
            has_addon_packs: false,
            has_scripts: false,
            force_disable_vibrant_visuals: false,
            world_template_id_and_version: PackIdVersion::new(Uuid::nil(), String::new()),
            resource_packs: Vec::new(),
        })?,
    ])
}

/// Complete the empty offer after the client reports it has all the packs.
pub fn pack_stack() -> io::Result<Vec<u8>> {
    encode(&CResourcePackStackPacket {
        texture_pack_required: false,
        texture_pack_list: Vec::new(),
        base_game_version: VERSION.into(),
        experiments: Experiments::default(),
        editor_pack_types: CResourcePackStackPacket::EDITOR_PACK_NONE,
    })
}

/// The spectator's initial position, also used to re-enter the waiting room.
pub fn limbo_spawn(entity: u64) -> Spawn {
    Spawn {
        entity,
        dimension: 0,
        position: [0.5, 65.62, 0.5],
        pitch: 0.0,
        yaw: 0.0,
        mode: GameType::Spectator,
        difficulty: 0,
        spawn: BlockPos::new(0, 64, 0),
        rain: 0.0,
        thunder: 0.0,
    }
}

/// Initialize the waiting room when no other server has supplied a world yet.
/// A returning player uses the dimension change path instead.
pub fn limbo(entity: u64) -> io::Result<Vec<Vec<u8>>> {
    limbo_with(entity, None)
}

/// Open a waiting room with the same definitions as the selected server.
pub fn limbo_with(
    entity: u64,
    registry: Option<&super::resources::Registry>,
) -> io::Result<Vec<Vec<u8>>> {
    fn item_packet(registry: Option<&super::resources::Registry>) -> io::Result<Vec<u8>> {
        let mut items = BedrockItem::ALL_BEDROCK_ITEMS
            .iter()
            .map(|item| ItemData {
                item_name: item.registry_key.into(),
                item_id: item.id,
                is_component_based: item.component_based,
                item_version: VarInt(match item.version {
                    BedrockItemVersion::Legacy => 0,
                    BedrockItemVersion::DataDriven => 1,
                    BedrockItemVersion::None => 2,
                }),
                component_data: item.definition_components.into(),
            })
            .collect();
        if let Some(registry) = registry {
            registry.items(&mut items);
        }
        encode(&CItemRegistry { items })
    }
    static ITEMS: LazyLock<io::Result<Vec<u8>>> = LazyLock::new(|| item_packet(None));
    let mut start = start_game(limbo_spawn(entity))?;
    let items = if let Some(registry) = registry {
        registry.blocks(&mut start.block_properties);
        item_packet(Some(registry))?
    } else {
        ITEMS
            .as_ref()
            .map_err(|e| io::Error::from(e.kind()))?
            .clone()
    };
    let mut packets = vec![
        encode(&CJigsawStructureData)?,
        encode(&CVoxelShapes)?,
        encode(&start)?,
        encode(&CCreakingPropertySchema)?,
        encode(&CBiomeDefinitionList)?,
        items,
    ];
    if let Some(actors) = registry.and_then(super::resources::Registry::actors) {
        packets.push(actors.to_vec());
    }
    packets.push(flight(entity)?);
    Ok(packets)
}

pub(super) fn flight(entity: u64) -> io::Result<Vec<u8>> {
    encode(&CUpdateAbilities {
        data: SerializedAbilitiesData {
            target_player_raw_id: entity as i64,
            player_permissions: PlayerPermissionLevel::Visitor,
            command_permissions: CommandPermissionLevel::Any,
            layers: vec![SerializedAbilitiesDataSerializedLayer {
                serialized_layer: 0,
                abilities_set: (1 << Ability::AbilityCount as u32) - 1,
                ability_value: (1 << Ability::MayFly as u32)
                    | (1 << Ability::Flying as u32)
                    | (1 << Ability::Invulnerable as u32)
                    | (1 << Ability::NoClip as u32),
                fly_speed: 0.05,
                vertical_fly_speed: 1.0,
                walk_speed: 0.1,
            }],
        },
    })
}

fn blocks() -> io::Result<Vec<BlockProperty>> {
    let source = include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../vendor/pumpkin/assets/bedrock/data_driven_blocks.nbt"
    ));
    let mut blocks = Vec::new();
    for (name, value) in
        read_gzip_compound_tag(io::Cursor::new(source)).map_err(io::Error::other)?
    {
        let NbtTag::Compound(properties) = value else {
            return Err(invalid());
        };
        blocks.push(BlockProperty::new(name, properties));
    }
    blocks.sort_unstable_by(|a, b| a.name.cmp(&b.name));
    Ok(blocks)
}

pub(super) fn start_game(spawn: Spawn) -> io::Result<CStartGame> {
    Ok(CStartGame {
        entity_id: VarLong(spawn.entity as i64),
        runtime_entity_id: VarULong(spawn.entity),
        player_gamemode: spawn.mode,
        position: spawn.position(),
        pitch: spawn.pitch,
        yaw: spawn.yaw,
        level_settings: LevelSettings {
            seed: 0,
            spawn_biome_type: 0,
            custom_biome_name: String::new(),
            dimension: VarInt(spawn.dimension),
            generator_type: VarInt(1),
            world_gamemode: spawn.mode,
            hardcore: false,
            difficulty: VarInt(spawn.difficulty as i32),
            spawn_position: spawn.spawn,
            has_achievements_disabled: true,
            editor_world_type: VarInt(0),
            is_created_in_editor: false,
            is_exported_from_editor: false,
            editor_level_migration_version: 0,
            day_cycle_stop_time: VarInt(-1),
            education_edition_offer: VarUInt(0),
            has_education_features_enabled: false,
            education_product_id: String::new(),
            rain_level: spawn.rain,
            lightning_level: spawn.thunder,
            has_confirmed_platform_locked_content: false,
            was_multiplayer_intended: true,
            was_lan_broadcasting_intended: false,
            xbox_live_broadcast_setting: GamePublishSetting::Public,
            platform_broadcast_setting: GamePublishSetting::Public,
            commands_enabled: true,
            is_texture_packs_required: false,
            rule_data: Vec::new(),
            experiments: Experiments::default(),
            bonus_chest: false,
            has_start_with_map_enabled: false,
            permission_level: PlayerPermissionLevel::Visitor as u8,
            server_simulation_distance: 4,
            has_locked_behavior_pack: false,
            has_locked_resource_pack: false,
            is_from_locked_world_template: false,
            is_using_msa_gamertags_only: false,
            is_from_world_template: false,
            is_world_template_option_locked: false,
            is_only_spawning_v1_villagers: false,
            is_disabling_personas: false,
            is_disabling_custom_skins: false,
            emote_chat_muted: false,
            game_version: VERSION.into(),
            limited_world_width: 0,
            limited_world_height: 0,
            new_nether: true,
            edu_shared_uri_button_name: String::new(),
            edu_shared_uri_link_uri: String::new(),
            override_force_experimental_gameplay_has_value: false,
            chat_restriction_level: 0,
            disable_player_interactions: false,
            server_editor_connection_policy: VarInt(0),
            allow_anonymous_block_drops_in_editor_worlds: false,
        },
        level_id: String::new(),
        level_name: "Waiting room".into(),
        premium_world_template_id: String::new(),
        is_trial: false,
        rewind_history_size: VarInt(40),
        server_authoritative_block_breaking: true,
        current_level_time: 0,
        enchantment_seed: VarInt(0),
        block_properties: blocks()?,
        multiplayer_correlation_id: Uuid::nil().to_string(),
        enable_itemstack_net_manager: true,
        server_version: "Atoll".into(),
        compound_id: 10,
        compound_len: VarUInt(0),
        compound_end: 0,
        block_registry_checksum: 0,
        world_template_id: Uuid::nil(),
        enable_clientside_generation: false,
        blocknetwork_ids_are_hashed: true,
        server_auth_sounds: true,
        server_join_information: None,
        telemetry: ServerTelemetryData {
            server_id: String::new(),
            scenario_id: String::new(),
            world_id: String::new(),
            owner_id: String::new(),
        },
    })
}

/// A spectator sees a small patch of empty sky. Its center loads before the
/// server announces spawn, so the client can acknowledge initialization.
pub fn limbo_chunks() -> io::Result<Vec<Vec<u8>>> {
    let mut packets = vec![
        encode(&CChunkRadiusUpdated {
            chunk_radius: VarInt(2),
        })?,
        encode(&CNetworkChunkPublisherUpdate::new(
            BlockPos::new(0, 64, 0),
            32,
        ))?,
    ];
    for x in -2..=2 {
        for z in -2..=2 {
            packets.push(empty_chunk(x, z)?);
        }
    }
    packets.push(encode(&CPlayStatus::PlayerSpawn)?);
    Ok(packets)
}

// Pumpkin's CLevelChunk lives in the engine, which a proxy cannot link.
// All-air chunks omit every subchunk and carry one biome per 16-block section.
fn empty_chunk(x: i32, z: i32) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    VarUInt(58).write(&mut bytes)?;
    VarInt(x).write(&mut bytes)?;
    VarInt(z).write(&mut bytes)?;
    VarInt(0).write(&mut bytes)?; // Overworld
    VarUInt(0).write(&mut bytes)?; // no block sections
    false.write(&mut bytes)?; // no subchunk request limit
    false.write(&mut bytes)?; // no cache
    VarUInt(0).write(&mut bytes)?; // no blob hashes
    VarUInt(24 * 2 + 1).write(&mut bytes)?;
    for _ in 0..24 {
        1u8.write(&mut bytes)?; // one network palette value, zero bits per block
        VarInt(1).write(&mut bytes)?; // plains
    }
    0u8.write(&mut bytes)?; // border
    false.write(&mut bytes)?; // no biome update
    Ok(bytes)
}
