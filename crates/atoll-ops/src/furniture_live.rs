//! Read and remove placed furniture of a running instance. A removal uses the
//! transactional console relay, and its receipt confirms queueing only. The
//! list is what the server wrote down when its furniture last changed.

use atoll_control::{Boundary, Change, Prepared};
use atoll_store::{ReadTransaction, Store};
use atoll_types::{
    ApiError, ContentId, ErrorCode, GroupId, InstanceId, NetworkId, PlayerId, Timestamp,
    instances::{ConsoleCommand, ConsoleReceipt},
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;

/// Reserved managed console prefix, consumed before the game dispatcher.
pub const PREFIX: &str = "atoll:furniture ";
/// Grant to see and remove the furniture of players.
pub const GRANT: &str = "furniture.manage";
/// Pieces in one page of the list, so that a page fits one workspace read.
pub const PAGE: usize = 200;

/// Highest page number that anybody can ask for.
pub const LAST_PAGE: usize = 99;

/// Workspace file with one page of the list.
#[must_use]
pub fn page_file(page: usize) -> String {
    format!("furniture-v1-{page}.json")
}

/// What to remove, and the internal relay payload.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Target {
    /// One piece, by its ID from `furniture.list`.
    Piece(Uuid),
    /// Every piece of one kind, by the kind's permanent ID.
    Kind(ContentId),
}

/// One placed piece.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FurniturePiece {
    /// Permanent ID of the piece.
    pub id: Uuid,
    /// Permanent ID of its kind.
    pub kind: ContentId,
    /// Whether the running release has the kind. A piece without one is solid
    /// and invisible.
    pub known: bool,
    /// Block it was placed in, in the overworld.
    pub cell: [i32; 3],
    /// Player who placed it. Null for a piece of the map.
    pub owner: Option<PlayerId>,
    /// `ready`, or the change in progress: `placing`, `turning` or `removing`.
    pub state: String,
}

/// One page of the placed furniture of a process.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FurniturePage {
    /// Assigned instance.
    pub instance_id: InstanceId,
    /// Process lifetime that wrote the list.
    pub generation: u64,
    /// Pieces on all pages.
    pub total: usize,
    /// Number of pages, at least one.
    pub pages: usize,
    /// Pieces of this page in ID order.
    pub pieces: Vec<FurniturePiece>,
}

/// Input of `furniture.remove`.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Remove {
    network_id: NetworkId,
    group_id: GroupId,
    instance_id: InstanceId,
    /// Expected process lifetime from instance.list.
    generation: u64,
    /// One piece, or every piece of one kind.
    target: Target,
}

impl Change for Remove {
    type Output = ConsoleReceipt;
    const PERSON: bool = true;

    fn preview(
        &self,
        tx: &impl ReadTransaction,
        store: &Store,
        scope: Boundary,
        now: Timestamp,
    ) -> Result<Prepared<Self::Output>, ApiError> {
        let payload = serde_json::to_string(&self.target)
            .map_err(|_| ApiError::new(ErrorCode::Internal, "Invalid furniture command"))?;
        let mut prepared = ConsoleCommand {
            network_id: self.network_id,
            group_id: self.group_id,
            instance_id: self.instance_id,
            generation: self.generation,
            command: format!("{PREFIX}{payload}"),
        }
        .preview(tx, store, scope, now)?;
        prepared.impact.changes = json!({
            "instance": self.instance_id, "generation": self.generation, "remove": self.target,
        });
        prepared.impact.warnings.push(match self.target {
            Target::Piece(_) => "Removes one piece that a player placed.".into(),
            Target::Kind(_) => {
                "Removes every piece of this kind in the world, whoever placed it, also those placed after this plan. furniture.list shows them and their number.".into()
            }
        });
        prepared.impact.recovery = vec![
            "Delivery is queued. Check furniture.list or instance logs for the result.".into(),
            "An owner who is on this server and not in creative mode gets the item back. With a full inventory they keep the piece. For everybody else, and if the item no longer exists, the piece is gone. Hand out a new item with item.deliver.".into(),
        ];
        Ok(prepared)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_removal_fits_the_relay_and_a_full_page_one_file_read()
    -> Result<(), Box<dyn std::error::Error>> {
        for target in [
            Target::Piece(Uuid::from_u128(u128::MAX)),
            Target::Kind(ContentId::generate()),
        ] {
            let line = format!("{PREFIX}{}", serde_json::to_string(&target)?);
            assert_eq!(atoll_types::instances::console_command(&line)?, line);
        }
        let piece = FurniturePiece {
            id: Uuid::from_u128(u128::MAX),
            kind: ContentId::generate(),
            known: false,
            cell: [-30_000_000, -2048, -30_000_000],
            owner: Some(PlayerId(Uuid::from_u128(u128::MAX))),
            state: "removing".into(),
        };
        let page = FurniturePage {
            instance_id: InstanceId::generate(),
            generation: u64::MAX,
            total: PAGE * 100,
            pages: 100,
            pieces: vec![piece; PAGE],
        };
        assert!(serde_json::to_vec(&page)?.len() <= 64 * 1024);
        Ok(())
    }
}
