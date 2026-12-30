//! A protected arena can still change under a guest's feet. Capture the
//! first state at the actual write, including both halves of a door used by
//! hand. The guard runs inside a chunk write, so release its lock before
//! calling the engine.

use super::{Arc, BlockFlags, BlockPos, BlockStateId, HashMap, Mutex, World, lock};
use pumpkin_core::world::BlockWriteGuard;

const MAX_CHANGES: usize = 512;

#[derive(Default)]
struct Changes {
    protected: bool,
    originals: HashMap<BlockPos, BlockStateId>,
    pending: HashMap<BlockPos, BlockStateId>,
}

#[derive(Default)]
pub(super) struct RoundBlocks(Mutex<Changes>);

impl BlockWriteGuard for RoundBlocks {
    fn permit(&self, pos: &BlockPos, old: BlockStateId, new: BlockStateId) -> bool {
        let mut changes = lock(&self.0);
        let pending = changes.pending.remove(pos);
        if pending == Some(new) || !changes.protected {
            return true;
        }
        if let Some(&original) = changes.originals.get(pos) {
            if new == original {
                changes.originals.remove(pos);
            }
        } else {
            // Refuse the edit before it can leave an unrepairable map.
            if changes.originals.len() + changes.pending.len() >= MAX_CHANGES {
                return false;
            }
            changes.originals.insert(*pos, pending.unwrap_or(old));
        }
        true
    }
}

impl RoundBlocks {
    pub(super) fn protect(self: &Arc<Self>, world: &World, protected: bool) {
        if protected {
            world.block_guard.get_or_init(|| self.clone());
        }
        lock(&self.0).protected = protected;
    }

    pub(super) fn restore(&self, world: &Arc<World>) {
        {
            let mut changes = lock(&self.0);
            changes.protected = false;
            let originals = std::mem::take(&mut changes.originals);
            changes.pending.extend(originals);
        }
        self.retry(world);
    }

    pub(super) fn retry(&self, world: &Arc<World>) {
        // A map without dynamic light can unload a changed chunk. Leave its
        // cells pending until it returns, without causing a load. Use the
        // exact saved shapes, so one door half cannot change the other.
        let pending = {
            let changes = lock(&self.0);
            if changes.pending.is_empty() {
                return;
            }
            changes.pending.clone()
        };
        let flags = BlockFlags::NOTIFY_LISTENERS
            | BlockFlags::UPDATE_KNOWN_SHAPE
            | BlockFlags::SKIP_BLOCK_ADDED_CALLBACK;
        for (pos, original) in pending {
            let _ = world.set_block_state_if(&pos, original, flags, |current| {
                let mut changes = lock(&self.0);
                if current == original {
                    changes.pending.remove(&pos);
                    return false;
                }
                changes.pending.get(&pos) == Some(&original)
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pumpkin_data::Block;

    #[test]
    fn a_full_journal_still_accepts_restoration_and_reuses_the_cell() {
        let journal = RoundBlocks::default();
        lock(&journal.0).protected = true;
        let air = BlockStateId::AIR;
        let stone = Block::STONE.default_state.id;
        for x in 0..MAX_CHANGES as i32 {
            assert!(journal.permit(&BlockPos::new(x, 64, 0), air, stone));
        }
        let next = BlockPos::new(-1, 64, 0);
        assert!(!journal.permit(&next, air, stone));
        assert!(journal.permit(&BlockPos::new(0, 64, 0), stone, air));
        assert!(journal.permit(&next, air, stone));
    }
}
