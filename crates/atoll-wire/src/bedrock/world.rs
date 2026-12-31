//! Bedrock join, waiting room and transitions on one client connection.
//!
//! Packets consist of a VarUInt ID and its payload. The proxy observes packets
//! delivered to the main player. It can therefore close the old world's UI and
//! remove its actors even if that server disappears without sending a goodbye.

use std::{
    collections::{BTreeMap, BTreeSet},
    io,
};

use pumpkin_protocol::{
    bedrock::{
        client::{
            BOSS_EVENT_HIDE, BOSS_EVENT_SHOW, CAddActor, CAddItemActor, CAddPlayer,
            CBiomeDefinitionList, CBossEvent, CChangeDimension, CContainerOpen,
            CCreakingPropertySchema, CInventoryContent, CItemRegistry, CJigsawStructureData,
            CLevelEvent, CMobEffect, CMovePlayer, CPlayerList, CRemoveActor, CRemoveObjective,
            CSetDifficulty, CSetDisplayObjective, CSetPlayerGameType, CSetSpawnPosition, CSetTime,
            CSetTitle, CStartGame, CTransfer, CVoxelShapes, GameType, SpawnPositionType, TitleType,
        },
        network_item::{ContainerName, FullContainerName, NetworkItemStackDescriptor},
        server::{PlayerActionType, SContainerClose, SPlayerAction},
    },
    codec::{var_int::VarInt, var_long::VarLong, var_uint::VarUInt, var_ulong::VarULong},
    packet::Packet,
    serial::{PacketRead, PacketReadSlice, PacketWrite},
};
use pumpkin_util::math::{position::BlockPos, vector3::Vector3};
use uuid::Uuid;

pub mod audio;
pub mod camera;
mod chat;
mod commands;
mod input;
mod limbo;
pub mod packs;
pub mod resources;

pub use chat::{incoming_chat, player_chat};
pub use commands::{Arguments, command_list, is_command_list};
pub use input::{
    command, disconnected, edge_command, initialize, initialized, keep_alive, latency, message,
    pack_response, play_input, player_kick, player_refusal, radius, request_radius, run_command,
    spawned, transfer,
};
pub use limbo::{limbo, limbo_chunks, limbo_spawn, limbo_with, login, pack_stack};

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "Invalid Bedrock world data")
}

fn split(mut packet: &[u8]) -> io::Result<(i32, &[u8])> {
    let header = VarUInt::read(&mut packet)?.0;
    // No split-screen player can inherit the primary player's seat.
    if header > 0x3ff {
        return Err(invalid());
    }
    Ok((header as i32, packet))
}

fn encode<P: Packet + PacketWrite>(packet: &P) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    VarUInt(P::PACKET_ID as u32).write(&mut bytes)?;
    packet.write(&mut bytes)?;
    Ok(bytes)
}

/// World properties needed when StartGame has already run on the connection.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spawn {
    /// Runtime ID assigned to the local player for the life of the connection.
    pub entity: u64,
    /// The dimension the client currently sees.
    pub dimension: i32,
    /// Absolute eye position in blocks.
    pub position: [f32; 3],
    /// Vertical rotation in degrees.
    pub pitch: f32,
    /// Horizontal rotation in degrees.
    pub yaw: f32,
    mode: GameType,
    difficulty: u32,
    spawn: BlockPos,
    rain: f32,
    thunder: f32,
}

impl Spawn {
    fn position(self) -> Vector3<f32> {
        let [x, y, z] = self.position;
        Vector3::new(x, y, z)
    }

    fn change(self) -> io::Result<Vec<u8>> {
        encode(&CChangeDimension {
            dimension_id: VarInt(self.dimension),
            position: self.position(),
            respawn: false,
            loading_screen_id: None,
        })
    }

    fn arrive(self) -> io::Result<Vec<Vec<u8>>> {
        let mut packets = vec![
            encode(&CSetPlayerGameType {
                player_game_type: self.mode,
            })?,
            encode(&CSetDifficulty {
                difficulty: VarUInt(self.difficulty),
            })?,
            encode(&CSetSpawnPosition {
                spawn_position_type: SpawnPositionType::WorldRespawn,
                block_position: self.spawn,
                dimension_type: VarInt(self.dimension),
                spawn_block_pos: self.spawn,
            })?,
            encode(&CMovePlayer::new(
                VarULong(self.entity),
                self.position(),
                self.pitch,
                self.yaw,
                self.yaw,
                CMovePlayer::MODE_TELEPORT,
                false,
                VarULong(0),
                0,
                0,
                VarULong(0),
            ))?,
        ];
        if self.mode == GameType::Spectator {
            packets.push(limbo::flight(self.entity)?);
        }
        for (event, intensity) in [(START_RAIN, self.rain), (START_THUNDER, self.thunder)] {
            if intensity > 0.0 {
                packets.push(weather(event, intensity)?);
            }
        }
        Ok(packets)
    }
}

/// Read the portion of a backend's StartGame needed to move the existing client.
/// Pumpkin uses one number as both the local actor's unique ID and its runtime ID.
pub fn start(packet: &[u8]) -> io::Result<Option<Spawn>> {
    let (CStartGame::PACKET_ID, mut data) = split(packet)? else {
        return Ok(None);
    };
    let unique = VarLong::read(&mut data)?.0;
    let entity = VarULong::read(&mut data)?.0;
    if unique as u64 != entity {
        return Err(invalid());
    }
    let mode = match VarInt::read(&mut data)?.0 {
        0 => GameType::Survival,
        1 => GameType::Creative,
        2 => GameType::Adventure,
        6 => GameType::Spectator,
        _ => return Err(invalid()),
    };
    let position = <[f32; 3]>::read(&mut data)?;
    let pitch = f32::read(&mut data)?;
    let yaw = f32::read(&mut data)?;
    let _seed = u64::read(&mut data)?;
    let _biome_type = i16::read(&mut data)?;
    let _biome_name = <&str>::read_slice(&mut data)?;
    let dimension = VarInt::read(&mut data)?.0;
    let _generator = VarInt::read(&mut data)?;
    let _world_mode = VarInt::read(&mut data)?;
    let _hardcore = bool::read(&mut data)?;
    let difficulty = VarInt::read(&mut data)?.0 as u32;
    let spawn = BlockPos::read(&mut data)?;
    let _achievements = bool::read(&mut data)?;
    let _editor = VarInt::read(&mut data)?;
    let _flags = <[u8; 3]>::read(&mut data)?;
    let _day_cycle = VarInt::read(&mut data)?;
    let _education_offer = VarUInt::read(&mut data)?;
    let _education_enabled = bool::read(&mut data)?;
    let _education_product = <&str>::read_slice(&mut data)?;
    let rain = f32::read(&mut data)?;
    let thunder = f32::read(&mut data)?;
    if !(0..=2).contains(&dimension)
        || difficulty > 3
        || !position
            .into_iter()
            .chain([pitch, yaw, rain, thunder])
            .all(f32::is_finite)
    {
        return Err(invalid());
    }
    Ok(Some(Spawn {
        entity,
        dimension,
        position,
        pitch,
        yaw,
        mode,
        difficulty,
        spawn,
        rain,
        thunder,
    }))
}

/// Drop these packets on a compatible move. The client already has their data
/// from the first join. Crafting and creative content remain world-specific.
pub fn initial_only(packet: &[u8]) -> io::Result<bool> {
    Ok(matches!(
        split(packet)?.0,
        CJigsawStructureData::PACKET_ID
            | CVoxelShapes::PACKET_ID
            | CStartGame::PACKET_ID
            | CCreakingPropertySchema::PACKET_ID
            | CBiomeDefinitionList::PACKET_ID
            | CItemRegistry::PACKET_ID
            | 119
    ))
}

/// What one client can see. No chunks, skins or actor payloads are retained.
#[derive(Default)]
pub struct World {
    spawn: Option<Spawn>,
    destination: Option<Spawn>,
    actors: BTreeSet<i64>,
    players: BTreeSet<Uuid>,
    bars: BTreeSet<i64>,
    objectives: BTreeSet<String>,
    windows: BTreeMap<u8, u8>,
    effects: BTreeSet<i32>,
    camera_used: bool,
}

impl World {
    /// The initial spawn, updated on dimension changes.
    pub fn spawn(&self) -> Option<Spawn> {
        self.spawn
    }

    /// Observe outbound game packets in client delivery order, including the
    /// first StartGame. Never feed uncommitted packets from a proposed server.
    pub fn observe(&mut self, packet: &[u8]) -> io::Result<()> {
        let (id, mut data) = split(packet)?;
        match id {
            // Only the edge can choose a public destination. A game server
            // must never redirect a client away from this listener.
            CTransfer::PACKET_ID => return Err(invalid()),
            // A fade can outlive a camera cut or even be the only scene cue.
            camera::INSTRUCTION => self.camera_used = true,
            CStartGame::PACKET_ID => {
                if self.spawn.is_some() {
                    return Err(invalid());
                }
                self.spawn = start(packet)?;
            }
            CChangeDimension::PACKET_ID => {
                let dimension = VarInt::read(&mut data)?.0;
                let position = <[f32; 3]>::read(&mut data)?;
                let spawn = self.spawn.as_mut().ok_or_else(invalid)?;
                spawn.dimension = dimension;
                spawn.position = position;
            }
            CAddActor::PACKET_ID | CAddItemActor::PACKET_ID => {
                self.actors.insert(VarLong::read(&mut data)?.0);
            }
            CAddPlayer::PACKET_ID => {
                let _uuid = Uuid::read(&mut data)?;
                let _name = <&str>::read_slice(&mut data)?;
                self.actors.insert(VarULong::read(&mut data)?.0 as i64);
            }
            // A pickup animation may take only part of a stack. Keep the
            // actor until the tracker explicitly removes its unique ID.
            CRemoveActor::PACKET_ID => {
                self.actors.remove(&VarLong::read(&mut data)?.0);
            }
            CPlayerList::PACKET_ID => self.observe_list(data)?,
            CBossEvent::PACKET_ID => {
                let boss = VarLong::read(&mut data)?.0;
                match u8::read(&mut data)? {
                    BOSS_EVENT_SHOW => {
                        self.bars.insert(boss);
                    }
                    BOSS_EVENT_HIDE => {
                        self.bars.remove(&boss);
                    }
                    _ => {}
                }
            }
            CSetDisplayObjective::PACKET_ID => {
                let _slot = <&str>::read_slice(&mut data)?;
                let name = <&str>::read_slice(&mut data)?;
                if name.len() > 256 {
                    return Err(invalid());
                }
                if !name.is_empty() {
                    self.objectives.insert(name.to_owned());
                }
            }
            CRemoveObjective::PACKET_ID => {
                self.objectives.remove(<&str>::read_slice(&mut data)?);
            }
            CContainerOpen::PACKET_ID => {
                self.windows
                    .insert(u8::read(&mut data)?, u8::read(&mut data)?);
            }
            SContainerClose::PACKET_ID => {
                self.windows.remove(&u8::read(&mut data)?);
            }
            CMobEffect::PACKET_ID => {
                let target = VarULong::read(&mut data)?.0;
                let event = u8::read(&mut data)?;
                let effect = VarInt::read(&mut data)?.0;
                if self.spawn.is_some_and(|spawn| spawn.entity == target) {
                    if event == CMobEffect::EVENT_REMOVE {
                        self.effects.remove(&effect);
                    } else {
                        self.effects.insert(effect);
                    }
                }
            }
            _ => return Ok(()),
        }
        // A buggy backend must not grow the per-connection cleanup list forever.
        if self.actors.len() > 16_384
            || self.bars.len() + self.effects.len() + self.objectives.len() > 512
        {
            return Err(invalid());
        }
        Ok(())
    }

    fn observe_list(&mut self, mut data: &[u8]) -> io::Result<()> {
        let count = VarUInt::read(&mut data)?.0;
        for _ in 0..count {
            let (action, uuid) = CPlayerList::read_entry_key(&mut data).ok_or_else(invalid)?;
            if action == CPlayerList::ACTION_ADD {
                self.players.insert(uuid);
                if self.players.len() > 4096 {
                    return Err(invalid());
                }
            } else {
                self.players.remove(&uuid);
            }
        }
        Ok(())
    }

    /// Commit a prepared destination. Only call this once the destination has
    /// accepted the player. A refusal before this point leaves the world intact.
    pub fn leave(&mut self, destination: Spawn) -> io::Result<Vec<Vec<u8>>> {
        let source = self.spawn.ok_or_else(invalid)?;
        if self.switching() || source.entity != destination.entity {
            return Err(invalid());
        }
        let mut packets = self.cleanup(source.entity)?;
        // Bedrock will not unload a dimension in response to its own number.
        // Visit a different, empty dimension first and require both replies.
        let first = if destination.dimension == source.dimension {
            Spawn {
                dimension: i32::from(source.dimension == 0),
                ..limbo_spawn(source.entity)
            }
        } else {
            destination
        };
        packets.push(first.change()?);
        *self = Self {
            spawn: Some(first),
            destination: Some(destination),
            ..Self::default()
        };
        Ok(packets)
    }

    /// While this is true, hold destination packets and discard old player input.
    pub fn switching(&self) -> bool {
        self.destination.is_some()
    }

    /// Advance the transition on the local player's dimension acknowledgement.
    /// Once the last reply arrives, restore position, game mode and weather
    /// before releasing the destination's terrain and actors.
    pub fn acknowledge(&mut self, packet: &[u8]) -> io::Result<Vec<Vec<u8>>> {
        let Some(destination) = self.destination else {
            return Ok(Vec::new());
        };
        let (SPlayerAction::PACKET_ID, mut data) = split(packet)? else {
            return Ok(Vec::new());
        };
        let action = SPlayerAction::read(&mut data)?;
        if !data.is_empty()
            || !matches!(action.action, PlayerActionType::ChangeDimensionAck)
            || action.player_runtime_id.0 != destination.entity
        {
            return Ok(Vec::new());
        }
        if self
            .spawn
            .is_some_and(|s| s.dimension != destination.dimension)
        {
            self.spawn = Some(destination);
            return Ok(vec![destination.change()?]);
        }
        self.destination = None;
        destination.arrive()
    }

    fn cleanup(&self, entity: u64) -> io::Result<Vec<Vec<u8>>> {
        let mut packets = Vec::new();
        for (&container_id, &container_type) in &self.windows {
            packets.push(encode(&SContainerClose {
                container_id,
                container_type,
                server_initiated_close: true,
            })?);
        }
        // ClientboundCloseForm has no payload and empties the entire form stack.
        let mut close_forms = Vec::new();
        VarUInt(310).write(&mut close_forms)?;
        packets.push(close_forms);
        // The old server may have gone away before it could stop its music.
        packets.push(audio::stop(None)?);
        if self.camera_used {
            packets.push(camera::fade([0; 3])?);
            packets.push(camera::clear()?);
        }
        for (id, name, size) in [
            (59, ContainerName::Cursor, 1),
            (0, ContainerName::Inventory, 36),
            (120, ContainerName::Armor, 4),
            (119, ContainerName::Offhand, 1),
        ] {
            packets.push(encode(&CInventoryContent {
                container_id: VarUInt(id),
                slots: vec![NetworkItemStackDescriptor::default(); size],
                full_container_name: FullContainerName {
                    container_name: name,
                    dynamic_id: None,
                },
                storage_item: NetworkItemStackDescriptor::default(),
            })?);
        }
        for &bar in &self.bars {
            packets.push(encode(&CBossEvent::hide(VarLong(bar)))?);
        }
        for objective in &self.objectives {
            packets.push(encode(&CRemoveObjective {
                objective_name: objective.clone(),
            })?);
        }
        for title in [TitleType::Clear, TitleType::Reset, TitleType::Actionbar] {
            packets.push(encode(&CSetTitle::new(title, String::new(), 0, 0, 0))?);
        }
        for &effect in &self.effects {
            packets.push(encode(&CMobEffect {
                target_runtime_id: VarULong(entity),
                event_id: CMobEffect::EVENT_REMOVE,
                effect_id: VarInt(effect),
                effect_amplifier: VarInt(0),
                show_particles: false,
                effect_duration_ticks: VarInt(0),
                tick: VarULong(0),
                ambient: false,
            })?);
        }
        for &actor in &self.actors {
            if actor != entity as i64 {
                packets.push(encode(&CRemoveActor::new(VarLong(actor)))?);
            }
        }
        if !self.players.is_empty() {
            // The remove variant carries only UUIDs. Avoid allocating dummy skins.
            let mut list = Vec::new();
            VarUInt(CPlayerList::PACKET_ID as u32).write(&mut list)?;
            VarUInt(self.players.len() as u32).write(&mut list)?;
            for uuid in &self.players {
                VarUInt(0).write(&mut list)?;
                CPlayerList::ACTION_REMOVE.write(&mut list)?;
                uuid.write(&mut list)?;
            }
            packets.push(list);
        }
        packets.push(weather(STOP_RAIN, 0.0)?);
        packets.push(weather(STOP_THUNDER, 0.0)?);
        packets.push(encode(&CSetTime::new(0))?);
        Ok(packets)
    }
}

const START_RAIN: i32 = 3001;
const START_THUNDER: i32 = 3002;
const STOP_RAIN: i32 = 3003;
const STOP_THUNDER: i32 = 3004;

fn weather(event: i32, intensity: f32) -> io::Result<Vec<u8>> {
    encode(&CLevelEvent {
        event_id: VarInt(event),
        position: Vector3::default(),
        data: VarInt((intensity.clamp(0.0, 1.0) * 65535.0) as i32),
    })
}

#[cfg(test)]
mod tests;
