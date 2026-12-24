//! Server-owned Octopus profiles. Neither the operation inputs nor the durable
//! job queue contain credentials, source locations or source payloads.

use std::thread;

use atoll_import::octopus::{self, Plan, Profiles, Report, Scan, Summary};
use atoll_kraken::history::{Attribution, Reason};
use atoll_store::{BlobId, ReadTransaction, Storage, WriteTx};
use atoll_types::{ApiError, ErrorCode, NetworkId};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    Context, Impact, Operation, Preview, ReadOperation, RegistrationError, Registry, Risk,
    WriteServices, encode,
    jobs::{JobOperation, JobRef, Step},
    kraken::{self, actor, network},
    mutation::VerifiedReview,
};

pub(super) const PLAN: &str = "kraken.import.octopus.plan";
const IMPORT: &str = "content.import";

pub(super) fn register(registry: &mut Registry) -> Result<(), RegistrationError> {
    registry.register_read(Inspect)?;
    registry.register_job(Apply)?;
    registry.register_read(GetReport)
}

fn unavailable() -> ApiError {
    ApiError::new(ErrorCode::Unavailable, "Octopus import worker unavailable")
}

fn invalid() -> ApiError {
    ApiError::new(
        ErrorCode::InvalidInput,
        "Use the summary from the Octopus dry run",
    )
}

fn profiles(ctx: &Context) -> Result<Profiles, ApiError> {
    match ctx.service::<Profiles>() {
        Ok(profiles) => Ok(profiles.clone()),
        Err(_) => Profiles::from_env(),
    }
}

fn plan(ctx: &Context, scan: &Scan) -> Result<Plan, ApiError> {
    let cms = kraken::service(ctx)?;
    let store = &ctx.service::<WriteServices>()?.store;
    let actor = actor(ctx)?;
    store
        .read(|tx| Ok(scan.plan(tx, &cms, actor)?))
        .map_err(Into::into)
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Selection {
    /// Name of an operator-configured source and mapping for this network.
    profile: String,
}

struct Inspect;

impl Operation for Inspect {
    type Input = Selection;
    type Output = Plan;
    const NAME: &'static str = PLAN;
    const SUMMARY: &'static str = "Preview an Octopus migration without writing to either store";
    const DESCRIPTION: &'static str = "Inspect the proposed development draft, exclusions and quarantines. Pass the returned summary unchanged to kraken.import.octopus.apply. Works on one network and needs its scope in the X-Atoll-Scope header or in --scope.";
    const CAPABILITY: &'static str = IMPORT;
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for Inspect {
    async fn execute(&self, ctx: &Context, input: Selection) -> Result<Plan, ApiError> {
        actor(ctx)?;
        let network = network(ctx)?;
        let ctx = ctx.clone();
        // A server profile may resolve to an offline dump. Keep file reads,
        // decompression and validation off the async executor.
        tokio::task::spawn_blocking(move || {
            let scan = tokio::runtime::Handle::current()
                .block_on(profiles(&ctx)?.scan(network, &input.profile))?;
            let result = plan(&ctx, &scan)?;
            // This read skips the access-audit writer. Check both live
            // capabilities again after the potentially slow source read.
            ctx.principal.authorize(IMPORT, None)?;
            actor(&ctx)?;
            Ok(result)
        })
        .await
        .map_err(|_| unavailable())?
    }
}

struct Apply;

impl Operation for Apply {
    type Input = Summary;
    type Output = JobRef;
    const NAME: &'static str = "kraken.import.octopus.apply";
    const SUMMARY: &'static str = "Queue a reviewed Octopus import into a development draft";
    const DESCRIPTION: &'static str = "Plan with the exact dry-run summary. Staff must confirm this plan before apply. Poll job.get and use its committed result_ref with kraken.import.octopus.report. Works on one network and needs its scope in the X-Atoll-Scope header or in --scope.";
    const CAPABILITY: &'static str = IMPORT;
    const RISK: Risk = Risk::Write;
    const IDEMPOTENT: bool = false;
}

// A job may resume on a blocking worker with no async runtime, or a host may
// drive one step from its own runtime. Keep the bounded source read separate
// from both the host's executor and the fenced publication transaction.
fn scan_for_job(ctx: &Context, network: NetworkId, profile: String) -> Result<Scan, ApiError> {
    let profiles = profiles(ctx)?;
    thread::Builder::new()
        .spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|_| unavailable())?;
            // The adapter bounds the complete network scan and marks
            // transient failures for the worker's bounded lease retry.
            runtime.block_on(profiles.scan(network, &profile))
        })
        .map_err(|_| unavailable())?
        .join()
        .map_err(|_| unavailable())?
}

impl JobOperation for Apply {
    const HUMAN_CONFIRMATION: bool = true;
    const PRIVATE_REVIEW: bool = false;
    const RELATED_GRANTS: &'static [&'static str] = &[kraken::READ];

    fn preview(
        &self,
        ctx: &Context,
        input: &Summary,
        _: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        actor(ctx)?;
        let network = network(ctx)?;
        if !octopus::valid_profile(&input.profile) || input.digest.parse::<BlobId>().is_err() {
            return Err(invalid());
        }
        let mut warnings = Vec::new();
        if input.quarantined != 0 || input.excluded != 0 {
            warnings.push("Review excluded and quarantined keys in the matching dry run.".into());
        }
        Ok(Preview {
            observed: json!([network, input.digest]),
            impact: Impact {
                changes: encode(input)?,
                resources: vec![network.to_string(), "dev".into()],
                affected_players: Some(0),
                warnings,
                cost: Some(
                    "Read the configured source and store a draft and reconciliation report."
                        .into(),
                ),
                migration: Some("Development draft only. No release or source changes.".into()),
                recovery: vec!["Cancel the queued job or discard the resulting draft.".into()],
                ..Impact::default()
            },
        })
    }

    fn step(&self, ctx: &Context, input: &Summary, checkpoint: Value) -> Result<Step, ApiError> {
        actor(ctx)?;
        let network = network(ctx)?;
        let scan = scan_for_job(ctx, network, input.profile.clone())?;
        if checkpoint.is_null() {
            let verified = plan(ctx, &scan)?.summary;
            if &verified != input {
                return Err(ApiError::new(ErrorCode::Conflict, "Octopus plan changed"));
            }
            // Persist only the verified fingerprint. On resume, read the
            // source again and check it against that exact approval at commit.
            return Ok(Step::Progress {
                percent: 50,
                checkpoint: Value::String(verified.digest),
            });
        }
        if checkpoint.as_str() != Some(input.digest.as_str()) {
            return Err(invalid());
        }
        Ok(Step::Ready(encode(scan)?))
    }

    fn publish(
        &self,
        ctx: &Context,
        input: &Summary,
        ready: Value,
        tx: &mut WriteTx,
    ) -> Result<Option<BlobId>, ApiError> {
        let actor = actor(ctx)?;
        let cms = kraken::service(ctx)?;
        let mut who = Attribution::account(actor.account);
        who.delegation = actor.agent;
        who.correlation = Some(ctx.request_id);
        who.reason = Reason::Plan(ctx.committing_plan().ok_or_else(unavailable)?.0);
        let reviewer = &ctx.service::<VerifiedReview>()?.reviewer;
        who.approvals
            .insert(reviewer.parse().map_err(|_| unavailable())?);
        let scan: Scan = serde_json::from_value(ready).map_err(|_| unavailable())?;
        scan.apply(tx, &cms, who, input).map(Some)
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ReportRef {
    /// The complete blake3-prefixed result_ref returned by job.get.
    result_ref: String,
}

struct GetReport;

impl Operation for GetReport {
    type Input = ReportRef;
    type Output = Report;
    const NAME: &'static str = "kraken.import.octopus.report";
    const SUMMARY: &'static str = "Read a finished Octopus reconciliation report";
    const DESCRIPTION: &'static str = "Resolve a committed job result within the authenticated network, including mappings, digests and history gaps. Works on one network and needs its scope in the X-Atoll-Scope header or in --scope.";
    const CAPABILITY: &'static str = IMPORT;
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for GetReport {
    async fn execute(&self, ctx: &Context, input: ReportRef) -> Result<Report, ApiError> {
        actor(ctx)?;
        let network = network(ctx)?;
        let id = input
            .result_ref
            .strip_prefix("blake3:")
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| ApiError::new(ErrorCode::InvalidInput, "Invalid report reference"))?;
        let store = ctx.service::<WriteServices>()?.store.clone();
        let report = tokio::task::spawn_blocking(move || {
            store.read(|tx| Ok(octopus::report(tx, network, id)?))
        })
        .await
        .map_err(|_| unavailable())??;
        actor(ctx)?;
        Ok(report)
    }
}
