use std::collections::{BTreeMap, BTreeSet};

use atoll_store::BlobId;
use atoll_types::{ApiError, ContentId, ReleaseId, Timestamp};
use serde::{Deserialize, Serialize};

use crate::{Compatibility, ContentRevision, Result, canonical_json, schema::invalid};

/// Wire version negotiated before serving any content.
pub const VERSION: u16 = 1;

/// Consumer roles bound to authenticated credentials.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConsumerKind {
    /// Game runtime.
    Server,
    /// Network edge.
    Proxy,
    /// Authorized staff preview.
    Studio,
}

/// First client frame. Claims can only restrict a server-issued grant.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Hello {
    /// Must equal [VERSION].
    pub version: u16,
    /// Authenticated logical instance name.
    pub consumer: String,
    /// Authenticated instance role.
    pub kind: ConsumerKind,
    /// Destination within the authenticated network.
    pub environment: String,
    /// Locally available capabilities.
    pub capabilities: BTreeSet<String>,
    /// Last completely verified projection, if available.
    pub cursor: Option<Cursor>,
}

/// Replaying requires the same network, scope, capabilities and exact base bytes.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Cursor {
    /// Committed deployment sequence.
    pub generation: u64,
    /// Authorization and projection fingerprint.
    pub projection: BlobId,
    /// Complete projected snapshot digest, including deployment identity.
    pub digest: BlobId,
}

/// A self-contained, authorized release. Only binary outputs need separate retrieval.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
    /// Verified base for the next change.
    pub cursor: Cursor,
    /// Absent only for the initial empty generation.
    pub release: Option<ReleaseId>,
    /// Server commit time, never refreshed by a cache read.
    pub published_at: Timestamp,
    /// Exact permitted payloads and references.
    pub entries: BTreeMap<ContentId, ContentRevision>,
    /// Authorized build outputs.
    pub artifacts: BTreeMap<String, BlobId>,
    /// Runtime and compiler requirements.
    pub compatibility: Compatibility,
}

impl Snapshot {
    /// Addresses to download and verify before staging, possibly repeated.
    pub fn artifact_ids(&self) -> impl Iterator<Item = BlobId> + '_ {
        self.artifacts
            .values()
            .copied()
            .chain(self.compatibility.allocation)
    }

    fn digest(&self) -> Result<BlobId> {
        // Struct fields and maps have stable order. Payloads are canonicalized
        // before distribution. Include the deployment even for empty changes.
        let bytes = serde_json::to_vec(&(
            VERSION,
            self.cursor.projection,
            self.cursor.generation,
            self.release,
            self.published_at,
            &self.entries,
            &self.artifacts,
            &self.compatibility,
        ))
        .map_err(atoll_store::Error::from)?;
        Ok(BlobId::digest(&bytes))
    }

    pub(crate) fn seal(&mut self) -> Result<()> {
        self.cursor.digest = self.digest()?;
        Ok(())
    }

    /// Reject mismatched deployment, payload or dependency pins before compilation.
    pub fn verify(&self) -> Result<()> {
        if self.cursor.digest != self.digest()?
            || self.release.is_some() != (self.cursor.generation != 0)
            || (self.release.is_none()
                && (!self.entries.is_empty() || self.artifact_ids().next().is_some()))
        {
            return Err(invalid("invalid projected manifest"));
        }
        crate::graph::validate_graph(&self.entries)?;
        for (id, row) in &self.entries {
            if *id != row.id
                || row.tombstone
                || row.revision == 0
                || BlobId::digest(&canonical_json(&row.payload).map_err(atoll_store::Error::from)?)
                    != row.digest
            {
                return Err(crate::schema::field_error(
                    *id,
                    "",
                    "invalid projected revision",
                ));
            }
        }
        Ok(())
    }

    pub(super) fn delta(&self, before: &Self) -> Change {
        Change {
            base: before.cursor,
            cursor: self.cursor,
            release: self.release,
            published_at: self.published_at,
            upsert: self
                .entries
                .iter()
                .filter(|(id, entry)| before.entries.get(id) != Some(entry))
                .map(|(id, entry)| (*id, entry.clone()))
                .collect(),
            removed: before
                .entries
                .keys()
                .filter(|id| !self.entries.contains_key(id))
                .copied()
                .collect(),
            artifacts: (self.artifacts != before.artifacts).then(|| self.artifacts.clone()),
            compatibility: (self.compatibility != before.compatibility)
                .then(|| self.compatibility.clone()),
        }
    }
}

/// One consecutive transition. Empty sets still advance the cursor.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Change {
    /// Exact required predecessor.
    pub base: Cursor,
    /// Result after applying the complete change.
    pub cursor: Cursor,
    /// New deployment.
    pub release: Option<ReleaseId>,
    /// Commit time.
    pub published_at: Timestamp,
    /// Complete replacements.
    pub upsert: BTreeMap<ContentId, ContentRevision>,
    /// Entries removed from this projection.
    pub removed: BTreeSet<ContentId>,
    /// Replacement output map, omitted when unchanged.
    pub artifacts: Option<BTreeMap<String, BlobId>>,
    /// Replacement requirements, omitted when unchanged.
    pub compatibility: Option<Compatibility>,
}

impl Change {
    /// Apply to a private copy. The old snapshot remains valid on any error.
    pub fn apply(self, before: &Snapshot) -> Result<Snapshot> {
        if before.cursor != self.base
            || self.base.generation.checked_add(1) != Some(self.cursor.generation)
            || self.base.projection != self.cursor.projection
        {
            return Err(invalid("missing or mismatched change base"));
        }
        let mut next = before.clone();
        next.entries.retain(|id, _| !self.removed.contains(id));
        next.entries.extend(self.upsert);
        if let Some(outputs) = self.artifacts {
            next.artifacts = outputs;
        }
        if let Some(compatibility) = self.compatibility {
            next.compatibility = compatibility;
        }
        next.cursor = self.cursor;
        next.release = self.release;
        next.published_at = self.published_at;
        next.verify()?;
        Ok(next)
    }
}

/// Consumer progress including a redacted diagnostic on failure.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    /// All referenced bytes are local and verified.
    Downloaded,
    /// Compilation and durable installation succeeded.
    Staged,
    /// All dependent sets switched.
    Activated,
    /// Failed validation, compilation or activation.
    Rejected(ApiError),
}

/// Progress evidence from one authenticated consumer.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Acknowledgement {
    /// Consumer sending the report.
    pub consumer: String,
    /// Deployment being reported.
    pub generation: u64,
    /// Consumer clock at the transition.
    pub at: Timestamp,
    /// Progress or rejection.
    pub phase: Phase,
}

impl Acknowledgement {
    /// Timestamp a transition at the caller.
    pub fn new(consumer: &str, generation: u64, phase: Phase) -> Self {
        Self {
            consumer: consumer.to_owned(),
            generation,
            at: Timestamp::now(),
            phase,
        }
    }
}

/// Why the publisher will send a fresh snapshot next.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResetReason {
    /// Unavailable, invalid or nonconsecutive base.
    Gap,
    /// Consumer lag exceeded the delivery window.
    SlowConsumer,
    /// Replay history is no longer available.
    Compacted,
    /// The authorized view changed.
    ProjectionChanged,
}

/// Consumer-to-publisher protocol, following version negotiation in [Hello].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClientMessage {
    /// Must be first and sent once.
    Hello(Hello),
    /// Record a transition.
    Ack(Acknowledgement),
    /// Request a permitted binary output by address.
    Fetch {
        /// Exact projected manifest.
        cursor: Cursor,
        /// Requested output.
        digest: BlobId,
    },
    /// Discard pending deltas and send a fresh authorized snapshot.
    Resync,
}

/// Publisher-to-consumer protocol.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ServerMessage {
    /// Full projection at one committed generation.
    Snapshot(Snapshot),
    /// A single ordered transition.
    Change(Change),
    /// Discard partial state. A snapshot follows automatically.
    Reset(ResetReason),
    /// Reconnect cursor was already current.
    Current(Cursor),
    /// Verified binary output, encoded as base64 in JSON.
    Artifact {
        /// Manifest authorizing this response.
        cursor: Cursor,
        /// BLAKE3 address.
        digest: BlobId,
        /// Complete object.
        #[serde(with = "base64_bytes")]
        bytes: Vec<u8>,
    },
}

mod base64_bytes {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use serde::{Deserialize, Deserializer, Serializer, de::Error};

    pub(super) fn serialize<S: Serializer>(bytes: &[u8], serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&STANDARD.encode(bytes))
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Vec<u8>, D::Error> {
        STANDARD
            .decode(String::deserialize(deserializer)?)
            .map_err(D::Error::custom)
    }
}
