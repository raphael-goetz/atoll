//! The bytes of one journaled batch. The format is private to Atoll,
//! little-endian and versioned by its first bytes.

use std::sync::Arc;

use atoll_store::BlobId;
use uuid::Uuid;

use super::{Cell, Change, Changes, Display, DisplayChange, EditError, Extra};

/// Block changes in one batch. A batch is one journal record; the tick may
/// spread it over several slices.
pub const MAX_BATCH_CHANGES: usize = 32_768;
/// Bytes of block entities and displays after which a batch is closed. One
/// oversized item can exceed it.
pub const MAX_BATCH_BYTES: u64 = 16 * 1024 * 1024;

const MAGIC: &[u8; 8] = b"ATEDIT\0\x01";

/// A slice of an edit that is journaled and written as a unit.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Batch {
    /// Position in the edit, from zero.
    pub number: u32,
    /// Old and new content.
    pub changes: Changes,
}

/// Cut an edit into batches. Displays follow the last block.
pub fn batches(changes: Changes) -> Vec<Batch> {
    let mut out: Vec<Batch> = Vec::new();
    let mut open = Changes::default();
    let mut bytes = 0;
    let mut close = |open: &mut Changes, bytes: &mut u64| {
        *bytes = 0;
        out.push(Batch {
            number: out.len() as u32,
            changes: std::mem::take(open),
        });
    };
    for change in changes.blocks {
        bytes += change.old.bytes() + change.new.bytes();
        open.blocks.push(change);
        if open.blocks.len() == MAX_BATCH_CHANGES || bytes >= MAX_BATCH_BYTES {
            close(&mut open, &mut bytes);
        }
    }
    for change in changes.displays {
        bytes += change.bytes();
        open.displays.push(change);
        if open.displays.len() == MAX_BATCH_CHANGES || bytes >= MAX_BATCH_BYTES {
            close(&mut open, &mut bytes);
        }
    }
    if !open.is_empty() {
        close(&mut open, &mut bytes);
    }
    out
}

impl Changes {
    /// Bind a reviewed edit to the ordered positions and both sides of each
    /// change. Hash short runs of borrowed records so a plan need not keep a
    /// second copy of the whole edit. Each digest has a fixed width and the
    /// journal encoding distinguishes blocks from displays.
    pub(crate) fn digest(&self) -> BlobId {
        const GROUP: usize = 1024;
        let mut parts = String::new();
        for blocks in self.blocks.chunks(GROUP) {
            let bytes = Batch::encode_parts(0, blocks, &[]);
            parts.push_str(&BlobId::digest(&bytes).to_string());
        }
        for displays in self.displays.chunks(GROUP) {
            let bytes = Batch::encode_parts(0, &[], displays);
            parts.push_str(&BlobId::digest(&bytes).to_string());
        }
        BlobId::digest(parts.as_bytes())
    }
}

impl Batch {
    /// Encode for the journal.
    pub fn encode(&self) -> Vec<u8> {
        Self::encode_parts(self.number, &self.changes.blocks, &self.changes.displays)
    }

    fn encode_parts(number: u32, blocks: &[Change], displays: &[DisplayChange]) -> Vec<u8> {
        let mut out = MAGIC.to_vec();
        out.extend(number.to_le_bytes());
        out.extend((blocks.len() as u32).to_le_bytes());
        for change in blocks {
            out.extend(change.pos.into_iter().flat_map(i32::to_le_bytes));
            cell(&mut out, &change.old);
            cell(&mut out, &change.new);
        }
        out.extend((displays.len() as u32).to_le_bytes());
        for change in displays {
            out.push(match change {
                DisplayChange::Added(_) => 1,
                DisplayChange::Removed(_) => 0,
            });
            let display = change.display();
            out.extend(display.id.as_bytes());
            out.extend(display.position.into_iter().flat_map(f64::to_le_bytes));
            out.extend(display.yaw.to_le_bytes());
            out.extend(display.pitch.to_le_bytes());
            out.push(u8::from(display.mirrors));
            blob(&mut out, &display.data);
        }
        out
    }

    /// Read a journal record. A damaged one is an error, never a partial
    /// batch: a rollback with holes would look like a success.
    pub fn decode(bytes: &[u8]) -> Result<Self, EditError> {
        let mut input = Input(bytes);
        if input.array::<8>()? != *MAGIC {
            return Err(EditError::Record);
        }
        let number = input.number()?;
        let mut changes = Changes::default();
        for _ in 0..input.number()? {
            changes.blocks.push(Change {
                pos: [input.signed()?, input.signed()?, input.signed()?],
                old: input.cell()?,
                new: input.cell()?,
            });
        }
        for _ in 0..input.number()? {
            let added = input.flag()?;
            let display = Display {
                id: Uuid::from_bytes(input.array()?),
                position: [input.double()?, input.double()?, input.double()?],
                yaw: f32::from_le_bytes(input.array()?),
                pitch: f32::from_le_bytes(input.array()?),
                mirrors: input.flag()?,
                data: Arc::from(input.blob()?),
                stacked: false,
            };
            changes.displays.push(if added {
                DisplayChange::Added(display)
            } else {
                DisplayChange::Removed(display)
            });
        }
        if !input.0.is_empty() {
            return Err(EditError::Record);
        }
        Ok(Self { number, changes })
    }
}

fn blob(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend((bytes.len() as u32).to_le_bytes());
    out.extend(bytes);
}

fn cell(out: &mut Vec<u8>, cell: &Cell) {
    out.extend(cell.state.to_le_bytes());
    let extra = cell.extra.as_deref();
    let entity = extra.and_then(|e| e.entity.as_deref());
    let custom = extra.and_then(|e| e.custom.as_deref());
    out.push(u8::from(entity.is_some()) | (u8::from(custom.is_some()) << 1));
    if let Some(entity) = entity {
        blob(out, entity);
    }
    if let Some(custom) = custom {
        blob(out, custom.as_bytes());
    }
}

/// Lengths are never trusted for an allocation: a vector only grows by what
/// was read.
struct Input<'a>(&'a [u8]);

impl<'a> Input<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], EditError> {
        let (head, rest) = self.0.split_at_checked(n).ok_or(EditError::Record)?;
        self.0 = rest;
        Ok(head)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], EditError> {
        self.take(N)?.try_into().map_err(|_| EditError::Record)
    }

    fn number(&mut self) -> Result<u32, EditError> {
        self.array().map(u32::from_le_bytes)
    }

    fn signed(&mut self) -> Result<i32, EditError> {
        self.array().map(i32::from_le_bytes)
    }

    fn double(&mut self) -> Result<f64, EditError> {
        self.array().map(f64::from_le_bytes)
    }

    fn flag(&mut self) -> Result<bool, EditError> {
        match self.array::<1>()? {
            [0] => Ok(false),
            [1] => Ok(true),
            _ => Err(EditError::Record),
        }
    }

    fn blob(&mut self) -> Result<&'a [u8], EditError> {
        let len = self.number()? as usize;
        self.take(len)
    }

    fn cell(&mut self) -> Result<Cell, EditError> {
        let state = self.array().map(u16::from_le_bytes)?;
        let [flags] = self.array::<1>()?;
        if flags > 3 {
            return Err(EditError::Record);
        }
        let mut extra = Extra::default();
        if flags & 1 != 0 {
            extra.entity = Some(self.blob()?.to_vec());
        }
        if flags & 2 != 0 {
            extra.custom =
                Some(String::from_utf8(self.blob()?.to_vec()).map_err(|_| EditError::Record)?);
        }
        Ok(Cell::new(state, extra))
    }
}
