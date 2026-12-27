//! One cache per immutable dimension. A chunk that unloads and reloads still
//! belongs to the same snapshot. No connection state or ciphertext is shared.
use super::{CChunkData, EncodedChunk, PreparedBatch};
use crate::net::java::chunk_data::section_biomes;
use bytes::Bytes;
use pumpkin_data::packet::CURRENT_MC_VERSION;
use pumpkin_protocol::java::packet_encoder::{TCPNetworkEncoder, serialize_packet};
use pumpkin_util::math::vector2::Vector2;
use pumpkin_util::version::JavaMinecraftVersion;
use pumpkin_world::level::{Level, SyncChunk};
use rayon::prelude::*;
use rustc_hash::FxHashMap;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

const MAX_BYTES: usize = 32 * 1024 * 1024;
const MAX_ENTRIES: usize = 4096;
pub(crate) type Compression = Option<(usize, u32)>;

#[derive(Clone, Copy, Hash, Eq, PartialEq)]
struct Key {
    position: Vector2<i32>,
    protocol: i32,
    compression: Compression,
}

impl Key {
    fn new(chunk: &SyncChunk, version: JavaMinecraftVersion, compression: Compression) -> Self {
        Self {
            position: Vector2::new(chunk.x, chunk.z),
            protocol: version.protocol_version(),
            compression,
        }
    }
}

#[derive(Clone)]
pub(crate) struct Packet {
    pub(crate) payload: Bytes,
    pub(crate) frame: Bytes,
    bytes: usize,
}

impl Packet {
    fn encode(chunk: &SyncChunk, level: &Level, compression: Compression) -> Option<Self> {
        let biomes = section_biomes(chunk, level);
        let skylight = level.world_gen.load().dimension().has_skylight;
        let data = CChunkData::new(chunk, &biomes, skylight);
        // Packet listeners always receive the current version, before translation.
        let payload = serialize_packet(&data, &CURRENT_MC_VERSION).ok()?;
        let mut encoder = TCPNetworkEncoder::new(tokio::io::sink());
        if let Some(settings) = compression {
            encoder.set_compression(settings);
        }
        let mut frame = Vec::new();
        encoder.frame_packet(&payload, &mut frame).ok()?;
        let frame = Bytes::from(frame.into_boxed_slice());
        let mut bytes = frame.len();
        let payload = if encoder.is_compressing_packet(&payload) {
            bytes += payload.len();
            Bytes::copy_from_slice(&payload)
        } else {
            // The uncompressed frame ends with the original packet body.
            frame.slice(frame.len() - payload.len()..)
        };
        Some(Self {
            payload,
            frame,
            bytes,
        })
    }
}

#[derive(Default)]
struct State {
    packets: FxHashMap<Key, Arc<OnceLock<Option<Packet>>>>,
    // Only completed entries can be evicted. Concurrent misses for one key
    // wait on its cell while unrelated chunks can encode in parallel.
    fifo: VecDeque<(Key, usize)>,
    bytes: usize,
    encodes: u64,
    hits: u64,
}

impl State {
    fn evict(&mut self) -> bool {
        if let Some((key, bytes)) = self.fifo.pop_front() {
            self.packets.remove(&key);
            self.bytes -= bytes;
            true
        } else {
            false
        }
    }
}

#[derive(Default)]
pub(crate) struct StaticChunks(Mutex<State>);

impl StaticChunks {
    pub(crate) fn stats(&self) -> (u64, u64, usize, usize) {
        let state = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        (state.encodes, state.hits, state.fifo.len(), state.bytes)
    }

    fn get_or_encode(&self, key: Key, encode: impl FnOnce() -> Option<Packet>) -> Option<Packet> {
        let slot = {
            let mut state = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(slot) = state.packets.get(&key).cloned() {
                state.hits += 1;
                slot
            } else {
                if state.packets.len() >= MAX_ENTRIES && !state.evict() {
                    // Every slot is in flight. Let normal sender retries handle pressure.
                    return None;
                }
                state.encodes += 1;
                state.packets.entry(key).or_default().clone()
            }
        };
        slot.get_or_init(|| {
            let packet = encode();
            let mut state = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(packet) = &packet {
                let bytes = packet.bytes;
                state.bytes += bytes;
                state.fifo.push_back((key, bytes));
                while state.bytes > MAX_BYTES {
                    state.evict();
                }
            } else {
                state.packets.remove(&key);
            }
            packet
        })
        .clone()
    }

    pub(crate) fn packet(
        &self,
        chunk: &SyncChunk,
        level: &Level,
        version: JavaMinecraftVersion,
        compression: Compression,
    ) -> Option<Packet> {
        let key = Key::new(chunk, version, compression);
        self.get_or_encode(key, || Packet::encode(chunk, level, compression))
    }

    /// A warm center send avoids a round trip through the compute pool.
    /// An in-progress fill must wait on a worker, never on an async executor.
    pub(crate) fn ready(
        &self,
        chunk: &SyncChunk,
        version: JavaMinecraftVersion,
        compression: Compression,
    ) -> Option<Packet> {
        let key = Key::new(chunk, version, compression);
        let mut state = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let packet = state.packets.get(&key)?.get()?.clone()?;
        state.hits += 1;
        Some(packet)
    }

    pub(crate) fn batch(
        &self,
        batch: &PreparedBatch,
        level: &Level,
        compression: Compression,
    ) -> Vec<EncodedChunk> {
        batch
            .chunks
            .par_iter()
            .filter_map(|candidate| {
                let packet =
                    self.packet(&candidate.chunk, level, batch.target_version, compression)?;
                Some(EncodedChunk {
                    position: candidate.position,
                    revision: candidate.chunk.section.packet_revision(),
                    payload: packet.payload,
                    frame: Some(packet.frame),
                    chunk_ref: Arc::downgrade(&candidate.chunk),
                })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn key(x: i32) -> Key {
        Key {
            position: Vector2::new(x, -3),
            protocol: CURRENT_MC_VERSION.protocol_version(),
            compression: None,
        }
    }

    fn packet(bytes: usize) -> Option<Packet> {
        Some(Packet {
            payload: Bytes::from_static(b"body"),
            frame: Bytes::from_static(b"frame"),
            bytes,
        })
    }

    #[test]
    fn concurrent_joins_encode_once_and_distinguish_protocol_and_compression() {
        let chunks = StaticChunks::default();
        let calls = AtomicUsize::new(0);
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    let result = chunks.get_or_encode(key(0), || {
                        calls.fetch_add(1, Ordering::SeqCst);
                        packet(10)
                    });
                    assert_eq!(result.unwrap().frame, &b"frame"[..]);
                });
            }
        });
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(chunks.stats(), (1, 7, 1, 10));
        for other in [
            Key {
                protocol: key(0).protocol - 1,
                ..key(0)
            },
            Key {
                compression: Some((256, 4)),
                ..key(0)
            },
            key(1),
        ] {
            assert!(chunks.get_or_encode(other, || packet(10)).is_some());
        }
        assert_eq!(chunks.stats(), (4, 7, 4, 40));
    }

    #[test]
    fn failed_encodes_are_retryable_and_eviction_bounds_both_bytes_and_entries() {
        let chunks = StaticChunks::default();
        assert!(chunks.get_or_encode(key(0), || None).is_none());
        assert!(chunks.get_or_encode(key(0), || packet(MAX_BYTES)).is_some());
        for x in 1..=MAX_ENTRIES as i32 + 1 {
            assert!(chunks.get_or_encode(key(x), || packet(1)).is_some());
        }
        let (_, _, count, bytes) = chunks.stats();
        assert_eq!(count, MAX_ENTRIES);
        assert_eq!(bytes, MAX_ENTRIES);
        assert!(chunks.get_or_encode(key(0), || packet(5)).is_some());
        assert_eq!(chunks.stats().3, MAX_ENTRIES + 4);
    }
}
