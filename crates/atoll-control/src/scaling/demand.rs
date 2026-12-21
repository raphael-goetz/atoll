//! Group tickets precede placement. The queue or allocator owns one complete
//! snapshot per group and publishes it inside the same transaction as its state.

use std::collections::BTreeMap;

use atoll_routing::seats::ReservationId;
use atoll_store::{ReadTransaction, Table, WriteTransaction, WriteTx};
use atoll_types::{ApiError, GroupId, InstanceId, NetworkId, Timestamp};
use serde::{Deserialize, Serialize};

use crate::{invalid, repository::Snapshot};

type Tickets = BTreeMap<ReservationId, DemandTicket>;
const DEMAND: Table<(NetworkId, GroupId), Tickets> = Table::new("control.scale_demand", 1);

/// One ticket occupies exactly one state, independent of party size.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum DemandStage {
    /// Waiting for an offer.
    Queued,
    /// Roster locked but no live generation claimed yet.
    Reserved,
    /// Active game or custom allocation tied to this exact generation.
    Allocated(InstanceId, u64),
}

/// Ephemeral unit demand from a trusted queue or match allocator.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct DemandTicket {
    /// Published unit name. A policy change never reinterprets old demand.
    pub unit: String,
    /// Positive party size for players, one for an exclusive round.
    pub units: u32,
    /// Current allocation state.
    pub stage: DemandStage,
    /// Exclusive end on the controller clock. Renew before expiry.
    pub expires_at: Timestamp,
}

/// Replace all group demand in the caller's write transaction. An empty map
/// withdraws all tickets. Key a party by its step-52 reservation ID once issued
/// and remove its old queue key atomically. No direct operator or node input.
pub fn replace_demand(
    tx: &mut WriteTx,
    network: NetworkId,
    group: GroupId,
    tickets: &BTreeMap<ReservationId, DemandTicket>,
) -> Result<(), ApiError> {
    let s = Snapshot::load(tx, network)?;
    let owner = s.desired.group(group)?;
    let unit = owner
        .counter
        .as_ref()
        .map_or("players", |c| c.unit.as_str());
    let limit = owner.scaling_limit()?;
    if tickets.len() > 65536 {
        return Err(invalid("tickets", "Too many scaling tickets"));
    }
    for ticket in tickets.values() {
        if ticket.unit != unit || ticket.units == 0 || ticket.units > limit {
            return Err(invalid(
                "tickets",
                "Ticket does not fit the active capacity unit",
            ));
        }
        if let DemandStage::Allocated(id, generation) = ticket.stage
            && s.desired.assignments.get(&id).is_none_or(|a| {
                a.group_id != group
                    || a.generation != generation
                    || a.intent != crate::Intent::Run
                    || !matches!(
                        a.phase(&s.observed),
                        crate::Phase::Ready | crate::Phase::Allocated
                    )
            })
        {
            return Err(invalid(
                "tickets",
                "Allocation requires a serving group generation",
            ));
        }
    }
    let previous = self::tickets(tx, network, group)?;
    if &previous == tickets {
        return Ok(());
    }
    // A withdrawn allocation must also start a fresh stabilization window.
    for (id, old) in &previous {
        if let DemandStage::Allocated(instance, _) = old.stage
            && tickets.get(id).is_none_or(|next| next.stage != old.stage)
        {
            super::reset_idle(tx, network, instance)?;
        }
    }
    tx.put(DEMAND, &(network, group), tickets, None)?;
    Ok(())
}

pub(super) fn tickets(
    tx: &impl ReadTransaction,
    network: NetworkId,
    group: GroupId,
) -> Result<Tickets, ApiError> {
    Ok(tx
        .get(DEMAND, &(network, group))?
        .map(|row| row.value)
        .unwrap_or_default())
}
