use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use crate::{Replica, Target};

use super::{Role, Status};

#[derive(Default, Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(super) struct Counts {
    pub(super) participants: u32,
    pub(super) spectators: u32,
    pub(super) total: u32,
}

impl Counts {
    fn floor(&mut self, other: Self) {
        self.participants = self.participants.max(other.participants);
        self.spectators = self.spectators.max(other.spectators);
        self.total = self.total.max(other.total);
    }

    pub(super) fn charge(&mut self, role: Role) {
        self.total = self.total.saturating_add(1);
        let count = match role {
            Role::Participant => &mut self.participants,
            Role::Spectator => &mut self.spectators,
        };
        *count = count.saturating_add(1);
    }
}

#[derive(Default, Serialize, Deserialize)]
struct Load {
    occupied: Counts,
    held: Counts,
    baseline: Counts,
    returning: Counts,
}

/// A read-only directory overlay. Managed observations already include local
/// connections. Static backends report external occupancy only. Held seats
/// always count in addition to observed occupancy.
#[derive(Default, Serialize, Deserialize)]
pub struct Pressure(BTreeMap<String, BTreeMap<u64, Load>>);

impl Pressure {
    fn load(&self, replica: &Replica) -> Option<&Load> {
        self.0.get(&replica.replica)?.get(&replica.generation)
    }

    pub(super) fn charge(
        &mut self,
        target: &Target,
        role: Role,
        status: Status,
        baseline: Counts,
        exempt: bool,
    ) {
        let load = self
            .0
            .entry(target.replica.clone())
            .or_default()
            .entry(target.generation)
            .or_default();
        load.baseline.floor(baseline);
        if status == Status::Occupied {
            load.occupied.charge(role);
        } else if !exempt {
            load.held.charge(role);
        } else if status == Status::Grant {
            // A fresh epoch can reclaim its own previously confirmed place
            // even while the last managed heartbeat still includes it.
            load.returning.charge(role);
        }
    }

    /// Apply once to a fresh directory entry, before ranking.
    pub fn apply(&self, replica: &mut Replica, includes_local: bool) {
        let Some(load) = self.load(replica) else {
            return;
        };
        let extra = self.baseline(replica, includes_local);
        replica.connections = replica
            .connections
            .map(|_| extra.total.saturating_add(load.occupied.total));
        replica.participants = replica.participants.map(|_| {
            extra
                .participants
                .saturating_add(load.occupied.participants)
        });
        if let (Some(n), Some(p)) = (replica.connections, replica.participants) {
            let spectators = extra.spectators.saturating_add(load.occupied.spectators);
            replica.connections = Some(n.max(p.saturating_add(spectators)));
        }
        replica.pending = replica.pending.saturating_add(load.held.participants);
        replica.spectator_pending = replica
            .spectator_pending
            .saturating_add(load.held.spectators);
    }

    /// Preserve the count before the first managed claim. A simultaneous
    /// heartbeat may already contain an unconfirmed arrival. It belongs in
    /// live pressure, never in the permanent floor for subsequent claims.
    pub(super) fn initial(&self, replica: &Replica, includes_local: bool) -> Counts {
        if !includes_local {
            return Counts::default();
        }
        if let Some(load) = self.load(replica) {
            return load.baseline;
        }
        self.baseline(replica, includes_local)
    }

    /// Count sessions known to the directory but absent from the ledger.
    /// A heartbeat may raise the floor. It cannot resolve a particular arrival.
    pub(super) fn baseline(&self, replica: &Replica, includes_local: bool) -> Counts {
        let load = self.load(replica).filter(|_| includes_local);
        let occupied = load.map(|l| l.occupied).unwrap_or_default();
        let returning = load.map(|l| l.returning).unwrap_or_default();
        let connections = replica.connections.unwrap_or_default();
        let participants = replica.participants.unwrap_or(connections);
        let mut counts = Counts {
            total: connections
                .saturating_sub(occupied.total)
                .saturating_sub(returning.total),
            participants: participants
                .saturating_sub(occupied.participants)
                .saturating_sub(returning.participants),
            spectators: connections
                .saturating_sub(participants)
                .saturating_sub(occupied.spectators)
                .saturating_sub(returning.spectators),
        };
        if let Some(load) = load {
            counts.floor(load.baseline);
        }
        counts
    }

    pub(super) fn external(&self, replica: &Replica, includes_local: bool) -> Counts {
        let mut counts = self.baseline(replica, includes_local);
        counts.total = counts
            .total
            .saturating_add(replica.pending)
            .saturating_add(replica.spectator_pending);
        counts.participants = counts.participants.saturating_add(replica.pending);
        counts.spectators = counts.spectators.saturating_add(replica.spectator_pending);
        counts
    }
}
