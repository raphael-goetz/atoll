//! Typed payload on the generation-fenced operator channel. Neither the
//! command nor the player identifier belongs in logs or in the outcome file.

use atoll_store::BlobId;
use atoll_types::{ContentId, InstanceId, OperationId, PlayerId, ReleaseId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Reserved on the authenticated runtime link only.
pub const PREFIX: &str = "atoll-item-v1";
/// Bounded, generation-local results read by the owning node.
pub const RECEIPTS: &str = "item-deliveries-v1.json";

/// One stack to resolve from the installed registry at execution time.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct DeliveryCommand {
    /// Control-generated correlation ID.
    pub request: OperationId,
    /// Expected release and exact Java build.
    pub release: ReleaseId,
    /// Digest of the trusted manifest.
    pub manifest: BlobId,
    /// Recipient on this instance.
    pub player: PlayerId,
    /// Permanent logical item identity.
    pub id: ContentId,
    /// Single-stack quantity, validated again by the engine.
    pub count: u8,
}

impl DeliveryCommand {
    /// Format only typed identifiers and a quantity, without any user text.
    pub fn line(&self) -> String {
        format!(
            "{PREFIX} {} {} {} {} {} {}",
            self.request, self.release, self.manifest, self.player, self.id, self.count
        )
    }

    /// Reject ambiguous encodings, malformed fields and trailing instructions.
    pub fn parse(line: &str) -> Option<Self> {
        let mut fields = line.split(' ');
        if fields.next()? != PREFIX {
            return None;
        }
        let value = Self {
            request: fields.next()?.parse().ok()?,
            release: fields.next()?.parse().ok()?,
            manifest: fields.next()?.parse().ok()?,
            player: fields.next()?.parse().ok()?,
            id: fields.next()?.parse().ok()?,
            count: fields.next()?.parse().ok()?,
        };
        (!value.player.0.is_nil() && (1..=99).contains(&value.count) && value.line() == line)
            .then_some(value)
    }
}

/// A missing result is inconclusive. Never repeat a grant on that basis.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryStatus {
    /// The request is pending or the generation no longer retains the result.
    Unknown,
    /// The engine inserted the complete stack.
    Delivered,
    /// No connected player with this ID.
    Offline,
    /// No empty main inventory slot.
    InventoryFull,
    /// The release, carrier, count or definition could not be used.
    Rejected,
    /// The engine stopped accepting work.
    Unavailable,
}

/// One managed process's recent results. No inventory or player data crosses
/// the workspace read boundary.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeliveryLog {
    /// Assigned instance.
    pub instance_id: InstanceId,
    /// Never reuse a receipt for a replacement process.
    pub generation: u64,
    /// Oldest first, at most the console queue's retention limit.
    pub results: std::collections::VecDeque<(OperationId, DeliveryStatus)>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use atoll_types::instances::console_command;

    #[test]
    fn only_a_single_canonical_instruction_fits_the_relay() {
        let request = DeliveryCommand {
            request: OperationId::generate(),
            release: ReleaseId::generate(),
            manifest: BlobId::digest(b"manifest"),
            player: "00000000-0000-4000-8000-000000000001".parse().unwrap(),
            id: ContentId::generate(),
            count: 99,
        };
        let line = request.line();
        assert!(DeliveryCommand::parse(console_command(&line).unwrap()) == Some(request));
        assert!(DeliveryCommand::parse(&format!("{line} extra")).is_none());
        assert!(DeliveryCommand::parse(&format!("{line}\nlist")).is_none());
        assert!(
            DeliveryCommand::parse(
                &DeliveryCommand {
                    count: 0,
                    ..request
                }
                .line()
            )
            .is_none()
        );
        assert!(
            DeliveryCommand::parse(
                &DeliveryCommand {
                    count: 100,
                    ..request
                }
                .line()
            )
            .is_none()
        );
    }
}
