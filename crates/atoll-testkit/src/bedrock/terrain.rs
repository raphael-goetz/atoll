//! Bedrock sends whole columns, then changes to either of two block layers.

use std::{collections::HashMap, sync::Arc};

use super::{Error, Result, codec::Reader};

const UPDATE_BLOCK: u32 = 21;
const LEVEL_CHUNK: u32 = 58;
const PUBLISHER_UPDATE: u32 = 121;
const MAX_COLUMNS: usize = 512;

/// Nearby blocks in the current world, indexed by absolute coordinates.
/// A publisher update forgets distant columns. Even without one, only 512
/// columns are retained, preferring those near the most recent view centre.
#[derive(Clone, Default)]
pub struct Terrain {
    columns: HashMap<[i32; 2], Column>,
    centre: Option<[i32; 2]>,
    dimension: Option<i32>,
    updates: u64,
}

impl std::fmt::Debug for Terrain {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Terrain")
            .field("dimension", &self.dimension)
            .field("centre", &self.centre)
            .field("columns", &self.columns.len())
            .finish()
    }
}

type Sections = HashMap<(i8, u32), Storage>;

#[derive(Clone, Default)]
struct Column {
    // None until a full column arrives. A full but empty column is all air.
    sections: Option<Arc<Sections>>,
    changes: HashMap<([i32; 3], u32), (u32, u64)>,
}

// Keep network palettes packed. The least significant bits of each little
// endian word come first and an entry never straddles two words.
struct Storage {
    bits: usize,
    words: Box<[u32]>,
    palette: Box<[u32]>,
}

impl Storage {
    fn read(input: &mut Reader<'_>) -> Result<Self> {
        let header = input.byte()?;
        let bits = usize::from(header >> 1);
        if header & 1 == 0 || !matches!(bits, 0..=6 | 8 | 16) {
            return Err(Error::Invalid("unsupported block storage"));
        }
        let (words, count) = if let Some(per_word) = 32_usize.checked_div(bits) {
            let words = (0..4096_usize.div_ceil(per_word))
                .map(|_| input.u32())
                .collect::<Result<Vec<_>>>()?;
            (words, input.signed()?)
        } else {
            (Vec::new(), 1)
        };
        if !(1..=(1_i32 << bits).min(4096)).contains(&count) {
            return Err(Error::Invalid("invalid block palette length"));
        }
        let palette = (0..count)
            .map(|_| input.signed().map(|id| id as u32))
            .collect::<Result<Box<[_]>>>()?;
        Ok(Self {
            bits,
            words: words.into_boxed_slice(),
            palette,
        })
    }

    fn block(&self, [x, y, z]: [i32; 3]) -> Option<u32> {
        if self.bits == 0 {
            return self.palette.first().copied();
        }
        // Bedrock's order is X, Z, Y, with Y changing fastest.
        let index = (((x & 15) << 8) | ((z & 15) << 4) | (y & 15)) as usize;
        let per_word = 32 / self.bits;
        let shift = index % per_word * self.bits;
        let entry = self.words[index / per_word] >> shift & ((1 << self.bits) - 1);
        self.palette.get(entry as usize).copied()
    }
}

fn column([x, _, z]: [i32; 3]) -> [i32; 2] {
    [x.div_euclid(16), z.div_euclid(16)]
}

fn distance([x, z]: [i32; 2], [cx, cz]: [i32; 2]) -> u32 {
    x.abs_diff(cx).max(z.abs_diff(cz))
}

impl Terrain {
    /// Hashed runtime ID of minecraft:air for the pinned Bedrock version.
    pub const AIR: u32 = 3_690_217_760;

    /// Primary block runtime ID, including [air](Self::AIR), or `None` if unseen.
    pub fn block(&self, pos: [i32; 3]) -> Option<u32> {
        self.layer(pos, 0)
    }

    /// Sequence of the last primary-layer update to this cell since its
    /// column arrived. A prediction correction can repeat the same state.
    pub fn block_update(&self, pos: [i32; 3]) -> Option<u64> {
        self.columns
            .get(&column(pos))?
            .changes
            .get(&(pos, 0))
            .map(|&(_, number)| number)
    }

    /// Secondary block runtime ID, for example water inside a waterlogged block.
    /// A water block by itself is in the [primary layer](Self::block).
    pub fn water_layer(&self, pos: [i32; 3]) -> Option<u32> {
        self.layer(pos, 1)
    }

    fn layer(&self, pos: [i32; 3], layer: u32) -> Option<u32> {
        let chunk = self.columns.get(&column(pos))?;
        if let Some(&(state, _)) = chunk.changes.get(&(pos, layer)) {
            return Some(state);
        }
        let sections = chunk.sections.as_ref()?;
        let y = i8::try_from(pos[1].div_euclid(16)).ok()?;
        match sections.get(&(y, layer)) {
            Some(storage) => storage.block(pos),
            None => Some(Self::AIR),
        }
    }

    fn track(&mut self, pos: [i32; 2]) -> &mut Column {
        if self.columns.len() >= MAX_COLUMNS && !self.columns.contains_key(&pos) {
            let centre = self.centre.unwrap_or(pos);
            if let Some(&far) = self.columns.keys().max_by_key(|&&p| distance(p, centre)) {
                self.columns.remove(&far);
            }
        }
        self.columns.entry(pos).or_default()
    }

    pub(super) fn observe(&mut self, id: u32, input: &mut Reader<'_>) -> Result<bool> {
        match id {
            LEVEL_CHUNK => self.chunk(input)?,
            UPDATE_BLOCK => {
                let pos = [input.signed()?, input.signed()?, input.signed()?];
                let state = input.var()?;
                let _flags = input.var()?;
                let layer = input.var()?;
                if layer <= 1 && i8::try_from(pos[1].div_euclid(16)).is_ok() {
                    self.updates += 1;
                    let update = (state, self.updates);
                    self.track(column(pos)).changes.insert((pos, layer), update);
                }
            }
            PUBLISHER_UPDATE => {
                let centre = column([input.signed()?, input.signed()?, input.signed()?]);
                // The radius is in blocks. Keep the extra outer chunk ring
                // the server sends where a view overlaps a chunk boundary.
                let radius = input.var()?.div_ceil(16) + 1;
                self.centre = Some(centre);
                self.columns
                    .retain(|&pos, _| distance(pos, centre) <= radius);
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn chunk(&mut self, input: &mut Reader<'_>) -> Result<()> {
        let pos = [input.signed()?, input.signed()?];
        let dimension = input.signed()?;
        let count = input.var()?;
        // The bot declines blob caching and asks for complete columns.
        if count > 256 || input.bool()? || input.bool()? || input.var()? != 0 {
            return Err(Error::Invalid("expected a complete uncached Bedrock chunk"));
        }
        let mut data = Reader::new(input.bytes()?);
        let biome_only = input.bool()?;
        if biome_only || self.dimension.is_some_and(|d| d != dimension) {
            return Ok(());
        }
        let mut sections = Sections::new();
        for _ in 0..count {
            let version = data.byte()?;
            let layers = data.byte()?;
            let y = data.i8()?;
            if version != 9 || !(1..=2).contains(&layers) {
                return Err(Error::Invalid("unsupported Bedrock subchunk"));
            }
            for layer in 0..u32::from(layers) {
                if sections
                    .insert((y, layer), Storage::read(&mut data)?)
                    .is_some()
                {
                    return Err(Error::Invalid("duplicate Bedrock subchunk"));
                }
            }
        }
        // Biomes, border blocks and block actor data follow the block layers.
        self.dimension = Some(dimension);
        *self.track(pos) = Column {
            sections: Some(Arc::new(sections)),
            changes: HashMap::new(),
        };
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bedrock::codec::WritePacket;

    fn chunk(data: &[u8], count: u32) -> Vec<u8> {
        let mut packet = vec![];
        packet.signed(-1);
        packet.signed(2);
        packet.signed(0);
        packet.var(count);
        packet.extend([0, 0, 0]);
        packet.bytes(data);
        packet.push(0);
        packet
    }

    fn change(at: [i32; 3], state: u32, layer: u8) -> Vec<u8> {
        let mut packet = vec![];
        for axis in at {
            packet.signed(axis);
        }
        packet.var(state);
        packet.extend([3, layer]);
        packet
    }

    #[test]
    fn packed_layers_then_edits_and_replacement() -> Result<()> {
        let mut terrain = Terrain::default();
        let at = [-15, -61, 34];
        // Section -4, two layers. Three bits fit ten entries per word.
        let mut data = vec![9, 2, (-4_i8) as u8, 7];
        let index = 256 + 2 * 16 + 3;
        for n in 0..410 {
            let word = if n == index / 10 {
                1_u32 << (index % 10 * 3)
            } else {
                0
            };
            data.extend(word.to_le_bytes());
        }
        data.signed(2);
        data.signed(Terrain::AIR as i32);
        data.signed(-10);
        data.push(1);
        data.signed(27);
        let full = chunk(&data, 1);
        terrain.observe(LEVEL_CHUNK, &mut Reader::new(&full))?;
        assert_eq!(terrain.block(at), Some((-10_i32) as u32));
        assert_eq!(terrain.water_layer(at), Some(27));
        assert_eq!(terrain.block([-15, -62, 35]), Some(Terrain::AIR));
        assert_eq!(terrain.block([-15, 128, 34]), Some(Terrain::AIR));
        assert_eq!(terrain.block([1, 128, 34]), None);
        terrain.observe(UPDATE_BLOCK, &mut Reader::new(&change(at, u32::MAX, 0)))?;
        terrain.observe(UPDATE_BLOCK, &mut Reader::new(&change(at, Terrain::AIR, 1)))?;
        assert_eq!(terrain.block(at), Some(u32::MAX));
        assert_eq!(terrain.water_layer(at), Some(Terrain::AIR));
        terrain.observe(LEVEL_CHUNK, &mut Reader::new(&chunk(&[], 0)))?;
        assert_eq!(terrain.block(at), Some(Terrain::AIR));
        Ok(())
    }

    #[test]
    fn partial_updates_are_forgotten_when_the_view_moves() -> Result<()> {
        let mut terrain = Terrain::default();
        let at = [-1, -64, 32];
        terrain.observe(UPDATE_BLOCK, &mut Reader::new(&change(at, 73, 0)))?;
        assert_eq!(terrain.block(at), Some(73));
        assert_eq!(terrain.block([-1, -63, 32]), None);
        assert_eq!(terrain.water_layer(at), None);
        let mut view = vec![];
        view.signed(1024);
        view.extend([0, 0, 64, 0, 0, 0, 0]);
        terrain.observe(PUBLISHER_UPDATE, &mut Reader::new(&view))?;
        assert_eq!(terrain.block(at), None);
        Ok(())
    }

    #[test]
    fn an_oversized_view_keeps_the_centre_and_bounds_retention() -> Result<()> {
        let mut terrain = Terrain::default();
        let mut view = vec![0, 0, 0];
        view.var(16 * MAX_COLUMNS as u32);
        view.extend([0; 4]);
        terrain.observe(PUBLISHER_UPDATE, &mut Reader::new(&view))?;
        for x in 0..=MAX_COLUMNS as i32 {
            let update = change([x * 16, 0, 0], 91, 0);
            terrain.observe(UPDATE_BLOCK, &mut Reader::new(&update))?;
        }
        assert_eq!(terrain.block([0, 0, 0]), Some(91));
        assert_eq!(terrain.columns.len(), MAX_COLUMNS);
        Ok(())
    }

    #[test]
    fn bad_storage_does_not_publish_a_partial_column() {
        let mut terrain = Terrain::default();
        for data in [&[9, 1, 0, 1][..], &[9, 1, 0, 255], &[9, 2, 0, 1, 0]] {
            assert!(
                terrain
                    .observe(LEVEL_CHUNK, &mut Reader::new(&chunk(data, 1)))
                    .is_err()
            );
            assert_eq!(terrain.block([-1, 0, 32]), None);
        }
    }
}
