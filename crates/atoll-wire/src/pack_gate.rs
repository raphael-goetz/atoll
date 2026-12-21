//! Private proxy → managed backend payload. No client extension is needed.
//! The edge rejects this channel on both client packet tables. Only consume
//! it on a connection authenticated through trusted forwarding.

use atoll_types::ReleaseId;
use pumpkin_protocol::java::server::{config::SPluginMessage, play::SCustomPayload};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{WireError, encode};

/// Reserved for proxy-authored pack visibility updates.
pub const CHANNEL: &str = "atoll:pack_gate";
/// Maximum private payload accepted by either side.
pub const MAX_BYTES: usize = 16 * 1024;

/// Presentation of one layer, in manifest order.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Layer {
    /// Actual client push ID, preserved for reused layers.
    pub uuid: Uuid,
    /// Stable layer name in the pinned manifest.
    pub name: String,
    /// Whether this layer blocks activation.
    pub required: bool,
    /// Applied, with all dependencies available.
    pub usable: bool,
}

/// Full replacement for the viewer's previous presentation state.
/// A new backend receives the current snapshot before its Finish acknowledgement.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    /// Fresh connection identity, independent of the player's account.
    pub session: Uuid,
    /// Monotonic presentation revision within this connection.
    pub revision: u64,
    /// Target release, including during a hold.
    pub release: ReleaseId,
    /// The release is active. Individual optional layers may still be unavailable.
    pub ready: bool,
    /// Base first, overlays in increasing precedence.
    pub layers: Vec<Layer>,
}

impl Snapshot {
    /// Only a confirmed release can supply dependent content.
    pub fn active(&self) -> Option<ReleaseId> {
        self.ready.then_some(self.release)
    }

    /// Check a layer against the server's own immutable release pin.
    pub fn usable(&self, release: ReleaseId, layer: &str) -> bool {
        self.active() == Some(release)
            && self
                .layers
                .iter()
                .any(|entry| entry.name == layer && entry.usable)
    }

    /// Select custom models and blockstates only for an applied base.
    pub fn base_usable(&self, release: ReleaseId) -> bool {
        self.usable(release, "base")
    }

    /// Encode a serverbound custom payload for the backend's current packet table.
    pub fn packet(&self, in_play: bool) -> Result<Vec<u8>, WireError> {
        self.validate()?;
        let data = serde_json::to_vec(self).map_err(WireError::codec)?;
        if data.len() > MAX_BYTES {
            return Err(WireError::Invalid("oversized pack gate"));
        }
        if in_play {
            encode(&SCustomPayload {
                channel: CHANNEL,
                data: &data,
            })
        } else {
            encode(&SPluginMessage {
                channel: CHANNEL,
                data: &data,
            })
        }
    }

    /// Read the data field after the backend has checked the peer and channel.
    pub fn decode(data: &[u8]) -> Result<Self, WireError> {
        if data.len() > MAX_BYTES {
            return Err(WireError::Invalid("oversized pack gate"));
        }
        let state: Self =
            serde_json::from_slice(data).map_err(|_| WireError::Invalid("invalid pack gate"))?;
        state.validate()?;
        Ok(state)
    }

    fn validate(&self) -> Result<(), WireError> {
        if self.session.is_nil()
            || self.revision == 0
            || !(1..=32).contains(&self.layers.len())
            || self.layers[0].name != "base"
            || self.layers.iter().enumerate().any(|(i, layer)| {
                layer.uuid.is_nil()
                    || !(1..=64).contains(&layer.name.len())
                    || !layer
                        .name
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"-_".contains(&b))
                    || (layer.usable && !self.ready)
                    || (self.ready && layer.required && !layer.usable)
                    || self.layers[..i]
                        .iter()
                        .any(|old| old.uuid == layer.uuid || old.name == layer.name)
            })
        {
            return Err(WireError::Invalid("inconsistent pack gate"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode;

    #[test]
    fn both_tables_carry_the_same_bounded_snapshot() -> Result<(), WireError> {
        let release = ReleaseId::generate();
        let mut state = Snapshot {
            session: Uuid::from_u128(1),
            revision: 1,
            release,
            ready: true,
            layers: vec![Layer {
                uuid: Uuid::from_u128(2),
                name: "base".into(),
                required: true,
                usable: true,
            }],
        };
        let config = state.packet(false)?;
        let play = state.packet(true)?;
        let config = decode::<SPluginMessage>(&config)?;
        let play = decode::<SCustomPayload>(&play)?;
        assert_eq!((config.channel, play.channel), (CHANNEL, CHANNEL));
        assert_eq!(config.data, play.data);
        assert_eq!(Snapshot::decode(play.data)?, state);
        assert!(state.base_usable(release));
        assert!(!state.base_usable(ReleaseId::generate()));
        state.layers[0].usable = false;
        assert!(state.packet(false).is_err());
        assert!(Snapshot::decode(&serde_json::to_vec(&state).map_err(WireError::codec)?).is_err());
        state.ready = false;
        assert!(state.packet(true).is_ok());
        assert_eq!(state.active(), None);
        assert!(Snapshot::decode(&vec![0; MAX_BYTES + 1]).is_err());
        Ok(())
    }
}
