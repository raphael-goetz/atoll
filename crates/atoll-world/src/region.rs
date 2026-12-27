//! Anvil location tables and the native v1 container used by verified engine
//! checkpoints. Objects hold original compressed streams, excluding padding.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::{Read, Seek, SeekFrom, Write},
    path::Path,
};

use atoll_store::{BlobId, BlobStore};
use flate2::{
    Compression, Decompress, FlushDecompress, Status, bufread::GzDecoder, write::ZlibEncoder,
};
use serde::{Deserialize, Serialize};
use xxhash_rust::{xxh32::xxh32, xxh64::xxh64};

use crate::{
    Result, WorldError,
    chunk::{Chunk, ChunkKind, MAX_NBT_BYTES, chunk_without_identities},
    invalid,
};

const SECTOR: usize = 4096;
const HEADER: usize = SECTOR * 2;
const PUMP_SECTOR: usize = 256;
const PUMP_HEADER: usize = 33 * PUMP_SECTOR;
const PUMP_MAGIC: &[u8] = b"PUMP\0\0\0\x01";

/// One immutable sparse index. Slot = local X + 32 × local Z.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RegionIndex {
    /// Namespaced dimension key.
    pub dimension: String,
    /// Storage channel.
    pub kind: ChunkKind,
    /// Region coordinates on the X and Z axes.
    pub region: [i32; 2],
    /// Native engine checkpoint container, with Zstandard-framed records.
    pub native: bool,
    /// Missing slots denote absent chunks. Empty chunks have objects.
    pub slots: BTreeMap<u16, ChunkObject>,
}

/// A byte-preserving chunk reference, including its Anvil framing information.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ChunkObject {
    /// Original payload, independent of file-sector placement and timestamps.
    pub blob: BlobId,
    /// Java compression marker (1–4), or zero for a native engine frame.
    pub compression: u8,
    /// The original Anvil stream lived in a sidecar.
    pub external: bool,
    /// Original per-slot timestamp. Zero for native frames.
    pub timestamp: u32,
}

/// What the intake of a region found besides its chunks.
#[derive(Default)]
pub(crate) struct Contents {
    /// Whether custom items lost their identity.
    pub(crate) reduced: bool,
    /// Terrain in a save that a void world would generate just the same.
    pub(crate) vacant: BTreeSet<u16>,
}

fn be(bytes: &[u8]) -> u32 {
    u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

/// Java uses LZ4Block streams with a masked XXH32, not LZ4 frames. Check
/// *both* lengths before giving the decoder an output buffer.
fn lz4(mut bytes: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let (header, tail) = bytes.split_at_checked(21)?;
        if &header[..8] != b"LZ4Block" {
            return None;
        }
        let method = header[8] >> 4;
        let length =
            |i| u32::from_le_bytes([header[i], header[i + 1], header[i + 2], header[i + 3]]);
        let size = length(9) as usize;
        let expanded = length(13) as usize;
        let checksum = length(17);
        if !matches!(method, 1 | 2) {
            return None;
        }
        if size == 0 || expanded == 0 {
            return (size == 0 && expanded == 0 && checksum == 0 && tail.is_empty()).then_some(out);
        }
        if expanded > 1 << (10 + (header[8] & 15)) || expanded > MAX_NBT_BYTES - out.len() {
            return None;
        }
        let (block, rest) = tail.split_at_checked(size)?;
        let start = out.len();
        match method {
            1 if size == expanded => out.extend_from_slice(block),
            2 => {
                out.resize(start + expanded, 0);
                if lz4_flex::block::decompress_into(block, &mut out[start..]).ok()? != expanded {
                    return None;
                }
            }
            _ => return None,
        }
        if xxh32(&out[start..], 0x9747_b28c) & 0x0fff_ffff != checksum {
            return None;
        }
        bytes = rest;
    }
}

fn zlib(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut decoder = Decompress::new(true);
    let mut out = Vec::new();
    let mut buffer = [0; 16 * 1024];
    loop {
        let start = decoder.total_in() as usize;
        let status = decoder
            .decompress(&bytes[start..], &mut buffer, FlushDecompress::None)
            .ok()?;
        let written = decoder.total_out() as usize - out.len();
        if written > MAX_NBT_BYTES - out.len() {
            return None;
        }
        out.extend_from_slice(&buffer[..written]);
        if status == Status::StreamEnd {
            return (decoder.total_in() as usize == bytes.len()).then_some(out);
        }
        if written == 0 && start == decoder.total_in() as usize {
            return None;
        }
    }
}

fn pump(bytes: &[u8]) -> Option<Vec<u8>> {
    let (header, stream) = bytes.split_at_checked(12)?;
    let len = be(header) as usize;
    if !(1..=MAX_NBT_BYTES).contains(&len) {
        return None;
    }
    let decoded = zrip_decode::decompress_with_limit(stream, len).ok()?;
    (decoded.len() == len && xxh64(&decoded, 0).to_be_bytes() == header[4..]).then_some(decoded)
}

pub(crate) fn expand(path: &str, codec: u8, mut bytes: &[u8]) -> Result<Vec<u8>> {
    let decoded = match codec {
        0 => pump(bytes),
        1 => {
            let mut out = Vec::new();
            let read = GzDecoder::new(&mut bytes)
                .take(MAX_NBT_BYTES as u64 + 1)
                .read_to_end(&mut out);
            (read.is_ok() && out.len() <= MAX_NBT_BYTES && bytes.is_empty()).then_some(out)
        }
        2 => zlib(bytes),
        3 if bytes.len() <= MAX_NBT_BYTES => Some(bytes.to_vec()),
        4 => lz4(bytes),
        _ => return Err(invalid(path, "unsupported compression or oversized stream")),
    };
    decoded.ok_or_else(|| invalid(path, "corrupt or oversized compressed stream"))
}

mod privacy;

// Keep Java NBT intact inside the same frames used by generated platforms.
// The arena mounts these directly, without running a converter on a release.
pub(crate) fn native_frame(nbt: &[u8]) -> Result<Vec<u8>> {
    if nbt.len() > MAX_NBT_BYTES {
        return Err(invalid("chunk", "chunk exceeds the size limit"));
    }
    let mut frame = (nbt.len() as u32).to_be_bytes().to_vec();
    frame.extend(xxh64(nbt, 0).to_be_bytes());
    frame.extend(zrip::compress(nbt, 1).map_err(|_| invalid("chunk", "cannot compress a chunk"))?);
    if frame.len() > MAX_NBT_BYTES {
        return Err(invalid("chunk", "compressed chunk exceeds the size limit"));
    }
    Ok(frame)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Intake {
    /// A world that anybody may have made.
    Import,
    /// Files of our own server that somebody brings back by hand. They take
    /// the way of an import, but may hold as much as a save.
    Recovery,
    Overlay,
    Writable,
}

struct Frame {
    slot: u16,
    compression: u8,
    external: bool,
    timestamp: u32,
    payload: Vec<u8>,
}

impl RegionIndex {
    pub(crate) fn coordinates(&self, slot: u16) -> Result<[i32; 2]> {
        let [x, z] = self.region;
        if slot >= 1024 || x.checked_mul(32).is_none() || z.checked_mul(32).is_none() {
            return Err(invalid("region", "chunk coordinate overflow"));
        }
        Ok([x * 32 + i32::from(slot % 32), z * 32 + i32::from(slot / 32)])
    }

    /// Read and check every chunk of a region file. In an imported file, custom
    /// items lose their identity. A save leaves out lists of entities that are
    /// empty: the engine writes one for each chunk that somebody looked at.
    #[expect(clippy::too_many_arguments, reason = "one caller, all distinct")]
    pub(crate) fn read(
        &mut self,
        root: &Path,
        path: &str,
        version: i32,
        blobs: &BlobStore,
        remaining: &mut u64,
        sidecars: &mut BTreeSet<String>,
        intake: Intake,
    ) -> Result<Contents> {
        let mut slots = BTreeMap::new();
        let mut contents = Contents::default();
        let wrap = intake == Intake::Writable && !self.native && self.kind != ChunkKind::Poi;
        let foreign = matches!(intake, Intake::Import | Intake::Recovery);
        let tags = if intake == Intake::Import {
            crate::chunk::UPLOAD_TAGS
        } else {
            crate::chunk::SAVED_TAGS
        };
        self.frames(root, path, sidecars, |frame| {
            let Frame {
                slot,
                mut compression,
                mut external,
                mut timestamp,
                mut payload,
            } = frame;
            let [x, z] = self.coordinates(slot)?;
            let label = format!("{path}[{x},{z}]");
            let mut nbt = expand(&label, compression, &payload)?;
            let mut reduced = false;
            *remaining = remaining
                .checked_sub(nbt.len() as u64)
                .ok_or_else(|| invalid(&label, "world expansion limit exceeded"))?;
            if foreign {
                // Entity documents may have a root without a name.
                let named = self.kind != ChunkKind::Entities || nbt.starts_with(&[10, 0, 0]);
                let clean = chunk_without_identities(&nbt, named, tags).map_err(|source| {
                    WorldError::Nbt {
                        path: label.clone(),
                        source,
                    }
                })?;
                if let Some(clean) = clean {
                    nbt = clean;
                    reduced = true;
                    contents.reduced = true;
                }
            }
            if self.native && nbt.starts_with(b"PCHK") {
                if self.kind != ChunkKind::Terrain
                    // Fixed header, heightmap count, four table counts,
                    // section count and three trailing tick/entity counts.
                    || nbt.len() < 54
                    || nbt[4] != 4
                    || be(&nbt[5..]) as i32 != crate::DATA_VERSION
                    || be(&nbt[9..]) as i32 != x
                    || be(&nbt[13..]) as i32 != z
                {
                    return Err(invalid(label, "incompatible native terrain record"));
                }
            } else {
                if self.native || wrap {
                    crate::chunk::check_native_nbt(&nbt).map_err(|source| WorldError::Nbt {
                        path: label.clone(),
                        source,
                    })?;
                }
                if wrap {
                    payload = native_frame(&nbt)?;
                    compression = 0;
                    external = false;
                    timestamp = 0;
                }
                let chunk = Chunk::decode_within(nbt, [x, z], version, self.kind, tags);
                let empty = intake == Intake::Writable && matches!(chunk, Chunk::Empty(_));
                let error = |source| WorldError::Nbt {
                    path: label.clone(),
                    source,
                };
                let data = chunk.into_data().map_err(error)?;
                if empty && self.kind == ChunkKind::Entities {
                    return Ok(());
                }
                if empty && self.kind == ChunkKind::Terrain && data.has_void_biomes() {
                    contents.vacant.insert(slot);
                }
                if foreign {
                    let before = data.nbt.len();
                    let nbt = data.import_nbt(tags).map_err(error)?;
                    if reduced || nbt.len() != before {
                        let mut out = ZlibEncoder::new(Vec::new(), Compression::default());
                        out.write_all(&nbt)?;
                        payload = out.finish()?;
                        compression = 2;
                        // Another compressor may need more than a region can hold.
                        external |= (payload.len() + 5).div_ceil(SECTOR) > 255;
                    }
                }
            }
            slots.insert(
                slot,
                ChunkObject {
                    blob: blobs.put(&payload)?,
                    compression,
                    external,
                    timestamp,
                },
            );
            Ok(())
        })?;
        self.native |= wrap;
        self.slots.extend(slots);
        Ok(contents)
    }

    // Shared framing checks for map intake and private entity edits. The
    // latter must never put an original private frame in the public blob store.
    fn frames(
        &self,
        root: &Path,
        path: &str,
        sidecars: &mut BTreeSet<String>,
        mut visit: impl FnMut(Frame) -> Result<()>,
    ) -> Result<()> {
        self.coordinates(0)?;
        let mut file = File::open(root.join(path))?;
        let size = file.metadata()?.len();
        let (header_size, sector) = if self.native {
            (PUMP_HEADER, PUMP_SECTOR)
        } else {
            (HEADER, SECTOR)
        };
        // A full disk leaves such a file behind. It has no chunks to lose.
        if size == 0 {
            return Ok(());
        }
        if size < header_size as u64 || !size.is_multiple_of(sector as u64) {
            return Err(invalid(path, "invalid or truncated region"));
        }
        let mut header = vec![0; header_size];
        file.read_exact(&mut header)?;
        if self.native
            && (&header[..8] != PUMP_MAGIC
                || be(&header[8..]) as i32 != self.region[0]
                || be(&header[12..]) as i32 != self.region[1])
        {
            return Err(invalid(path, "invalid native region header"));
        }
        let mut ranges = Vec::new();
        for slot in 0..1024_u16 {
            let i = usize::from(slot);
            let (start, length) = if self.native {
                let entry = &header[PUMP_SECTOR + 8 * i..];
                (
                    u64::from(be(entry)) * sector as u64,
                    be(&entry[4..]) as usize,
                )
            } else {
                let word = be(&header[4 * i..]);
                (
                    u64::from(word >> 8) * sector as u64,
                    (word & 255) as usize * sector,
                )
            };
            if start == 0 && length == 0 {
                continue;
            }
            if length == 0
                || start < header_size as u64
                || start + length as u64 > size
                || length > MAX_NBT_BYTES
            {
                return Err(invalid(
                    format!("{path}[{slot}]"),
                    "sector range outside region",
                ));
            }
            ranges.push((start, length, slot));
        }
        ranges.sort_unstable();
        let mut end = 0;
        for (start, length, slot) in ranges {
            let [x, z] = self.coordinates(slot)?;
            let label = format!("{path}[{x},{z}]");
            if start < end {
                return Err(invalid(label, "overlapping sector allocations"));
            }
            end = start + length as u64;
            file.seek(SeekFrom::Start(start))?;
            let mut payload = Vec::new();
            let (compression, external, timestamp) = if self.native {
                payload.resize(length, 0);
                file.read_exact(&mut payload)?;
                (0, false, 0)
            } else {
                let mut prefix = [0; 5];
                file.read_exact(&mut prefix)?;
                let count = be(&prefix) as usize;
                let external = prefix[4] & 128 != 0;
                let codec = prefix[4] & 127;
                if !(1..=4).contains(&codec) {
                    return Err(invalid(label, "unsupported Anvil compression"));
                }
                if count < 1 || count > length - 4 || (external && (count != 1 || length != SECTOR))
                {
                    return Err(invalid(label, "invalid declared chunk length"));
                }
                if external {
                    let dir = path
                        .rsplit_once('/')
                        .ok_or_else(|| invalid(path, "invalid region path"))?
                        .0;
                    let sidecar = format!("{dir}/c.{x}.{z}.mcc");
                    if !sidecars.remove(&sidecar) {
                        return Err(invalid(sidecar, "missing external chunk"));
                    }
                    crate::tree::regular(&root.join(&sidecar))?;
                    File::open(root.join(&sidecar))?
                        .take(MAX_NBT_BYTES as u64 + 1)
                        .read_to_end(&mut payload)?;
                    if payload.is_empty() || payload.len() > MAX_NBT_BYTES {
                        return Err(invalid(sidecar, "invalid external chunk length"));
                    }
                } else {
                    payload.resize(count - 1, 0);
                    file.read_exact(&mut payload)?;
                }
                (
                    codec,
                    external,
                    be(&header[SECTOR + usize::from(slot) * 4..]),
                )
            };
            visit(Frame {
                slot,
                compression,
                external,
                timestamp,
                payload,
            })?;
        }
        Ok(())
    }

    pub(crate) fn export(&self, blobs: &BlobStore, path: &Path) -> Result<()> {
        let mut file = File::create_new(path)?;
        let mut writer = RegionWriter::new(self, &mut file)?;
        for (&slot, object) in &self.slots {
            let frame = Frame {
                slot,
                compression: object.compression,
                external: object.external,
                timestamp: object.timestamp,
                payload: blobs.get(object.blob)?,
            };
            let [x, z] = self.coordinates(slot)?;
            if frame.external {
                let sidecar = path.with_file_name(format!("c.{x}.{z}.mcc"));
                File::create_new(sidecar)?.write_all(&frame.payload)?;
            }
            writer.append(&frame)?;
        }
        writer.finish()
    }
}

// One slot at a time, shared by map export and the private region rewriter.
struct RegionWriter<'a> {
    file: &'a mut File,
    header: Vec<u8>,
    native: bool,
    offset: usize,
}

impl<'a> RegionWriter<'a> {
    fn new(index: &RegionIndex, file: &'a mut File) -> Result<Self> {
        let header = if index.native {
            let mut h = vec![0; PUMP_HEADER];
            h[..8].copy_from_slice(PUMP_MAGIC);
            h[8..12].copy_from_slice(&index.region[0].to_be_bytes());
            h[12..16].copy_from_slice(&index.region[1].to_be_bytes());
            h
        } else {
            vec![0; HEADER]
        };
        let sector = if index.native { PUMP_SECTOR } else { SECTOR };
        let offset = header.len() / sector;
        file.seek(SeekFrom::Start(header.len() as u64))?;
        Ok(Self {
            file,
            header,
            native: index.native,
            offset,
        })
    }

    fn append(&mut self, frame: &Frame) -> Result<()> {
        let i = usize::from(frame.slot);
        let sector = if self.native { PUMP_SECTOR } else { SECTOR };
        let length = if self.native {
            let j = PUMP_SECTOR + 8 * i;
            self.header[j..j + 4].copy_from_slice(&(self.offset as u32).to_be_bytes());
            self.header[j + 4..j + 8].copy_from_slice(&(frame.payload.len() as u32).to_be_bytes());
            self.file.write_all(&frame.payload)?;
            frame.payload.len()
        } else {
            let size = if frame.external {
                0
            } else {
                frame.payload.len()
            };
            let sectors = (size + 5).div_ceil(SECTOR);
            if sectors > 255 {
                return Err(invalid("region", "inline chunk too large"));
            }
            let location = ((self.offset as u32) << 8) | sectors as u32;
            self.header[4 * i..4 * i + 4].copy_from_slice(&location.to_be_bytes());
            self.header[SECTOR + 4 * i..SECTOR + 4 * i + 4]
                .copy_from_slice(&frame.timestamp.to_be_bytes());
            self.file.write_all(&(1 + size as u32).to_be_bytes())?;
            self.file
                .write_all(&[frame.compression | if frame.external { 128 } else { 0 }])?;
            if !frame.external {
                self.file.write_all(&frame.payload)?;
            }
            size + 5
        };
        let padding = length.next_multiple_of(sector) - length;
        self.file.write_all(&[0; SECTOR][..padding])?;
        self.offset += length.div_ceil(sector);
        Ok(())
    }

    fn finish(self) -> Result<()> {
        self.file.rewind()?;
        self.file.write_all(&self.header)?;
        Ok(())
    }
}
