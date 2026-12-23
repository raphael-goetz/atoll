//! Spawn and clear custom mobs of a published release on a running instance.
//! Uses the same transactional console relay and permission as `actor.spawn`.
//! The receipt confirms queueing. Only the running instance knows whether its
//! release is the requested one. The number of mobs in a plan is from its last
//! report.

use atoll_control::{Boundary, Change, ListInstances, Prepared, Query, RuntimeReport};
use atoll_store::{BlobId, ReadTransaction, Store};
use atoll_types::{
    ApiError, ContentId, ErrorCode, GroupId, Impact, InstanceId, NetworkId, ReleaseId, Timestamp,
    instances::{ConsoleCommand, ConsoleReceipt},
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::actors::{Family, check_position, released};

/// Reserved managed console prefix, consumed before the game dispatcher.
pub const PREFIX: &str = "atoll:mob ";

/// Internal relay payload.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Command {
    /// Release, mob, verified registry digest, feet in blocks and yaw in
    /// whole degrees. The tuple leaves room for full-precision coordinates.
    Spawn(ReleaseId, ContentId, BlobId, [f64; 3], i16),
    /// Remove every mob, or those of one kind.
    Clear(Option<ContentId>),
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Request<A> {
    network_id: NetworkId,
    group_id: GroupId,
    instance_id: InstanceId,
    /// Expected process lifetime from instance.list.
    generation: u64,
    #[serde(flatten)]
    action: A,
}

#[derive(Serialize, Deserialize, JsonSchema)]
pub(crate) struct Spawn {
    /// Published Java release provisioned on the target server.
    release: ReleaseId,
    /// Permanent mob identity in the release.
    mob: ContentId,
    /// Absolute X, Y and Z of the feet in blocks. The place needs ground and
    /// room for the body.
    position: [f64; 3],
    /// Direction in whole degrees like the game's F3 screen: 0 south, 90
    /// west, 180 north, -90 east.
    #[serde(default)]
    #[schemars(range(min = -180, max = 180))]
    yaw: i16,
}

#[derive(Serialize, Deserialize, JsonSchema)]
pub(crate) struct Clear {
    /// Permanent mob identity. Absent removes the mobs of every kind.
    #[serde(default)]
    mob: Option<ContentId>,
}

trait Action: Serialize + serde::de::DeserializeOwned + JsonSchema + Send + 'static {
    fn command(
        &self,
        tx: &impl ReadTransaction,
        store: &Store,
        scope: Boundary,
    ) -> Result<Command, ApiError>;

    /// See [`Change::REPORTED`].
    const REPORTED: &'static [&'static str] = &[];

    /// How to undo it.
    const RECOVERY: &'static str;

    /// What the plan says about the mobs on the server.
    fn affected(&self, _: Option<&RuntimeReport>, _: &mut Impact) {}
}

impl Action for Spawn {
    const RECOVERY: &'static str = "Remove mobs with mob.clear.";

    fn command(
        &self,
        tx: &impl ReadTransaction,
        store: &Store,
        scope: Boundary,
    ) -> Result<Command, ApiError> {
        check_position(self.position)?;
        if !(-180..=180).contains(&self.yaw) {
            return Err(ApiError::new(
                ErrorCode::InvalidInput,
                "Yaw must be between -180 and 180",
            ));
        }
        let registry = released(tx, store, scope, self.release, self.mob, Family::Mob)?;
        Ok(Command::Spawn(
            self.release,
            self.mob,
            registry,
            self.position,
            self.yaw,
        ))
    }
}

impl Action for Clear {
    const REPORTED: &'static [&'static str] = &["mobs"];
    const RECOVERY: &'static str = "Removed mobs do not come back. Their places and health are lost. Place new ones with mob.spawn.";

    fn affected(&self, report: Option<&RuntimeReport>, impact: &mut Impact) {
        let which = if self.mob.is_some() {
            "mobs of this kind"
        } else {
            "mobs of every kind"
        };
        // The number is not part of the fingerprint, so it has no place in a
        // text that is.
        impact.warnings.push(format!(
            "Removes all {which} for good, those in the world and those saved for a later release. The number is from the server's last report and can change until then."
        ));
        impact.changes["mobs"] = report.and_then(|report| report.mobs.as_ref()).map_or(
            serde_json::Value::Null,
            |mobs| {
                let (live, saved) = mobs
                    .iter()
                    .filter(|(kind, _)| self.mob.is_none_or(|mob| mob == **kind))
                    .fold((0_u32, 0_u32), |(live, saved), (_, mobs)| {
                        (
                            live.saturating_add(mobs.live),
                            saved.saturating_add(mobs.saved),
                        )
                    });
                json!({"live": live, "saved": saved})
            },
        );
    }

    fn command(
        &self,
        _: &impl ReadTransaction,
        _: &Store,
        _: Boundary,
    ) -> Result<Command, ApiError> {
        Ok(Command::Clear(self.mob))
    }
}

impl<A: Action> Change for Request<A> {
    type Output = ConsoleReceipt;
    const REPORTED: &'static [&'static str] = A::REPORTED;

    fn preview(
        &self,
        tx: &impl ReadTransaction,
        store: &Store,
        scope: Boundary,
        now: Timestamp,
    ) -> Result<Prepared<Self::Output>, ApiError> {
        let command = self.action.command(tx, store, scope)?;
        let payload = serde_json::to_string(&command)
            .map_err(|_| ApiError::new(ErrorCode::Internal, "Invalid mob command"))?;
        if PREFIX.len() + payload.len() > atoll_types::instances::MAX_COMMAND {
            return Err(ApiError::new(
                ErrorCode::InvalidInput,
                "Mob command exceeds the relay limit",
            ));
        }
        let mut prepared = ConsoleCommand {
            network_id: self.network_id,
            group_id: self.group_id,
            instance_id: self.instance_id,
            generation: self.generation,
            command: format!("{PREFIX}{payload}"),
        }
        .preview(tx, store, scope, now)?;
        prepared.impact.changes = json!({
            "instance": self.instance_id, "generation": self.generation, "action": self.action,
        });
        prepared.impact.recovery = vec![
            "Delivery is queued. Check instance logs for rejection.".into(),
            A::RECOVERY.into(),
        ];
        let instances = ListInstances {
            network_id: self.network_id,
            group_id: Some(self.group_id),
        }
        .query(tx, scope)?;
        let instance = instances
            .iter()
            .find(|i| i.assignment.id == self.instance_id);
        self.action.affected(
            instance.and_then(|i| i.runtime.as_ref()),
            &mut prepared.impact,
        );
        if let Command::Spawn(_, _, registry, ..) = command {
            prepared.observed["registry"] = json!(registry);
        }
        Ok(prepared)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spawn_fits_the_relay_with_full_precision_coordinates()
    -> Result<(), Box<dyn std::error::Error>> {
        let command = Command::Spawn(
            ReleaseId::generate(),
            ContentId::generate(),
            BlobId::digest(b"registry"),
            [-f64::MIN_POSITIVE; 3],
            -180,
        );
        let line = format!("{PREFIX}{}", serde_json::to_string(&command)?);
        assert_eq!(atoll_types::instances::console_command(&line)?, line);
        Ok(())
    }
}
