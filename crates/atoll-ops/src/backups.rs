//! Encrypted backups of the control data directory.
//!
//! The registry configures, requests, lists and verifies backups; a scheduler
//! started with the job loop takes them on the configured interval and after
//! each request. Retention and the expiry of generations from before a privacy
//! erasure run on their own schedule, whether or not backups succeed or are
//! enabled, and again after each successful backup. The engine is
//! [`atoll_store::backup`]. Only the public recipient key reaches the server:
//! the recovery key is created offline with `atoll backup keygen` and is
//! needed only by the offline `atoll restore`.
//!
//! Grants: `backups.read` and `backups.run` (admin and owner) inspect, verify
//! and request backups; `backups.manage` (owner only) changes the
//! repository, the recipient and retention, and requests pruning.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    time::Duration,
};

use atoll_store::{
    ReadTransaction, Storage, Store, Table, WriteTransaction, WriteTx,
    backup::{
        BackupError, BackupOptions, Erasure, Expiry, GenerationSummary, Inventory, PrunePlan,
        PruneReport, Recipient, Repository, Retention, VerifyReport,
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
const ERASURES: Table<str, Erasure> = Table::new("privacy.backup_expiry", 1);
// Expire affected generations this long before the deadline, so a repository
// that cannot be reached for a while does not miss it.
const ERASURE_SLACK: u64 = 24 * 60 * 60;
// While expiry would delete the last generation and backups are enabled, wait
// for a new backup until this long before the deadline.
const ERASURE_LAST_CALL: u64 = 2 * CLEANUP;
// How long before the deadline the status says that nothing would be left.
const ERASURE_NOTICE: u64 = 7 * 24 * 60 * 60;
// A generation carries the whole second its run started in, and an erasure
// commits shortly after its own timestamp. A generation this young may still
// hold the erased data, so it goes as well.
const ERASURE_MARGIN: u64 = 60;
// Time between two retention runs, and before a failed one is repeated.
const CLEANUP: u64 = 60 * 60;
const CLEANUP_RETRY: u64 = 60;

/// Publish an approved deletion to the configured repository even when
/// scheduled backups are off. A failed publication must abort the deletion.
pub fn record_erasure(
    store: &Store,
    tx: &mut WriteTx,
    id: &str,
    decision: &mut Erasure,
) -> Result<(), ApiError> {
    let Some(config) = tx.get(CONFIG, &())?.map(|row| row.value) else {
        decision.generations = Some(BTreeSet::new());
        return Ok(());
    };
    let key = store.erasure_key()?;
    Repository::open(&config.repository)
        .and_then(|repo| tx.publish_erasure(repo, config.recipient.parse()?, key, id, decision))
        .map_err(|error| {
            let mut failed = unavailable("Cannot record the erasure in the backup repository. Check backup.status before trying again");
            failed.retryable = matches!(error, BackupError::Busy);
            failed
        })?;
    let mut state = tx
        .get(STATUS, &())?
        .map(|row| row.value)
        .unwrap_or_default();
    // A previous cutoff can be in the future after a clock correction.
    state.expired_before = None;
    state.next_cleanup = None;
    tx.put(STATUS, &(), &state, None)?;
    Ok(())
}

fn seconds(at: atoll_types::Timestamp) -> u64 {
    u64::try_from(at.into_jiff().as_second()).unwrap_or(0)
}

/// Generations created before this may hold the data of an erasure.
fn covered(erased_at: atoll_types::Timestamp) -> u64 {
    seconds(erased_at) + ERASURE_MARGIN
}

struct Due {
    expiry: Expiry,
    jobs: BTreeMap<String, Option<String>>,
}

fn expire_before(tx: &impl ReadTransaction, now: u64) -> Result<Option<Due>, atoll_store::Error> {
    expire_within(tx, now, ERASURE_SLACK)
}

// Use the original time margin only for erasures made before the repository
// recorded exact snapshot membership.
fn expire_within(
    tx: &impl ReadTransaction,
    now: u64,
    ahead: u64,
) -> Result<Option<Due>, atoll_store::Error> {
    let mut expiry = Expiry {
        before: 0,
        now,
        generations: BTreeSet::new(),
    };
    let mut jobs = BTreeMap::new();
    tx.visit(ERASURES, |id, row| {
        if seconds(row.value.expire_at) <= now + ahead {
            if let Some(generations) = row.value.generations {
                expiry.generations.extend(generations);
                jobs.insert(id, row.value.repository);
            } else {
                expiry.before = expiry.before.max(covered(row.value.erased_at));
            }
        }
        Ok(())
    })?;
    Ok((!jobs.is_empty() || expiry.before != 0).then_some(Due { expiry, jobs }))
}

/// Whether the repository may still hold a generation that an erasure covers.
fn open_erasures(tx: &impl ReadTransaction) -> Result<bool, ApiError> {
    let mut erased = Vec::new();
    tx.visit(ERASURES, |job, row| {
        erased.push((job, row.value.erased_at));
        Ok(())
    })?;
    for (job, at) in erased {
        if !erasure_settled(tx, &job, at)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Exact decisions need their own successful prune receipt. A cutoff from
/// another decision, possibly from a clock in the future, is insufficient.
pub fn erasure_settled(
    tx: &impl ReadTransaction,
    job: &str,
    at: atoll_types::Timestamp,
) -> Result<bool, ApiError> {
    if let Some(row) = tx.get(ERASURES, job)?
        && let Some(generations) = row.value.generations
    {
        if generations.is_empty() {
            return Ok(true);
        }
        return Ok(tx
            .get(STATUS, &())?
            .is_some_and(|row| row.value.expired_jobs.contains(job)));
    }
    erasure_expired(tx, at)
}

/// Whether no generation from before this erasure is left, so that its backup
/// deadline may be forgotten. True without a repository.
pub fn erasure_expired(
    tx: &impl ReadTransaction,
    erased_at: atoll_types::Timestamp,
) -> Result<bool, ApiError> {
    if tx.get(CONFIG, &())?.is_none() {
        return Ok(true);
    }
    Ok(tx
        .get(STATUS, &())?
        .and_then(|row| row.value.expired_before)
        .is_some_and(|cutoff| cutoff >= covered(erased_at)))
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
    /// File names of the manifests that cannot be read. Retention leaves them
    /// alone and frees no space until they are repaired or removed by hand.
    #[serde(default)]
    pub unreadable: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct BackupState {
    requested: bool,
    prune_requested: bool,
    /// The generations the requested prune may delete, as its plan listed.
    #[serde(default)]
    prune_planned: Option<BTreeSet<String>>,
    last_attempt: Option<u64>,
    last_success: Option<GenerationSummary>,
    last_failure: Option<Failure>,
    last_prune: Option<PruneSummary>,
    /// Unix seconds of the next retention run; at once when absent.
    #[serde(default)]
    next_cleanup: Option<u64>,
    /// Every generation created before this was deleted because of an erasure.
    #[serde(default)]
    expired_before: Option<u64>,
    #[serde(default)]
    expired_jobs: BTreeSet<String>,
    // A later successful backup must not hide an unresolved expiry failure.
    #[serde(default)]
    expiry_failure: Option<Failure>,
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
        .ok_or_else(not_configured)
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
    if let Some(failure) = &state.expiry_failure {
        problems.push(format!(
            "Privacy erasure deadline not confirmed: {}",
            failure.message
        ));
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

/// What stands in the way of a restore, now or after an erasure deadline.
/// `expiry` covers the erasures whose deadline is near.
fn unrestorable(inventory: &Inventory, state: &BackupState, expiry: Option<Expiry>) -> Vec<String> {
    let mut problems = Vec::new();
    let unreadable = inventory.unreadable();
    if !unreadable.is_empty() {
        problems.push(format!(
            "Backup manifests cannot be read: {}. Their generations cannot be restored. They are not deleted, not even after a privacy erasure, and no space is freed until they are repaired or removed by hand",
            unreadable.join(", ")
        ));
    }
    if inventory.is_empty() && (state.last_success.is_some() || !unreadable.is_empty()) {
        problems.push(
            "The repository holds no generation that can be read, so nothing can be restored"
                .into(),
        );
    }
    if expiry.is_some_and(|expiry| inventory.emptied_by(expiry)) {
        problems.push("Every generation that can be read is from before a privacy erasure and is deleted within the next days. Without a new backup nothing can be restored".into());
    }
    problems
}

impl ReadOperation for Status {
    async fn execute(&self, ctx: &Context, _: Empty) -> Result<StatusOutput, ApiError> {
        let store = store(ctx)?;
        blocking(move || {
            let now = now();
            let (config, state, expiring) = store.read(|tx| {
                Ok((
                    tx.get(CONFIG, &())?.map(|row| row.value),
                    tx.get(STATUS, &())?
                        .map(|row| row.value)
                        .unwrap_or_default(),
                    expire_within(tx, now, ERASURE_NOTICE)?,
                ))
            })?;
            let repo = config
                .as_ref()
                .and_then(|c| Repository::open(&c.repository).ok());
            let inventory = repo.as_ref().and_then(|r| r.inventory().ok());
            let bytes_held = repo.as_ref().and_then(|r| r.usage().ok());
            let mut unsatisfied = unsatisfied(config.as_ref(), &state, now);
            if let Some(inventory) = &inventory {
                let expiry = expiring.map(|due| due.expiry);
                unsatisfied.extend(unrestorable(inventory, &state, expiry));
            }
            Ok(StatusOutput {
                unsatisfied,
                pending: state.requested || state.prune_requested,
                config,
                generations: inventory.map_or(0, |i| i.len()),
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
    "Reads only the repository manifests' public parts; no key is needed. A generation whose manifest cannot be read is listed with that file name in `unreadable`; it cannot be restored.",
    Empty,
    Vec<ListedGeneration>
);

/// One generation of the repository.
#[derive(Serialize, JsonSchema)]
struct ListedGeneration {
    /// Sortable generation identifier.
    id: String,
    /// Creation time in Unix seconds, from the identifier if the manifest
    /// cannot be read.
    created_at: u64,
    /// Distinct objects the generation references; zero if unknown.
    objects: usize,
    /// Bytes of those objects, shared ones included; zero if unknown.
    stored_bytes: u64,
    /// File name of the manifest when it cannot be read. Such a generation
    /// cannot be restored.
    #[serde(skip_serializing_if = "Option::is_none")]
    unreadable: Option<String>,
}

impl From<GenerationSummary> for ListedGeneration {
    fn from(generation: GenerationSummary) -> Self {
        Self {
            id: generation.id,
            created_at: generation.created_at,
            objects: generation.objects,
            stored_bytes: generation.stored_bytes,
            unreadable: None,
        }
    }
}

impl ListedGeneration {
    fn unreadable(manifest: &str) -> Self {
        let id = manifest.strip_suffix(".json").unwrap_or(manifest);
        Self {
            id: id.into(),
            created_at: id
                .split_once('-')
                .and_then(|(created_at, _)| created_at.parse().ok())
                .unwrap_or(0),
            objects: 0,
            stored_bytes: 0,
            unreadable: Some(manifest.into()),
        }
    }
}

impl ReadOperation for List {
    async fn execute(&self, ctx: &Context, _: Empty) -> Result<Vec<ListedGeneration>, ApiError> {
        let config = configured(&store(ctx)?)?;
        blocking(move || {
            let inventory = Repository::open(&config.repository)
                .and_then(|repo| repo.inventory())
                .map_err(|e| backup_error(&e))?;
            let mut listed: Vec<_> = inventory
                .unreadable()
                .iter()
                .map(|manifest| ListedGeneration::unreadable(manifest))
                .collect();
            listed.extend(inventory.summaries().map(ListedGeneration::from));
            listed.sort_by(|a, b| (a.created_at, &a.id).cmp(&(b.created_at, &b.id)));
            Ok(listed)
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
    "Reports each missing, truncated or damaged object by name, and every manifest in the repository that cannot be read. Decrypting file contents needs the recovery key and runs offline with atoll restore --verify-only.",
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
    const DESCRIPTION: &'static str = "This can delete backups: when the new retention does not keep every existing generation, the plan names each one it deletes and applying it needs the production approval (ops.production), like backup.prune. Creates the repository directory on apply. A repository that already belongs to another recipient is refused. Retention keeps the newest generation of each of the latest hourly, daily and weekly periods and never deletes objects a kept generation references. It applies within seconds, also while backups are disabled.";
    const CAPABILITY: &'static str = "backups.manage";
    const RISK: Risk = Risk::Write;
    const IDEMPOTENT: bool = true;
}

struct Initialized(Result<(), ApiError>);

/// The repository as `prepare` read it, so that nothing reads it again inside
/// the store's only write transaction.
struct Staged {
    inventory: Result<Inventory, ApiError>,
    /// Whether the configured directory holds no repository.
    missing: bool,
    now: u64,
}

impl Staged {
    /// `current` is the configuration in force.
    fn read(repository: &str, current: Option<&BackupConfig>) -> Self {
        let opened = Repository::open(repository);
        let missing = matches!(opened, Err(BackupError::NotARepository))
            && current.is_some_and(|c| same_directory(&c.repository, repository));
        let inventory = match opened {
            // The disk or share is probably not mounted. An empty plan would
            // be approved, and its policy would delete once it is back.
            Err(BackupError::NotARepository) if missing => Err(not_mounted(repository)),
            // Applying a first configuration of this path creates it.
            Err(BackupError::NotARepository) => Ok(Inventory::default()),
            repo => repo
                .and_then(|repo| repo.inventory())
                .map_err(|e| backup_error(&e)),
        };
        Self {
            inventory,
            missing,
            now: now(),
        }
    }

    /// What retention deletes under this configuration.
    fn plan(
        &self,
        state: &impl ReadTransaction,
        config: &BackupConfig,
    ) -> Result<PrunePlan, ApiError> {
        let cutoff = expire_before(state, self.now)?;
        let inventory = self.inventory.as_ref().map_err(Clone::clone)?;
        let expiry = cutoff.map(|due| due.expiry);
        Ok(inventory.plan(&config.retention, expiry))
    }
}

fn same_directory(a: &str, b: &str) -> bool {
    let (a, b) = (Path::new(a), Path::new(b));
    a == b
        || a.canonicalize()
            .is_ok_and(|a| b.canonicalize().is_ok_and(|b| a == b))
}

fn not_mounted(repository: &str) -> ApiError {
    unavailable(format!(
        "The configured directory {repository} holds no backup repository. Check that its disk or network share is mounted, then plan again. To start a new repository, configure another path"
    ))
}

/// Whether `input` deletes nothing that the configuration in force would not,
/// and leaves the repository with its owner. Such a change needs no repository,
/// so backups can be switched off after their disk has died.
fn same_policy(current: Option<&BackupConfig>, input: &BackupConfig) -> bool {
    current.is_some_and(|c| c.retention == input.retention && c.recipient == input.recipient)
}

/// Use what `prepare` staged, or read the repository when this is only a plan
/// and no write transaction is open.
fn with_staged<T>(
    ctx: &Context,
    state: &impl ReadTransaction,
    config: &BackupConfig,
    run: impl FnOnce(&Staged) -> Result<T, ApiError>,
) -> Result<T, ApiError> {
    match ctx.service::<Staged>() {
        Ok(staged) => run(staged),
        Err(_) => {
            let current = state.get(CONFIG, &())?.map(|row| row.value);
            run(&Staged::read(&config.repository, current.as_ref()))
        }
    }
}

fn retention_plan(
    ctx: &Context,
    state: &impl ReadTransaction,
    config: &BackupConfig,
) -> Result<PrunePlan, ApiError> {
    with_staged(ctx, state, config, |staged| staged.plan(state, config))
}

fn recovery(plan: &PrunePlan) -> String {
    if plan.removed.is_empty() {
        "Nothing is deleted".into()
    } else {
        "A deleted generation cannot be brought back. The scheduler applies the retention in force every hour without asking again, so to keep one of these, copy the repository elsewhere first".into()
    }
}

/// The policy in words. A caller that leaves `retention` out gets the default
/// without having seen it.
fn in_words(retention: &Retention) -> String {
    let limit = match retention.max_bytes {
        Some(bytes) => format!("at most {bytes} bytes"),
        None => "without a storage limit".into(),
    };
    let default = if *retention == Retention::default() {
        ". This is the default, which applies whenever retention is left out"
    } else {
        ""
    };
    format!(
        "Retention from now on: the newest generation of each of the latest {} hours, {} days and {} weeks, {limit}{default}",
        retention.hourly, retention.daily, retention.weekly
    )
}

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
        if let Some(old) = current
            .as_ref()
            .map(|row| &row.value.repository)
            .filter(|old| **old != input.repository)
        {
            let mut note = format!(
                "Atoll no longer looks after {old}. Its generations stay until you delete them by hand"
            );
            if open_erasures(state)? {
                note.push_str(
                    ". Some may hold data of erased players, so delete those before the erasure deadlines pass",
                );
            }
            warnings.push(note);
        }
        warnings.push(in_words(&input.retention));
        let unchanged = same_policy(current.as_ref().map(|row| &row.value), input);
        let (plan, missing) = with_staged(ctx, state, input, |staged| {
            if staged.missing && unchanged {
                // Nothing is there to delete, and the policy stays as it is.
                return Ok((Inventory::default().plan(&input.retention, None), true));
            }
            Ok((staged.plan(state, input)?, false))
        })?;
        if missing {
            warnings.push(format!(
                "The configured directory {} holds no backup repository. Check that its disk or network share is mounted. No repository is created, and once the old one is back, the unchanged retention applies to it",
                input.repository
            ));
        }
        let mut approvals = Vec::new();
        if !plan.removed.is_empty() {
            warnings.push(format!(
                "Deletes {} generations within seconds and frees {} bytes",
                plan.removed.len(),
                plan.bytes_freed
            ));
            // The approval that backup.prune asks for.
            approvals.push("ops.production".into());
        }
        Ok(Preview {
            observed: json!({ "revision": current.as_ref().map(|row| row.version) }),
            impact: Impact {
                changes: json!({
                    "before": current.map(|row| row.value),
                    "after": input,
                    "removed": listed(&plan.removed)?,
                    "bytes_freed": plan.bytes_freed,
                }),
                resources: vec!["backup:config".into()],
                warnings,
                approvals,
                recovery: vec![recovery(&plan)],
                ..Impact::default()
            },
        })
    }

    fn prepare(&self, ctx: &Context, input: &BackupConfig) -> Result<Context, ApiError> {
        let store = store(ctx)?;
        let current = store.read(|tx| tx.get(CONFIG, &()))?.map(|row| row.value);
        // Before anything creates a repository in an empty mount point. The
        // preview reports the refusal.
        let staged = Staged::read(&input.repository, current.as_ref());
        if staged.missing && same_policy(current.as_ref(), input) {
            let accepted = Initialized(validate(input, store.data_dir()).map(drop));
            return Ok(ctx.clone().with_service(accepted).with_service(staged));
        }
        if let Err(error) = &staged.inventory {
            let refused = Initialized(Err(error.clone()));
            return Ok(ctx.clone().with_service(refused).with_service(staged));
        }
        let result = validate(input, store.data_dir()).and_then(|recipient| {
            Repository::init(&input.repository, &recipient)
                .map(drop)
                .map_err(|e| backup_error(&e))
        });
        Ok(ctx
            .clone()
            .with_service(Initialized(result))
            .with_service(staged))
    }

    fn apply(
        &self,
        ctx: &Context,
        input: BackupConfig,
        tx: &mut WriteTx,
    ) -> Result<BackupConfig, ApiError> {
        ctx.service::<Initialized>()?.0.clone()?;
        let moved = tx
            .get(CONFIG, &())?
            .is_none_or(|row| row.value.repository != input.repository);
        tx.put(CONFIG, &(), &input, None)?;
        let mut state = tx
            .get(STATUS, &())?
            .map(|row| row.value)
            .unwrap_or_default();
        // Apply the new policy on the next tick. What was expired in another
        // repository says nothing about this one.
        state.next_cleanup = None;
        if moved {
            state.expired_before = None;
            state.expired_jobs.clear();
        }
        tx.put(STATUS, &(), &state, None)?;
        Ok(input)
    }
}

/// The request is queued; follow it with backup.status.
#[derive(Serialize, JsonSchema)]
struct Requested {
    requested: bool,
}

fn not_configured() -> ApiError {
    ApiError::new(
        ErrorCode::NotFound,
        "Backups are not configured. Run backup.configure first",
    )
}

fn request(tx: &mut WriteTx, set: impl FnOnce(&mut BackupState)) -> Result<Requested, ApiError> {
    let mut state = tx
        .get(STATUS, &())?
        .map(|row| row.value)
        .unwrap_or_default();
    set(&mut state);
    tx.put(STATUS, &(), &state, None)?;
    Ok(Requested { requested: true })
}

struct Create;

impl Operation for Create {
    type Input = Empty;
    type Output = Requested;
    const NAME: &'static str = "backup.create";
    const SUMMARY: &'static str = "Take a backup generation now";
    const DESCRIPTION: &'static str = "The scheduler starts it within seconds, without stopping the network, and applies retention afterwards. Follow the result with backup.status.";
    const CAPABILITY: &'static str = "backups.run";
    const RISK: Risk = Risk::Write;
    const IDEMPOTENT: bool = true;
}

impl Mutation for Create {
    fn preview(
        &self,
        _: &Context,
        _: &Empty,
        state: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        if state.get(CONFIG, &())?.is_none() {
            return Err(not_configured());
        }
        Ok(Preview {
            observed: Value::Null,
            impact: Impact {
                changes: json!({ "requested": true }),
                resources: vec!["backup:repository".into()],
                ..Impact::default()
            },
        })
    }

    fn apply(&self, _: &Context, _: Empty, tx: &mut WriteTx) -> Result<Requested, ApiError> {
        request(tx, |state| state.requested = true)
    }
}

struct Prune;

impl Operation for Prune {
    type Input = Empty;
    type Output = Requested;
    const NAME: &'static str = "backup.prune";
    const SUMMARY: &'static str = "Apply backup retention now";
    const DESCRIPTION: &'static str = "Removes generations the retention policy does not keep, then objects no kept generation references. The plan names each generation it deletes and each one that stays. A deleted generation cannot be restored.";
    const CAPABILITY: &'static str = "backups.manage";
    const RISK: Risk = Risk::Destructive;
    const IDEMPOTENT: bool = true;
}

fn date(seconds: u64) -> Result<atoll_types::Timestamp, ApiError> {
    "1970-01-01T00:00:00Z"
        .parse::<atoll_types::Timestamp>()
        .ok()
        .and_then(|epoch| epoch.checked_add(Duration::from_secs(seconds)))
        .ok_or_else(|| unavailable("A backup generation has no valid creation time"))
}

fn listed(generations: &[GenerationSummary]) -> Result<Vec<Value>, ApiError> {
    generations
        .iter()
        .map(|g| {
            Ok(json!({
                "generation": g.id,
                "created_at": date(g.created_at)?,
                "stored_bytes": g.stored_bytes,
            }))
        })
        .collect()
}

impl Mutation for Prune {
    fn prepare(&self, ctx: &Context, _: &Empty) -> Result<Context, ApiError> {
        let config = configured(&store(ctx)?)?;
        let staged = Staged::read(&config.repository, Some(&config));
        Ok(ctx.clone().with_service(staged))
    }

    fn preview(
        &self,
        ctx: &Context,
        _: &Empty,
        state: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        let config = state.get(CONFIG, &())?.ok_or_else(not_configured)?.value;
        let plan = retention_plan(ctx, state, &config)?;
        let mut warnings = vec![format!(
            "Deletes {} of {} generations and frees {} bytes. {} generations stay",
            plan.removed.len(),
            plan.removed.len() + plan.kept.len(),
            plan.bytes_freed,
            plan.kept.len(),
        )];
        if plan.kept.is_empty() && !plan.removed.is_empty() {
            warnings.push(
                "No generation stays, because a privacy erasure covers all of them. Take a new backup right away".into(),
            );
        }
        if !plan.unreadable.is_empty() {
            warnings.push(format!(
                "The manifests {} cannot be read. They stay, and no space is freed while they are there",
                plan.unreadable.join(", ")
            ));
        }
        if config
            .retention
            .max_bytes
            .is_some_and(|max| plan.bytes_kept > max)
        {
            warnings.push(
                "The generations that stay exceed the storage limit. Keep fewer or raise the limit"
                    .into(),
            );
        }
        Ok(Preview {
            // A backup taken in between can change what is deleted. The plan
            // is then stale and has to be made again.
            observed: json!({
                "removed": plan.removed.iter().map(|g| &g.id).collect::<Vec<_>>(),
                "kept": plan.kept.iter().map(|g| &g.id).collect::<Vec<_>>(),
            }),
            impact: Impact {
                changes: json!({
                    "prune_requested": true,
                    "removed": listed(&plan.removed)?,
                    "kept": listed(&plan.kept)?,
                    "bytes_freed": plan.bytes_freed,
                    "bytes_kept": plan.bytes_kept,
                }),
                resources: vec!["backup:repository".into()],
                warnings,
                recovery: vec![recovery(&plan)],
                ..Impact::default()
            },
        })
    }

    fn apply(&self, ctx: &Context, _: Empty, tx: &mut WriteTx) -> Result<Requested, ApiError> {
        let config = tx.get(CONFIG, &())?.ok_or_else(not_configured)?.value;
        // The same staged list and the same moment as the preview that was
        // just compared with the approved plan.
        let plan = retention_plan(ctx, tx, &config)?;
        let planned = plan.removed.into_iter().map(|g| g.id).collect();
        request(tx, |state| {
            state.prune_requested = true;
            state.prune_planned = Some(planned);
        })
    }
}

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

/// Apply retention and delete what an erasure covers whose deadline is at most
/// `ahead` away.
fn clean(
    store: &Store,
    config: &BackupConfig,
    repo: &Result<Repository, BackupError>,
    now: u64,
    ahead: u64,
) -> Result<(), ApiError> {
    let due = store.read(|tx| expire_within(tx, now, ahead))?;
    let expiry = due.as_ref().map(|due| due.expiry.clone());
    let mut repository = None;
    let result = attempt(repo, |repo| {
        repository = repo.erasure_repository()?;
        let report = repo.prune(&config.retention, expiry)?;
        // A missing list must never prevent deleting expired generations.
        // Reconcile and retire sealed records only after pruning the data.
        store.sync_erasures(repo)?;
        Ok(report)
    });
    record(store, config, now, &result, |s| {
        s.next_cleanup = Some(
            now + if result.is_ok() {
                CLEANUP
            } else {
                CLEANUP_RETRY
            },
        );
        // An unreadable generation may be older than the erasure.
        if let Some(due) = due {
            let failure = match &result {
                Ok(report) if report.unreadable.is_empty() => {
                    if due.expiry.before != 0 {
                        s.expired_before = s.expired_before.max(Some(due.expiry.before));
                    }
                    let mut elsewhere = false;
                    s.expired_jobs = due
                        .jobs
                        .into_iter()
                        .filter_map(|(id, origin)| {
                            if origin.is_some() && origin != repository {
                                elsewhere = true;
                                None
                            } else {
                                Some(id)
                            }
                        })
                        .collect();
                    elsewhere.then(|| "A previous repository still needs attention. Reconnect it to expire its generations or delete them by hand".to_owned())
                }
                Ok(_) => Some("Unreadable manifests may still hold erased data".to_owned()),
                Err(error) => Some(error.clone()),
            };
            s.expiry_failure = failure.map(|message| Failure { at: now, message });
        } else if result.is_ok() {
            s.expired_jobs.clear();
        }
    })
}

/// Delete what an approved prune plan listed and nothing else.
fn prune_planned(
    store: &Store,
    config: &BackupConfig,
    repo: &Result<Repository, BackupError>,
    planned: &BTreeSet<String>,
    now: u64,
) -> Result<(), ApiError> {
    let result = attempt(repo, |repo| repo.remove(planned, &config.retention));
    record(store, config, now, &result, |s| {
        s.prune_requested = false;
        s.prune_planned = None;
    })
}

fn attempt<T>(
    repo: &Result<Repository, BackupError>,
    run: impl FnOnce(&Repository) -> Result<T, BackupError>,
) -> Result<T, String> {
    let repo = repo.as_ref().map_err(ToString::to_string)?;
    run(repo).map_err(|e| e.to_string())
}

fn record(
    store: &Store,
    config: &BackupConfig,
    now: u64,
    result: &Result<PruneReport, String>,
    change: impl FnOnce(&mut BackupState),
) -> Result<(), ApiError> {
    match result {
        Ok(report) => {
            if !report.removed.is_empty() {
                tracing::info!(removed = ?report.removed, kept = report.kept.len(), "backup generations deleted");
            }
            if !report.unreadable.is_empty() {
                tracing::warn!(generations = ?report.unreadable, "backup manifests cannot be read");
            }
        }
        Err(error) => tracing::warn!(%error, "backup retention failed"),
    }
    store
        .write(|tx| {
            if tx.get(CONFIG, &())?.is_none_or(|row| &row.value != config) {
                return Ok(());
            }
            let mut s = tx
                .get(STATUS, &())?
                .map(|row| row.value)
                .unwrap_or_default();
            change(&mut s);
            match result {
                Ok(report) => {
                    s.last_prune = Some(PruneSummary {
                        at: now,
                        removed: report.removed.len(),
                        objects_removed: report.objects_removed,
                        bytes_held: report.bytes_held,
                        over_limit: report.over_limit,
                        unreadable: report.unreadable.clone(),
                    });
                }
                Err(error) => {
                    s.last_failure = Some(Failure {
                        at: now,
                        message: format!("retention: {error}"),
                    });
                }
            }
            tx.put(STATUS, &(), &s, None)?;
            Ok(())
        })
        .map_err(Into::into)
}

/// What a backup that ran out of space was short of, in bytes. At the storage
/// limit that is the size of everything it would have added. A full disk ends
/// the backup at the first failed write and does not say how much was missing,
/// so then the least possible is assumed.
fn missing_space(error: &BackupError) -> Option<u64> {
    match error {
        BackupError::LimitReached { limit, needed } => Some(needed.saturating_sub(*limit)),
        BackupError::Io(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::StorageFull | std::io::ErrorKind::QuotaExceeded
            ) =>
        {
            Some(1)
        }
        _ => None,
    }
}

/// Write one generation. At the storage limit or on a full disk, remove what
/// this generation replaces under the policy and try once more.
///
/// At the limit nothing is removed unless that makes enough room. Two gaps
/// remain, in which generations go although the second attempt fails too: a
/// full disk, whose missing size is unknown, and new content that only a
/// removed generation held. The loss is bounded in both: only what the policy
/// replaces with this generation goes, and never the newest one.
fn back_up(
    store: &Store,
    config: &BackupConfig,
    repo: &Result<Repository, BackupError>,
    now: u64,
) -> Result<GenerationSummary, String> {
    let repo = repo.as_ref().map_err(ToString::to_string)?;
    let options = BackupOptions {
        dedup_key: sealing::raw_key(store.data_dir(), DEDUP_KEY)
            .map_err(|_| "the deduplication key is unavailable".to_owned())?,
        max_bytes: config.retention.max_bytes,
        created_at: Some(now),
    };
    let result = store.backup(repo, &options).or_else(|error| {
        let Some(missing) = missing_space(&error) else {
            return Err(error);
        };
        let report = repo.make_room(&config.retention, now, missing)?;
        if report.removed.is_empty() {
            return Err(error);
        }
        tracing::info!(
            removed = ?report.removed,
            bytes_freed = report.bytes_freed,
            "backup generations deleted to make room for a backup"
        );
        store.backup(repo, &options)
    });
    result.map_err(|e| e.to_string())
}

/// Apply due retention, then take a due or requested backup. Returns whether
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
    let Some(config) = config else {
        return Ok(false);
    };
    let interval = u64::from(config.interval_minutes) * 60;
    let backup_due = config.enabled
        && (state.requested
            // A time ahead of now was written while the clock was wrong.
            || state.last_attempt.is_none_or(|t| t > now || now >= t + interval));
    // A disabled or failing backup must not keep old generations alive.
    let cleanup_due = state
        .next_cleanup
        .is_none_or(|at| now >= at || at > now + CLEANUP);
    if !backup_due && !cleanup_due && !state.prune_requested {
        return Ok(false);
    }
    let repo = Repository::open(&config.repository).and_then(|repo| {
        store.check_repository(&repo)?;
        if repo.recipient()? != config.recipient.parse::<Recipient>()? {
            return Err(BackupError::RecipientMismatch);
        }
        Ok(repo)
    });
    if state.prune_requested {
        // An older version requested a prune without recording its plan. It
        // meant the policy, which the hourly run applies.
        let planned = state.prune_planned.unwrap_or_default();
        prune_planned(store, &config, &repo, &planned, now)?;
    }
    // Expiry must not leave the repository empty while a backup can still
    // replace what goes.
    let last_ones = cleanup_due && config.enabled && {
        let cutoff = store.read(|tx| expire_before(tx, now))?;
        cutoff.is_some_and(|due| {
            repo.as_ref()
                .ok()
                .and_then(|repo| repo.inventory().ok())
                .is_some_and(|inventory| inventory.emptied_by(due.expiry))
        })
    };
    if cleanup_due && !last_ones {
        clean(store, &config, &repo, now, ERASURE_SLACK)?;
    }
    if !backup_due && !last_ones {
        return Ok(true);
    }
    update(store, |s| {
        s.requested = false;
        s.last_attempt = Some(now);
    })?;
    match back_up(store, &config, &repo, now) {
        Ok(generation) => {
            tracing::info!(generation = %generation.id, objects = generation.objects, "backup completed");
            update(store, |s| s.last_success = Some(generation))?;
            clean(store, &config, &repo, now, ERASURE_SLACK)?;
        }
        Err(message) => {
            tracing::warn!(error = %message, "backup failed");
            update(store, |s| {
                s.last_failure = Some(Failure { at: now, message })
            })?;
            if last_ones {
                clean(store, &config, &repo, now, ERASURE_LAST_CALL)?;
            }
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

#[cfg(test)]
mod tests {
    use std::io::{Error, ErrorKind};

    use super::*;

    #[test]
    fn a_full_disk_is_treated_like_the_storage_limit() {
        let io = |kind| BackupError::Io(Error::from(kind));
        assert_eq!(missing_space(&io(ErrorKind::StorageFull)), Some(1));
        assert_eq!(missing_space(&io(ErrorKind::QuotaExceeded)), Some(1));
        assert_eq!(missing_space(&io(ErrorKind::PermissionDenied)), None);
        let limit = BackupError::LimitReached {
            limit: 100,
            needed: 140,
        };
        assert_eq!(missing_space(&limit), Some(40));
    }
}
