//! Bound signaling before reading a request, verifying a token or allocating a peer.

use std::{
    collections::HashMap,
    net::IpAddr,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use tokio::time::Instant;

// Leave room for a hundred distinct players during a scheduled opening.
// A single address still cannot consume this budget.
pub(super) const MAX_PENDING: usize = 128;
const PER_ADDRESS: usize = 4;
const STARTS_PER_SECOND: usize = 16;
const MAX_ADDRESSES: usize = 4096;

#[derive(Default)]
pub(super) struct Gate(Mutex<Counts>);

#[derive(Default)]
struct Counts {
    pending: usize,
    addresses: HashMap<IpAddr, Address>,
    last_sweep: Option<Instant>,
}

struct Address {
    since: Instant,
    starts: usize,
    pending: usize,
}

/// Held from TCP accept through opening both data channels. Blocking workers
/// retain a share so canceling an HTTP request can't free their budget early.
pub(super) struct Permit {
    pub(super) started: Instant,
    gate: Arc<Gate>,
    ip: IpAddr,
}

impl Gate {
    pub(super) fn admit(self: &Arc<Self>, ip: IpAddr) -> Option<Arc<Permit>> {
        let ip = ip.to_canonical();
        let now = Instant::now();
        let mut counts = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if counts.pending >= MAX_PENDING {
            return None;
        }
        let expired = |since| now.duration_since(since) >= Duration::from_secs(1);
        if counts.last_sweep.is_none_or(expired) {
            counts
                .addresses
                .retain(|_, entry| entry.pending != 0 || !expired(entry.since));
            counts.last_sweep = Some(now);
        }
        if counts.addresses.len() >= MAX_ADDRESSES && !counts.addresses.contains_key(&ip) {
            return None;
        }
        let entry = counts.addresses.entry(ip).or_insert(Address {
            since: now,
            starts: 0,
            pending: 0,
        });
        if expired(entry.since) {
            entry.since = now;
            entry.starts = 0;
        }
        if entry.pending >= PER_ADDRESS || entry.starts >= STARTS_PER_SECOND {
            return None;
        }
        entry.starts += 1;
        entry.pending += 1;
        counts.pending += 1;
        Some(Arc::new(Permit {
            started: now,
            gate: self.clone(),
            ip,
        }))
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        let mut counts = self.gate.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(entry) = counts.addresses.get_mut(&self.ip) {
            entry.pending -= 1;
        }
        counts.pending -= 1;
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::net::Ipv4Addr;

    use super::*;

    #[tokio::test(start_paused = true)]
    async fn bounds_pending_and_fast_retries_independently() {
        let gate = Arc::new(Gate::default());
        let ip = Ipv4Addr::LOCALHOST;
        let pending: Vec<_> = (0..PER_ADDRESS)
            .map(|_| gate.admit(ip.into()).unwrap())
            .collect();
        assert!(gate.admit(ip.to_ipv6_mapped().into()).is_none());
        assert!(gate.admit(Ipv4Addr::new(192, 0, 2, 1).into()).is_some());
        tokio::time::advance(Duration::from_secs(1)).await;
        assert!(gate.admit(ip.into()).is_none());
        drop(pending);
        for _ in 0..STARTS_PER_SECOND {
            assert!(gate.admit(ip.into()).is_some());
        }
        assert!(gate.admit(ip.into()).is_none());
        tokio::time::advance(Duration::from_secs(1)).await;
        assert!(gate.admit(ip.into()).is_some());
    }

    #[test]
    fn opening_burst_from_a_hundred_addresses_has_room() {
        let gate = Arc::new(Gate::default());
        let requests: Vec<_> = (1..=100)
            .map(|n| gate.admit(Ipv4Addr::new(192, 0, 2, n).into()))
            .collect();
        assert!(requests.iter().all(Option::is_some));
    }

    #[test]
    fn pending_budget_is_shared_by_all_addresses() {
        let gate = Arc::new(Gate::default());
        let pending: Vec<_> = (0..MAX_PENDING)
            .map(|n| {
                gate.admit(Ipv4Addr::new(192, 0, 2, n as u8).into())
                    .unwrap()
            })
            .collect();
        assert!(gate.admit(Ipv4Addr::LOCALHOST.into()).is_none());
        drop(pending);
        assert!(gate.admit(Ipv4Addr::LOCALHOST.into()).is_some());
    }
}
