//! Encrypted backups of the control data directory.
//!
//! The registry configures, requests, lists and verifies backups; a scheduler
//! started with the job loop takes them on the configured interval and after
//! each request, then applies retention. The engine is
//! [`atoll_store::backup`]. Only the public recipient key reaches the server:
//! the recovery key is created offline with `atoll backup keygen` and is
//! needed only by the offline `atoll restore`.
//!
//! Grants: `backups.read` and `backups.run` (admin and owner) inspect, verify
//! and request backups; `backups.manage` (owner only) changes the
//! repository, the recipient and retention, and requests pruning.

use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use atoll_store::{
    ReadTransaction, Storage, Store, Table, WriteTransaction, WriteTx,
    backup::{
        BackupError, BackupOptions, GenerationSummary, Recipient, Repository, Retention,
        VerifyReport,
    },
};
use atoll_types::{ApiError, ErrorCode};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    Context, Impact, Mutation, Operation, Preview, ReadOperation, RegistrationError, Registry,
    Risk, WriteServices, sealing,
};

const CONFIG: Table<(), BackupConfig> = Table::new("backup.config", 1);
const STATUS: Table<(), BackupState> = Table::new("backup.status", 1);
const DEDUP_KEY: &str = "backup.key";
// Written by privacy erasure (crates/atoll-auth/src/privacy/files.rs): copies
// taken before `erased_at` must be gone by `expire_at`.
const ERASURES: Table<Value, Erasure> = Table::new("privacy.backup_expiry", 1);
// Expire affected generations this long before the deadline, so the privacy
// sweep never removes a schedule whose copies still exist.
const ERASURE_SLACK: u64 = 24 * 60 * 60;

#[derive(Serialize, Deserialize)]
struct Erasure {
    erased_at: atoll_types::Timestamp,
    expire_at: atoll_types::Timestamp,
}

fn seconds(at: atoll_types::Timestamp) -> u64 {
    u64::try_from(at.into_jiff().as_second()).unwrap_or(0)
}

/// The newest erasure whose backup deadline is within the slack window.
fn expire_before(store: &Store, now: u64) -> Result<Option<u64>, ApiError> {
    let mut cutoff = None;
    store.read(|tx| {
        tx.visit(ERASURES, |_, row| {
            if seconds(row.value.expire_at) <= now + ERASURE_SLACK {
                cutoff = cutoff.max(Some(seconds(row.value.erased_at)));
            }
            Ok(())
        })
    })?;
    Ok(cutoff)
}
const TICK: Duration = Duration::from_secs(10);

pub(super) fn register(registry: &mut Registry) -> Result<(), RegistrationError> {
    registry.register_read(Status)?;
    registry.register_read(List)?;
    registry.register_read(Verify)?;
    registry.register_mutation(Configure)?;
    registry.register_mutation(Create)?;
    registry.register_mutation(Prune)
}

/// Where and how often backups are taken.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BackupConfig {
    /// Absolute path of the repository directory, outside the data directory.
    /// Prefer another disk or a mounted network share.
    pub repository: String,
    /// Public recipient key printed by `atoll backup keygen`. The matching
    /// recovery key never reaches the server.
    pub recipient: String,
    /// Minutes between scheduled backups. 15 meets the provisional recovery
    /// point objective.
    #[serde(default = "default_interval")]
    pub interval_minutes: u32,
    /// Generation retention and storage limit.
    #[serde(default)]
    pub retention: Retention,
    /// Scheduled and requested backups run only while enabled.
    #[serde(default = "enabled")]
    pub enabled: bool,
}

fn default_interval() -> u32 {
    15
}

fn enabled() -> bool {
    true
}

/// A failed run, without paths or secrets.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct Failure {
    /// Unix seconds.
    pub at: u64,
    /// What failed.
    pub message: String,
}

/// Outcome of the latest retention run.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct PruneSummary {
    /// Unix seconds.
    pub at: u64,
    /// Generations removed.
    pub removed: usize,
    /// Objects removed.
    pub objects_removed: usize,
    /// Bytes held afterwards.
    pub bytes_held: u64,
    /// Whether retained generations alone exceed the storage limit.
    pub over_limit: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct BackupState {
    requested: bool,
    prune_requested: bool,
    last_attempt: Option<u64>,
    last_success: Option<GenerationSummary>,
    last_failure: Option<Failure>,
    last_prune: Option<PruneSummary>,
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn invalid(path: &str, message: &str) -> ApiError {
    let mut error = ApiError::new(ErrorCode::InvalidInput, message.to_owned());
    error.details = json!({ "path": path });
    error
}

fn unavailable(message: impl Into<String>) -> ApiError {
    ApiError::new(ErrorCode::Unavailable, message.into())
}

fn backup_error(error: &BackupError) -> ApiError {
    match error {
        BackupError::UnknownGeneration(_) | BackupError::Empty => {
            ApiError::new(ErrorCode::NotFound, error.to_string())
        }
        _ => unavailable(error.to_string()),
    }
}

fn store(ctx: &Context) -> Result<Store, ApiError> {
    Ok(ctx.service::<WriteServices>()?.store.clone())
}

fn configured(store: &Store) -> Result<BackupConfig, ApiError> {
    store
        .read(|tx| tx.get(CONFIG, &()))?
        .map(|row| row.value)
        .ok_or_else(|| {
            ApiError::new(
                ErrorCode::NotFound,
                "Backups are not configured. Run backup.configure first",
            )
        })
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, ApiError> + Send + 'static,
) -> Result<T, ApiError> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|_| unavailable("Backup worker stopped"))?
}

fn validate(config: &BackupConfig, data_dir: &Path) -> Result<Recipient, ApiError> {
    let recipient = config
        .recipient
        .parse::<Recipient>()
        .map_err(|error| invalid("/recipient", &error.to_string()))?;
    let repository = Path::new(&config.repository);
    if !repository.is_absolute() {
        return Err(invalid("/repository", "Use an absolute repository path"));
    }
    // A repository inside the data directory would back itself up.
    let resolved = repository
        .canonicalize()
        .unwrap_or_else(|_| repository.to_owned());
    if resolved.starts_with(data_dir) || data_dir.starts_with(&resolved) {
        return Err(invalid(
            "/repository",
            "Keep the repository outside the data directory",
        ));
    }
    if config.interval_minutes == 0 {
        return Err(invalid(
            "/interval_minutes",
            "Use an interval of at least one minute",
        ));
    }
    if config.retention.hourly + config.retention.daily + config.retention.weekly == 0 {
        return Err(invalid(
            "/retention",
            "Keep at least one generation per period",
        ));
    }
    Ok(recipient)
}

/// Settings, the latest results and every unmet backup policy.
#[derive(Serialize, JsonSchema)]
struct StatusOutput {
    config: Option<BackupConfig>,
    generations: usize,
    bytes_held: Option<u64>,
    last_success: Option<GenerationSummary>,
    last_failure: Option<Failure>,
    last_prune: Option<PruneSummary>,
    pending: bool,
    /// Empty when the policy is met.
    unsatisfied: Vec<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Empty {}

macro_rules! read_op {
    ($handler:ident, $name:literal, $summary:literal, $description:literal, $input:ty, $output:ty) => {
        struct $handler;

        impl Operation for $handler {
            type Input = $input;
            type Output = $output;
            const NAME: &'static str = $name;
            const SUMMARY: &'static str = $summary;
            const DESCRIPTION: &'static str = $description;
            const CAPABILITY: &'static str = "backups.read";
            const RISK: Risk = Risk::Read;
            const IDEMPOTENT: bool = true;
        }
    };
}

read_op!(
    Status,
    "backup.status",
    "Show backup settings, the latest results and unmet backup policy",
    "Lists every unmet policy, such as a failed latest run, an overdue backup or a repository over its storage limit.",
    Empty,
    StatusOutput
);

fn unsatisfied(config: Option<&BackupConfig>, state: &BackupState, now: u64) -> Vec<String> {
    let Some(config) = config else {
        return vec!["Backups are not configured".into()];
    };
    let mut problems = Vec::new();
    if !config.enabled {
        problems.push("Backups are disabled".into());
    }
    let last_ok = state.last_success.as_ref().map(|g| g.created_at);
    match (&state.last_failure, last_ok) {
        (Some(failure), Some(ok)) if failure.at > ok => {
            problems.push(format!("The latest backup failed: {}", failure.message));
        }
        (Some(failure), None) => {
            problems.push(format!("The latest backup failed: {}", failure.message));
        }
        _ => {}
    }
    let interval = u64::from(config.interval_minutes) * 60;
    match last_ok {
        None => problems.push("No backup has completed yet".into()),
        Some(ok) if now > ok + 2 * interval => problems.push(format!(
            "The newest backup is {} minutes old, more than twice the interval",
            (now - ok) / 60
        )),
        _ => {}
    }
    if state.last_prune.as_ref().is_some_and(|p| p.over_limit) {
        problems.push("Retained generations exceed the storage limit".into());
    }
    problems
}

impl ReadOperation for Status {
    async fn execute(&self, ctx: &Context, _: Empty) -> Result<StatusOutput, ApiError> {
        let store = store(ctx)?;
        blocking(move || {
            let (config, state) = store.read(|tx| {
                Ok((
                    tx.get(CONFIG, &())?.map(|row| row.value),
                    tx.get(STATUS, &())?
                        .map(|row| row.value)
                        .unwrap_or_default(),
                ))
            })?;
            let repo = config
                .as_ref()
                .and_then(|c| Repository::open(&c.repository).ok());
            let generations = repo
                .as_ref()
                .and_then(|r| r.generations().ok())
                .map_or(0, |g| g.len());
            let bytes_held = repo.as_ref().and_then(|r| r.usage().ok());
            Ok(StatusOutput {
                unsatisfied: unsatisfied(config.as_ref(), &state, now()),
                pending: state.requested || state.prune_requested,
                config,
                generations,
                bytes_held,
                last_success: state.last_success,
                last_failure: state.last_failure,
                last_prune: state.last_prune,
            })
        })
        .await
    }
}

read_op!(
    List,
    "backup.list",
    "List backup generations, oldest first",
    "Reads only the repository manifests' public parts; no key is needed.",
    Empty,
    Vec<GenerationSummary>
);

impl ReadOperation for List {
    async fn execute(&self, ctx: &Context, _: Empty) -> Result<Vec<GenerationSummary>, ApiError> {
        let config = configured(&store(ctx)?)?;
        blocking(move || {
            Repository::open(&config.repository)
                .and_then(|repo| repo.generations())
                .map_err(|e| backup_error(&e))
        })
        .await
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct VerifyInput {
    /// Generation to check; the newest when omitted.
    #[serde(default)]
    generation: Option<String>,
}

read_op!(
    Verify,
    "backup.verify",
    "Check every object of a backup generation by digest without restoring it",
    "Reports each missing, truncated or damaged object by name. Decrypting file contents needs the recovery key and runs offline with atoll restore --verify-only.",
    VerifyInput,
    VerifyReport
);

impl ReadOperation for Verify {
    async fn execute(&self, ctx: &Context, input: VerifyInput) -> Result<VerifyReport, ApiError> {
        let config = configured(&store(ctx)?)?;
        blocking(move || {
            let repo = Repository::open(&config.repository).map_err(|e| backup_error(&e))?;
            let id = match input.generation {
                Some(id) => id,
                None => repo.latest().map_err(|e| backup_error(&e))?.id,
            };
            repo.verify(&id, None).map_err(|e| backup_error(&e))
        })
        .await
    }
}

struct Configure;

impl Operation for Configure {
    type Input = BackupConfig;
    type Output = BackupConfig;
    const NAME: &'static str = "backup.configure";
    const SUMMARY: &'static str =
        "Set the backup repository, recipient key, interval and retention";
    const DESCRIPTION: &'static str = "Creates the repository directory on apply. A repository that already belongs to another recipient is refused. Retention keeps the newest generation of each of the latest hourly, daily and weekly periods and never deletes objects a kept generation references.";
    const CAPABILITY: &'static str = "backups.manage";
    const RISK: Risk = Risk::Write;
    const IDEMPOTENT: bool = true;
}

struct Initialized(Result<(), ApiError>);

impl Mutation for Configure {
    fn preview(
        &self,
        ctx: &Context,
        input: &BackupConfig,
        state: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        let store = store(ctx)?;
        validate(input, store.data_dir())?;
        let current = state.get(CONFIG, &())?;
        let mut warnings =
            vec!["Keep the recovery key offline. Without it no backup can be restored".to_owned()];
        if current
            .as_ref()
            .is_some_and(|row| row.value.recipient != input.recipient)
        {
            warnings.push(
                "A new recipient needs a new, empty repository; existing generations stay readable only with the old recovery key".into(),
            );
        }
        Ok(Preview {
            observed: json!({ "revision": current.as_ref().map(|row| row.version) }),
            impact: Impact {
                changes: json!({ "before": current.map(|row| row.value), "after": input }),
                resources: vec!["backup:config".into()],
                warnings,
                ..Impact::default()
            },
        })
    }

    fn prepare(&self, ctx: &Context, input: &BackupConfig) -> Result<Context, ApiError> {
        let store = store(ctx)?;
        let result = validate(input, store.data_dir()).and_then(|recipient| {
            Repository::init(&input.repository, &recipient)
                .map(drop)
                .map_err(|e| backup_error(&e))
        });
        Ok(ctx.clone().with_service(Initialized(result)))
    }

    fn apply(
        &self,
        ctx: &Context,
        input: BackupConfig,
        tx: &mut WriteTx,
    ) -> Result<BackupConfig, ApiError> {
        ctx.service::<Initialized>()?.0.clone()?;
        tx.put(CONFIG, &(), &input, None)?;
        Ok(input)
    }
}

/// The request is queued; follow it with backup.status.
#[derive(Serialize, JsonSchema)]
struct Requested {
    requested: bool,
}

macro_rules! request_op {
    ($handler:ident, $name:literal, $summary:literal, $description:literal, $grant:literal, $risk:expr, $field:ident) => {
        struct $handler;

        impl Operation for $handler {
            type Input = Empty;
            type Output = Requested;
            const NAME: &'static str = $name;
            const SUMMARY: &'static str = $summary;
            const DESCRIPTION: &'static str = $description;
            const CAPABILITY: &'static str = $grant;
            const RISK: Risk = $risk;
            const IDEMPOTENT: bool = true;
        }

        impl Mutation for $handler {
            fn preview(
                &self,
                _: &Context,
                _: &Empty,
                state: &impl ReadTransaction,
            ) -> Result<Preview, ApiError> {
                if state.get(CONFIG, &())?.is_none() {
                    return Err(ApiError::new(
                        ErrorCode::NotFound,
                        "Backups are not configured. Run backup.configure first",
                    ));
                }
                Ok(Preview {
                    observed: Value::Null,
                    impact: Impact {
                        changes: json!({ stringify!($field): true }),
                        resources: vec!["backup:repository".into()],
                        ..Impact::default()
                    },
                })
            }

            fn apply(&self, _: &Context, _: Empty, tx: &mut WriteTx) -> Result<Requested, ApiError> {
                let mut state = tx.get(STATUS, &())?.map(|row| row.value).unwrap_or_default();
                state.$field = true;
                tx.put(STATUS, &(), &state, None)?;
                Ok(Requested { requested: true })
            }
        }
    };
}

request_op!(
    Create,
    "backup.create",
    "Take a backup generation now",
    "The scheduler starts it within seconds, without stopping the network, and applies retention afterwards. Follow the result with backup.status.",
    "backups.run",
    Risk::Write,
    requested
);

request_op!(
    Prune,
    "backup.prune",
    "Apply backup retention now",
    "Removes generations the retention policy does not keep, then objects no kept generation references.",
    "backups.manage",
    Risk::Destructive,
    prune_requested
);

fn update(store: &Store, change: impl FnOnce(&mut BackupState)) -> Result<(), ApiError> {
    store.write(|tx| {
        let mut state = tx
            .get(STATUS, &())?
            .map(|row| row.value)
            .unwrap_or_default();
        change(&mut state);
        tx.put(STATUS, &(), &state, None)?;
        Ok(())
    })?;
    Ok(())
}

/// Take a due or requested backup and apply retention. Returns whether
/// anything ran. Public for hosts and tests that drive the schedule.
pub fn tick(store: &Store, now: u64) -> Result<bool, ApiError> {
    let (config, state) = store.read(|tx| {
        Ok((
            tx.get(CONFIG, &())?.map(|row| row.value),
            tx.get(STATUS, &())?
                .map(|row| row.value)
                .unwrap_or_default(),
        ))
    })?;
    let Some(config) = config.filter(|c| c.enabled) else {
        return Ok(false);
    };
    let interval = u64::from(config.interval_minutes) * 60;
    let due = state.requested || state.last_attempt.is_none_or(|t| now >= t + interval);
    if !due && !state.prune_requested {
        return Ok(false);
    }
    let repo = Repository::open(&config.repository);
    if due {
        update(store, |s| {
            s.requested = false;
            s.last_attempt = Some(now);
        })?;
        let result = repo.as_ref().map_err(|e| e.to_string()).and_then(|repo| {
            let options = BackupOptions {
                dedup_key: sealing::raw_key(store.data_dir(), DEDUP_KEY)
                    .map_err(|_| "the deduplication key is unavailable".to_owned())?,
                max_bytes: config.retention.max_bytes,
                created_at: Some(now),
            };
            store.backup(repo, &options).map_err(|e| e.to_string())
        });
        match result {
            Ok(generation) => {
                tracing::info!(generation = %generation.id, objects = generation.objects, "backup completed");
                update(store, |s| s.last_success = Some(generation))?;
            }
            Err(message) => {
                tracing::warn!(error = %message, "backup failed");
                update(store, |s| {
                    s.last_failure = Some(Failure { at: now, message })
                })?;
                if !state.prune_requested {
                    return Ok(true);
                }
            }
        }
    }
    let cutoff = expire_before(store, now)?;
    match repo.and_then(|repo| repo.prune(&config.retention, cutoff)) {
        Ok(report) => update(store, |s| {
            s.prune_requested = false;
            s.last_prune = Some(PruneSummary {
                at: now,
                removed: report.removed.len(),
                objects_removed: report.objects_removed,
                bytes_held: report.bytes_held,
                over_limit: report.over_limit,
            });
        })?,
        Err(error) => {
            tracing::warn!(error = %error, "backup retention failed");
            update(store, |s| {
                s.prune_requested = false;
                s.last_failure = Some(Failure {
                    at: now,
                    message: format!("retention: {error}"),
                });
            })?;
        }
    }
    Ok(true)
}

/// Run [`tick`] every few seconds until the task is dropped.
pub(crate) async fn run(store: Store) -> Result<(), ApiError> {
    loop {
        let worker = store.clone();
        match tokio::task::spawn_blocking(move || tick(&worker, now())).await {
            Ok(Err(error)) => tracing::warn!(code = ?error.code, "backup scheduler step failed"),
            Err(_) => tracing::warn!("backup scheduler worker stopped"),
            Ok(Ok(_)) => {}
        }
        tokio::time::sleep(TICK).await;
    }
}

/// The repository path configured for this store, for offline tools.
pub fn repository(store: &Store) -> Result<Option<PathBuf>, ApiError> {
    Ok(store
        .read(|tx| tx.get(CONFIG, &()))?
        .map(|row| PathBuf::from(row.value.repository)))
}
