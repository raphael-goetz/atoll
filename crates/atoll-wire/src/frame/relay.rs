//! Reuse validated compression bodies only. Cipher state and the length prefix
//! always belong to the outgoing connection.

use std::{
    hash::{BuildHasher, RandomState},
    sync::{Arc, Mutex},
};

use pumpkin_data::packet::clientbound::play;

use super::{WireError, inflate, read_varint};

/// One fully validated inbound packet. Inspect it using [Self::packet] before
/// passing it to [super::FrameWriter::write_batch].
pub struct RelayFrame(Body);

enum Body {
    Plain(Vec<u8>),
    Compressed(Arc<Validated>),
}

struct Validated {
    packet: Vec<u8>,
    body: Vec<u8>,
}

impl From<Vec<u8>> for RelayFrame {
    fn from(packet: Vec<u8>) -> Self {
        Self(Body::Plain(packet))
    }
}

impl RelayFrame {
    /// Complete decoded ID and payload, including on an exact cache hit.
    pub fn packet(&self) -> &[u8] {
        match &self.0 {
            Body::Plain(bytes) => bytes,
            Body::Compressed(frame) => &frame.packet,
        }
    }

    /// Storage charged to the bounded relay queue, including retained zlib bytes.
    pub fn retained_bytes(&self) -> usize {
        match &self.0 {
            Body::Plain(bytes) => bytes.capacity(),
            Body::Compressed(frame) => frame.packet.capacity() + frame.body.capacity(),
        }
    }

    /// Take the decoded packet for inspection or a protocol transition.
    pub fn into_packet(self) -> Vec<u8> {
        match self.0 {
            Body::Plain(bytes) => bytes,
            Body::Compressed(frame) => Arc::try_unwrap(frame)
                .map_or_else(|shared| shared.packet.clone(), |owned| owned.packet),
        }
    }

    pub(super) fn compressed(&self, threshold: Option<usize>) -> Option<&[u8]> {
        match &self.0 {
            Body::Compressed(frame) if threshold.is_some_and(|t| frame.packet.len() >= t) => {
                Some(&frame.body)
            }
            _ => None,
        }
    }
}

// Direct mapping avoids a global eviction lock. A slot retains at most 64 KiB
// of payload and wire data combined, for a 16 MiB ceiling per listener.
const SLOTS: usize = 256;
const SLOT_BYTES: usize = 64 * 1024;

struct Cache {
    hash: RandomState,
    slots: Vec<Mutex<Option<Arc<Validated>>>>,
}

/// Shared by backend readers on one proxy listener. Only complete, validated
/// Java chunk frames are cached. Hash collisions never authorize reuse.
#[derive(Clone)]
pub struct ChunkCache(Arc<Cache>);

impl Default for ChunkCache {
    fn default() -> Self {
        Self(Arc::new(Cache {
            hash: RandomState::new(),
            slots: (0..SLOTS).map(|_| Mutex::default()).collect(),
        }))
    }
}

impl ChunkCache {
    pub(super) fn decode(
        &self,
        body: Vec<u8>,
        offset: usize,
        declared: usize,
    ) -> Result<RelayFrame, WireError> {
        let slot = (body.capacity() + declared < SLOT_BYTES)
            .then(|| &self.0.slots[self.0.hash.hash_one(&body) as usize % SLOTS]);
        if let Some(slot) = slot {
            let guard = slot
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(hit) = guard.as_ref().filter(|hit| hit.body == body) {
                return Ok(RelayFrame(Body::Compressed(hit.clone())));
            }
        }
        let packet = inflate(&body[offset..], declared)?;
        let chunk =
            read_varint(&mut packet.as_slice()).is_ok_and(|id| id == play::LEVEL_CHUNK_WITH_LIGHT);
        let frame = Arc::new(Validated { packet, body });
        if chunk && let Some(slot) = slot {
            *slot
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(frame.clone());
        }
        Ok(RelayFrame(Body::Compressed(frame)))
    }
}
