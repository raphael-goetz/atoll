//! Saved entities use Java NBT in both region formats. Scan one frame at a
//! time. A changed region is assembled in a private file, then replaced once.
//! Sidecars retain their codec, so either version works with either header.

use std::{
    collections::BTreeSet,
    fs::File,
    io::{Read, Write},
    path::Path,
};

use flate2::{
    Compression,
    write::{GzEncoder, ZlibEncoder},
};
use tempfile::NamedTempFile;
use xxhash_rust::{xxh32::xxh32, xxh64::xxh64};

use super::{RegionIndex, RegionWriter, expand};
use crate::{
    Result, WorldError,
    chunk::{ChunkKind, MAX_NBT_BYTES, links::Links},
    invalid,
    player_files::{Selector, publish},
    tree,
};

fn damaged() -> WorldError {
    invalid("entities", "Cannot read the server's saved entity links")
}

impl RegionIndex {
    pub(crate) fn player_links(
        &self,
        root: &Path,
        path: &str,
        sidecars: &mut BTreeSet<String>,
        who: Selector,
        links: &mut Links,
        erase: bool,
    ) -> Result<()> {
        if self.kind != ChunkKind::Entities {
            return Err(damaged());
        }
        let source = root.join(path);
        tree::regular(&source)?;
        let mut modified = BTreeSet::new();
        let mut external = BTreeSet::new();
        self.frames(root, path, sidecars, |frame| {
            let bytes = expand("entities", frame.compression, &frame.payload)?;
            if links
                .project(&bytes, self.coordinates(frame.slot)?, who, false)
                .map_err(|_| damaged())?
                .is_some()
                && erase
            {
                modified.insert(frame.slot);
            }
            if frame.external && erase {
                let [x, z] = self.coordinates(frame.slot)?;
                let dir = path.rsplit_once('/').ok_or_else(damaged)?.0;
                external.insert(format!("{dir}/c.{x}.{z}.mcc"));
            }
            Ok(())
        })?;
        if modified.is_empty() {
            return Ok(());
        }
        let dir = source.parent().ok_or_else(damaged)?;
        let mut temporary = NamedTempFile::new_in(dir)?;
        let mut writer = RegionWriter::new(self, temporary.as_file_mut())?;
        // Preserve the native superblock, reserved bytes and all timestamps.
        File::open(&source)?.read_exact(&mut writer.header)?;
        self.frames(root, path, &mut external, |mut frame| {
            if modified.remove(&frame.slot) {
                let original = expand("entities", frame.compression, &frame.payload)?;
                let cleaned = Links::default()
                    .project(&original, self.coordinates(frame.slot)?, who, true)
                    .map_err(|_| damaged())?
                    .ok_or_else(damaged)?;
                frame.payload = encode(frame.compression, &cleaned)?;
                if frame.external {
                    let [x, z] = self.coordinates(frame.slot)?;
                    publish(&dir.join(format!("c.{x}.{z}.mcc")), &frame.payload, None)?;
                }
            }
            writer.append(&frame)
        })?;
        if !modified.is_empty() || !external.is_empty() {
            return Err(damaged());
        }
        writer.finish()?;
        temporary.as_file().sync_all()?;
        temporary.persist(&source).map_err(|e| e.error)?;
        #[cfg(unix)]
        File::open(dir)?.sync_all()?;
        Ok(())
    }
}

fn encode(compression: u8, bytes: &[u8]) -> Result<Vec<u8>> {
    let output = match compression {
        0 => {
            let mut frame = (bytes.len() as u32).to_be_bytes().to_vec();
            frame.extend(xxh64(bytes, 0).to_be_bytes());
            frame.extend(zrip::compress(bytes, 1).map_err(|_| damaged())?);
            frame
        }
        1 => {
            let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
            encoder.write_all(bytes)?;
            encoder.finish()?
        }
        2 => {
            let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
            encoder.write_all(bytes)?;
            encoder.finish()?
        }
        3 => bytes.to_vec(),
        4 => java_lz4(bytes),
        _ => return Err(damaged()),
    };
    if output.len() > MAX_NBT_BYTES {
        return Err(damaged());
    }
    Ok(output)
}

// Java's block stream uses a masked checksum and a final empty block.
fn java_lz4(bytes: &[u8]) -> Vec<u8> {
    let mut output = Vec::new();
    for block in bytes.chunks(64 * 1024) {
        let compressed = lz4_flex::block::compress(block);
        let (magic, payload) = if compressed.len() < block.len() {
            (0x26, compressed.as_slice())
        } else {
            (0x16, block)
        };
        output.extend_from_slice(b"LZ4Block");
        output.push(magic);
        output.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        output.extend_from_slice(&(block.len() as u32).to_le_bytes());
        output.extend_from_slice(&(xxh32(block, 0x9747_b28c) & 0x0fff_ffff).to_le_bytes());
        output.extend_from_slice(payload);
    }
    output.extend_from_slice(b"LZ4Block\x16");
    output.extend_from_slice(&[0; 12]);
    output
}

#[cfg(test)]
mod tests;
