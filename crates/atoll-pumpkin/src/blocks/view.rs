//! Per-viewer block states for every outgoing terrain form. The writer runs
//! this hook just before framing, so the sidecar is at least as new as the
//! physical state in the packet and the last packet per cell is always right.

use std::sync::Arc;

use atoll_content::{BlockChunk, BlockView, LocalBlockPos};
use atoll_types::PlayerId;
use atoll_wire::blocks::{
    self as wire, BLOCK_UPDATE, ChunkColumn, LEVEL_CHUNK_WITH_LIGHT, SECTION_BLOCKS_UPDATE,
};
use pumpkin_core::{
    entity::player::Player,
    plugin::{BoxFuture, EventPriority, EventRwHandler, server::packet::PacketSentEvent},
    server::Server,
};
use pumpkin_data::{Block, BlockStateId};

use super::BlockRuntime;

pub(super) fn register(server: &Server, runtime: &Arc<BlockRuntime>) {
    server
        .plugin_manager
        .register_blocking::<PacketSentEvent, _>(
            Arc::new(Viewer(Arc::clone(runtime))),
            EventPriority::Lowest,
            None,
        );
}

struct Viewer(Arc<BlockRuntime>);

fn is_air(state: u16) -> bool {
    BlockStateId::new(state).is_some_and(|id| Block::from_state_id(id).is_air())
}

impl BlockRuntime {
    /// Whether the viewer has applied the release that carries the models.
    fn pack_applied(&self, server: &Server, player: &Player) -> bool {
        match crate::packs::current(server, PlayerId(player.gameprofile.id)) {
            Some(gate) => self
                .content
                .release
                .is_some_and(|release| gate.base_usable(release)),
            None => self.content.direct_pack,
        }
    }

    /// The single substitution for one cell, from the physical state.
    pub(super) fn encode(
        &self,
        chunk: Option<&BlockChunk>,
        local: LocalBlockPos,
        physical: u16,
        pack: bool,
    ) -> u16 {
        let actual = self.from_engine.get(&physical).copied();
        let empty = BlockChunk::default();
        let view = chunk
            .unwrap_or(&empty)
            .encode(local, actual, self.registry(), pack);
        match view {
            Ok(BlockView::Carrier(carrier)) => self
                .engine_state(carrier)
                .map_or(physical, BlockStateId::as_u16),
            Ok(BlockView::Fallback(fallback)) => {
                Self::fallback_state(fallback).map_or(physical, BlockStateId::as_u16)
            }
            // A cell without a fallback keeps its collision-equal carrier.
            // A stale pair is forwarded until the next committed update.
            Ok(BlockView::Unchanged | BlockView::Unavailable) | Err(_) => physical,
        }
    }

    fn rewrite_updates(&self, updates: &mut [([i32; 3], u16)], pack: bool) -> bool {
        let chunks = self.chunks();
        let mut changed = false;
        for (position, state) in updates.iter_mut() {
            let [x, y, z] = *position;
            let Some(local) = LocalBlockPos::new(x.rem_euclid(16) as u8, y, z.rem_euclid(16) as u8)
            else {
                continue;
            };
            let chunk = chunks.get(&(x.div_euclid(16), z.div_euclid(16)));
            let encoded = self.encode(chunk, local, *state, pack);
            changed |= encoded != *state;
            *state = encoded;
        }
        changed
    }

    fn rewrite_chunk(&self, column: &mut ChunkColumn, pack: bool) -> bool {
        let chunks = self.chunks();
        let chunk = chunks.get(&(column.x, column.z));
        let owned = chunk.is_some_and(|c| c.iter().next().is_some());
        if !owned && !(pack && !self.from_engine.is_empty()) {
            return false;
        }
        let mut changed = false;
        for (index, section) in column.sections.iter_mut().enumerate() {
            let relevant = section
                .palette()
                .iter()
                .any(|state| self.from_engine.contains_key(state));
            if !relevant {
                continue;
            }
            let base = self.min_y + 16 * index as i32;
            for y in 0..16 {
                for z in 0..16 {
                    for x in 0..16 {
                        let physical = section.get(x, y, z);
                        if !self.from_engine.contains_key(&physical) {
                            continue;
                        }
                        let Some(local) = LocalBlockPos::new(x as u8, base + y as i32, z as u8)
                        else {
                            continue;
                        };
                        let encoded = self.encode(chunk, local, physical, pack);
                        if encoded != physical {
                            section.set(x, y, z, encoded, is_air);
                            changed = true;
                        }
                    }
                }
            }
        }
        changed
    }

    /// Replacement payload for one outgoing packet, or `None` to keep it.
    fn view(&self, server: &Server, player: &Player, id: i32, payload: &[u8]) -> Option<Vec<u8>> {
        if !matches!(
            id,
            BLOCK_UPDATE | SECTION_BLOCKS_UPDATE | LEVEL_CHUNK_WITH_LIGHT
        ) {
            return None;
        }
        if !self.is_world(&player.world()) {
            return None;
        }
        let pack = self.pack_applied(server, player);
        match id {
            BLOCK_UPDATE => {
                let (position, state) = wire::decode_block_update(payload).ok()?;
                let mut updates = [(position, state)];
                self.rewrite_updates(&mut updates, pack)
                    .then(|| wire::encode_block_update(position, updates[0].1).ok())?
            }
            SECTION_BLOCKS_UPDATE => {
                let mut updates = wire::decode_section_update(payload).ok()?;
                self.rewrite_updates(&mut updates, pack)
                    .then(|| wire::encode_section_update(&updates).ok())?
            }
            _ => {
                let mut column = ChunkColumn::decode(payload).ok()?;
                self.rewrite_chunk(&mut column, pack)
                    .then(|| column.encode().ok())?
            }
        }
    }
}

impl EventRwHandler<PacketSentEvent> for Viewer {
    fn handle<'a>(
        &'a self,
        server: &'a Arc<Server>,
        event: &'a mut PacketSentEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if let Some(payload) =
                self.0
                    .view(server, &event.player, event.packet_id, &event.payload)
            {
                event.payload = payload.into();
            }
        })
    }
}
