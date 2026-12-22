//! Service secrets: credentials a game service needs at runtime, such as a
//! database password or an outside API key.
//!
//! Each secret belongs to one environment and one service. Its value is
//! sealed with ChaCha20-Poly1305 under the node's `secrets.key` file, with
//! the environment, service, name and version as associated data, so a
//! database edit cannot move a value to another scope or roll it back to an
//! older version. Only ciphertext enters the store, and therefore backups and
//! store snapshots. Values never appear in templates, artifacts, plans,
//! outputs, audit records or logs. Setting an existing secret rotates it: the
//! old value stops working at once.
//!
//! Grants: `secrets.read` lists names and versions; `secrets.manage` sets,
//! rotates and deletes. Both belong to the admin role. Services read values
//! only through [`reveal`] with their own scope.

use atoll_store::{ReadTransaction, Storage, Store, Table, WriteTransaction, WriteTx};
use atoll_types::{ApiError, ErrorCode, Timestamp};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use zeroize::Zeroizing;

use crate::{
    Context, Impact, Mutation, Operation, Preview, ReadOperation, RegistrationError, Registry,
    Risk, WriteServices, sealing,
};

const SECRETS: Table<(String, String, String), Stored> = Table::new("secrets.values", 1);
const KEY_FILE: &str = "secrets.key";
const MAX_VALUE: usize = 8 * 1024;

pub(super) fn register(registry: &mut Registry) -> Result<(), RegistrationError> {
    registry.register_read(List)?;
    registry.register_mutation(Set)?;
    registry.register_mutation(Delete)
}

#[derive(Serialize, Deserialize)]
struct Stored {
    version: u32,
    sealed: sealing::Sealed,
    updated_at: Timestamp,
}

/// Who may read a secret: exactly one environment and one service.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SecretScope {
    /// Environment such as `dev` or `production`.
    pub environment: String,
    /// Service such as a group or game name.
    pub service: String,
}

fn aad(scope: &SecretScope, name: &str, version: u32) -> String {
    format!(
        "atoll.secret.v1\0{}\0{}\0{name}\0{version}",
        scope.environment, scope.service
    )
}

fn valid(part: &str) -> bool {
    !part.is_empty()
        && part.len() <= 64
        && part
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"-_.".contains(&b))
}

fn invalid(path: &str, message: &str) -> ApiError {
    let mut error = ApiError::new(ErrorCode::InvalidInput, message.to_owned());
    error.details = json!({ "path": path });
    error
}

trait Scoped {
    fn scope(&self) -> SecretScope;
}

impl Scoped for SetInput {
    fn scope(&self) -> SecretScope {
        SecretScope {
            environment: self.environment.clone(),
            service: self.service.clone(),
        }
    }
}

impl Scoped for DeleteInput {
    fn scope(&self) -> SecretScope {
        SecretScope {
            environment: self.environment.clone(),
            service: self.service.clone(),
        }
    }
}

fn check(scope: &SecretScope, name: &str) -> Result<(String, String, String), ApiError> {
    for (path, part) in [
        ("/environment", &scope.environment),
        ("/service", &scope.service),
        ("/name", &name.to_owned()),
    ] {
        if !valid(part) {
            return Err(invalid(
                path,
                "Use 1 to 64 lowercase letters, digits, dots, dashes or underscores",
            ));
        }
    }
    Ok((
        scope.environment.clone(),
        scope.service.clone(),
        name.into(),
    ))
}

fn unavailable() -> ApiError {
    ApiError::new(ErrorCode::Unavailable, "Secret key unavailable")
}

fn not_found() -> ApiError {
    ApiError::new(ErrorCode::NotFound, "No such secret in this scope")
}

/// Read a value for a service running in `scope`. Another environment or
/// service gets the same answer as a missing secret.
pub fn reveal(
    store: &Store,
    scope: &SecretScope,
    name: &str,
) -> Result<Zeroizing<String>, ApiError> {
    let key = check(scope, name)?;
    let stored = store
        .read(|tx| tx.get(SECRETS, &key))?
        .ok_or_else(not_found)?;
    let node = sealing::existing(store.data_dir(), KEY_FILE).map_err(|_| unavailable())?;
    let bytes = sealing::open(
        &node,
        &aad(scope, name, stored.value.version),
        &stored.value.sealed,
    )
    .map_err(|_| unavailable())?;
    String::from_utf8(bytes.to_vec())
        .map(Zeroizing::new)
        .map_err(|_| unavailable())
}

/// One secret without its value.
#[derive(Serialize, JsonSchema)]
struct Summary {
    environment: String,
    service: String,
    name: String,
    /// Increases with every rotation.
    version: u32,
    updated_at: Timestamp,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Filter {
    /// Only this environment.
    #[serde(default)]
    environment: Option<String>,
    /// Only this service.
    #[serde(default)]
    service: Option<String>,
}

struct List;

impl Operation for List {
    type Input = Filter;
    type Output = Vec<Summary>;
    const NAME: &'static str = "secret.list";
    const SUMMARY: &'static str = "List service secrets by environment and service, without values";
    const DESCRIPTION: &'static str =
        "Values are never returned. Versions show when a secret was last rotated.";
    const CAPABILITY: &'static str = "secrets.read";
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for List {
    async fn execute(&self, ctx: &Context, input: Filter) -> Result<Vec<Summary>, ApiError> {
        let store = ctx.service::<WriteServices>()?.store.clone();
        let rows = store.read(|tx| tx.scan(SECRETS))?;
        Ok(rows
            .into_iter()
            .filter(|((env, service, _), _)| {
                input.environment.as_ref().is_none_or(|e| e == env)
                    && input.service.as_ref().is_none_or(|s| s == service)
            })
            .map(|((environment, service, name), row)| Summary {
                environment,
                service,
                name,
                version: row.value.version,
                updated_at: row.value.updated_at,
            })
            .collect())
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SetInput {
    /// Environment such as `dev` or `production`.
    environment: String,
    /// Service such as a group or game name.
    service: String,
    /// Secret name within the service.
    name: String,
    /// The new value. Setting an existing secret rotates it.
    value: String,
}

#[derive(Serialize, JsonSchema)]
struct Changed {
    environment: String,
    service: String,
    name: String,
    version: u32,
}

struct Set;

impl Operation for Set {
    type Input = SetInput;
    type Output = Changed;
    const NAME: &'static str = "secret.set";
    const SUMMARY: &'static str = "Create or rotate a service secret";
    const DESCRIPTION: &'static str = "Seals the value for one environment and service. Rotating replaces the value at once; the previous value stops working. The value never appears in plans, outputs, audit records or logs.";
    const CAPABILITY: &'static str = "secrets.manage";
    const RISK: Risk = Risk::Write;
    const IDEMPOTENT: bool = false;
}

impl Mutation for Set {
    const SENSITIVE_INPUT: bool = true;

    fn normalized_input(input: &SetInput, _: &Value) -> Result<Value, ApiError> {
        Ok(json!({
            "environment": input.environment,
            "service": input.service,
            "name": input.name,
            "value": blake3::hash(input.value.as_bytes()).to_hex().to_string(),
        }))
    }

    fn preview(
        &self,
        _: &Context,
        input: &SetInput,
        state: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        let key = check(&input.scope(), &input.name)?;
        if input.value.is_empty() || input.value.len() > MAX_VALUE {
            return Err(invalid("/value", "Use a value of 1 byte to 8 KiB"));
        }
        let current = state.get(SECRETS, &key)?;
        let version = current.as_ref().map_or(0, |row| row.value.version) + 1;
        Ok(Preview {
            observed: json!({ "revision": current.as_ref().map(|row| row.version) }),
            impact: Impact {
                changes: json!({ "version": version, "rotation": current.is_some() }),
                resources: vec![format!("secret:{}/{}/{}", key.0, key.1, key.2)],
                warnings: current
                    .is_some()
                    .then(|| "The previous value stops working when this applies".to_owned())
                    .into_iter()
                    .collect(),
                ..Impact::default()
            },
        })
    }

    fn apply(&self, ctx: &Context, input: SetInput, tx: &mut WriteTx) -> Result<Changed, ApiError> {
        let key = check(&input.scope(), &input.name)?;
        let current = tx.get(SECRETS, &key)?;
        let version = current.as_ref().map_or(0, |row| row.value.version) + 1;
        let data_dir = ctx.service::<WriteServices>()?.store.data_dir().to_owned();
        let node = sealing::open_or_create(&data_dir, KEY_FILE).map_err(|_| unavailable())?;
        let scope = input.scope();
        let value = Zeroizing::new(input.value);
        let sealed = sealing::seal(&node, &aad(&scope, &input.name, version), value.as_bytes())
            .map_err(|_| unavailable())?;
        let stored = Stored {
            version,
            sealed,
            updated_at: Timestamp::now(),
        };
        tx.put(
            SECRETS,
            &key,
            &stored,
            Some(current.map_or(0, |row| row.version)),
        )?;
        Ok(Changed {
            environment: key.0,
            service: key.1,
            name: key.2,
            version,
        })
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct DeleteInput {
    /// Environment such as `dev` or `production`.
    environment: String,
    /// Service such as a group or game name.
    service: String,
    /// Secret name within the service.
    name: String,
}

struct Delete;

impl Operation for Delete {
    type Input = DeleteInput;
    type Output = Changed;
    const NAME: &'static str = "secret.delete";
    const SUMMARY: &'static str = "Delete a service secret";
    const DESCRIPTION: &'static str = "The service loses access at once. Older backups still hold the sealed value until they expire.";
    const CAPABILITY: &'static str = "secrets.manage";
    const RISK: Risk = Risk::Destructive;
    const IDEMPOTENT: bool = true;
}

impl Mutation for Delete {
    fn preview(
        &self,
        _: &Context,
        input: &DeleteInput,
        state: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        let key = check(&input.scope(), &input.name)?;
        let current = state.get(SECRETS, &key)?.ok_or_else(not_found)?;
        Ok(Preview {
            observed: json!({ "revision": current.version }),
            impact: Impact {
                changes: json!({ "deleted_version": current.value.version }),
                resources: vec![format!("secret:{}/{}/{}", key.0, key.1, key.2)],
                ..Impact::default()
            },
        })
    }

    fn apply(
        &self,
        _: &Context,
        input: DeleteInput,
        tx: &mut WriteTx,
    ) -> Result<Changed, ApiError> {
        let key = check(&input.scope(), &input.name)?;
        let current = tx.get(SECRETS, &key)?.ok_or_else(not_found)?;
        tx.delete(SECRETS, &key, Some(current.version))?;
        Ok(Changed {
            environment: key.0,
            service: key.1,
            name: key.2,
            version: current.value.version,
        })
    }
}
