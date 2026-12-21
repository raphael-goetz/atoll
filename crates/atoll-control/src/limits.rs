//! Network admission settings and redacted inspection of the live seat ledger.

use atoll_routing::seats::{Inspection, Limits};
use atoll_store::{ReadTransaction, Store, Table, WriteTransaction, WriteTx};
use atoll_types::{ApiError, Impact, NetworkId, Timestamp};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{
    Boundary, Change, Prepared, Query, admission, conflict, invalid, repository::Snapshot,
    routing::authorize,
};

const LIMITS: Table<NetworkId, ReservationLimits> = Table::new("control.reservation_limits", 1);
/// Shortest configurable replay window for request IDs.
const MIN_REPLAY_SECONDS: u32 = 60;

/// Active network-wide admission limits. The Java server-list maximum is independent.
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
pub struct ReservationLimits {
    /// Network-local revision. Zero means the installation defaults apply.
    pub revision: u64,
    /// Applied when making new seat commitments.
    pub limits: Limits,
}

/// Read in the transaction that evaluates capacity, after the network is authorized.
pub(crate) fn load(
    tx: &impl ReadTransaction,
    network_id: NetworkId,
) -> Result<ReservationLimits, ApiError> {
    Ok(tx
        .get(LIMITS, &network_id)?
        .map(|row| row.value)
        .unwrap_or_default())
}

/// Read the limits and the precondition for changing them.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GetReservationLimits {
    /// Owning network.
    pub network_id: NetworkId,
}

impl Query for GetReservationLimits {
    type Output = ReservationLimits;

    fn query(&self, tx: &impl ReadTransaction, scope: Boundary) -> Result<Self::Output, ApiError> {
        authorize(tx, scope, self.network_id)?;
        load(tx, self.network_id)
    }
}

/// Inspect seat counts and reservation states without exposing player identities.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InspectReservations {
    /// Owning network.
    pub network_id: NetworkId,
}

impl Query for InspectReservations {
    type Output = Inspection;

    fn query(&self, tx: &impl ReadTransaction, scope: Boundary) -> Result<Self::Output, ApiError> {
        authorize(tx, scope, self.network_id)?;
        admission::inspect(tx, self.network_id, Timestamp::now())
    }
}

/// Replace the complete admission settings of one network.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetReservationLimits {
    /// Owning network.
    pub network_id: NetworkId,
    /// Revision returned by the last read.
    pub expected_revision: u64,
    /// New caps and expiry windows.
    pub limits: Limits,
}

pub(crate) struct PendingLimits {
    version: u64,
    next: ReservationLimits,
}

impl PendingLimits {
    pub(crate) fn commit(&self, tx: &mut WriteTx, network_id: NetworkId) -> Result<(), ApiError> {
        tx.put(LIMITS, &network_id, &self.next, Some(self.version))?;
        Ok(())
    }
}

impl Change for SetReservationLimits {
    type Output = ReservationLimits;

    fn preview(
        &self,
        tx: &impl ReadTransaction,
        _: &Store,
        scope: Boundary,
        _: Timestamp,
    ) -> Result<Prepared<Self::Output>, ApiError> {
        scope.network(self.network_id)?;
        let state = Snapshot::load(tx, self.network_id)?;
        let (version, current) = tx
            .get(LIMITS, &self.network_id)?
            .map(|row| (row.version, row.value))
            .unwrap_or_default();
        if self.expected_revision != current.revision {
            return Err(conflict(
                "Reservation limits changed. Refresh the active revision",
            ));
        }
        if self.limits.hold_seconds == 0 {
            return Err(invalid(
                "limits.hold_seconds",
                "Allow at least one second for arrival",
            ));
        }
        if self.limits.replay_seconds < MIN_REPLAY_SECONDS
            || self.limits.replay_seconds < self.limits.hold_seconds
        {
            return Err(invalid(
                "limits.replay_seconds",
                "Keep request IDs for at least 60 seconds and at least as long as a hold",
            ));
        }
        let next = ReservationLimits {
            revision: current
                .revision
                .checked_add(1)
                .ok_or_else(|| conflict("Reservation limit revisions exhausted"))?,
            limits: self.limits,
        };
        let mut impact = Impact {
            resources: vec![self.network_id.to_string()],
            changes: json!({"previous": current, "next": next}),
            recovery: vec!["Apply the previous limits against the new revision.".into()],
            ..Impact::default()
        };
        if state
            .desired
            .environments
            .values()
            .any(|env| env.production)
        {
            impact.approvals.push("ops.production".into());
        }
        let mut prepared = state.prepare(next.clone(), impact);
        // Renewals and heartbeats do not change the admission settings under review.
        prepared.observed = json!({"reservation_limits_revision": current.revision});
        prepared.limits = Some(Box::new(PendingLimits { version, next }));
        Ok(prepared)
    }
}
