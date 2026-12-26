//! Planned privacy requests, authenticated delivery and retention administration.
//! The control host installs one checked set of data owners with [register].

use std::{collections::BTreeMap, sync::Arc};

use atoll_store::{ReadTransaction, Store, Table, WriteTx};
use atoll_types::{
    AccountId, ApiError, ErrorCode, NetworkId, PlayerId, Timestamp, players::PlayerRef,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub use crate::hooks::privacy as webhooks;
pub use atoll_world::privacy as maps;

use crate::{
    Context, Mutation, Operation, Preview, ReadOperation, RegistrationError, Registry, Risk,
    jobs::{JobId, JobOperation, JobRef, Step},
};

/// Operation metadata linked to an actor. These indexes share the lifetime
/// of the enrolled identity and are removed by [erase_derived].
pub const DERIVED_TABLES: &[&str] = &[
    "ops.receipts",
    "ops.plans",
    "ops.reviews",
    "ops.consents",
    "ops.review_expiry",
    "ops.batches",
    "ops.batch_members",
    "ops.jobs",
    "ops.jobs.history",
    "ops.jobs.staging",
    "ops.jobs.active",
];

pub(crate) const ERASE_JOB: &str = "privacy.erase";
pub(crate) const EXPORT_JOB: &str = "privacy.export";

/// Durable handoff from a published erasure to the managed world writers.
/// The receipt stays in progress while any server has not yet acknowledged it.
pub const WORLD_ERASURES: Table<JobId, atoll_control::server_privacy::Erasure> =
    Table::new("privacy.world_erasure", 1);

/// Complete a published erasure after the last server has removed its data.
pub fn world_erased(tx: &mut WriteTx, id: JobId, version: u64) -> Result<(), ApiError> {
    crate::jobs::world_erased(tx, id, version)
}

pub(crate) struct Identities(Vec<String>);

impl Identities {
    fn new(player: PlayerRef, account: Option<AccountId>) -> Self {
        let mut ids = vec![player.to_string()];
        if let Some(account) = account {
            ids.push(account.to_string());
        }
        Self(ids)
    }

    pub(crate) fn actors(&self) -> impl Iterator<Item = &str> {
        self.0.iter().map(String::as_str)
    }

    pub(crate) fn matches(&self, id: &str) -> bool {
        self.actors().any(|actor| actor == id)
    }

    // Match exact typed references, never substrings of unrelated user text.
    pub(crate) fn referenced(&self, value: &Value) -> bool {
        match value {
            Value::String(id) => self.matches(id),
            Value::Array(values) => values.iter().any(|value| self.referenced(value)),
            Value::Object(fields) => fields
                .iter()
                .any(|(key, value)| self.matches(key) || self.referenced(value)),
            _ => false,
        }
    }
}

/// Discover active or historic operations for the verified identities.
pub fn has_activity(
    tx: &impl ReadTransaction,
    game: (NetworkId, PlayerId),
    player: PlayerRef,
    account: Option<AccountId>,
) -> Result<bool, ApiError> {
    let ids = Identities::new(player, account);
    Ok(crate::jobs::has_activity(tx, &ids)?
        || crate::mutation::has_receipt(tx, &ids)?
        || crate::plans::has_activity(tx, &ids, game)?)
}

/// Return the subject's own job activity without private inputs, references,
/// targets, credentials, error details or other participants.
pub fn job_history(
    tx: &impl ReadTransaction,
    player: PlayerRef,
    account: Option<AccountId>,
    cutoff: Timestamp,
) -> Result<Vec<Value>, ApiError> {
    crate::jobs::privacy_history(tx, &Identities::new(player, account), cutoff)
}

/// Count distinct expired plans and approval proofs due for cleanup.
pub fn expired_derived(tx: &impl ReadTransaction, now: Timestamp) -> Result<usize, ApiError> {
    Ok(crate::plans::expired(tx, now)?.len())
}

/// Expire private plans and their approval, review and batch indexes.
pub fn prune_derived(tx: &mut WriteTx, now: Timestamp) -> Result<usize, ApiError> {
    crate::plans::expired(tx, now)?.prune(tx)
}

/// Count expired retry receipts and terminal jobs. Active leases have
/// their own deadline and never expire via the history sweep.
pub fn expired_history(tx: &impl ReadTransaction, cutoff: Timestamp) -> Result<usize, ApiError> {
    Ok(crate::jobs::expired_history(tx, cutoff)?.len()
        + crate::mutation::expired_receipts(tx, cutoff)?.len())
}

/// Remove old receipts, private event audiences and terminal job indexes.
pub fn prune_history(tx: &mut WriteTx, cutoff: Timestamp) -> Result<usize, ApiError> {
    Ok(crate::jobs::prune_history(tx, cutoff)? + crate::mutation::prune_receipts(tx, cutoff)?)
}

/// Jobs removed and other people's jobs cancelled by erasure. Only expose
/// totals in the plan. Bind the identifiers to its private preconditions.
pub fn affected_jobs(
    tx: &impl ReadTransaction,
    player: PlayerRef,
    account: Option<AccountId>,
    current: Option<JobId>,
) -> Result<(Vec<JobId>, Vec<JobId>), ApiError> {
    crate::jobs::erasure_jobs(tx, &Identities::new(player, account), current)
}

/// Remove private operation state in the final, audited erasure transaction.
/// The caller supplies the verified identities and the current fenced job.
/// A staff requester erasing another account keeps their own job receipt.
pub fn erase_derived(
    tx: &mut WriteTx,
    game: (NetworkId, PlayerId),
    player: PlayerRef,
    account: Option<AccountId>,
    current: JobId,
) -> Result<(), ApiError> {
    let ids = Identities::new(player, account);
    crate::plans::erase_derived(tx, &ids, game)?;
    crate::mutation::erase_receipts(tx, &ids)?;
    crate::jobs::erase_derived(tx, &ids, current)
}

/// Requested language of the archive guide.
#[derive(Clone, Copy, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Locale {
    /// English.
    #[default]
    En,
    /// German.
    De,
}

/// Structured justification. Free text could copy case contents into a job.
#[derive(Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    /// Staff are fulfilling a verified request from the subject.
    SubjectRequest,
    /// The installation is responding to a legal obligation.
    LegalObligation,
}

/// Network is always supplied by the session. A linked player may omit the
/// reference and may never supply another person's reference.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Request {
    /// Opaque player reference, mandatory for staff.
    pub reference: Option<PlayerRef>,
    /// Required for staff. Never accepted as proof of ownership.
    pub reason: Option<Reason>,
    /// Archive language.
    #[serde(default)]
    pub locale: Locale,
}

/// An authenticated response. The job reference is never a bearer credential.
#[derive(Serialize, JsonSchema)]
pub struct Download {
    /// Base64 ZIP containing data.json and README.txt.
    pub archive_base64: String,
    /// Exclusive deadline, checked before each delivery.
    pub expires_at: Timestamp,
    /// Trusted final check for this exact archive. Never sent to a client.
    #[serde(skip)]
    pub recheck: crate::ReadCheck,
}

/// The installation retention policy shared by the coordinator and chat operations.
pub const POLICY: Table<(), Policy> = Table::new("privacy.policy", 1);

/// Retention periods in whole days, except for short-lived downloads.
/// These are operator settings, not a statement of legal requirements.
#[derive(Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    /// Ordinary conversation history.
    pub messages: u32,
    /// Support conversations after closure or inactivity.
    #[serde(default = "support_days")]
    pub support: u32,
    /// Player statistics, placements and winner attribution.
    #[serde(default = "result_days")]
    pub game_results: u32,
    /// Completed, cancelled and failed webhook deliveries.
    #[serde(default = "delivery_days")]
    pub webhooks: u32,
    /// Separately captured private messages. Zero disables capture on all networks.
    pub private_messages: u32,
    /// Preserved evidence.
    pub evidence: u32,
    /// Staff-only notes.
    pub staff_notes: u32,
    /// Transactional audit history.
    pub audit: u32,
    /// Export access lifetime in hours.
    pub export_hours: u32,
    /// AI-generated or derived annotations.
    pub annotations: u32,
    /// Closed session and identity history.
    pub history: u32,
    /// Maximum age of recoverable pre-erasure backups.
    pub backups: u32,
}

fn support_days() -> u32 {
    180
}

fn result_days() -> u32 {
    90
}

fn delivery_days() -> u32 {
    30
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            messages: 30,
            support: support_days(),
            game_results: result_days(),
            webhooks: delivery_days(),
            private_messages: 7,
            evidence: 180,
            staff_notes: 90,
            audit: 365,
            export_hours: 24,
            annotations: 30,
            history: 90,
            backups: 30,
        }
    }
}

atoll_types::define_id!(ExceptionId, "exc");

/// Recorded grounds for protecting a record from an otherwise eligible deletion.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Grounds {
    /// Preserve the integrity of the security audit through its retention period.
    SecurityAudit,
    /// Pending case review.
    ActiveCase,
    /// Required preservation under a legal obligation.
    LegalObligation,
}

/// Redacted review queue entry. The source keeps the actual record private.
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
pub struct Exception {
    /// Opaque review handle.
    pub id: ExceptionId,
    /// Revision to present when releasing this hold.
    #[serde(default)]
    pub revision: u64,
    /// Registered data owner.
    pub source: String,
    /// Recorded basis for continued retention.
    pub reason: Grounds,
    /// The next mandatory staff review.
    pub review_at: Timestamp,
    /// A finite exception expires even without administrative intervention.
    pub until: Option<Timestamp>,
}

/// Preview counts never disclose the records that would be removed.
#[derive(Serialize, JsonSchema)]
pub struct Report {
    /// Effective policy used for this preview.
    pub policy: Policy,
    /// Eligible records by source.
    pub eligible: BTreeMap<String, usize>,
    /// Active exceptions, including overdue reviews.
    pub protected: Vec<Exception>,
}

/// Administer policy or review an individual protected record.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Change {
    /// Replace the policy as one reviewed change.
    Configure(Policy),
    /// Remove protection. The owner enforces any pending erasure on the next sweep.
    Release {
        /// Exception under review.
        id: ExceptionId,
        /// Hold revision shown on the review page.
        expected_revision: u64,
    },
    /// Confirm ongoing protection and set the next review.
    Renew {
        /// Exception under review.
        id: ExceptionId,
        /// Updated grounds.
        reason: Grounds,
        /// New review date.
        review_at: Timestamp,
    },
}

/// No selectors are needed for an installation-wide retention preview.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Inspect {}

/// Trusted callbacks installed by the authority that owns the data inventory.
pub trait Service: Send + Sync + 'static {
    /// Lease the reviewed installation before entering a writer.
    fn prepare(&self, ctx: &Context) -> Result<Context, ApiError>;
    /// Validate ownership, policy and the scope of the requested job.
    fn preview(
        &self,
        ctx: &Context,
        input: &Request,
        erase: bool,
        tx: &impl ReadTransaction,
    ) -> Result<Preview, ApiError>;
    /// Process one data owner on a blocking worker with a private checkpoint.
    fn step(
        &self,
        ctx: &Context,
        input: &Request,
        erase: bool,
        checkpoint: Value,
    ) -> Result<Step, ApiError>;
    /// Make the result visible atomically with the terminal job record.
    fn publish(
        &self,
        ctx: &Context,
        input: &Request,
        erase: bool,
        ready: Value,
        tx: &mut WriteTx,
    ) -> Result<(), ApiError>;
    /// Reauthorize access to a completed export.
    fn download(&self, ctx: &Context, job: JobRef) -> Result<Download, ApiError>;
    /// Show current retention and exception review obligations.
    fn report(&self, ctx: &Context, _: Inspect) -> Result<Report, ApiError>;
    /// Bind an administrative change to the current policy and review state.
    fn review(
        &self,
        ctx: &Context,
        input: &Change,
        tx: &impl ReadTransaction,
    ) -> Result<Preview, ApiError>;
    /// Apply a confirmed retention change.
    fn change(&self, ctx: &Context, input: Change, tx: &mut WriteTx) -> Result<(), ApiError>;
    /// Run due retention work under the recorded policy.
    fn maintain(&self, store: &Store, now: Timestamp) -> Result<(), ApiError>;
}

struct Job<S, const ERASE: bool>(Arc<S>);

fn retry_storage(mut error: ApiError) -> ApiError {
    // A transient read, staging or publication failure leaves the last
    // checkpoint intact. Reauthorization and stale-plan failures stay final.
    error.retryable = matches!(error.code, ErrorCode::Internal | ErrorCode::Unavailable);
    error
}

impl<S: Service, const ERASE: bool> Operation for Job<S, ERASE> {
    type Input = Request;
    type Output = JobRef;
    const NAME: &'static str = if ERASE { ERASE_JOB } else { EXPORT_JOB };
    const SUMMARY: &'static str = if ERASE {
        "Erase eligible data after staff confirmation"
    } else {
        "Prepare a private player data archive"
    };
    const DESCRIPTION: &'static str = "Use a linked player session or supply a network player reference and a staff justification. Follow progress with job.get.";
    const RISK: Risk = if ERASE {
        Risk::Destructive
    } else {
        Risk::Write
    };
    const CAPABILITY: &'static str = Self::NAME;
    const IDEMPOTENT: bool = true;
}

impl<S: Service, const ERASE: bool> JobOperation for Job<S, ERASE> {
    const PRIVATE_REVIEW: bool = !ERASE;

    fn prepare_review(&self, ctx: &Context, _: &Request) -> Result<Context, ApiError> {
        self.0.prepare(ctx).map_err(retry_storage)
    }

    fn preview(
        &self,
        ctx: &Context,
        input: &Request,
        tx: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        self.0.preview(ctx, input, ERASE, tx)
    }

    fn step(&self, ctx: &Context, input: &Request, checkpoint: Value) -> Result<Step, ApiError> {
        self.0
            .step(ctx, input, ERASE, checkpoint)
            .map_err(retry_storage)
    }

    fn publish(
        &self,
        ctx: &Context,
        input: &Request,
        ready: Value,
        tx: &mut WriteTx,
    ) -> Result<Option<atoll_store::BlobId>, ApiError> {
        self.0
            .publish(ctx, input, ERASE, ready, tx)
            .map_err(retry_storage)?;
        // Job summaries and notifications must never advertise a private blob address.
        Ok(None)
    }
}

macro_rules! query {
    ($name:ident, $op:literal, $grant:literal, $summary:literal, $method:ident, $input:ty, $output:ty
     $(, $check:item)?) => {
        struct $name<S>(Arc<S>);
        impl<S: Service> Operation for $name<S> {
            type Input = $input;
            type Output = $output;
            const NAME: &'static str = $op;
            const CAPABILITY: &'static str = $grant;
            const SUMMARY: &'static str = $summary;
            const DESCRIPTION: &'static str = $summary;
            const RISK: Risk = Risk::Read;
            const IDEMPOTENT: bool = true;
        }
        impl<S: Service> ReadOperation for $name<S> {
            $($check)?

            async fn execute(&self, ctx: &Context, input: $input) -> Result<$output, ApiError> {
                let (service, ctx) = (self.0.clone(), ctx.clone());
                tokio::task::spawn_blocking(move || service.$method(&ctx, input))
                    .await
                    .map_err(|_| ApiError::new(ErrorCode::Internal, "Privacy worker stopped"))?
            }
        }
    };
}

query!(
    Fetch,
    "privacy.download",
    "privacy.export",
    "Download your unexpired export by job reference",
    download,
    JobRef,
    Download,
    fn read_check(download: &Download) -> Option<crate::ReadCheck> {
        Some(download.recheck.clone())
    }
);
query!(
    Retention,
    "privacy.retention.preview",
    "audit.retention",
    "Preview eligible deletions and inspect protected records",
    report,
    Inspect,
    Report
);

struct Admin<S>(Arc<S>);

impl<S: Service> Operation for Admin<S> {
    type Input = Change;
    type Output = ();
    const NAME: &'static str = "privacy.retention.change";
    const CAPABILITY: &'static str = "audit.retention";
    const SUMMARY: &'static str = "Configure retention or review a protected record";
    const DESCRIPTION: &'static str = Self::SUMMARY;
    const RISK: Risk = Risk::Write;
    const IDEMPOTENT: bool = true;
}

impl<S: Service> Mutation for Admin<S> {
    const HUMAN_CONFIRMATION: bool = true;
    fn preview(
        &self,
        ctx: &Context,
        input: &Change,
        tx: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        self.0.review(ctx, input, tx)
    }
    fn apply(&self, ctx: &Context, input: Change, tx: &mut WriteTx) -> Result<(), ApiError> {
        self.0.change(ctx, input, tx)
    }
}

/// Register operations and the same owners' scheduled cleanup with the job runner.
pub fn register<S: Service>(registry: &mut Registry, service: S) -> Result<(), RegistrationError> {
    let service = Arc::new(service);
    registry.register_job(Job::<_, false>(service.clone()))?;
    registry.register_job(Job::<_, true>(service.clone()))?;
    registry.register_read(Fetch(service.clone()))?;
    registry.register_read(Retention(service.clone()))?;
    registry.register_mutation(Admin(service.clone()))?;
    registry
        .maintenance
        .push(Box::new(move |store, now| service.maintain(store, now)));
    Ok(())
}
