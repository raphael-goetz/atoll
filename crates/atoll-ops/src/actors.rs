//! Generation-scoped actor controls. Use the same transactional delivery queue
//! and permission as an operator console line. The receipt confirms queueing.
//! Only the running instance can resolve a live alias or accept a clip.

use std::collections::BTreeMap;

use atoll_content::{ContentSet, Definition};
use atoll_control::{Boundary, Change, Prepared};
use atoll_pack::{
    compiler::{Target, TargetProfile},
    host::PackHost,
};
use atoll_store::{BlobId, ReadTransaction, Storage, Store};
use atoll_types::{
    ApiError, ContentId, ErrorCode, GroupId, InstanceId, NetworkId, ReleaseId, Timestamp,
    instances::{ConsoleCommand, ConsoleReceipt},
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

// The compiler also bakes furniture. Only an active rig definition with a
// matching graph is eligible. The server decodes the graph on delivery.
#[derive(Deserialize)]
struct Registry {
    target: TargetProfile,
    content: ContentSet,
    rigs: BTreeMap<ContentId, serde::de::IgnoredAny>,
}

/// Reserved managed console prefix. The server consumes even malformed
/// messages in this namespace before invoking the game command dispatcher.
pub const PREFIX: &str = "atoll:actor ";
/// Private compiler registry in the server's verified Kraken projection.
pub const REGISTRY_ARTIFACT: &str = "registry";

/// Internal relay payload. The spawn tuple leaves room in a 256-byte
/// console line for three full-precision coordinates and the registry digest.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Command {
    /// Alias, release, rig, verified registry digest and anchor in blocks.
    Spawn(u32, ReleaseId, ContentId, BlobId, [f64; 3]),
    /// Request a clip from the same model.
    Play {
        /// Existing alias.
        actor: u32,
        /// Exact clip name.
        clip: String,
    },
    /// Return to the bind pose.
    Stop {
        /// Existing alias.
        actor: u32,
    },
    /// Release every display and forget this alias.
    Remove {
        /// Existing alias.
        actor: u32,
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
    /// Caller-selected actor number within this running generation.
    actor: u32,
    #[serde(flatten)]
    action: A,
}

#[derive(Serialize, Deserialize, JsonSchema)]
pub(crate) struct Spawn {
    /// Published Java release provisioned on the target server.
    release: ReleaseId,
    /// Permanent rig identity in the release.
    rig: ContentId,
    /// Absolute X, Y and Z in blocks.
    position: [f64; 3],
}

#[derive(Serialize, Deserialize, JsonSchema)]
pub(crate) struct Play {
    /// Exact imported clip name.
    clip: String,
}

#[derive(Serialize, Deserialize, JsonSchema)]
pub(crate) struct Stop {}

#[derive(Serialize, Deserialize, JsonSchema)]
pub(crate) struct Remove {}

trait Action: Serialize + serde::de::DeserializeOwned + JsonSchema + Send + 'static {
    fn command(
        &self,
        actor: u32,
        tx: &impl ReadTransaction,
        store: &Store,
        scope: Boundary,
    ) -> Result<Command, ApiError>;
}

/// Definitions that a running instance can place in its world.
#[derive(Clone, Copy)]
pub(crate) enum Family {
    Rig,
    Mob,
}

/// Refuse a place outside the world border, in blocks.
pub(crate) fn check_position([x, y, z]: [f64; 3]) -> Result<(), ApiError> {
    if x.abs() <= 3.0e7 && z.abs() <= 3.0e7 && y.abs() <= 2.0e7 {
        return Ok(());
    }
    Err(ApiError::new(ErrorCode::InvalidInput, "Invalid position"))
}

/// Digest of the private registry of a published Java pack that has this
/// definition with a baked rig.
pub(crate) fn released(
    tx: &impl ReadTransaction,
    store: &Store,
    scope: Boundary,
    release: ReleaseId,
    id: ContentId,
    family: Family,
) -> Result<BlobId, ApiError> {
    let scope = match scope {
        Boundary::Installation => "local".to_owned(),
        Boundary::Network(id) => format!("network:{id}"),
        Boundary::Group(id) => format!("group:{id}"),
        Boundary::Node(..) => {
            return Err(ApiError::new(ErrorCode::Forbidden, "Operator required"));
        }
    };
    let target = Target::Java26_4_1;
    let (info, published) = PackHost::inspect(tx, &scope, release, target)?;
    let missing = || {
        let message = match family {
            Family::Rig => "Released actor rig not found",
            Family::Mob => "Released mob not found",
        };
        ApiError::new(ErrorCode::NotFound, message)
    };
    if !published {
        return Err(missing());
    }
    let unavailable = || ApiError::new(ErrorCode::Unavailable, "Invalid actor registry");
    let bytes = store
        .blobs()
        .clone()
        .with_verify_on_read(true)
        .get(info.registry)
        .map_err(|_| unavailable())?;
    let registry: Registry = serde_json::from_slice(&bytes).map_err(|_| unavailable())?;
    if registry.target != target.profile() {
        return Err(unavailable());
    }
    let definition = registry.content.entry(id).map(|entry| &entry.definition);
    let rig = match (family, definition) {
        (Family::Rig, Some(Definition::Rig(_))) => id,
        (Family::Mob, Some(Definition::Mob(mob))) => mob.model,
        _ => return Err(missing()),
    };
    if !registry.rigs.contains_key(&rig) {
        return Err(missing());
    }
    Ok(info.registry)
}

impl Action for Spawn {
    fn command(
        &self,
        actor: u32,
        tx: &impl ReadTransaction,
        store: &Store,
        scope: Boundary,
    ) -> Result<Command, ApiError> {
        check_position(self.position)?;
        let registry = released(tx, store, scope, self.release, self.rig, Family::Rig)?;
        Ok(Command::Spawn(
            actor,
            self.release,
            self.rig,
            registry,
            self.position,
        ))
    }
}

impl Action for Play {
    fn command(
        &self,
        actor: u32,
        _: &impl ReadTransaction,
        _: &Store,
        _: Boundary,
    ) -> Result<Command, ApiError> {
        if self.clip.trim().is_empty()
            || self.clip.chars().any(char::is_control)
            || self.clip == "atoll:rest"
        {
            return Err(ApiError::new(ErrorCode::InvalidInput, "Invalid clip name"));
        }
        Ok(Command::Play {
            actor,
            clip: self.clip.clone(),
        })
    }
}

impl Action for Stop {
    fn command(
        &self,
        actor: u32,
        _: &impl ReadTransaction,
        _: &Store,
        _: Boundary,
    ) -> Result<Command, ApiError> {
        Ok(Command::Stop { actor })
    }
}

impl Action for Remove {
    fn command(
        &self,
        actor: u32,
        _: &impl ReadTransaction,
        _: &Store,
        _: Boundary,
    ) -> Result<Command, ApiError> {
        Ok(Command::Remove { actor })
    }
}

impl<A: Action> Change for Request<A> {
    type Output = ConsoleReceipt;

    fn preview(
        &self,
        tx: &impl ReadTransaction,
        store: &Store,
        scope: Boundary,
        now: Timestamp,
    ) -> Result<Prepared<Self::Output>, ApiError> {
        let command = self.action.command(self.actor, tx, store, scope)?;
        let payload = serde_json::to_string(&command)
            .map_err(|_| ApiError::new(ErrorCode::Internal, "Invalid actor command"))?;
        if PREFIX.len() + payload.len() > atoll_types::instances::MAX_COMMAND {
            return Err(ApiError::new(
                ErrorCode::InvalidInput,
                "Actor command exceeds the relay limit",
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
            "instance": self.instance_id, "generation": self.generation, "actor": self.actor,
            "action": self.action,
        });
        prepared.impact.recovery = vec![
            "Delivery is queued. Check instance logs for rejection. Remove an actor with actor.remove.".into()
        ];
        if let Command::Spawn(_, _, _, registry, _) = command {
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
            u32::MAX,
            ReleaseId::generate(),
            ContentId::generate(),
            BlobId::digest(b"registry"),
            [-f64::MIN_POSITIVE; 3],
        );
        let line = format!("{PREFIX}{}", serde_json::to_string(&command)?);
        assert_eq!(atoll_types::instances::console_command(&line)?, line);
        Ok(())
    }
}
