use std::{
    fs::{File, OpenOptions},
    path::{Path, PathBuf},
    time::Duration,
};

use bytes::{Buf, BufMut, Bytes};
use pumpkin_util::math::vector2::Vector2;
use rustc_hash::{FxHashMap, FxHashSet};
use tracing::warn;
use xxhash_rust::xxh64::xxh64;

use crate::chunk::{
    ChunkParsingError, ChunkReadingError, ChunkSerializingError, ChunkWritingError,
    format::{
        PUMP_CHUNK_VERSION,
        anvil::{CHUNK_COUNT, SectorBitmap, SingleChunkDataSerializer, WORLD_DATA_VERSION},
        zstd,
    },
    io::{RegionFile, read_exact_at, write_all_at},
};

/// Magic signature and format version (`"PUMP"` + version 1).
const SIGNATURE: [u8; 8] = *b"PUMP\x00\x00\x00\x01";

/// Magic prefix for a native `.pump` binary chunk payload.
pub const PUMP_CHUNK_MAGIC: [u8; 4] = *b"PCHK";

/// Per-chunk frame header: `u32` uncompressed byte length + `u64` `XXH64` checksum.
const CHUNK_FRAME_HEADER_BYTES: usize = 12;

/// Upper bound on a single decompressed chunk payload (64 MiB) to guard against corrupt headers.
const MAX_DECOMPRESSED_CHUNK_BYTES: usize = 64 * 1024 * 1024;

/// Sector alignment in bytes. 256-byte sectors keep 32-bit sector offsets able to address up to
/// 1 TiB per region file while wasting 16x less tail padding than Anvil's 4 KiB sectors.
const SECTOR_BYTES: usize = 256;

/// Sector 0 holds the 256-byte superblock; sectors 1..33 hold 1024 `(offset: u32, length: u32)`
/// entries (8192 bytes).
const HEADER_SECTORS: u32 = 33;
const HEADER_BYTES: usize = HEADER_SECTORS as usize * SECTOR_BYTES;

const fn sector_count(byte_len: u32) -> u32 {
    byte_len.div_ceil(SECTOR_BYTES as u32)
}

/// A `.pump` region file.
///
/// Only the 8 KiB offset/length table and sector bitmap live in memory. Staged chunks are
/// zstd-compressed in parallel on Rayon and written into free 256-byte sectors before the header
/// is updated at offset 0, so a crash at any point leaves every chunk readable in either its old
/// or its new version.
pub struct PumpFile {
    path: PathBuf,
    // A base handle is always read-only. Only file() can promote it.
    base: Option<PathBuf>,
    region: Vector2<i32>,
    file: Option<File>,
    file_len: u64,
    offsets: Box<[u32]>,
    lengths: Box<[u32]>,
    /// Chunks whose table entry points nowhere. They can neither be read nor replaced.
    damaged: FxHashSet<usize>,
    used_sectors: SectorBitmap,
    staged: FxHashMap<usize, Bytes>,
    unsynced: bool,
}

impl PumpFile {
    /// The table entry of a damaged chunk in a header that is written anew. It never points
    /// into the file, also when the file grows. An empty entry would mean a missing chunk.
    const DAMAGED: u32 = u32::MAX;

    /// Inspect an existing native region without write access or a writable overlay.
    pub fn open_read_only(path: &Path, region: Vector2<i32>) -> Result<Self, ChunkReadingError> {
        let file = File::open(path).map_err(ChunkReadingError::IoError)?;
        Self::from_file(path, region, Some(file), None)
    }

    pub(crate) fn requires_upgrade(
        path: &Path,
        region: Vector2<i32>,
    ) -> Result<bool, ChunkReadingError> {
        let reader = Self::open_read_only(path, region)?;
        for index in 0..CHUNK_COUNT {
            // One damaged chunk must not keep the whole world closed. The log names it, and
            // the running world refuses to load it.
            if reader.damaged.contains(&index) {
                continue;
            }
            let Some(raw) = reader.read_chunk(index)? else {
                continue;
            };
            let payload = match Self::decode_chunk(raw) {
                Ok(payload) => payload,
                Err(error) => {
                    let (chunk_x, chunk_z) = Self::chunk_at(region, index);
                    warn!(
                        chunk_x,
                        chunk_z,
                        "{} holds a damaged chunk: {error}",
                        Self::place(path)
                    );
                    continue;
                }
            };
            if Self::payload_requires_upgrade(&payload)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    const fn chunk_at(region: Vector2<i32>, index: usize) -> (i32, i32) {
        let index = index as i32;
        (region.x * 32 + index % 32, region.y * 32 + index / 32)
    }

    /// Dimension, folder and name of a region file, without the folders of the host.
    fn place(path: &Path) -> String {
        let mut parts: Vec<_> = path
            .iter()
            .rev()
            .take(3)
            .map(|part| part.to_string_lossy())
            .collect();
        parts.reverse();
        parts.join("/")
    }

    /// The container version and Minecraft `DataVersion` advance independently.
    /// Inspect raw tags before the terrain or entity decoder can apply data fixes.
    fn payload_requires_upgrade(payload: &[u8]) -> Result<bool, ChunkReadingError> {
        if let Some(header) = payload.strip_prefix(&PUMP_CHUNK_MAGIC) {
            return Ok(header.first() != Some(&PUMP_CHUNK_VERSION)
                || header.get(1..5) != Some(WORLD_DATA_VERSION.to_be_bytes().as_slice()));
        }

        // Entity regions and older terrain payloads use named or unnamed Java NBT.
        let mut cursor = std::io::Cursor::new(payload);
        let mut reader = pumpkin_nbt::deserializer::NbtReadHelperJava::new(&mut cursor);
        let nbt = if payload.starts_with(&[0x0a, 0, 0]) {
            pumpkin_nbt::Nbt::read(&mut reader)
        } else {
            pumpkin_nbt::Nbt::read_unnamed(&mut reader)
        }
        .map_err(|error| {
            ChunkReadingError::ParsingError(ChunkParsingError::ErrorDeserializingChunk(
                error.to_string(),
            ))
        })?;
        Ok(nbt.root_tag.get_int("DataVersion") != Some(WORLD_DATA_VERSION))
    }

    fn from_file(
        path: &Path,
        region: Vector2<i32>,
        file: Option<File>,
        base: Option<PathBuf>,
    ) -> Result<Self, ChunkReadingError> {
        let mut this = Self {
            path: path.to_path_buf(),
            base,
            region,
            file: None,
            file_len: 0,
            offsets: vec![0; CHUNK_COUNT].into_boxed_slice(),
            lengths: vec![0; CHUNK_COUNT].into_boxed_slice(),
            damaged: FxHashSet::default(),
            used_sectors: SectorBitmap::default(),
            staged: FxHashMap::default(),
            unsynced: false,
        };
        this.used_sectors.set(0, HEADER_SECTORS, true);

        let Some(file) = file else { return Ok(this) };
        let file_len = file.metadata().map_err(ChunkReadingError::IoError)?.len();
        if file_len == 0 {
            this.file = Some(file);
            return Ok(this);
        }
        if file_len < HEADER_BYTES as u64 {
            return Err(ChunkReadingError::InvalidHeader);
        }

        let mut header = vec![0; HEADER_BYTES];
        read_exact_at(&file, &mut header, 0).map_err(ChunkReadingError::IoError)?;
        if header[..SIGNATURE.len()] != SIGNATURE {
            return Err(ChunkReadingError::InvalidHeader);
        }

        let mut table = &header[SECTOR_BYTES..];
        for index in 0..CHUNK_COUNT {
            let offset = table.get_u32();
            let len = table.get_u32();
            if offset == 0 && len == 0 {
                continue;
            }
            let count = sector_count(len);
            let end_byte = u64::from(offset) * SECTOR_BYTES as u64 + u64::from(len);
            if offset < HEADER_SECTORS || len == 0 || end_byte > file_len {
                // There was a chunk. An empty one must not replace it.
                let (chunk_x, chunk_z) = Self::chunk_at(region, index);
                warn!(
                    chunk_x,
                    chunk_z,
                    offset,
                    len,
                    "{} has an invalid entry. This chunk is damaged",
                    Self::place(path)
                );
                this.damaged.insert(index);
                continue;
            }
            this.offsets[index] = offset;
            this.lengths[index] = len;
            this.used_sectors.set(offset, count, true);
        }

        this.file = Some(file);
        this.file_len = file_len;
        Ok(this)
    }

    fn flush_with_sync(
        &mut self,
        sync: bool,
        sync_file: impl Fn(&File) -> std::io::Result<()>,
    ) -> std::io::Result<()> {
        if self.staged.is_empty() {
            if sync
                && self.unsynced
                && let Some(file) = &self.file
            {
                sync_file(file)?;
                self.unsynced = false;
            }
            return Ok(());
        }

        let mut used_sectors = self.used_sectors.clone();
        let mut free_runs = self.used_sectors.free_runs();
        let mut offsets = self.offsets.clone();
        let mut lengths = self.lengths.clone();
        let mut freed = Vec::new();
        let mut writes = Vec::with_capacity(self.staged.len());

        let mut staged: Vec<_> = self.staged.iter().collect();
        staged.sort_unstable_by_key(|(index, _)| **index);
        for (&index, chunk) in staged {
            if self.damaged.contains(&index) {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "the stored chunk is damaged and is not replaced",
                ));
            }
            let len = u32::try_from(chunk.len()).map_err(|_| {
                std::io::Error::new(std::io::ErrorKind::InvalidInput, "chunk too large")
            })?;
            if len == 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "encoded chunk cannot be empty",
                ));
            }
            let count = sector_count(len);
            let padded_len = count as usize * SECTOR_BYTES;
            let mut record = Vec::with_capacity(padded_len);
            record.extend_from_slice(chunk);
            record.resize(padded_len, 0);

            let offset = free_runs.allocate(count);
            used_sectors.set(offset, count, true);
            if offsets[index] != 0 {
                freed.push((offsets[index], sector_count(lengths[index])));
            }
            offsets[index] = offset;
            lengths[index] = len;
            writes.push((offset, record));
        }

        writes.sort_unstable_by_key(|(offset, _)| *offset);
        let file = self.file()?;
        let mut file_end = 0;
        let mut run_start = 0;
        let mut run: Vec<u8> = Vec::new();
        for (offset, record) in writes {
            let position = u64::from(offset) * SECTOR_BYTES as u64;
            if !run.is_empty() && run_start + run.len() as u64 != position {
                write_all_at(file, &run, run_start)?;
                run.clear();
            }
            if run.is_empty() {
                run_start = position;
            }
            run.extend_from_slice(&record);
            file_end = position + record.len() as u64;
        }
        if !run.is_empty() {
            write_all_at(file, &run, run_start)?;
        }

        let old_offsets = std::mem::replace(&mut self.offsets, offsets);
        let old_lengths = std::mem::replace(&mut self.lengths, lengths);
        let header = self.header_bytes();
        let file = self.file()?;
        if let Err(err) = write_all_at(file, &header, 0) {
            self.offsets = old_offsets;
            self.lengths = old_lengths;
            return Err(err);
        }
        for (offset, count) in freed {
            used_sectors.set(offset, count, false);
        }
        self.file_len = self.file_len.max(file_end).max(HEADER_BYTES as u64);
        self.used_sectors = used_sectors;
        self.unsynced = true;
        if sync && let Some(file) = &self.file {
            sync_file(file)?;
            self.unsynced = false;
        }
        self.truncate_unused_tail();
        self.staged.clear();
        Ok(())
    }

    fn truncate_unused_tail(&mut self) {
        let used_len = u64::from(self.used_sectors.end()) * SECTOR_BYTES as u64;
        if used_len >= self.file_len {
            return;
        }
        let Some(file) = &self.file else {
            return;
        };
        match file.set_len(used_len) {
            Ok(()) => self.file_len = used_len,
            Err(err) => warn!("Failed to shrink {}: {err}", self.path.display()),
        }
    }

    fn header_bytes(&self) -> Vec<u8> {
        let mut header = Vec::with_capacity(HEADER_BYTES);
        header.put_slice(&SIGNATURE);
        header.put_i32(self.region.x);
        header.put_i32(self.region.y);
        header.resize(SECTOR_BYTES, 0);
        for index in 0..CHUNK_COUNT {
            if self.damaged.contains(&index) {
                header.put_u32(Self::DAMAGED);
                header.put_u32(Self::DAMAGED);
                continue;
            }
            header.put_u32(self.offsets[index]);
            header.put_u32(self.lengths[index]);
        }
        header
    }

    fn file(&mut self) -> std::io::Result<&File> {
        if let Some(base) = &self.base {
            let temp = self
                .path
                .with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
            let mut copy = File::options()
                .create_new(true)
                .read(true)
                .write(true)
                .open(&temp)?;
            let result = (|| {
                std::io::copy(&mut File::open(base)?, &mut copy)?;
                copy.sync_all()?;
                std::fs::rename(&temp, &self.path)
            })();
            if let Err(error) = result {
                let _ = std::fs::remove_file(temp);
                return Err(error);
            }
            self.file = Some(copy);
            self.base = None;
        }
        if self.file.is_none() {
            if let Some(parent) = self.path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let file = OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(&self.path)?;
            self.file_len = file.metadata()?.len();
            self.file = Some(file);
        }
        self.file
            .as_ref()
            .ok_or_else(|| std::io::Error::other("region file is not open"))
    }
}

impl RegionFile for PumpFile {
    type Config = ();
    type Encoded = Bytes;
    type Raw = Bytes;

    // Writes only touch the changed chunks, so there is nothing to gain from waiting.
    const FLUSH_DELAY: Duration = Duration::ZERO;
    const CACHE_CAPACITY: usize = 64;

    fn file_name(region: Vector2<i32>) -> String {
        format!("r.{}.{}.pump", region.x, region.y)
    }

    fn open(path: &Path, region: Vector2<i32>) -> Result<Self, ChunkReadingError> {
        Self::open_layered(path, None, region)
    }

    fn open_layered(
        path: &Path,
        base: Option<&Path>,
        region: Vector2<i32>,
    ) -> Result<Self, ChunkReadingError> {
        match OpenOptions::new().read(true).write(true).open(path) {
            Ok(file) => Self::from_file(path, region, Some(file), None),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                if let Some(base) = base {
                    match File::open(base) {
                        Ok(file) => {
                            return Self::from_file(
                                path,
                                region,
                                Some(file),
                                Some(base.to_owned()),
                            );
                        }
                        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                        Err(err) => return Err(ChunkReadingError::IoError(err)),
                    }
                }
                Self::from_file(path, region, None, None)
            }
            Err(err) => Err(ChunkReadingError::IoError(err)),
        }
    }

    fn has_chunk(&self, index: usize) -> bool {
        self.staged.contains_key(&index)
            || self.damaged.contains(&index)
            || (self.offsets[index] != 0 && self.lengths[index] != 0)
    }

    fn is_damaged(&self, index: usize) -> bool {
        self.damaged.contains(&index)
    }

    fn delete_chunk(&mut self, index: usize) -> std::io::Result<bool> {
        if self.damaged.remove(&index) {
            let header = self.header_bytes();
            let written = self.file().and_then(|file| write_all_at(file, &header, 0));
            if let Err(error) = written {
                self.damaged.insert(index);
                return Err(error);
            }
            self.unsynced = true;
            return Ok(true);
        }
        let was_staged = self.staged.remove(&index).is_some();
        let offset = self.offsets[index];
        let len = self.lengths[index];
        if offset == 0 || len == 0 {
            return Ok(was_staged);
        }

        // A failed copy-up must leave the original entry visible for retry.
        if self.base.is_some() {
            self.file()?;
        }
        self.offsets[index] = 0;
        self.lengths[index] = 0;

        if self.file.is_some() {
            let header = self.header_bytes();
            let file = self.file()?;
            if let Err(err) = write_all_at(file, &header, 0) {
                self.offsets[index] = offset;
                self.lengths[index] = len;
                return Err(err);
            }
            self.used_sectors.set(offset, sector_count(len), false);
            self.truncate_unused_tail();
            self.unsynced = true;
        } else {
            self.used_sectors.set(offset, sector_count(len), false);
        }

        Ok(true)
    }

    fn read_chunk(&self, index: usize) -> Result<Option<Bytes>, ChunkReadingError> {
        if let Some(staged) = self.staged.get(&index) {
            return Ok(Some(staged.clone()));
        }
        if self.damaged.contains(&index) {
            return Err(ChunkReadingError::InvalidHeader);
        }
        let offset = self.offsets[index];
        let len = self.lengths[index];
        let Some(file) = &self.file else {
            return Ok(None);
        };
        if offset == 0 || len == 0 {
            return Ok(None);
        }

        let start = u64::from(offset) * SECTOR_BYTES as u64;
        let mut buf = vec![0; len as usize];
        read_exact_at(file, &mut buf, start).map_err(ChunkReadingError::IoError)?;
        Ok(Some(buf.into()))
    }

    fn decode_chunk(raw: Bytes) -> Result<Bytes, ChunkReadingError> {
        if raw.len() < CHUNK_FRAME_HEADER_BYTES {
            return Err(ChunkReadingError::IoError(std::io::Error::from(
                std::io::ErrorKind::UnexpectedEof,
            )));
        }
        let mut header = &raw[..CHUNK_FRAME_HEADER_BYTES];
        let uncompressed_len = header.get_u32() as usize;
        let expected_checksum = header.get_u64();
        if uncompressed_len > MAX_DECOMPRESSED_CHUNK_BYTES {
            return Err(ChunkReadingError::IoError(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("pump chunk uncompressed length {uncompressed_len} exceeds limit"),
            )));
        }

        let decompressed =
            zrip::decompress_with_limit(&raw[CHUNK_FRAME_HEADER_BYTES..], uncompressed_len)
                .map_err(|e| ChunkReadingError::IoError(std::io::Error::other(e)))?;
        if decompressed.len() != uncompressed_len || xxh64(&decompressed, 0) != expected_checksum {
            return Err(ChunkReadingError::IoError(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "pump chunk checksum or length mismatch",
            )));
        }
        Ok(decompressed.into())
    }

    fn encode_chunk(nbt: Bytes, _config: &()) -> Result<Bytes, ChunkWritingError> {
        let uncompressed_len = u32::try_from(nbt.len()).map_err(|_| {
            ChunkWritingError::IoError(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "chunk payload too large",
            ))
        })?;
        let checksum = xxh64(&nbt, 0);
        let mut out = Vec::with_capacity(CHUNK_FRAME_HEADER_BYTES);
        out.put_u32(uncompressed_len);
        out.put_u64(checksum);
        zstd::compress_append(&nbt, &mut out)
            .map_err(|e| ChunkWritingError::IoError(std::io::Error::other(e)))?;
        Ok(out.into())
    }

    fn serialize_chunk<D: SingleChunkDataSerializer>(
        chunk: &D,
    ) -> Result<Bytes, ChunkSerializingError> {
        chunk.to_pump_bytes()
    }

    fn stage_chunk(&mut self, index: usize, chunk: Bytes) {
        self.staged.insert(index, chunk);
    }

    fn has_staged(&self) -> bool {
        !self.staged.is_empty()
    }

    fn flush(&mut self, sync: bool) -> std::io::Result<()> {
        self.flush_with_sync(sync, File::sync_data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn noise(seed: u64, len: usize) -> Bytes {
        let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        (0..len)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                state as u8
            })
            .collect()
    }

    fn assert_no_overlap(region: &PumpFile) {
        let mut taken = vec![false; region.used_sectors.end() as usize];
        for index in 0..CHUNK_COUNT {
            let offset = region.offsets[index];
            let len = region.lengths[index];
            if offset == 0 {
                continue;
            }
            for sector in offset..offset + sector_count(len) {
                assert!(sector >= HEADER_SECTORS, "chunk inside the header");
                assert!(!taken[sector as usize], "sector {sector} used twice");
                taken[sector as usize] = true;
            }
        }
    }

    #[test]
    fn pump_file_roundtrip() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("r.0.0.pump");

        let mut pump_file = PumpFile::open(&file_path, Vector2::new(0, 0)).unwrap();
        let nbt = Bytes::from_static(&[1, 2, 3]);
        pump_file.stage_chunk(0, PumpFile::encode_chunk(nbt.clone(), &()).unwrap());
        pump_file.flush(false).unwrap();

        let read_file = PumpFile::open(&file_path, Vector2::new(0, 0)).unwrap();
        let raw = read_file.read_chunk(0).unwrap().unwrap();
        assert_eq!(PumpFile::decode_chunk(raw).unwrap(), nbt);
        assert!(read_file.read_chunk(1).unwrap().is_none());
    }

    #[test]
    fn corrupt_chunk_payload_fails_checksum() {
        let payload = Bytes::from(vec![42u8; 256]);
        let mut encoded = PumpFile::encode_chunk(payload, &()).unwrap().to_vec();
        encoded[4] ^= 0xFF;
        assert!(PumpFile::decode_chunk(encoded.into()).is_err());
    }

    #[test]
    fn decodes_chunks_written_by_ruzstd() {
        // Written by ruzstd 0.9.1 `CompressionLevel::Fastest`, which saved
        // pump chunks before zrip. Its frames have no content size.
        const RECORD: [u8; 200] = [
            0x00, 0x00, 0x05, 0x06, 0x6d, 0xdd, 0xa6, 0x90, 0x39, 0x8b, 0x97, 0x10, 0x28, 0xb5,
            0x2f, 0xfd, 0x00, 0x38, 0x9d, 0x05, 0x00, 0xac, 0x04, 0x00, 0x7b, 0x78, 0x3a, 0x30,
            0x2c, 0x69, 0x64, 0x3a, 0x22, 0x6d, 0x69, 0x6e, 0x65, 0x63, 0x72, 0x61, 0x66, 0x74,
            0x3a, 0x73, 0x74, 0x6f, 0x6e, 0x65, 0x22, 0x7d, 0x7b, 0x78, 0x3a, 0x31, 0x32, 0x33,
            0x34, 0x35, 0x36, 0x37, 0x38, 0x39, 0x31, 0x31, 0x31, 0x31, 0x35, 0x31, 0x31, 0x31,
            0x32, 0x32, 0x32, 0x32, 0x32, 0x35, 0x32, 0x32, 0x32, 0x32, 0x33, 0x33, 0x33, 0x33,
            0x33, 0x35, 0x33, 0x33, 0x33, 0x33, 0x34, 0x34, 0x34, 0x34, 0x34, 0x35, 0x34, 0x34,
            0x2f, 0xa8, 0xc1, 0xe9, 0xee, 0x7f, 0x07, 0x11, 0x8c, 0x20, 0x0c, 0x06, 0x74, 0x3f,
            0x11, 0xfc, 0x7f, 0x42, 0x00, 0xb7, 0x1f, 0x39, 0x4c, 0x1c, 0xaa, 0x73, 0x69, 0x36,
            0x14, 0xd4, 0x50, 0x68, 0xa8, 0x33, 0x34, 0x19, 0xde, 0x92, 0x2c, 0xbf, 0xd2, 0x2a,
            0x75, 0xab, 0x85, 0x12, 0x4e, 0x02, 0x26, 0x55, 0x52, 0x24, 0xf1, 0xc1, 0x1e, 0xd8,
            0xc1, 0x1c, 0x8c, 0x4e, 0xd4, 0x80, 0x0c, 0xc2, 0x80, 0x5d, 0x90, 0x05, 0x8c, 0x08,
            0x88, 0x7d, 0x58, 0x0e, 0xa3, 0xc7, 0x61, 0xd8, 0x85, 0x51, 0x98, 0x84, 0x3d, 0xc2,
            0xde, 0x96, 0xa6, 0x7c, 0xee, 0xfc, 0x88, 0x02, 0x7b, 0xb5, 0x8c, 0x82, 0xef, 0xaa,
            0xb7, 0x13, 0xa0, 0x0a,
        ];
        let expected: Vec<u8> = (0..48)
            .flat_map(|i| format!("{{x:{i},id:\"minecraft:stone\"}}").into_bytes())
            .collect();
        let decoded = PumpFile::decode_chunk(Bytes::from_static(&RECORD)).unwrap();
        assert_eq!(decoded, expected);
    }

    /// Neither the damaged chunk is taken for a missing one, nor do the others suffer.
    #[test]
    fn a_table_entry_that_points_nowhere_damages_only_its_chunk() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("r.0.0.pump");

        let mut header = Vec::with_capacity(HEADER_BYTES + SECTOR_BYTES);
        header.put_slice(&SIGNATURE);
        header.resize(SECTOR_BYTES, 0);
        // Into the header, and beyond the end of the file.
        header.put_u32(HEADER_SECTORS - 1);
        header.put_u32(16);
        header.put_u32(HEADER_SECTORS + 1);
        header.put_u32(16);
        header.resize(HEADER_BYTES + SECTOR_BYTES, 0);
        std::fs::write(&file_path, header).unwrap();

        let encoded = PumpFile::encode_chunk(Bytes::from(vec![3; 600]), &()).unwrap();
        for _ in 0..2 {
            let mut region = PumpFile::open(&file_path, Vector2::new(0, 0)).unwrap();
            for index in 0..2 {
                assert!(region.is_damaged(index) && region.has_chunk(index));
                assert!(region.read_chunk(index).is_err());
            }
            assert!(region.read_chunk(2).is_ok());
            // The file grows over the place that the second entry named.
            region.stage_chunk(2, encoded.clone());
            region.flush(true).unwrap();
            region.stage_chunk(0, encoded.clone());
            assert!(region.flush(true).is_err());
        }
        let mut region = PumpFile::open(&file_path, Vector2::new(0, 0)).unwrap();
        assert_eq!(region.read_chunk(2).unwrap().unwrap(), encoded);
        assert!(region.delete_chunk(0).unwrap());
        assert!(region.read_chunk(0).unwrap().is_none());
        assert!(region.read_chunk(1).is_err());
    }

    #[test]
    fn sync_failure_keeps_live_sectors_allocated_for_retry() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("r.0.0.pump");
        let mut region = PumpFile::open(&path, Vector2::new(0, 0)).unwrap();
        region.stage_chunk(
            0,
            PumpFile::encode_chunk(Bytes::from(vec![1; 64]), &()).unwrap(),
        );
        region.flush(false).unwrap();
        let expected = Bytes::from(vec![2; 64]);
        region.stage_chunk(0, PumpFile::encode_chunk(expected.clone(), &()).unwrap());

        assert!(
            region
                .flush_with_sync(true, |_| Err(std::io::Error::other("sync failed")))
                .is_err()
        );
        assert!(region.has_staged());
        region.flush(false).unwrap();
        region.stage_chunk(
            1,
            PumpFile::encode_chunk(Bytes::from(vec![3; 64]), &()).unwrap(),
        );
        region.flush(false).unwrap();

        let reopened = PumpFile::open(&path, Vector2::new(0, 0)).unwrap();
        assert_eq!(
            PumpFile::decode_chunk(reopened.read_chunk(0).unwrap().unwrap()).unwrap(),
            expected
        );
        assert_no_overlap(&reopened);
    }

    #[test]
    fn rewritten_chunks_reuse_sectors_and_survive_reopening() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("r.-1.2.pump");
        let mut expected = vec![None; CHUNK_COUNT];
        let mut region = PumpFile::open(&path, Vector2::new(-1, 2)).unwrap();

        for round in 0..6u64 {
            for index in (0..CHUNK_COUNT).step_by(37) {
                let len = 100 + ((index as u64 * 7919 + round * 104_729) % 4_000) as usize;
                let nbt = noise(index as u64 ^ (round << 32), len);
                region.stage_chunk(index, PumpFile::encode_chunk(nbt.clone(), &()).unwrap());
                expected[index] = Some(nbt);
            }
            region.flush(false).unwrap();
            assert_no_overlap(&region);
        }
        let file_len = std::fs::metadata(&path).unwrap().len();

        let reopened = PumpFile::open(&path, Vector2::new(-1, 2)).unwrap();
        for (index, nbt) in expected.iter().enumerate() {
            let read = reopened
                .read_chunk(index)
                .unwrap()
                .map(|raw| PumpFile::decode_chunk(raw).unwrap());
            assert_eq!(read.as_ref(), nbt.as_ref(), "chunk {index}");
        }
        let live: u64 = expected.iter().flatten().map(|nbt| nbt.len() as u64).sum();
        assert!(
            file_len < live * 3,
            "file {file_len} bytes for {live} live bytes"
        );
    }
}
