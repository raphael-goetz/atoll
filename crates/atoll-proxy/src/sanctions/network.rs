//! Remote listener transport. A failed operation closes the local admission
//! gate. Only a fresh inventory and directory refresh reopen it.

use super::{BATCH, Counts, Failure, Inventory, Operation, Remote, Request, Survey};
use crate::{DirectoryPublisher, Proxy, ProxyError, Snapshot, SwitchHandle};
use atoll_routing::{CompiledPolicy, seats::SeatError};
use atoll_types::{PlayerId, players::SessionEpoch};
use serde::de::DeserializeOwned;
use std::{
    collections::BTreeSet,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

#[derive(Clone)]
pub(crate) struct Network(Arc<Inner>);
struct Inner {
    remote: Remote,
    managed: bool,
    failed: AtomicU64,
    next_hold: AtomicU64,
    receipts: AtomicBool,
    directory: Mutex<(u64, DirectoryPublisher)>,
    counts: Mutex<Counts>,
    own_commands: AtomicBool,
    closing: Mutex<BTreeSet<Close>>,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Close {
    Hold(PlayerId, SessionEpoch, u64),
    Attempt(PlayerId, SessionEpoch),
    Visit(PlayerId, SessionEpoch),
}

impl super::authority::cluster::Directory {
    fn compile(self) -> Result<Snapshot, ProxyError> {
        let backends: Vec<_> = self
            .backends
            .into_iter()
            .map(|(mut backend, includes_local)| {
                backend.includes_local = includes_local;
                backend
            })
            .collect();
        if backends
            .iter()
            .any(|b| b.group.is_none() || b.instance.is_none())
        {
            return Err(ProxyError::Config("missing shared backend identity"));
        }
        let policy = CompiledPolicy::compile(self.policy, &self.rules)
            .map_err(|_| ProxyError::Config("invalid cluster policy"))?;
        Ok(Snapshot::new(self.revision, backends)?.with_policy(Arc::new(policy)))
    }
}

impl Proxy {
    /// Use one control-host directory, reservation ledger, queue and session
    /// directory over the authenticated edge connection. Install after
    /// `with_sanctions`. A standalone local seat authority cannot be substituted
    /// after enabling this mode.
    pub async fn with_cluster(mut self) -> Result<Self, ProxyError> {
        let edge = self
            .sanctions
            .as_mut()
            .filter(|e| !e.shared_seats)
            .ok_or(ProxyError::Config("cluster requires an enrolled proxy"))?;
        let remote = edge.shared.remote.clone();
        let initial = remote
            .request::<Result<Survey, SeatError>>(Request::Cluster(Box::new(Operation::Survey {
                after: None,
            })))
            .await
            .map_err(|_| ProxyError::Backend)?
            .map_err(|_| ProxyError::Backend)?;
        let snapshot = initial.directory.ok_or(ProxyError::Backend)?.compile()?;
        let revision = snapshot.revision();
        let (publisher, reader) = DirectoryPublisher::new(snapshot);
        self.directory = Arc::new(reader);
        let network = Network(Arc::new(Inner {
            remote,
            managed: initial.managed,
            failed: AtomicU64::default(),
            next_hold: AtomicU64::new(1),
            receipts: AtomicBool::new(initial.receipts),
            directory: Mutex::new((revision, publisher)),
            counts: Mutex::new(initial.counts),
            own_commands: AtomicBool::new(initial.own_commands),
            closing: Mutex::default(),
        }));
        self.seats.network = Some(network);
        self.switches.offer_commands(initial.part_commands);
        edge.shared_seats = true;
        Ok(self)
    }

    /// Whether this proxy answers `/play` and `/lobby`. It needs the control
    /// plane for them, and the network can leave them to its servers.
    pub(crate) fn answers_players(&self) -> bool {
        self.sanctions.is_some()
            && self
                .seats
                .network
                .as_ref()
                .is_none_or(|network| !network.0.own_commands.load(Ordering::Relaxed))
    }

    /// Last verified global aggregate, absent on a standalone listener.
    pub fn cluster_counts(&self) -> Option<Counts> {
        self.seats
            .network
            .as_ref()?
            .0
            .counts
            .lock()
            .ok()
            .map(|counts| *counts)
    }
}

impl Network {
    pub(crate) fn managed(&self) -> bool {
        self.0.managed
    }
    fn failed(&self) {
        self.0.failed.fetch_add(1, Ordering::AcqRel);
    }

    pub(crate) fn receipts(&self) -> bool {
        self.0.receipts.load(Ordering::Relaxed)
    }

    pub(crate) fn hold_order(&self) -> Result<Option<u64>, SeatError> {
        if !self.receipts() {
            return Ok(None);
        }
        self.0
            .next_hold
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .map(Some)
            .map_err(|_| SeatError::Unavailable)
    }

    pub(crate) async fn call<T: DeserializeOwned>(&self, op: Operation) -> Result<T, SeatError> {
        if self.0.failed.load(Ordering::Acquire) != 0
            && !matches!(
                op,
                Operation::Survey { .. }
                    | Operation::Renew { .. }
                    | Operation::Retire(_)
                    | Operation::Leave { .. }
            )
        {
            return Err(SeatError::Unavailable);
        }
        let hold = match &op {
            Operation::Reserve {
                member,
                order: Some(order),
                ..
            } => Some(Close::Hold(member.player, member.epoch, *order)),
            _ => None,
        };
        let result = self
            .0
            .remote
            .request::<Result<T, SeatError>>(Request::Cluster(Box::new(op)))
            .await
            .unwrap_or(Err(SeatError::Unavailable));
        if matches!(result, Err(SeatError::Unavailable)) {
            self.failed();
            if let Some(close) = hold {
                self.finish(close).await;
            }
        }
        result
    }

    pub(crate) async fn close(&self, player: PlayerId, epoch: SessionEpoch) {
        self.finish(Close::Visit(player, epoch)).await;
    }

    pub(super) async fn cancel_login(&self, player: PlayerId, attempt: SessionEpoch) {
        self.finish(Close::Attempt(player, attempt)).await;
    }

    async fn finish(&self, close: Close) {
        let remote = &self.0.remote;
        let sent = match close {
            Close::Visit(player, epoch) => {
                remote
                    .request::<()>(Request::Disconnect { player, epoch })
                    .await
            }
            Close::Attempt(player, attempt) => {
                remote
                    .request::<()>(Request::CancelLogin { player, attempt })
                    .await
            }
            Close::Hold(player, epoch, order) => {
                let op = Operation::AbandonHold {
                    player,
                    epoch,
                    order,
                };
                match remote
                    .request::<Result<(), SeatError>>(Request::Cluster(Box::new(op)))
                    .await
                {
                    Ok(Ok(()) | Err(SeatError::Stale)) => Ok(()),
                    Ok(Err(_)) => Err(Failure::Unavailable),
                    Err(error) => Err(error),
                }
            }
        };
        let mut pending = self
            .0
            .closing
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if matches!(sent, Err(Failure::Unavailable)) {
            pending.insert(close);
            self.failed();
        } else {
            pending.remove(&close);
        }
    }

    pub(crate) async fn refresh(&self, switches: &SwitchHandle) -> Result<(), SeatError> {
        let failures = self.0.failed.load(Ordering::Acquire);
        let pending: Vec<_> = self
            .0
            .closing
            .lock()
            .map_err(|_| SeatError::Unavailable)?
            .iter()
            .copied()
            .collect();
        for close in pending {
            self.finish(close).await;
        }
        let sessions = switches.social_sessions();
        // A storage failure can fence the ledger even while both listeners
        // are empty. Only a renewal reconciles the surviving owners against it.
        if sessions.is_empty() {
            self.renew(switches, Vec::new()).await?;
        }
        let mut records = Vec::with_capacity(BATCH);
        // Also those without a confirmed place. An expired lease of a player who
        // waits for the authority would close the admission for everybody.
        for entry in sessions {
            records.push(Inventory {
                player: entry.player,
                epoch: entry.epoch,
                occupied: entry.claim.as_ref().map(|c| c.reservation),
                moving: !entry.confirmed,
            });
            if records.len() == BATCH {
                self.renew(switches, std::mem::take(&mut records)).await?;
            }
        }
        if !records.is_empty() {
            self.renew(switches, records).await?;
        }
        let after = self
            .0
            .directory
            .lock()
            .map_err(|_| SeatError::Unavailable)?
            .0;
        let survey: Survey = self.call(Operation::Survey { after: Some(after) }).await?;
        if survey.managed != self.0.managed {
            self.failed();
            return Err(SeatError::Unavailable);
        }
        if let Some(directory) = survey.directory {
            let revision = directory.revision;
            let mut slot = self
                .0
                .directory
                .lock()
                .map_err(|_| SeatError::Unavailable)?;
            let replace = directory.compile().and_then(|next| slot.1.replace(next));
            if replace.is_err() {
                self.failed();
                return Err(SeatError::Stale);
            }
            slot.0 = revision;
        }
        *self.0.counts.lock().map_err(|_| SeatError::Unavailable)? = survey.counts;
        self.0.receipts.store(survey.receipts, Ordering::Relaxed);
        if !survey.receipts {
            // An older control plane cannot take a hold back. Asking again would
            // keep this listener closed. The hold ends with its own lease.
            self.0
                .closing
                .lock()
                .map_err(|_| SeatError::Unavailable)?
                .retain(|close| !matches!(close, Close::Hold(..)));
        }
        self.0
            .own_commands
            .store(survey.own_commands, Ordering::Relaxed);
        switches.offer_commands(survey.part_commands);
        self.0
            .failed
            .compare_exchange(failures, 0, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| SeatError::Unavailable)?;
        Ok(())
    }

    async fn renew(
        &self,
        switches: &SwitchHandle,
        records: Vec<Inventory>,
    ) -> Result<(), SeatError> {
        let stale: Vec<(PlayerId, SessionEpoch)> = self.call(Operation::Renew { records }).await?;
        for (player, epoch) in stale {
            switches.fence(player, epoch);
        }
        Ok(())
    }
}
