//! A vanilla state is not an identity. Require a live, matching record
//! before presenting a custom state in either a chunk or a later correction.
use atoll_content::{BlockChunk, LocalBlockPos, block_state_token};
use atoll_wire::bedrock::world::resources::Registry;
use pumpkin_core::{net::bedrock::BedrockClient, world::BedrockBlockView};
use pumpkin_data::{BlockState, BlockStateId};
use pumpkin_util::math::position::BlockPos;

use super::{BlockRuntime, split};

impl BlockRuntime {
    fn bedrock_cell(
        &self,
        registry: Option<&Registry>,
        chunk: &BlockChunk,
        local: LocalBlockPos,
    ) -> Option<(BlockStateId, u32)> {
        let stored = chunk.get(local)?;
        let block = chunk.active(local, self.registry())?;
        let expected = self.engine_state(stored.carrier)?;
        let custom = registry.and_then(|table| {
            let properties = stored
                .logical
                .properties
                .iter()
                .map(|(key, value)| {
                    (
                        format!("atoll:{}", block_state_token(key)),
                        block_state_token(value),
                    )
                })
                .collect();
            table.state(&stored.logical.id.to_string(), &properties)
        });
        let network = custom.or_else(|| {
            let fallback = Self::fallback_state(block.block.fallback?)?;
            Some(BlockState::to_be_network_id(fallback))
        })?;
        Some((expected, network))
    }
}

impl BedrockBlockView for BlockRuntime {
    fn hardness(&self, position: &BlockPos, state: BlockStateId) -> Option<f32> {
        let (key, local) = split(position)?;
        let chunks = self.chunks();
        let chunk = chunks.get(&key)?;
        if self.engine_state(chunk.get(local)?.carrier)? != state {
            return None;
        }
        Some(chunk.active(local, self.registry())?.block.hardness)
    }

    fn block(
        &self,
        client: &BedrockClient,
        position: &BlockPos,
        state: BlockStateId,
    ) -> Option<u32> {
        if !self.from_engine.contains_key(&state.as_u16()) {
            return None;
        }
        let (key, local) = split(position)?;
        let registry = crate::bedrock_resources::registry(client, self.release());
        let chunks = self.chunks();
        let (expected, network) = self.bedrock_cell(registry, chunks.get(&key)?, local)?;
        (expected == state).then_some(network)
    }

    fn chunk(&self, client: &BedrockClient, x: i32, z: i32) -> Vec<(BlockPos, BlockStateId, u32)> {
        let registry = crate::bedrock_resources::registry(client, self.release());
        let chunks = self.chunks();
        let Some(chunk) = chunks.get(&(x, z)) else {
            return Vec::new();
        };
        chunk
            .iter()
            .filter_map(|(local, _)| {
                let (expected, id) = self.bedrock_cell(registry, chunk, local)?;
                let (lx, y, lz) = local.coordinates();
                let position = BlockPos::new(x * 16 + i32::from(lx), y, z * 16 + i32::from(lz));
                Some((position, expected, id))
            })
            .collect()
    }
}
