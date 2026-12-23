//! The pure part of the build tools: which cells an edit changes, and how to
//! take it back. Nothing here knows the engine, the store or the network. An
//! edit reads the world through [`View`], asks [`States`] about block states
//! and returns [`Changes`] in an order that depends only on its inputs.

mod clipboard;
mod history;
mod mask;
mod operation;
mod pattern;
mod plan;
mod record;
mod schematic;
mod selection;
mod transform;

#[cfg(test)]
pub(crate) mod grid;
#[cfg(test)]
mod tests;

use std::sync::Arc;

use uuid::Uuid;

pub use clipboard::{Clipboard, Omitted, copy};
pub use history::{Conflict, Inverse, invert, redo, rollback, undo};
pub use mask::Mask;
pub use operation::Operation;
pub use pattern::Pattern;
pub use plan::{Bounds, Limits, PhysicsPolicy, Plan, Prepared, Preview, Revision};
pub use record::{Batch, MAX_BATCH_BYTES, MAX_BATCH_CHANGES, batches};
pub use schematic::{
    Exported, Name, Resolve, Translate, clipboard_from_schematic, schematic_from_clipboard,
};
pub use selection::Selection;
pub use transform::Transform;

/// The largest edit, clipboard and schematic, in blocks.
pub const MAX_EDIT_BLOCKS: u64 = 2_097_152;

/// The state ID of ordinary air.
pub const AIR: u16 = 0;

/// Absolute block coordinates, ordered X, Y, Z.
pub type Pos = [i32; 3];

/// Why an edit was refused. No variant follows a write.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum EditError {
    /// The world changed since the plan was made.
    #[error("the plan was made for an older state of the world")]
    Stale,
    /// The builder may not edit everything the plan touches.
    #[error("the edit reaches blocks this builder may not change")]
    Forbidden,
    /// [`PhysicsPolicy::Neighbors`] was asked for.
    #[error("updating the neighbors of an edit is not available yet")]
    NeighborsUnavailable,
    /// The affected volume leaves the world.
    #[error("the edit leaves the world")]
    OutOfWorld,
    /// A chunk of the affected volume is not loaded.
    #[error("the edit reaches a chunk that is not loaded")]
    Unloaded,
    /// More blocks than permitted.
    #[error("the edit covers more than {limit} blocks")]
    TooManyBlocks {
        /// Effective limit.
        limit: u64,
    },
    /// More chunks than permitted.
    #[error("the edit touches {chunks} chunks, the limit is {limit}")]
    TooManyChunks {
        /// Chunks in the affected volume.
        chunks: u64,
        /// Effective limit.
        limit: u64,
    },
    /// More memory than permitted.
    #[error("the edit needs more than {limit} bytes of memory")]
    TooMuchMemory {
        /// Effective limit.
        limit: u64,
    },
    /// A pattern without any weight or an empty clipboard.
    #[error("the pattern selects no block")]
    EmptyPattern,
    /// A mask nested too deeply.
    #[error("the mask is nested too deeply")]
    MaskDepth,
    /// The state is not in the registry.
    #[error("unknown block state {0}")]
    UnknownState(u16),
    /// A palette entry of a schematic is not in the registry.
    #[error("unknown block state {0}")]
    UnknownName(String),
    /// The state, block entity or display cannot be turned or mirrored.
    #[error("this content cannot be turned or mirrored")]
    Orientation,
    /// The block entity data does not fit its block.
    #[error("invalid block entity data")]
    BlockEntity,
    /// A clipboard whose contents do not match its size.
    #[error("invalid clipboard")]
    Clipboard,
    /// The schematic could not be read.
    #[error("invalid schematic: {0}")]
    Schematic(String),
    /// A journal record could not be read.
    #[error("damaged edit record")]
    Record,
}

/// What a cell holds beyond its block state.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Extra {
    /// Block entity NBT in the adapter's canonical form, without a position.
    pub entity: Option<Vec<u8>>,
    /// The custom block that owns the cell, in the adapter's canonical form.
    /// It is written together with the state.
    pub custom: Option<String>,
}

impl Extra {
    fn bytes(&self) -> u64 {
        let entity = self.entity.as_ref().map_or(0, Vec::len);
        let custom = self.custom.as_ref().map_or(0, String::len);
        (entity + custom + size_of::<Self>()) as u64
    }
}

/// One block position's whole content.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Cell {
    /// Block state ID.
    pub state: u16,
    /// Block entity and custom block data. Never `Some` of two `None`s.
    pub extra: Option<Arc<Extra>>,
}

impl Cell {
    /// A block without further data.
    pub const fn plain(state: u16) -> Self {
        Self { state, extra: None }
    }

    /// A block with a block entity.
    pub fn with_entity(state: u16, nbt: Vec<u8>) -> Self {
        Self::new(
            state,
            Extra {
                entity: Some(nbt),
                custom: None,
            },
        )
    }

    /// A block with data, or a plain one if there is none.
    pub fn new(state: u16, extra: Extra) -> Self {
        let empty = extra == Extra::default();
        Self {
            state,
            extra: (!empty).then(|| Arc::new(extra)),
        }
    }

    fn bytes(&self) -> u64 {
        self.extra.as_ref().map_or(0, |extra| extra.bytes())
    }
}

/// A display entity. Orientation is kept apart from the opaque data so that a
/// turn does not have to understand it.
#[derive(Clone, Debug, PartialEq)]
pub struct Display {
    /// Entity UUID. Restoring a display restores its UUID, which is what
    /// keeps a repeated recovery from duplicating it.
    pub id: Uuid,
    /// Absolute position in a world, relative to the minimum corner in a
    /// clipboard.
    pub position: [f64; 3],
    /// Horizontal rotation in degrees.
    pub yaw: f32,
    /// Vertical rotation in degrees.
    pub pitch: f32,
    /// Remaining NBT, without UUID, position and rotation.
    pub data: Arc<[u8]>,
    /// Whether a mirror image needs nothing but another yaw. False for a
    /// display with its own transformation matrix.
    pub mirrors: bool,
    /// Whether it carries or rides another entity. No edit touches or copies
    /// such a display, because the engine cannot mount it again. A record
    /// never holds one.
    pub stacked: bool,
}

/// Whether two records mean the same display in the same place. A world may
/// keep an angle in another range or lose its last bits.
fn same_display(a: &Display, b: &Display) -> bool {
    let same_angle = |a: f32, b: f32| {
        let turn = (a - b).rem_euclid(360.0);
        turn.min(360.0 - turn) < 0.001
    };
    a.id == b.id
        && a.position.map(f64::to_bits) == b.position.map(f64::to_bits)
        && same_angle(a.yaw, b.yaw)
        && same_angle(a.pitch, b.pitch)
        && a.data == b.data
}

/// One block position that an edit changes. `old` and `new` always differ.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Change {
    /// Where.
    pub pos: Pos,
    /// Content the edit found.
    pub old: Cell,
    /// Content the edit leaves.
    pub new: Cell,
}

/// A display that an edit adds or removes.
#[derive(Clone, Debug, PartialEq)]
pub enum DisplayChange {
    /// The display did not exist before.
    Added(Display),
    /// The display existed before.
    Removed(Display),
}

impl DisplayChange {
    /// The display added or removed.
    pub fn display(&self) -> &Display {
        match self {
            Self::Added(display) | Self::Removed(display) => display,
        }
    }

    fn inverse(self) -> Self {
        match self {
            Self::Added(display) => Self::Removed(display),
            Self::Removed(display) => Self::Added(display),
        }
    }

    fn bytes(&self) -> u64 {
        (size_of::<Self>() + self.display().data.len()) as u64
    }
}

/// Everything one edit does. Blocks come chunk by chunk, then by height; each
/// position and each display occurs once.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Changes {
    /// Block changes.
    pub blocks: Vec<Change>,
    /// Display changes, applied after the blocks.
    pub displays: Vec<DisplayChange>,
}

impl Changes {
    /// Whether the edit does nothing.
    pub fn is_empty(&self) -> bool {
        self.blocks.is_empty() && self.displays.is_empty()
    }
}

/// Read access to a world. Implementations must answer without loading.
pub trait View {
    /// The content of a cell, or `None` where nothing is loaded.
    fn cell(&self, pos: Pos) -> Option<Cell>;
    /// Every display whose position lies in the area, in any order.
    fn displays(&self, area: &Selection) -> Vec<Display>;
    /// Whether a cell still holds what a record says. An adapter ignores what
    /// a ticking block entity changes by itself, such as a hopper's cooldown.
    fn same(&self, now: &Cell, recorded: &Cell) -> bool {
        now == recorded
    }
}

/// The block registry, as far as an edit needs it.
pub trait States {
    /// The block a state belongs to, or `None` for an unknown state.
    fn block(&self, state: u16) -> Option<u16>;
    /// The same block turned with its surroundings. `None` if the registry
    /// cannot tell.
    fn oriented(&self, state: u16, transform: Transform) -> Option<u16>;
    /// The form in which the world will give this data back after a write, so
    /// that a later comparison sees no difference. `None` refuses the data.
    ///
    /// Asked for blocks without data too: a chest written without contents
    /// comes back with an empty inventory.
    fn canonical(&self, _state: u16, extra: &Extra) -> Option<Extra> {
        Some(extra.clone())
    }
    /// The same for a display. Its UUID, position and rotation stay.
    fn canonical_display(&self, display: &Display) -> Option<Display> {
        Some(display.clone())
    }
}

/// SplitMix64: a small, well-mixed hash that is the same on every machine.
fn mix(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}
