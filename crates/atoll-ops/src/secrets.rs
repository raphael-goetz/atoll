//! Service credentials are sealed under the control host's separate secrets.key.
//! The network, deployment environment, group, name and version authenticate
//! each ciphertext. Only a preparing assignment gets values. A running process
//! keeps its startup snapshot until it exits.

mod delivery;

use std::collections::BTreeMap;

use atoll_control::{
    Boundary, ListEnvironments, ListNetworks, MAX_SECRET_BYTES, Query, SecretValue,
    valid_secret_name,
};
use atoll_store::{ReadTransaction, Storage, Store, Table, WriteTransaction, WriteTx};
use atoll_types::{ApiError, ErrorCode, InstanceId, NetworkId, Timestamp};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use zeroize::Zeroizing;

use crate::{
    Context, Impact, Mutation, Operation, Preview, ReadOperation, RegistrationError, Registry,
    Risk, WriteServices, control::boundary, sealing,
};

pub(crate) use delivery::Bootstrap;

const SECRETS: Table<Key, Stored> = Table::new("secrets.values", 1);
const KEY_FILE: &str = "secrets.key";

pub(super) fn register(registry: &mut Registry) -> Result<(), RegistrationError> {
    registry.register_read(List)?;
    registry.register_mutation(Set)?;
    registry.register_mutation(Delete)
}

#[derive(Serialize, Deserialize)]
struct Stored {
    version: u32,
    // Preserve the last version on deletion. Recreating the same name must
    // not make an older process look current or satisfy an old startup retry.
    sealed: Option<sealing::Sealed>,
    updated_at: Timestamp,
}

/// Scope of a credential stored before a network was selected.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SecretScope {
    /// Deployment environment.
    pub environment: String,
    /// Group name.
    pub service: String,
}

// The original three-element JSON key remains readable by the operator.
// Never guess which network should receive an installation's old credentials.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(untagged)]
enum Key {
    Unbound([String; 3]),
    Network(NetworkId, [String; 3]),
}

impl Key {
    fn new(
        network: Option<NetworkId>,
        environment: &str,
        service: &str,
        name: &str,
    ) -> Result<Self, ApiError> {
        for (path, part) in [
            ("/environment", environment),
            ("/service", service),
            ("/name", name),
        ] {
            if !valid_secret_name(part) {
                return Err(invalid(
                    path,
                    "Use 1 to 64 lowercase letters, digits, dots, dashes or underscores",
                ));
            }
        }
        let parts = [environment.to_owned(), service.to_owned(), name.to_owned()];
        Ok(match network {
            Some(id) => Self::Network(id, parts),
            None => Self::Unbound(parts),
        })
    }

    fn network(&self) -> Option<NetworkId> {
        match self {
            Self::Unbound(_) => None,
            Self::Network(id, _) => Some(*id),
        }
    }

    fn parts(&self) -> &[String; 3] {
        match self {
            Self::Unbound(parts) | Self::Network(_, parts) => parts,
        }
    }

    fn aad(&self, version: u32) -> String {
        let [env, service, name] = self.parts();
        let prefix = match self {
            Self::Unbound(_) => "atoll.secret.v1".into(),
            Self::Network(id, _) => format!("atoll.secret.v2\0{id}"),
        };
        format!("{prefix}\0{env}\0{service}\0{name}\0{version}")
    }

    fn resource(&self) -> String {
        let network = self
            .network()
            .map_or_else(|| "unbound".into(), |id| id.to_string());
        format!("secret:{network}/{}", self.parts().join("/"))
    }

    fn changed(&self, version: u32) -> Changed {
        let [environment, service, name] = self.parts().clone();
        Changed {
            network_id: self.network(),
            environment,
            service,
            name,
            version,
        }
    }
}

fn invalid(path: &str, message: &str) -> ApiError {
    let mut error = ApiError::new(ErrorCode::InvalidInput, message.to_owned());
    error.details = json!({ "path": path });
    error
}

fn unavailable() -> ApiError {
    ApiError::new(ErrorCode::Unavailable, "Secret key unavailable")
}

fn not_found() -> ApiError {
    ApiError::new(ErrorCode::NotFound, "No such secret in this scope")
}

fn denied() -> ApiError {
    ApiError::new(
        ErrorCode::Forbidden,
        "Select a network you manage or the whole installation",
    )
}

fn network_filter(
    ctx: &Context,
    requested: Option<NetworkId>,
) -> Result<Option<NetworkId>, ApiError> {
    match boundary(ctx)? {
        Boundary::Installation => Ok(requested),
        Boundary::Network(id) if requested.is_none_or(|other| other == id) => Ok(Some(id)),
        _ => Err(denied()),
    }
}

fn network_for_change(
    ctx: &Context,
    tx: &impl ReadTransaction,
    requested: Option<NetworkId>,
) -> Result<Option<NetworkId>, ApiError> {
    let requested = network_filter(ctx, requested)?;
    let networks = (ListNetworks {}).query(tx, boundary(ctx)?)?;
    match (requested, networks.as_slice()) {
        (Some(id), _) if networks.iter().any(|network| network.id == id) => Ok(Some(id)),
        (Some(_), _) => Err(invalid("/network_id", "Select an existing network")),
        (None, []) => Ok(None),
        (None, [network]) => Ok(Some(network.id)),
        (None, _) => Err(invalid("/network_id", "Select the network for this secret")),
    }
}

// Never decrypt values for a plan. The node still resolves the current
// versions under its own credential after the checkpoint and restart.
pub(crate) fn require_names(
    tx: &impl ReadTransaction,
    network: NetworkId,
    grant: &atoll_control::SecretGrant,
) -> Result<(), ApiError> {
    for name in &grant.names {
        let key = Key::new(Some(network), &grant.environment, &grant.service, name)?;
        if !tx
            .get(SECRETS, &key)?
            .is_some_and(|row| row.value.sealed.is_some())
        {
            return Err(ApiError::new(
                ErrorCode::NotFound,
                atoll_control::missing_secret(name, &grant.template),
            ));
        }
    }
    Ok(())
}

fn open(store: &Store, key: &Key, stored: &Stored) -> Result<String, ApiError> {
    let sealed = stored.sealed.as_ref().ok_or_else(not_found)?;
    let node = sealing::existing(store.data_dir(), KEY_FILE).map_err(|_| unavailable())?;
    let bytes =
        sealing::open(&node, &key.aad(stored.version), sealed).map_err(|_| unavailable())?;
    String::from_utf8(bytes.to_vec()).map_err(|_| unavailable())
}

/// Read an unbound installation credential. Assigned services use the
/// credential-checked node operation and never fall back to this scope.
pub fn reveal(
    store: &Store,
    scope: &SecretScope,
    name: &str,
) -> Result<Zeroizing<String>, ApiError> {
    let key = Key::new(None, &scope.environment, &scope.service, name)?;
    let stored = store
        .read(|tx| tx.get(SECRETS, &key))?
        .ok_or_else(not_found)?;
    open(store, &key, &stored.value).map(Zeroizing::new)
}

#[derive(Serialize, JsonSchema)]
struct Generation {
    network_id: NetworkId,
    instance_id: InstanceId,
    generation: u64,
    /// Version delivered to this process before it started.
    version: u32,
}

#[derive(Serialize, JsonSchema)]
struct Summary {
    /// Absent for an unbound credential, which no server can fetch.
    network_id: Option<NetworkId>,
    environment: String,
    service: String,
    name: String,
    version: u32,
    updated_at: Timestamp,
    /// A deleted secret stays visible until its last user exits.
    deleted: bool,
    /// Running lifetimes to replace after a rotation or deletion.
    stale_generations: Vec<Generation>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Filter {
    /// Limit to one network within the current scope.
    network_id: Option<NetworkId>,
    environment: Option<String>,
    service: Option<String>,
}

struct List;

impl Operation for List {
    type Input = Filter;
    type Output = Vec<Summary>;
    const NAME: &'static str = "secret.list";
    const SUMMARY: &'static str = "List service secrets and servers still using old versions";
    const DESCRIPTION: &'static str = "Returns names, versions and running generations to replace after rotation or deletion. Values are never returned.";
    const CAPABILITY: &'static str = "secrets.read";
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for List {
    async fn execute(&self, ctx: &Context, input: Filter) -> Result<Vec<Summary>, ApiError> {
        let store = ctx.service::<WriteServices>()?.store.clone();
        let network = network_filter(ctx, input.network_id)?;
        tokio::task::spawn_blocking(move || {
            store.read(|tx| {
                let mut rows = BTreeMap::new();
                for (key, row) in tx.scan(SECRETS)? {
                    let [environment, service, name] = key.parts();
                    if network.is_some() && key.network() != network
                        || input.environment.as_ref().is_some_and(|e| e != environment)
                        || input.service.as_ref().is_some_and(|s| s != service)
                    {
                        continue;
                    }
                    let summary = Summary {
                        network_id: key.network(),
                        environment: environment.clone(),
                        service: service.clone(),
                        name: name.clone(),
                        version: row.value.version,
                        updated_at: row.value.updated_at,
                        deleted: row.value.sealed.is_none(),
                        stale_generations: Vec::new(),
                    };
                    rows.insert(key, summary);
                }
                let networks: std::collections::BTreeSet<_> =
                    rows.keys().filter_map(Key::network).collect();
                for id in networks {
                    for running in atoll_control::running_secrets(tx, id)? {
                        for (name, version) in running.versions {
                            let key =
                                Key::new(Some(id), &running.environment, &running.service, &name)?;
                            if let Some(row) = rows.get_mut(&key)
                                && (row.deleted || row.version != version)
                            {
                                row.stale_generations.push(Generation {
                                    network_id: id,
                                    instance_id: running.instance_id,
                                    generation: running.generation,
                                    version,
                                });
                            }
                        }
                    }
                }
                Ok(rows
                    .into_values()
                    .filter(|row| !row.deleted || !row.stale_generations.is_empty())
                    .collect())
            })
        })
        .await
        .map_err(|_| unavailable())?
        .map_err(Into::into)
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SetInput {
    /// Defaults to the selected or only network.
    network_id: Option<NetworkId>,
    /// Deployment environment such as dev or production.
    environment: String,
    /// Name of the group that will use this secret.
    service: String,
    /// Secret name within the service.
    name: String,
    /// Use 8 bytes to 8 KiB with no leading or trailing whitespace. Setting an existing secret rotates it.
    #[schemars(with = "String", extend("writeOnly" = true, "format" = "password"))]
    value: SecretValue,
}

#[derive(Serialize, JsonSchema)]
struct Changed {
    network_id: Option<NetworkId>,
    environment: String,
    service: String,
    name: String,
    version: u32,
}

impl SetInput {
    fn key(&self, ctx: &Context, tx: &impl ReadTransaction) -> Result<Key, ApiError> {
        Key::new(
            network_for_change(ctx, tx, self.network_id)?,
            &self.environment,
            &self.service,
            &self.name,
        )
    }
}

fn next_version(row: Option<&atoll_store::Record<Stored>>) -> Result<u32, ApiError> {
    row.map_or(0, |row| row.value.version)
        .checked_add(1)
        .ok_or_else(|| {
            ApiError::new(
                ErrorCode::Conflict,
                "Secret versions exhausted. Use another name.",
            )
        })
}

struct Set;

impl Operation for Set {
    type Input = SetInput;
    type Output = Changed;
    const NAME: &'static str = "secret.set";
    const SUMMARY: &'static str = "Create or rotate a service secret";
    const DESCRIPTION: &'static str = "Use 8 bytes to 8 KiB with no leading or trailing whitespace. Seal the value for a network, deployment environment and group. New servers get the new value. Restart existing servers to replace their copies. Replacing a production value requires staff confirmation with ops.production.";
    const CAPABILITY: &'static str = "secrets.manage";
    const RISK: Risk = Risk::Write;
    const IDEMPOTENT: bool = false;
}

impl Mutation for Set {
    const SENSITIVE_INPUT: bool = true;

    fn normalized_input(input: &SetInput, _: &Value) -> Result<Value, ApiError> {
        Ok(json!({
            "network_id":input.network_id, "environment": input.environment,
            "service": input.service, "name": input.name,
            "value": blake3::hash(input.value.expose().as_bytes()).to_hex().to_string(),
        }))
    }

    fn preview(
        &self,
        ctx: &Context,
        input: &SetInput,
        state: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        let key = input.key(ctx, state)?;
        let value = input.value.expose();
        if !(8..=MAX_SECRET_BYTES).contains(&value.len()) || value.trim() != value {
            return Err(invalid(
                "/value",
                "Use 8 bytes to 8 KiB with no leading or trailing whitespace",
            ));
        }
        let current = state.get(SECRETS, &key)?;
        let version = next_version(current.as_ref())?;
        let rotation = current
            .as_ref()
            .is_some_and(|row| row.value.sealed.is_some());
        let mut approvals = Vec::new();
        if rotation
            && let Some(network_id) = key.network()
            && (ListEnvironments { network_id })
                .query(state, boundary(ctx)?)?
                .iter()
                .any(|env| env.name == input.environment && env.production)
        {
            approvals.push("ops.production".into());
        }
        let mut warnings = Vec::new();
        if key.network().is_none() {
            warnings.push("No network exists yet. Set the secret again after creating a network to use it on a server.".into());
        } else if rotation {
            warnings.push("Running servers keep the previous value until they restart.".into());
        }
        Ok(Preview {
            observed: json!({ "revision": current.as_ref().map(|row| row.version) }),
            impact: Impact {
                changes: json!({ "network_id":key.network(), "version": version, "rotation": rotation }),
                resources: vec![key.resource()],
                approvals,
                warnings,
                ..Impact::default()
            },
        })
    }

    fn apply(&self, ctx: &Context, input: SetInput, tx: &mut WriteTx) -> Result<Changed, ApiError> {
        let key = input.key(ctx, tx)?;
        let current = tx.get(SECRETS, &key)?;
        let version = next_version(current.as_ref())?;
        let data_dir = ctx.service::<WriteServices>()?.store.data_dir();
        // A correctly sized key from another installation must not split
        // the store across two keys. Authenticate one live entry under the
        // same writer and with the same key used to seal the new value.
        let sample = tx.scan(SECRETS)?.into_iter().find_map(|(key, row)| {
            row.value
                .sealed
                .map(|sealed| (key.aad(row.value.version), sealed))
        });
        let node = if let Some((aad, sealed)) = sample {
            let node = sealing::existing(data_dir, KEY_FILE).map_err(|_| unavailable())?;
            sealing::open(&node, &aad, &sealed).map_err(|_| {
                ApiError::new(ErrorCode::Unavailable,
                    "The secret key cannot open stored secrets. Restore the matching secrets.key before writing.")
            })?;
            node
        } else {
            sealing::open_or_create(data_dir, KEY_FILE).map_err(|_| unavailable())?
        };
        let sealed = sealing::seal(&node, &key.aad(version), input.value.expose().as_bytes())
            .map_err(|_| unavailable())?;
        let stored = Stored {
            version,
            sealed: Some(sealed),
            updated_at: Timestamp::now(),
        };
        tx.put(
            SECRETS,
            &key,
            &stored,
            Some(current.map_or(0, |row| row.version)),
        )?;
        Ok(key.changed(version))
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct DeleteInput {
    /// Defaults to the selected or only network.
    network_id: Option<NetworkId>,
    /// Delete an older credential which was never bound to a network.
    #[serde(default)]
    unbound: bool,
    environment: String,
    service: String,
    name: String,
}

impl DeleteInput {
    fn key(&self, ctx: &Context, tx: &impl ReadTransaction) -> Result<Key, ApiError> {
        let network = if self.unbound {
            if boundary(ctx)? != Boundary::Installation || self.network_id.is_some() {
                return Err(denied());
            }
            None
        } else {
            network_for_change(ctx, tx, self.network_id)?
        };
        Key::new(network, &self.environment, &self.service, &self.name)
    }
}

struct Delete;

impl Operation for Delete {
    type Input = DeleteInput;
    type Output = Changed;
    const NAME: &'static str = "secret.delete";
    const SUMMARY: &'static str = "Delete a service secret";
    const DESCRIPTION: &'static str = "Block starts that need this secret. Running servers retain their copies until exit. Older backups hold the sealed value until they expire.";
    const CAPABILITY: &'static str = "secrets.manage";
    const RISK: Risk = Risk::Destructive;
    const IDEMPOTENT: bool = true;
}

impl Mutation for Delete {
    fn preview(
        &self,
        ctx: &Context,
        input: &DeleteInput,
        state: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        let key = input.key(ctx, state)?;
        let current = state
            .get(SECRETS, &key)?
            .filter(|row| row.value.sealed.is_some())
            .ok_or_else(not_found)?;
        Ok(Preview {
            observed: json!({ "revision": current.version }),
            impact: Impact {
                changes: json!({ "network_id":key.network(), "deleted_version": current.value.version }),
                resources: vec![key.resource()],
                warnings: vec!["Servers that need this secret cannot start. Running servers keep their copy until exit.".into()],
                ..Impact::default()
            },
        })
    }

    fn apply(
        &self,
        ctx: &Context,
        input: DeleteInput,
        tx: &mut WriteTx,
    ) -> Result<Changed, ApiError> {
        let key = input.key(ctx, tx)?;
        let mut current = tx.get(SECRETS, &key)?.ok_or_else(not_found)?;
        current.value.sealed = None;
        current.value.updated_at = Timestamp::now();
        tx.put(SECRETS, &key, &current.value, Some(current.version))?;
        Ok(key.changed(current.value.version))
    }
}
