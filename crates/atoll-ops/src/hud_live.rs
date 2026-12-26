//! Show and clear a released HUD for one online player on a running instance,
//! so the CLI, MCP and Studio can test a HUD. Uses the same transactional
//! console relay and permission as `actor.spawn`. The operation
//! refuses a player without a confirmed seat on the instance. Its answer says
//! that the line is queued; the instance logs a later rejection.

use atoll_content::rich_text::Values;
use atoll_control::{Boundary, Change, Prepared};
use atoll_pack::{
    compiler::{Target, release_hud_registry},
    host::PackHost,
};
use atoll_store::{ReadTransaction, Storage, Store};
use atoll_types::{
    ApiError, ContentId, ErrorCode, GroupId, InstanceId, NetworkId, PlayerId, ReleaseId, Timestamp,
    instances::ConsoleCommand,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::player_console::{Receipt, queue};

/// Reserved managed console prefix, consumed before the game dispatcher.
pub const PREFIX: &str = "atoll:hud ";

/// Internal relay payload.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Command {
    /// Create or replace the presentation in `slot` for this player.
    Show {
        /// Online player.
        player: PlayerId,
        /// Caller-selected HUD number for this player.
        slot: u32,
        /// Content release on the instance.
        release: ReleaseId,
        /// HUD in that release.
        hud: ContentId,
        /// Locale override. Absent uses the client's locale.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        locale: Option<String>,
        /// Viewer-local substitutions.
        #[serde(default, skip_serializing_if = "Values::is_empty")]
        values: Values,
    },
    /// Remove one slot, or every HUD shown through this relay when absent.
    Clear {
        /// Online player.
        player: PlayerId,
        /// Slot to remove.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        slot: Option<u32>,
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
pub(crate) struct Show {
    /// Caller-selected HUD number for this player. Showing an used slot
    /// replaces its presentation.
    slot: u32,
    /// Published Java release provisioned on the target server.
    release: ReleaseId,
    /// Permanent HUD identity in the release.
    hud: ContentId,
    /// Locale such as de-AT. Absent uses the player's client locale.
    #[serde(default)]
    locale: Option<String>,
    /// Values for the HUD's bindings.
    #[serde(default)]
    values: Values,
}

#[derive(Serialize, Deserialize, JsonSchema)]
pub(crate) struct Clear {
    /// Slot to remove. Absent removes every HUD shown with hud.show.
    #[serde(default)]
    slot: Option<u32>,
}

trait Action: Serialize + serde::de::DeserializeOwned + JsonSchema + Send + 'static {
    fn command(
        &self,
        player: PlayerId,
        tx: &impl ReadTransaction,
        store: &Store,
        scope: Boundary,
    ) -> Result<Command, ApiError>;
}

impl Action for Show {
    fn command(
        &self,
        player: PlayerId,
        tx: &impl ReadTransaction,
        store: &Store,
        scope: Boundary,
    ) -> Result<Command, ApiError> {
        let scope = match scope {
            Boundary::Installation => "local".to_owned(),
            Boundary::Network(id) => format!("network:{id}"),
            Boundary::Group(id) => format!("group:{id}"),
            Boundary::Node(..) => {
                return Err(ApiError::new(ErrorCode::Forbidden, "Operator required"));
            }
        };
        let (info, published) = PackHost::inspect(tx, &scope, self.release, Target::Java26_4_1)?;
        let missing = || ApiError::new(ErrorCode::NotFound, "Released HUD not found");
        if !published {
            return Err(missing());
        }
        let bytes = store
            .blobs()
            .clone()
            .with_verify_on_read(true)
            .get(info.registry)
            .map_err(|_| ApiError::new(ErrorCode::Unavailable, "Invalid HUD registry"))?;
        let registry = release_hud_registry(&bytes)
            .map_err(|_| ApiError::new(ErrorCode::Unavailable, "Invalid HUD registry"))?;
        if registry.hud(self.hud).is_none() {
            return Err(missing());
        }
        if let Some(locale) = &self.locale {
            registry
                .preview(self.hud, locale, &self.values)
                .map_err(|e| ApiError::new(ErrorCode::InvalidInput, e.to_string()))?;
        }
        Ok(Command::Show {
            player,
            slot: self.slot,
            release: self.release,
            hud: self.hud,
            locale: self.locale.clone(),
            values: self.values.clone(),
        })
    }
}

impl Action for Clear {
    fn command(
        &self,
        player: PlayerId,
        _: &impl ReadTransaction,
        _: &Store,
        _: Boundary,
    ) -> Result<Command, ApiError> {
        Ok(Command::Clear {
            player,
            slot: self.slot,
        })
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
        let command = self.action.command(self.player, tx, store, scope)?;
        let payload = serde_json::to_string(&command)
            .map_err(|_| ApiError::new(ErrorCode::Internal, "Invalid HUD command"))?;
        if PREFIX.len() + payload.len() > atoll_types::instances::MAX_COMMAND {
            return Err(ApiError::new(
                ErrorCode::InvalidInput,
                "HUD command exceeds the relay limit; use fewer or shorter values",
            ));
        }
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
            "Delivery is queued. Check instance logs for rejection. Remove a HUD with hud.clear."
                .into(),
        ];
        Ok(prepared)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn show_fits_the_relay_with_a_few_values() -> Result<(), Box<dyn std::error::Error>> {
        let command = Command::Show {
            player: serde_json::from_value(json!("ffffffff-ffff-ffff-ffff-ffffffffffff"))?,
            slot: u32::MAX,
            release: ReleaseId::generate(),
            hud: ContentId::generate(),
            locale: Some("de-AT".into()),
            values: Values::from([(
                "coins".into(),
                atoll_content::rich_text::Value::Int(i64::MIN),
            )]),
        };
        let line = format!("{PREFIX}{}", serde_json::to_string(&command)?);
        assert_eq!(atoll_types::instances::console_command(&line)?, line);
        Ok(())
    }
}
