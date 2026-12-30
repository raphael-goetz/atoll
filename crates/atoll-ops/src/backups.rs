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

mod binding;
mod place;

use binding::Target;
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
// How long before the deadline the status says that nothing would be left.
const ERASURE_NOTICE: u64 = 7 * 24 * 60 * 60;
// Time between two retention runs, and before a failed one is repeated.
const CLEANUP: u64 = 60 * 60;
const CLEANUP_RETRY: u64 = 60;

/// A synced draft tied to the exact configuration observed during preparation.
pub struct PreparedErasure {
    target: Option<(Target, atoll_store::backup::Publication)>,
}

impl PreparedErasure {
    /// Recheck the binding inside the publication transaction without touching disk.
    pub fn check(&self, tx: &impl ReadTransaction) -> Result<(), ApiError> {
        match &self.target {
            Some((target, _)) => {
                if binding::suspended(tx)? {
                    return Err(unavailable(binding::SUSPENDED));
                }
                target.check_result(tx)
            }
            None if tx.get(CONFIG, &())?.is_none() => Ok(()),
            None => Err(unavailable("Backup settings changed during erasure")),
        }
    }

    /// The receipt has committed. A later writer can also complete this rename.
    pub fn finish(&self) -> Result<(), ApiError> {
        if let Some((_, publication)) = &self.target {
            publication.finish()?;
        }
        Ok(())
    }
}

/// Seal an approved deletion even when scheduled backups are off. A busy
/// repository asks the worker to yield its slot without consuming an attempt.
pub fn prepare_erasure(
    store: &Store,
    key: &atoll_store::backup::ErasureKey,
    id: &str,
    decision: &mut Erasure,
) -> Result<Option<PreparedErasure>, ApiError> {
    let binding = store.read(|tx| {
        if tx.get(CONFIG, &())?.is_none() {
            return Ok(None);
        }
        Ok(Some(binding::checked(tx)?))
    })?;
    let Some((config, target)) = binding else {
        decision.generations = Some(BTreeSet::new());
        return Ok(Some(PreparedErasure { target: None }));
    };
    let result = target
        .open(&config)
        .and_then(|repo| store.prepare_erasure(repo, config.recipient.parse()?, key, id, decision));
    match result {
        Ok(publication) => Ok(Some(PreparedErasure {
            target: Some((target, publication)),
        })),
        Err(BackupError::Busy) => Ok(None),
        Err(_) => Err(unavailable(
            "Cannot save the erasure in the backup repository. Check backup.status before trying again",
        )),
    }
}

fn seconds(at: atoll_types::Timestamp) -> u64 {
    u64::try_from(at.into_jiff().as_second()).unwrap_or(0)
}

fn expire_before(
    tx: &impl ReadTransaction,
    now: u64,
) -> Result<Option<Expiry>, atoll_store::Error> {
    expire_within(tx, now, ERASURE_SLACK)
}

// Wall time selects due decisions only. Revision order in the snapshot
// determines which generations could contain data from before a decision.
fn expire_within(
    tx: &impl ReadTransaction,
    now: u64,
    ahead: u64,
) -> Result<Option<Expiry>, atoll_store::Error> {
    let mut revision = 0;
    tx.visit(ERASURES, |_, row| {
        if seconds(row.value.expire_at) <= now.saturating_add(ahead) {
            revision = revision.max(row.version);
        }
        Ok(())
    })?;
    Ok((revision > 0).then_some(Expiry { revision }))
}

/// Whether the repository may still hold a generation that an erasure covers.
fn open_erasures(tx: &impl ReadTransaction) -> Result<bool, ApiError> {
    let state = tx
        .get(STATUS, &())?
        .map(|row| row.value)
        .unwrap_or_default();
    let mut pending = false;
    tx.visit(ERASURES, |_, row| {
        pending |= !state.confirmed(row.version);
        Ok(())
    })?;
    Ok(pending)
}

/// Confirm one specific erasure. Two jobs with the same timestamp may
/// straddle a backup, so use the revision of the exact job being collected.
pub fn erasure_settled(
    tx: &impl ReadTransaction,
    job: &str,
    at: atoll_types::Timestamp,
) -> Result<bool, ApiError> {
    if binding::suspended(tx)? {
        return Ok(false);
    }
    if tx.get(CONFIG, &())?.is_none() {
        return Ok(true);
    }
    let Some(row) = tx.get(ERASURES, job)? else {
        return Ok(false);
    };
    Ok(row.value.erased_at == at
        && tx
            .get(STATUS, &())?
            .is_some_and(|s| s.value.confirmed(row.version)))
}

/// Whether no generation from before this erasure is left, so that its backup
/// deadline may be forgotten. True without a repository.
pub fn erasure_expired(
    tx: &impl ReadTransaction,
    erased_at: atoll_types::Timestamp,
) -> Result<bool, ApiError> {
    if binding::suspended(tx)? {
        return Ok(false);
    }
    if tx.get(CONFIG, &())?.is_none() {
        return Ok(true);
    }
    let Some(state) = tx.get(STATUS, &())?.map(|row| row.value) else {
        return Ok(false);
    };
    let mut found = false;
    let mut confirmed = true;
    tx.visit(ERASURES, |_, row| {
        if row.value.erased_at == erased_at {
            found = true;
            confirmed &= state.confirmed(row.version);
        }
        Ok(())
    })?;
    Ok(found && confirmed)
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
    /// Minutes between scheduled attempts. Completion also depends on the
    /// time needed to save and verify the data.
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
    /// Manifests whose generations could not be checked. Retention preserves
    /// them and skips object collection. Check access to the files and objects.
    #[serde(default)]
    pub unreadable: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct BackupState {
    /// Requests without a target belong to an older binary and are cancelled.
    #[serde(default)]
    queued_for: Option<Target>,
    #[serde(default)]
    create_requests: BTreeSet<atoll_types::OperationId>,
    #[serde(default)]
    prune_requests: BTreeSet<atoll_types::OperationId>,
    #[serde(default)]
    retention_failure: Option<Failure>,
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
    /// High water mark confirmed for the current repository.
    #[serde(default)]
    expired_revision: u64,
    /// Unsettled decisions left behind at another repository, by revision.
    #[serde(default)]
    outstanding: BTreeMap<u64, BTreeSet<String>>,
}

impl BackupState {
    fn confirmed(&self, revision: u64) -> bool {
        self.expired_revision >= revision && !self.outstanding.contains_key(&revision)
    }

    fn cancel_requests(&mut self) {
        self.queued_for = None;
        self.create_requests.clear();
        self.prune_requests.clear();
        self.requested = false;
        self.prune_requested = false;
        self.prune_planned = None;
    }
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

/// `ErrorKind::FilesystemLoop` is not stable yet.
const LOOP: i32 = if cfg!(target_os = "linux") { 40 } else { 62 };

/// Why a folder cannot hold the backups, for the person who chose it.
/// `details.reason` is `other_key` when it holds backups of another key.
fn refused(error: &BackupError) -> ApiError {
    use std::io::ErrorKind;
    let message = match error {
        BackupError::NotEmpty => {
            "This folder is not empty. Choose a new folder inside it, for example by adding /atoll to the path"
        }
        BackupError::RecipientMismatch => {
            "This folder holds backups that another recovery key opens. Choose another folder, or use that key"
        }
        BackupError::RepositoryMismatch | BackupError::Json(_) => {
            "This folder holds backups that Atoll cannot continue. Choose another folder"
        }
        BackupError::Io(e) => match e.kind() {
            ErrorKind::PermissionDenied => {
                "The user that runs Atoll may not write there. Allow it, or choose another folder"
            }
            ErrorKind::ReadOnlyFilesystem => {
                "Atoll can only read there. Allow it to write there, or choose another folder"
            }
            kind if matches!(kind, ErrorKind::NotADirectory | ErrorKind::InvalidInput)
                || e.raw_os_error() == Some(LOOP) =>
            {
                "This path leads through a file or a link. Enter the full path of a real folder"
            }
            _ => return backup_error(error),
        },
        _ => return backup_error(error),
    };
    let mut refused = invalid("/repository", message);
    if matches!(error, BackupError::RecipientMismatch) {
        refused.details["reason"] = "other_key".into();
    }
    refused
}

fn store(ctx: &Context) -> Result<Store, ApiError> {
    Ok(ctx.service::<WriteServices>()?.store.clone())
}

fn configured(store: &Store) -> Result<(BackupConfig, Target), ApiError> {
    Ok(store.read(|tx| Ok(binding::checked(tx)?))?)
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
    if !repository.is_absolute()
        || repository
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err(invalid(
            "/repository",
            "Use an absolute repository path without ..",
        ));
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
    if config.retention.hourly == 0 && config.retention.daily == 0 && config.retention.weekly == 0 {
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
    /// Public identity pinned to this installation, once configured.
    repository_id: Option<String>,
    /// Revision of the settings bound to this repository.
    settings_revision: Option<u64>,
    /// Readable generations, unknown while the repository cannot be inspected.
    generations: Option<usize>,
    bytes_held: Option<u64>,
    last_success: Option<GenerationSummary>,
    last_failure: Option<Failure>,
    last_prune: Option<PruneSummary>,
    pending: bool,
    /// Writing, pruning and erasure expiry wait for reattachment after restore.
    suspended: bool,
    /// Empty when the policy is met.
    unsatisfied: Vec<String>,
    /// A place for the first backups, or for new ones after a restore. Needs
    /// backups.manage.
    suggested_folder: Option<place::Suggestion>,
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
    "Lists every unmet policy, such as a failed latest run, an overdue backup or a repository over its storage limit. While no repository is in use, backups.manage also shows a folder on this machine that would do, preferably on another disk. Nothing is created.",
    Empty,
    StatusOutput
);

fn policy_problems(
    config: Option<&BackupConfig>,
    state: &BackupState,
    now: u64,
    inventory: Option<&Inventory>,
) -> Vec<String> {
    let Some(config) = config else {
        return vec!["Backups are not configured".into()];
    };
    let mut problems = Vec::new();
    if !state.outstanding.is_empty() {
        problems.push("A previous repository still needs to confirm privacy erasures".into());
    }
    if !config.enabled {
        problems.push("Backups are disabled".into());
    }
    // The last successful run is history. The newest readable generation
    // determines how far back a restore would take us.
    let newest = inventory.and_then(|list| list.summaries().last());
    let last_ok = state.last_success.as_ref().map(|recorded| {
        let current = newest.as_ref().unwrap_or(recorded);
        if current.id != recorded.id && current.sequence <= recorded.sequence {
            problems.push(format!(
                "The last completed backup {} is missing from the readable catalogue. Check the repository and take a new backup",
                recorded.id
            ));
        }
        current.created_at
    });
    if let Some(failure) = &state.last_failure {
        problems.push(format!("The latest backup failed: {}", failure.message));
    }
    if let Some(failure) = &state.retention_failure {
        problems.push(format!("Retention failed: {}", failure.message));
    }
    let interval = u64::from(config.interval_minutes) * 60;
    match last_ok {
        None => problems.push("No backup has completed yet".into()),
        Some(ok) if now > ok.saturating_add(2 * interval) => problems.push(format!(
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
            "Atoll could not check the generations listed in {}. Keep the manifests and check access to the repository and its objects. Object cleanup and privacy erasure may be delayed",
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
        problems.push("Every generation that can be read is from before a privacy erasure. Expiry needs a verified replacement. Take a new backup before the deadline".into());
    }
    problems
}

impl ReadOperation for Status {
    fn read_grants(output: &StatusOutput) -> &'static [&'static str] {
        if output.suggested_folder.is_some() {
            &["backups.manage"]
        } else {
            &[]
        }
    }

    async fn execute(&self, ctx: &Context, _: Empty) -> Result<StatusOutput, ApiError> {
        let store = store(ctx)?;
        let manages = ctx.principal.allows("backups.manage");
        blocking(move || {
            let now = now();
            let (config, target, state, expiring, suspended) = store.read(|tx| {
                Ok((
                    tx.get(CONFIG, &())?.map(|row| row.value),
                    binding::current(tx)?,
                    tx.get(STATUS, &())?
                        .map(|row| row.value)
                        .unwrap_or_default(),
                    expire_within(tx, now, ERASURE_NOTICE)?,
                    binding::suspended(tx)?,
                ))
            })?;
            let mut unsatisfied = Vec::new();
            let mut inventory = None;
            let mut bytes_held = None;
            if suspended {
                unsatisfied.push(binding::SUSPENDED.into());
            } else if let Some(config) = &config {
                let inspection = target.as_ref()
                    .ok_or(BackupError::NotARepository)
                    .and_then(|target| target.open(config))
                    .and_then(|repo| Ok((repo.catalogue()?, repo.usage()?)));
                match inspection {
                    Ok((list, usage)) => {
                        inventory = Some(list);
                        bytes_held = Some(usage);
                    }
                    Err(BackupError::Busy) => unsatisfied.push("The backup repository is busy. Check again when the current operation finishes".into()),
                    Err(_) => unsatisfied.push("The configured backup repository is unavailable or has changed. Check its mount and recipient".into()),
                }
            }
            if !suspended {
                unsatisfied.extend(policy_problems(config.as_ref(), &state, now, inventory.as_ref()));
            }
            if let Some(inventory) = &inventory {
                unsatisfied.extend(unrestorable(inventory, &state, expiring));
            }
            let suggested_folder = (manages && (config.is_none() || suspended))
                .then(|| place::suggest(store.data_dir()))
                .flatten();
            Ok(StatusOutput {
                unsatisfied,
                suggested_folder,
                suspended,
                pending: !suspended && (state.requested || state.prune_requested),
                config,
                repository_id: target.as_ref().map(|t| t.id.clone()),
                settings_revision: target.as_ref().map(|t| t.revision),
                generations: inventory.as_ref().map(Inventory::len),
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
    "Lists readable generations in publication order. Damaged manifests and incomplete generations appear first with their manifest name in `unreadable`. Use backup.verify to check object contents.",
    Empty,
    Vec<ListedGeneration>
);

/// One generation of the repository.
#[derive(Serialize, JsonSchema)]
struct ListedGeneration {
    /// Stable generation identifier.
    id: String,
    /// Creation time in Unix seconds, from the identifier if the manifest
    /// cannot be read.
    created_at: u64,
    /// Publication sequence, zero for legacy or unreadable generations.
    sequence: u64,
    /// Oldest captured world checkpoint in Unix seconds, if available.
    oldest_checkpoint: Option<u64>,
    /// Distinct objects the generation references, zero if unknown.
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
            sequence: generation.sequence,
            oldest_checkpoint: generation.oldest_checkpoint,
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
            sequence: 0,
            oldest_checkpoint: None,
            objects: 0,
            stored_bytes: 0,
            unreadable: Some(manifest.into()),
        }
    }
}

impl ReadOperation for List {
    async fn execute(&self, ctx: &Context, _: Empty) -> Result<Vec<ListedGeneration>, ApiError> {
        let (config, target) = configured(&store(ctx)?)?;
        blocking(move || {
            let inventory = target
                .open(&config)
                .and_then(|repo| repo.catalogue())
                .map_err(|e| backup_error(&e))?;
            let mut listed: Vec<_> = inventory
                .unreadable()
                .iter()
                .map(|manifest| ListedGeneration::unreadable(manifest))
                .collect();
            listed.extend(inventory.summaries().map(ListedGeneration::from));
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
        let (config, target) = configured(&store(ctx)?)?;
        blocking(move || {
            let repo = target.open(&config).map_err(|e| backup_error(&e))?;
            match input.generation {
                Some(id) => repo.verify(&id, None),
                None => repo.verify_latest(None),
            }
            .map_err(|e| backup_error(&e))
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
    const DESCRIPTION: &'static str = "This can delete backups. Setting or changing the destination or recipient, reducing retention or the limit, deleting generations and reattaching after restore need staff confirmation with ops.production. Apply commits the settings before setup starts. Use an empty, unlinked directory or an existing repository with this recipient. Retention runs even when creation is disabled.";
    const CAPABILITY: &'static str = "backups.manage";
    const RISK: Risk = Risk::Write;
    const IDEMPOTENT: bool = true;
}

/// The repository as `prepare` read it, so that nothing reads it again inside
/// the store's only write transaction.
struct Staged {
    path: String,
    previous_path: Option<String>,
    moved: bool,
    id: Option<String>,
    create: bool,
    inventory: Result<Inventory, ApiError>,
    /// Whether the configured directory holds no repository.
    missing: bool,
    now: u64,
}

impl Staged {
    /// `current` is the configuration in force.
    fn read(config: &BackupConfig, current: Option<&BackupConfig>) -> Self {
        let repository = &config.repository;
        let opened = Repository::open(repository).and_then(|repo| {
            repo.check(&config.recipient.parse()?, repo.id())?;
            Ok(repo)
        });
        let moved = current.is_some_and(|c| !same_directory(&c.repository, repository));
        let missing =
            matches!(opened, Err(BackupError::NotARepository)) && current.is_some() && !moved;
        let id = opened.as_ref().ok().and_then(|r| r.id().map(str::to_owned));
        let create = matches!(opened, Err(BackupError::NotARepository)) && !missing;
        let inventory = match opened {
            // The disk or share is probably not mounted. An empty plan would
            // be approved, and its policy would delete once it is back.
            Err(BackupError::NotARepository) if missing => Err(not_mounted(repository)),
            // Applying a first configuration of this path creates it.
            Err(BackupError::NotARepository) => Repository::check_empty(Path::new(repository))
                .and_then(|()| Repository::check_writable(Path::new(repository)))
                .map(|()| Inventory::default())
                .map_err(|e| refused(&e)),
            repo => repo
                .and_then(|repo| {
                    // Settings of a folder already in use may still change.
                    if current.is_none() || moved {
                        Repository::check_writable(Path::new(repository))?;
                    }
                    repo.inventory()
                })
                .map_err(|e| refused(&e)),
        };
        Self {
            path: repository.into(),
            previous_path: current.map(|c| c.repository.clone()),
            moved,
            id,
            create,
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
        let expiry = expire_before(state, self.now)?;
        let inventory = self.inventory.as_ref().map_err(Clone::clone)?;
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
    invalid(
        "/repository",
        &format!(
            "The configured directory {repository} holds no backup repository. Check that its disk or network share is mounted, then plan again. To start a new repository, configure another path"
        ),
    )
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
    let current = state.get(CONFIG, &())?.map(|row| row.value);
    let staged = ctx.service::<Staged>();
    let read;
    let staged = match staged {
        Ok(staged) => staged,
        Err(_) => {
            read = Staged::read(config, current.as_ref());
            &read
        }
    };
    if staged.path != config.repository
        || staged.previous_path.as_deref() != current.as_ref().map(|c| c.repository.as_str())
    {
        return Err(ApiError::new(
            ErrorCode::Conflict,
            "The backup destination changed. Plan again",
        ));
    }
    if staged.missing && binding::suspended(state)? {
        return Err(not_mounted(&config.repository));
    }
    if !staged.missing
        && current.is_some()
        && !staged.moved
        && let Some(target) = binding::current(state)?
        && staged.id.as_ref() != Some(&target.id)
    {
        // A folder that opens but belongs to another key has its own reason.
        return Err(staged.inventory.as_ref().err().cloned().unwrap_or_else(|| {
            unavailable("The configured repository has changed. Check its mount")
        }));
    }
    run(staged)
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
        "A deleted generation cannot be brought back. The scheduler applies the retention in force every hour without asking again, so keep recovery copies synchronized with the original, including erasures and expired generations".into()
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
        "From now on Atoll keeps the newest backup of each of the latest {} hours, {} days and {} weeks, {limit}{default}",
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
        // Apply already resolved and validated both paths in prepare.
        // An ordinary plan runs in a read transaction without staging.
        if ctx.service::<Staged>().is_err() {
            validate(input, store(ctx)?.data_dir())?;
        }
        let current = state.get(CONFIG, &())?;
        let target = binding::current(state)?;
        let mut warnings =
            vec!["Keep the recovery key away from this host, on a USB stick or in a password manager. Without it no backup can be restored".to_owned()];
        if current
            .as_ref()
            .is_some_and(|row| row.value.recipient != input.recipient)
        {
            warnings.push(
                "A new recovery key needs a new, empty folder. The backups made so far open only with the old key, so keep that one too".into(),
            );
        }
        let unchanged = same_policy(current.as_ref().map(|row| &row.value), input);
        let (candidate, create, plan, missing, moved) = with_staged(ctx, state, input, |staged| {
            let plan = if staged.missing && unchanged && !input.enabled {
                Inventory::default().plan(&input.retention, None)
            } else {
                staged.plan(state, input)?
            };
            Ok((
                staged.id.clone(),
                staged.create,
                plan,
                staged.missing,
                staged.moved,
            ))
        })?;
        if let Some(old) = current
            .as_ref()
            .map(|row| &row.value.repository)
            .filter(|_| moved)
        {
            let mut note = format!(
                "Atoll no longer looks after {old}. Manage retention there by hand and preserve any unreadable manifests"
            );
            if open_erasures(state)? {
                note.push_str(
                    ". Some generations may hold data of erased players. Check the erasure deadlines there too",
                );
            }
            warnings.push(note);
        }
        warnings.push(in_words(&input.retention));
        if missing {
            warnings.push(format!(
                "The configured directory {} holds no backup repository. Check that its disk or network share is mounted. No repository is created, and once the old one is back, the unchanged retention applies to it",
                input.repository
            ));
        }
        let suspended = binding::suspended(state)?;
        if suspended {
            warnings.push("Reattach this restored installation. Writing, retention and privacy expiry resume under these settings. Preserve a separate recovery copy first".into());
        }
        let mut approvals = Vec::new();
        let protected = current.as_ref().is_none_or(|old| {
            let previous = old.value.retention;
            let next = input.retention;
            moved
                || old.value.recipient != input.recipient
                || next.hourly < previous.hourly
                || next.daily < previous.daily
                || next.weekly < previous.weekly
                || next.max_bytes.unwrap_or(u64::MAX) < previous.max_bytes.unwrap_or(u64::MAX)
        });
        if suspended || protected || !plan.removed.is_empty() {
            approvals.push("ops.production".into());
        }
        if !plan.removed.is_empty() {
            warnings.push(format!(
                "Retention will try to remove {} generations and free {} bytes. The last usable copy needs a verified replacement",
                plan.removed.len(),
                plan.bytes_freed
            ));
        }
        Ok(Preview {
            observed: json!({ "revision": current.as_ref().map(|row| row.version), "current": target,
                "destination": candidate, "create": create, "missing": missing, "suspended": suspended }),
            impact: Impact {
                changes: json!({
                    "repository_id": candidate,
                    "settings_revision": current.as_ref().map(|row| row.version),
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
        validate(input, store.data_dir())?;
        let guard = binding::guard(&store)?;
        let current = store.read(|tx| tx.get(CONFIG, &()))?.map(|row| row.value);
        let staged = Staged::read(input, current.as_ref());
        Ok(ctx.clone().with_service(guard).with_service(staged))
    }

    fn committed(&self, ctx: &Context) {
        // The schedule also retries this after an interruption.
        if let Err(error) = store(ctx).and_then(|store| set_up(&store)) {
            tracing::warn!(code = ?error.code, "backup repository setup pending");
        }
    }

    fn apply(
        &self,
        ctx: &Context,
        input: BackupConfig,
        tx: &mut WriteTx,
    ) -> Result<BackupConfig, ApiError> {
        let staged = ctx.service::<Staged>()?;
        let old = binding::current(tx)?;
        let id = if staged.missing {
            old.as_ref().map(|target| target.id.as_str())
        } else {
            staged.id.as_deref()
        };
        let previous = tx.get(CONFIG, &())?;
        let moved = staged.moved || old.as_ref().is_none_or(|t| id != Some(&t.id));
        let revision = tx.put(CONFIG, &(), &input, None)?;
        binding::bind(tx, &input, revision, id, staged.create)?;
        let mut state = tx
            .get(STATUS, &())?
            .map(|row| row.value)
            .unwrap_or_default();
        if moved {
            let mut outstanding = state.outstanding;
            if let (Some(old), Some(previous)) = (old, previous) {
                let destination = old.location(&previous.value);
                tx.visit(ERASURES, |_, row| {
                    if row.version > state.expired_revision {
                        outstanding
                            .entry(row.version)
                            .or_default()
                            .insert(destination.clone());
                    }
                    Ok(())
                })?;
            }
            state = BackupState {
                outstanding,
                ..BackupState::default()
            };
        }
        if binding::suspended(tx)? {
            tx.delete(atoll_store::backup::SUSPENDED, &(), None)?;
            state.last_attempt = None;
            state.last_success = None;
            state.last_failure = None;
            state.last_prune = None;
            state.retention_failure = None;
            state.expired_revision = 0;
        }
        state.cancel_requests();
        state.next_cleanup = None;
        tx.put(STATUS, &(), &state, None)?;
        Ok(input)
    }
}

/// Finish a committed setup and keep the reason when that fails, so that the
/// status names it. The scheduler calls this every few seconds: write a
/// repeated reason only once.
fn set_up(store: &Store) -> Result<(), ApiError> {
    let result = binding::activate(store);
    if let Err(error) = &result {
        store.write(|tx| {
            let mut state = tx.get(STATUS, &())?.map(|r| r.value).unwrap_or_default();
            if state
                .last_failure
                .as_ref()
                .is_none_or(|known| known.message != error.message)
            {
                state.last_failure = Some(Failure {
                    at: now(),
                    message: error.message.clone(),
                });
                tx.put(STATUS, &(), &state, None)?;
            }
            Ok(())
        })?;
    }
    result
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
    state.queued_for = Some(binding::checked(tx)?.1);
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
    const DESCRIPTION: &'static str = "Requests a backup on the next scheduler pass while backups are enabled. A settings change cancels pending requests. Follow the result with backup.status.";
    const CAPABILITY: &'static str = "backups.run";
    const RISK: Risk = Risk::Write;
    const IDEMPOTENT: bool = true;
}

impl Mutation for Create {
    fn prepare(&self, ctx: &Context, _: &Empty) -> Result<Context, ApiError> {
        Ok(ctx.clone().with_service(binding::guard(&store(ctx)?)?))
    }

    fn preview(
        &self,
        _: &Context,
        _: &Empty,
        state: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        let (config, target) = binding::checked(state)?;
        if !config.enabled {
            return Err(unavailable(
                "Backups are disabled. Enable them before requesting a backup",
            ));
        }
        Ok(Preview {
            observed: json!(target),
            impact: Impact {
                changes: json!({ "requested": true, "repository_id": target.id, "settings_revision": target.revision }),
                resources: vec!["backup:repository".into()],
                ..Impact::default()
            },
        })
    }

    fn apply(&self, ctx: &Context, _: Empty, tx: &mut WriteTx) -> Result<Requested, ApiError> {
        request(tx, |state| {
            state.create_requests.insert(ctx.request_id);
            state.requested = true;
        })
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
        let store = store(ctx)?;
        let guard = binding::guard(&store)?;
        let (config, _) = configured(&store)?;
        let staged = Staged::read(&config, Some(&config));
        Ok(ctx.clone().with_service(guard).with_service(staged))
    }

    fn preview(
        &self,
        ctx: &Context,
        _: &Empty,
        state: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        let (config, target) = binding::checked(state)?;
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
                "Privacy erasure covers all generations. Deletion waits for a verified replacement. Enable backups and check available space".into(),
            );
        }
        if !plan.unreadable.is_empty() {
            warnings.push(format!(
                "Atoll could not check the generations listed in {}. Their manifests stay and object collection is paused",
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
                "target": target,
                "removed": plan.removed.iter().map(|g| &g.id).collect::<Vec<_>>(),
                "kept": plan.kept.iter().map(|g| &g.id).collect::<Vec<_>>(),
            }),
            impact: Impact {
                changes: json!({
                    "prune_requested": true,
                    "repository_id": target.id,
                    "settings_revision": target.revision,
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
            state.prune_requests.insert(ctx.request_id);
            state.prune_requested = true;
            state.prune_planned = Some(planned);
        })
    }
}

fn update(
    store: &Store,
    target: &Target,
    change: impl FnOnce(&mut BackupState) -> Option<Value>,
) -> Result<(), ApiError> {
    store.write(|tx| {
        target.check_result(tx)?;
        let mut state = tx
            .get(STATUS, &())?
            .map(|row| row.value)
            .unwrap_or_default();
        if let Some(mut outcome) = change(&mut state) {
            outcome["revision"] = json!(target.revision);
            outcome["repository_id"] = json!(target.id);
            tx.append("backup.outcome", outcome)?;
        }
        tx.put(STATUS, &(), &state, None)?;
        Ok(())
    })?;
    Ok(())
}

/// Apply retention and delete what an erasure covers whose deadline is at most
/// `ahead` away.
fn clean(
    store: &Store,
    target: &Target,
    config: &BackupConfig,
    repo: &Result<Repository, BackupError>,
    now: u64,
    ahead: u64,
) -> Result<(), ApiError> {
    let expiry = store.read(|tx| expire_within(tx, now, ahead))?;
    let result = attempt(repo, |repo| {
        let report = repo.prune(&config.retention, expiry)?;
        store.sync_erasures(repo)?;
        Ok(report)
    });
    let _lease = current_result(repo, &result)?;
    record(store, target, now, &result, |s| {
        s.next_cleanup = Some(
            now + if result.is_ok() {
                CLEANUP
            } else {
                CLEANUP_RETRY
            },
        );
        // An unreadable generation may be older than the erasure.
        if let Some(expiry) = expiry
            && result.as_ref().is_ok_and(|r| r.unreadable.is_empty())
        {
            s.expired_revision = s.expired_revision.max(expiry.revision);
            let destination = target.location(config);
            s.outstanding.retain(|revision, owners| {
                if *revision <= expiry.revision {
                    owners.remove(&destination);
                }
                !owners.is_empty()
            });
        }
    })
}

/// Delete what an approved prune plan listed and nothing else.
fn prune_planned(
    store: &Store,
    target: &Target,
    config: &BackupConfig,
    repo: &Result<Repository, BackupError>,
    planned: &BTreeSet<String>,
    now: u64,
) -> Result<(), ApiError> {
    let expiry = store.read(|tx| expire_before(tx, now))?;
    let result = attempt(repo, |repo| {
        let report = repo.remove_expiring(planned, &config.retention, expiry)?;
        store.sync_erasures(repo)?;
        Ok(report)
    });
    let _lease = current_result(repo, &result)?;
    record(store, target, now, &result, |s| {
        s.prune_requested = false;
        s.prune_planned = None;
    })
}

// A failed open still needs to be visible in status. Successful results
// (in particular expiry acknowledgements) require a live repository lease
// as well as a matching settings revision in the write transaction.
fn current_result<T>(
    repo: &Result<Repository, BackupError>,
    result: &Result<T, String>,
) -> Result<Option<std::fs::File>, ApiError> {
    if result.is_err() {
        return Ok(None);
    }
    let repo = repo.as_ref().map_err(backup_error)?;
    repo.read_lock().map(Some).map_err(|e| backup_error(&e))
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
    target: &Target,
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
    update(store, target, |s| {
        let planned = s.prune_requested;
        change(s);
        let requests = if planned && !s.prune_requested {
            std::mem::take(&mut s.prune_requests)
        } else {
            BTreeSet::new()
        };
        match result {
            Ok(report) => {
                s.retention_failure = None;
                s.last_prune = Some(PruneSummary {
                    at: now,
                    removed: report.removed.len(),
                    objects_removed: report.objects_removed,
                    bytes_held: report.bytes_held,
                    over_limit: report.over_limit,
                    unreadable: report.unreadable.clone(),
                });
                (!requests.is_empty() || !report.removed.is_empty()).then(|| {
                    json!({
                        "at": now, "action":"prune", "requests": requests,
                        "removed": report.removed, "unreadable": report.unreadable,
                    })
                })
            }
            Err(error) => {
                s.retention_failure = Some(Failure {
                    at: now,
                    message: error.clone(),
                });
                Some(json!({"at": now, "action":"prune", "requests":requests, "error": error}))
            }
        }
    })
}

/// Write the one generation that was sized under the repository lock.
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
    store
        .backup_retained(repo, &options, &config.retention)
        .map_err(|e| e.to_string())
}

/// Apply due retention, then take a due or requested backup. Returns whether
/// anything ran. Public for hosts and tests that drive the schedule.
pub fn tick(store: &Store, now: u64) -> Result<bool, ApiError> {
    let _guard = binding::guard(store)?;
    if store.read(|tx| Ok(binding::suspended(tx)? || tx.get(CONFIG, &())?.is_none()))? {
        return Ok(false);
    }
    set_up(store)?;
    let Some((config, target, mut state)) = store.read(|tx| {
        if tx.get(CONFIG, &())?.is_none() {
            return Ok(None);
        }
        let (config, target) = binding::checked(tx)?;
        let state = tx
            .get(STATUS, &())?
            .map(|row| row.value)
            .unwrap_or_default();
        Ok(Some((config, target, state)))
    })?
    else {
        return Ok(false);
    };
    if state.queued_for.as_ref() != Some(&target) {
        state.cancel_requests();
    }
    let interval = u64::from(config.interval_minutes) * 60;
    let backup_due = config.enabled
        && (state.requested
            // A time ahead of now was written while the clock was wrong.
            || state.last_attempt.is_none_or(|t| t > now || now >= t.saturating_add(interval)));
    // A disabled or failing backup must not keep old generations alive.
    let cleanup_due = state
        .next_cleanup
        .is_none_or(|at| now >= at || at > now + CLEANUP);
    if !backup_due && !cleanup_due && !state.prune_requested {
        return Ok(false);
    }
    let repo = target.open(&config).and_then(|repo| {
        store.check_repository(&repo)?;
        Ok(repo)
    });
    let planned = state.prune_planned.unwrap_or_default();
    let last_ones = config.enabled && (cleanup_due || state.prune_requested) && {
        let expiry = store.read(|tx| expire_before(tx, now))?;
        repo.as_ref()
            .ok()
            .filter(|_| expiry.is_some() || !planned.is_empty())
            .and_then(|repo| repo.retention_inventory(&config.retention, expiry).ok())
            .is_some_and(|inventory| {
                (cleanup_due && expiry.is_some_and(|e| inventory.emptied_by(e)))
                    || (state.prune_requested
                        && !inventory.is_empty()
                        && inventory.summaries().all(|g| planned.contains(&g.id)))
            })
    };
    if !last_ones {
        if state.prune_requested {
            prune_planned(store, &target, &config, &repo, &planned, now)?;
        }
        if cleanup_due {
            clean(store, &target, &config, &repo, now, ERASURE_SLACK)?;
        }
    }
    if !backup_due && !last_ones {
        return Ok(true);
    }
    update(store, &target, |s| {
        // Keep a manual request recoverable until its outcome commits.
        s.last_attempt = Some(now);
        None
    })?;
    let backup = back_up(store, &config, &repo, now);
    if last_ones && state.prune_requested {
        prune_planned(store, &target, &config, &repo, &planned, now)?;
    }
    match backup {
        Ok(generation) => {
            let lease = repo
                .as_ref()
                .map_err(backup_error)?
                .read_lock()
                .map_err(|e| backup_error(&e))?;
            tracing::info!(generation = %generation.id, objects = generation.objects, "backup completed");
            update(store, &target, |s| {
                s.last_failure = None;
                s.requested = false;
                let requests = std::mem::take(&mut s.create_requests);
                let outcome = json!({"at": now, "action":"create", "requests": requests, "generation":generation.id});
                s.last_success = Some(generation);
                Some(outcome)
            })?;
            drop(lease);
            clean(store, &target, &config, &repo, now, ERASURE_SLACK)?;
        }
        Err(message) => {
            tracing::warn!(error = %message, "backup failed");
            update(store, &target, |s| {
                s.requested = false;
                let requests = std::mem::take(&mut s.create_requests);
                let outcome =
                    json!({"at": now, "action":"create", "requests":requests, "error":message});
                s.last_failure = Some(Failure { at: now, message });
                Some(outcome)
            })?;
            if last_ones {
                clean(store, &target, &config, &repo, now, ERASURE_SLACK)?;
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
