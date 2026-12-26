//! A bootstrap grant belongs to one preparing generation. Only version numbers
//! survive the handoff. The next generation resolves the template afresh.

use std::{collections::BTreeMap, fmt};

use atoll_store::{ReadTransaction, Table, WriteTransaction, WriteTx};
use atoll_types::{ApiError, InstanceId, NetworkId, NodeId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use zeroize::Zeroize;

use crate::{Boundary, Intent, Phase, conflict, forbidden, repository::Snapshot};

/// One UTF-8 credential. Serialize only on the private node and startup links.
#[derive(Clone, Deserialize, Serialize, JsonSchema)]
#[serde(transparent)]
pub struct SecretValue(String);

impl SecretValue {
    /// Take ownership of a decrypted credential.
    pub fn new(value: String) -> Self {
        Self(value)
    }

    /// Borrow the value for its authorized consumer.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for SecretValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[redacted]")
    }
}

impl Drop for SecretValue {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

/// Private startup payload. Never part of an assignment or runtime report.
pub type ServiceSecrets = BTreeMap<String, SecretValue>;

/// Safe diagnostic used both at lookup and on the instance timeline.
pub fn missing_secret(name: &str, template: &str) -> String {
    format!("Cannot start template '{template}' because secret '{name}' is missing.")
}

/// A node can name only the placement, never a service, environment or secret.
#[derive(Clone, Copy, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SecretRequest {
    /// Network containing the deployment.
    pub network_id: NetworkId,
    /// Enrolled host.
    pub node_id: NodeId,
    /// Assigned instance.
    pub instance_id: InstanceId,
    /// Exact preparing process lifetime.
    pub generation: u64,
}

/// Immutable references resolved under the node's credential.
pub struct SecretGrant {
    /// Group name within this network.
    pub service: String,
    /// Group's deployment environment, independent of content promotion.
    pub environment: String,
    /// Published template name for diagnostics.
    pub template: String,
    /// Exact names from the assignment's pinned revision.
    pub names: Vec<String>,
}

#[derive(Serialize, Deserialize)]
struct Delivery {
    generation: u64,
    versions: BTreeMap<String, u32>,
}

// At most one row per replica. On a replacement, ignore the retired generation
// even if no new process has requested its credentials yet.
const DELIVERIES: Table<(NetworkId, InstanceId), Delivery> =
    Table::new("control.secret_versions", 1);

impl SecretRequest {
    /// Check ownership, enrollment and the generation on the delivery transaction.
    pub fn grant(
        &self,
        tx: &impl ReadTransaction,
        scope: Boundary,
    ) -> Result<SecretGrant, ApiError> {
        let state = Snapshot::for_node(tx, scope, self.network_id, self.node_id)?;
        let desired = &state.desired;
        let a = desired
            .assignments
            .get(&self.instance_id)
            .filter(|a| {
                a.node_id == self.node_id
                    && a.generation == self.generation
                    && a.intent == Intent::Run
                    && a.phase(&state.observed) == Phase::Preparing
            })
            .ok_or_else(forbidden)?;
        let group = desired.group(a.group_id)?;
        let node = desired.nodes.get(&self.node_id).ok_or_else(forbidden)?;
        if node.environment.as_ref() != Some(&group.environment) {
            return Err(forbidden());
        }
        let template = desired
            .templates
            .get(&a.template_id)
            .ok_or_else(forbidden)?;
        let manifest = desired.manifest(a.template_id, a.revision)?;
        if manifest.secrets.is_empty() {
            return Err(forbidden());
        }
        Ok(SecretGrant {
            service: group.name.clone(),
            environment: group.environment.clone(),
            template: template.name.clone(),
            names: manifest.secrets.clone(),
        })
    }

    /// Pin exactly one set of versions per lifetime, even if a response was
    /// lost. A retry spanning a rotation must start a fresh generation.
    pub fn record_versions(
        &self,
        tx: &mut WriteTx,
        versions: BTreeMap<String, u32>,
    ) -> Result<(), ApiError> {
        let key = (self.network_id, self.instance_id);
        if let Some(previous) = tx.get(DELIVERIES, &key)?
            && previous.value.generation == self.generation
        {
            if previous.value.versions != versions {
                let mut error =
                    conflict("A secret changed during startup. Start a new generation.");
                error.details = serde_json::json!({"reason":"secret_rotated"});
                return Err(error);
            }
            return Ok(());
        }
        tx.put(
            DELIVERIES,
            &key,
            &Delivery {
                generation: self.generation,
                versions,
            },
            None,
        )?;
        Ok(())
    }
}

/// Versions issued for a startup that has no confirmed exit.
pub struct RunningSecrets {
    /// Instance using the credentials.
    pub instance_id: InstanceId,
    /// Current process lifetime.
    pub generation: u64,
    /// Group name.
    pub service: String,
    /// Group's deployment environment.
    pub environment: String,
    /// Versions keyed by secret name.
    pub versions: BTreeMap<String, u32>,
}

/// Join handoffs to live placements in the same snapshot used to list secrets.
pub fn running_secrets(
    tx: &impl ReadTransaction,
    network: NetworkId,
) -> Result<Vec<RunningSecrets>, ApiError> {
    let state = Snapshot::load(tx, network)?;
    let mut running = Vec::new();
    for a in state.desired.assignments.values() {
        if !matches!(
            a.phase(&state.observed),
            // A detached monitor may be running before the agent can
            // acknowledge Starting, even after an agent crash.
            Phase::Preparing
                | Phase::Starting
                | Phase::Ready
                | Phase::Allocated
                | Phase::Draining
                | Phase::Saving
        ) || state
            .desired
            .manifest(a.template_id, a.revision)?
            .secrets
            .is_empty()
        {
            continue;
        }
        if let Some(delivery) = tx.get(DELIVERIES, &(network, a.id))?
            && delivery.value.generation == a.generation
        {
            let group = state.desired.group(a.group_id)?;
            running.push(RunningSecrets {
                instance_id: a.id,
                generation: a.generation,
                service: group.name.clone(),
                environment: group.environment.clone(),
                versions: delivery.value.versions,
            });
        }
    }
    Ok(running)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_handoff_round_trips_without_debug_output() {
        let values =
            ServiceSecrets::from([("db".into(), SecretValue::new("synthetic-value".into()))]);
        let decoded: ServiceSecrets =
            serde_json::from_slice(&serde_json::to_vec(&values).unwrap()).unwrap();
        assert!(!format!("{decoded:?}").contains("synthetic-value"));
        assert!(decoded["db"].expose() == "synthetic-value");
    }
}
