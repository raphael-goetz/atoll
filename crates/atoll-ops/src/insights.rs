//! Network-scoped dashboards. The registry audits each read independently,
//! including the separate request for the cases behind the open count.

use atoll_moderation::cases::{self, Status};
use atoll_store::{Snapshot, Storage, WriteTx, insights};
use atoll_types::{
    ApiError, ErrorCode, GroupId, NetworkId, Timestamp,
    insights::{Activity, CaseRow, Oversight, Range},
};
use schemars::JsonSchema;
use serde::Deserialize;

use crate::{Context, Operation, ReadOperation, RegistrationError, Registry, Risk, WriteServices};

/// Host hook for the one-time import of retained source data.
#[derive(Clone, Copy)]
pub struct Import(pub fn(&mut WriteTx, NetworkId, Timestamp) -> Result<(), ApiError>);

async fn read<T: Send + 'static>(
    ctx: &Context,
    query: impl FnOnce(&Snapshot, NetworkId, Timestamp) -> atoll_store::Result<T> + Send + 'static,
) -> Result<T, ApiError> {
    let (network, _) = crate::cases::staff(ctx)?;
    let store = ctx.service::<WriteServices>()?.store.clone();
    let import = *ctx.service::<Import>()?;
    tokio::task::spawn_blocking(move || {
        if !store.read(|tx| insights::initialized(tx, network))? {
            store.write(|tx| {
                // A concurrent first reader may already have completed it.
                if !insights::initialized(tx, network)? {
                    (import.0)(tx, network, Timestamp::now())?;
                    insights::finish_import(tx, network)?;
                }
                Ok(())
            })?;
        }
        store
            .read(|tx| query(tx, network, Timestamp::now()))
            .map_err(ApiError::from)
    })
    .await
    .map_err(|_| ApiError::new(ErrorCode::Internal, "Could not load insights"))?
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ActivityInput {
    /// Calendar buckets including the current hour or day. Defaults to 24h.
    #[serde(default)]
    range: Range,
    /// Optional group for players and queues. Cases and support stay network-wide.
    group: Option<GroupId>,
}

struct Workload;

impl Operation for Workload {
    type Input = ActivityInput;
    type Output = Activity;
    const NAME: &'static str = "insights.activity";
    const SUMMARY: &'static str = "Show player peaks, queue waits, open cases and support times";
    const DESCRIPTION: &'static str = "Network totals and UTC series. Unique arrivals are estimates. Waits, first replies and resolutions use histogram upper bounds in seconds. Group filters apply only to players and queues. Open cases and connected players are current.";
    const RISK: Risk = Risk::Read;
    const CAPABILITY: &'static str = "insights.read";
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for Workload {
    async fn execute(&self, ctx: &Context, input: ActivityInput) -> Result<Activity, ApiError> {
        read(ctx, move |tx, network, now| {
            insights::activity(tx, network, input.group, input.range, now)
        })
        .await
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct OversightInput {
    /// Calendar buckets including the current hour or day. Defaults to 24h.
    #[serde(default)]
    range: Range,
}

struct Review;

impl Operation for Review {
    type Input = OversightInput;
    type Output = Oversight;
    const NAME: &'static str = "insights.oversight";
    const SUMMARY: &'static str = "Review moderation outcomes and operational exceptions";
    const DESCRIPTION: &'static str = "Network counts for repeat reports, appeal outcomes, sanction reversals, filter overrides, terminal delivery failures and authorized economy adjustments. No case text or identities.";
    const RISK: Risk = Risk::Read;
    const CAPABILITY: &'static str = "insights.oversight";
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for Review {
    async fn execute(&self, ctx: &Context, input: OversightInput) -> Result<Oversight, ApiError> {
        read(ctx, move |tx, network, now| {
            insights::oversight(tx, network, input.range, now)
        })
        .await
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct OpenInput {}

struct OpenCases;

impl Operation for OpenCases {
    type Input = OpenInput;
    type Output = Vec<CaseRow>;
    const NAME: &'static str = "insights.cases";
    const SUMMARY: &'static str = "Inspect the oldest unresolved cases";
    const DESCRIPTION: &'static str = "Up to 100 open and claimed cases in this network, oldest first. Use moderation.case.get to read a case. Evidence requires a separate grant.";
    const RISK: Risk = Risk::Read;
    const CAPABILITY: &'static str = "moderation.read";
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for OpenCases {
    async fn execute(&self, ctx: &Context, _: OpenInput) -> Result<Vec<CaseRow>, ApiError> {
        read(ctx, |tx, network, _| {
            let mut rows = Vec::new();
            for id in insights::open_cases(tx, network)? {
                let case = cases::get(tx, network, id)?;
                if case.status != Status::Resolved {
                    rows.push(CaseRow {
                        id,
                        opened: case.created_at,
                        claimed: case.status == Status::Claimed,
                    });
                }
            }
            Ok(rows)
        })
        .await
    }
}

pub(super) fn register(registry: &mut Registry) -> Result<(), RegistrationError> {
    registry.register_read(Workload)?;
    registry.register_read(Review)?;
    registry.register_read(OpenCases)
}
