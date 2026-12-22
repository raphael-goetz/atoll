use super::{
    Change, Changes, Conflict, EditError, MAX_EDIT_BLOCKS, Mask, Omitted, Operation, Selection,
    States, View, mix,
};

/// The state of an open world: its branch head and the number of edits
/// committed since the head was opened.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Revision {
    /// Digest of the branch head.
    pub head: String,
    /// Raised by every committed edit, undo and redo.
    pub counter: u64,
}

impl Revision {
    fn salt(&self) -> u64 {
        self.head
            .bytes()
            .fold(mix(self.counter), |hash, byte| mix(hash ^ u64::from(byte)))
    }
}

/// What the world does about the changed blocks.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum PhysicsPolicy {
    /// Show the blocks exactly as planned. Neighbors are not updated.
    #[default]
    Quiet,
    /// Update neighbors as if each block were placed by hand. Not available
    /// yet: [`Plan::check`] refuses it. Writes would change blocks of the same
    /// edit after they were recorded.
    Neighbors,
}

/// What an edit may use. A host can lower the defaults, never raise the
/// number of blocks above [`MAX_EDIT_BLOCKS`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Limits {
    /// Blocks in the affected volume.
    pub blocks: u64,
    /// Chunks held loaded at the same time.
    pub chunks: u64,
    /// Bytes for the changes and clipboards.
    pub memory: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            blocks: MAX_EDIT_BLOCKS,
            chunks: 1024,
            memory: 512 * 1024 * 1024,
        }
    }
}

impl Limits {
    /// The stricter value of each limit.
    #[must_use]
    pub fn lowered(self, by: Self) -> Self {
        Self {
            blocks: self.blocks.min(by.blocks).min(MAX_EDIT_BLOCKS),
            chunks: self.chunks.min(by.chunks),
            memory: self.memory.min(by.memory),
        }
    }
}

/// Where the world ends.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Bounds {
    /// Lowest block layer.
    pub min_y: i32,
    /// Highest block layer, included.
    pub max_y: i32,
    /// Largest distance from the center on X and Z.
    pub horizontal: u32,
}

impl Default for Bounds {
    fn default() -> Self {
        Self {
            min_y: -64,
            max_y: 319,
            horizontal: 29_999_984,
        }
    }
}

impl Bounds {
    fn hold(&self, area: &Selection) -> bool {
        area.min()[1] >= self.min_y
            && area.max()[1] <= self.max_y
            && [area.min(), area.max()].into_iter().all(|[x, _, z]| {
                x.unsigned_abs() <= self.horizontal && z.unsigned_abs() <= self.horizontal
            })
    }
}

/// An edit that has not happened. It holds everything that decides the
/// result, so that a preview and the edit itself agree.
#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    /// State of the world the plan was made for.
    pub base: Revision,
    /// Selected blocks.
    pub selection: Selection,
    /// Blocks that may change.
    pub mask: Mask,
    /// What to do, with its pattern or clipboard.
    pub operation: Operation,
    /// Seed of random patterns.
    pub seed: u64,
    /// Effect on neighbors.
    pub physics: PhysicsPolicy,
    /// The builder's own limits, on top of the host's.
    pub limits: Limits,
}

/// What a plan would do.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Preview {
    /// Affected volume. Masked blocks count.
    pub area: Selection,
    /// Blocks that change.
    pub blocks: u64,
    /// Displays added or removed.
    pub displays: u64,
    /// Chunks in the affected volume.
    pub chunks: Vec<[i32; 2]>,
    /// Region files in the affected volume.
    pub regions: Vec<[i32; 2]>,
    /// Estimated peak memory in bytes.
    pub memory: u64,
    /// Displays in the volume that the edit leaves alone, because they carry
    /// or ride something.
    pub left: Vec<Conflict>,
    /// What the pasted clipboard lacks of its source.
    pub omitted: Omitted,
}

/// A plan with its checks passed and its changes computed.
#[derive(Clone, Debug, PartialEq)]
pub struct Prepared {
    pub(crate) base: Revision,
    pub(crate) physics: PhysicsPolicy,
    pub(crate) preview: Preview,
    pub(crate) changes: Changes,
}

impl Prepared {
    /// What the edit will do.
    pub fn preview(&self) -> &Preview {
        &self.preview
    }

    /// The exact changes, in the order they are written.
    pub fn changes(&self) -> &Changes {
        &self.changes
    }

    /// State of the world the changes were computed for.
    pub fn base(&self) -> &Revision {
        &self.base
    }

    /// Effect on neighbors.
    pub fn physics(&self) -> PhysicsPolicy {
        self.physics
    }
}

impl Plan {
    /// Everything that can be checked without reading a block. Returns the
    /// affected volume, whose chunks the caller may then load.
    ///
    /// `permitted` answers for a whole volume. It is asked once, for every
    /// block that can change, including neighbors where physics reaches them.
    pub fn check(
        &self,
        current: &Revision,
        host: Limits,
        bounds: Bounds,
        permitted: impl FnOnce(&Selection) -> bool,
    ) -> Result<Selection, EditError> {
        if self.base != *current {
            return Err(EditError::Stale);
        }
        if self.physics == PhysicsPolicy::Neighbors {
            return Err(EditError::NeighborsUnavailable);
        }
        self.mask.check()?;
        let limits = self.limits.lowered(host);
        let area = self.operation.area(&self.selection)?;
        if !bounds.hold(&area) {
            return Err(EditError::OutOfWorld);
        }
        if area.volume() > limits.blocks {
            return Err(EditError::TooManyBlocks {
                limit: limits.blocks,
            });
        }
        let chunks = area.chunk_count();
        if chunks > limits.chunks {
            return Err(EditError::TooManyChunks {
                chunks,
                limit: limits.chunks,
            });
        }
        if self.estimate(&area) > limits.memory {
            return Err(EditError::TooMuchMemory {
                limit: limits.memory,
            });
        }
        let reached = match self.physics {
            PhysicsPolicy::Quiet => area,
            PhysicsPolicy::Neighbors => area.grown(1),
        };
        if !permitted(&reached) {
            return Err(EditError::Forbidden);
        }
        Ok(area)
    }

    /// Memory if every block changes, without block entities. These are
    /// counted while the changes are computed.
    fn estimate(&self, area: &Selection) -> u64 {
        area.volume()
            .saturating_mul(size_of::<Change>() as u64)
            .saturating_add(self.operation.bytes())
    }

    /// Check the plan, then compute its changes. Nothing is written. Runs for
    /// a while on a large volume: call it from a blocking worker.
    pub fn prepare(
        &self,
        view: &dyn View,
        states: &dyn States,
        current: &Revision,
        host: Limits,
        bounds: Bounds,
        permitted: impl FnOnce(&Selection) -> bool,
    ) -> Result<Prepared, EditError> {
        let area = self.check(current, host, bounds, permitted)?;
        let limits = self.limits.lowered(host);
        let own = self.operation.bytes();
        let ready = self.operation.ready(states, &self.selection)?;
        let (changes, left) = ready.changes(
            view,
            states,
            &self.mask,
            self.seed,
            self.base.salt(),
            limits.memory.saturating_sub(own),
        )?;
        let held: u64 = changes
            .blocks
            .iter()
            .map(|c| size_of::<Change>() as u64 + c.old.bytes() + c.new.bytes())
            .chain(changes.displays.iter().map(super::DisplayChange::bytes))
            .sum();
        Ok(Prepared {
            base: self.base.clone(),
            physics: self.physics,
            preview: Preview {
                area,
                blocks: changes.blocks.len() as u64,
                displays: changes.displays.len() as u64,
                chunks: area.chunks().collect(),
                regions: area.regions().collect(),
                memory: held + own,
                left,
                omitted: self.operation.omitted(),
            },
            changes,
        })
    }
}
