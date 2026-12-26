//! Open and close a released menu for one online player on a running
//! instance. Uses the same console relay and permission as `hud.show`. The
//! answer says that the line is queued. The instance resolves the menu in its pinned
//! release and owns the view revision and action IDs of every window.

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
pub const PREFIX: &str = "atoll:menu ";

/// Internal relay payload.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Command {
    /// Open a page of a menu, replacing any open window.
    Open {
        /// Online player.
        player: PlayerId,
        /// Menu in the instance's pinned release.
        menu: ContentId,
        /// Zero-based page.
        page: u8,
        /// Locale override. Absent uses the client's locale.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        locale: Option<String>,
    },
    /// Close the player's menu, if one is open.
    Close {
        /// Online player.
        player: PlayerId,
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
    /// Online player on that instance.
    player: PlayerId,
    #[serde(flatten)]
    action: A,
}

#[derive(Serialize, Deserialize, JsonSchema)]
pub(crate) struct Open {
    /// Permanent menu identity in the instance's release.
    menu: ContentId,
    /// Zero-based page, 0 to 15.
    #[serde(default)]
    page: u8,
    /// Locale such as de-AT. Absent uses the player's client locale.
    #[serde(default)]
    locale: Option<String>,
}

#[derive(Serialize, Deserialize, JsonSchema)]
pub(crate) struct Close {}

trait Action: Serialize + serde::de::DeserializeOwned + JsonSchema + Send + 'static {
    fn command(&self, player: PlayerId) -> Result<Command, ApiError>;
}

impl Action for Open {
    fn command(&self, player: PlayerId) -> Result<Command, ApiError> {
        if self.page > 15
            || self
                .locale
                .as_ref()
                .is_some_and(|l| atoll_content::rich_text::normalize_locale(l).is_none())
        {
            return Err(ApiError::new(
                ErrorCode::InvalidInput,
                "Use a page from 0 to 15 and a locale such as de-AT",
            ));
        }
        Ok(Command::Open {
            player,
            menu: self.menu,
            page: self.page,
            locale: self.locale.clone(),
        })
    }
}

impl Action for Close {
    fn command(&self, player: PlayerId) -> Result<Command, ApiError> {
        Ok(Command::Close { player })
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
        let command = self.action.command(self.player)?;
        let payload = serde_json::to_string(&command)
            .map_err(|_| ApiError::new(ErrorCode::Internal, "Invalid menu command"))?;
        let line = ConsoleCommand {
            network_id: self.network_id,
            group_id: self.group_id,
            instance_id: self.instance_id,
            generation: self.generation,
            command: format!("{PREFIX}{payload}"),
        };
        let mut prepared = queue(line, &[self.player], tx, store, scope, now)?;
        prepared.impact.changes = json!({
            "network_id": self.network_id, "instance": self.instance_id,
            "generation": self.generation, "player": self.player,
            "action": self.action,
        });
        prepared.impact.recovery = vec![
            "Delivery is queued. Check instance logs for rejection. Close it with menu.close."
                .into(),
        ];
        Ok(prepared)
    }
}
