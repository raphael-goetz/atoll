//! Private scene playback over the generation-fenced console relay.
//! One request occupies one line so a refused viewer never leaves a partial
//! audience queued. The server resolves the scene in its pinned release.

use atoll_control::{Boundary, Change, Prepared};
use atoll_store::{ReadTransaction, Store};
use atoll_types::{
    ApiError, ContentId, ErrorCode, GroupId, InstanceId, NetworkId, PlayerId, Timestamp,
    instances::ConsoleCommand,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::player_console::{Receipt, queue};

/// Reserved managed console prefix, consumed before the game dispatcher.
pub const PREFIX: &str = "atoll:scene ";

/// Instructions for one set of confirmed viewers.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Command {
    /// Play a scene in the instance's pinned release.
    Play {
        /// Permanent identity of the scene.
        scene: ContentId,
        /// One private playback per viewer.
        viewers: Vec<PlayerId>,
    },
    /// End each viewer's scene, including one the viewer cannot skip.
    Stop {
        /// The viewers whose scenes to end.
        viewers: Vec<PlayerId>,
    },
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Request<A> {
    network_id: NetworkId,
    group_id: GroupId,
    instance_id: InstanceId,
    /// Expected process lifetime from instance.list.
    generation: u64,
    /// Distinct online players on this instance. One command fits four viewers.
    #[schemars(length(min = 1, max = 4), extend("uniqueItems" = true))]
    viewers: Vec<PlayerId>,
    #[serde(flatten)]
    action: A,
}

#[derive(Serialize, Deserialize, JsonSchema)]
pub(crate) struct Play {
    /// Permanent scene ID in the instance's release.
    scene: ContentId,
}

#[derive(Serialize, Deserialize, JsonSchema)]
pub(crate) struct Stop {}

trait Action: Serialize + serde::de::DeserializeOwned + JsonSchema + Send + 'static {
    fn command(&self, viewers: Vec<PlayerId>) -> Command;
}

impl Action for Play {
    fn command(&self, viewers: Vec<PlayerId>) -> Command {
        Command::Play {
            scene: self.scene,
            viewers,
        }
    }
}

impl Action for Stop {
    fn command(&self, viewers: Vec<PlayerId>) -> Command {
        Command::Stop { viewers }
    }
}

impl<A: Action> Change for Request<A> {
    type Output = Receipt;

    fn preview(
        &self,
        tx: &impl ReadTransaction,
        store: &Store,
        scope: Boundary,
        now: Timestamp,
    ) -> Result<Prepared<Self::Output>, ApiError> {
        if !(1..=4).contains(&self.viewers.len())
            || self
                .viewers
                .iter()
                .enumerate()
                .any(|(i, v)| self.viewers[..i].contains(v))
        {
            return Err(ApiError::new(
                ErrorCode::InvalidInput,
                "Choose one to four different viewers on this instance",
            ));
        }
        let command = self.action.command(self.viewers.clone());
        let payload = serde_json::to_string(&command)
            .map_err(|_| ApiError::new(ErrorCode::Internal, "Invalid scene command"))?;
        let line = ConsoleCommand {
            network_id: self.network_id,
            group_id: self.group_id,
            instance_id: self.instance_id,
            generation: self.generation,
            command: format!("{PREFIX}{payload}"),
        };
        let mut prepared = queue(line, &self.viewers, tx, store, scope, now)?;
        prepared.impact.changes = json!({
            "network_id": self.network_id,
            "instance": self.instance_id, "generation": self.generation, "action": command,
        });
        prepared.impact.recovery = vec![
            "Delivery is queued. Check instance.logs for rejection. End a scene with scene.stop."
                .into(),
        ];
        Ok(prepared)
    }
}
