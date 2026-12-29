use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet, HashMap},
    time::Duration,
};

use atoll_moderation::privacy::ErasureAction;
use atoll_ops::{
    Context, Preview, PrincipalKind, Risk,
    audit::{AuditMetadata, AuditRow, Outcome},
    jobs::JobId,
    privacy::{Change, Exception, ExceptionId, Grounds, POLICY, Policy, Reason, Report, Request},
};
use atoll_store::backup::ErasureKey;
use atoll_store::{
    BlobId, ReadTransaction, Snapshot, Storage, Store, Table, WriteTransaction, WriteTx,
};
use atoll_types::{ApiError, NetworkId, OperationId, Timestamp};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{Registry, appeals, cases, files, sanctions, unavailable, world};
use crate::{audit, invalid, preview};

// Uniqueness belongs to the protected record, even when two callbacks in
// the same transaction act on a retention snapshot taken before either ran.
type RecordKey = (String, String);
const HOLDS: Table<RecordKey, Hold> = Table::new("privacy.holds", 1);
const NEXT: Table<(), Timestamp> = Table::new("privacy.next_sweep", 1);
pub(super) const REVIEW_UNTIL: Table<(), Timestamp> = Table::new("privacy.restore_review_until", 1);

/// Retention is paused until this instant after a restore, so staff can
/// reconcile hold renewals that did not make it into the snapshot.
pub fn restore_review_until(tx: &impl ReadTransaction) -> atoll_store::Result<Option<Timestamp>> {
    Ok(tx.get(REVIEW_UNTIL, &())?.map(|row| row.value))
}

#[derive(Serialize, Deserialize)]
struct Hold {
    exception: Exception,
    released: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    world_network: Option<NetworkId>,
}

// Only exceptions actually consulted or granted by an owner belong to this
// decision. Use a sequence because a JSON object cannot have tuple keys.
#[derive(Serialize, Deserialize)]
pub(super) struct Decisions {
    holds: Vec<(RecordKey, Hold)>,
    actions: BTreeMap<String, ErasureAction>,
}

struct Tracking {
    key: ErasureKey,
    prepared_ids: BTreeMap<RecordKey, ExceptionId>,
    actions: RefCell<BTreeMap<String, ErasureAction>>,
    touched: RefCell<BTreeSet<RecordKey>>,
    replay: bool,
    account_only: bool,
}

impl Hold {
    fn active(&self, now: Timestamp) -> bool {
        !self.released && self.exception.until.is_none_or(|end| now < end)
    }
}

/// How an owner should handle a record in an erasure or retention sweep.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Disposition {
    /// Apply ordinary retention or erase with its subject.
    Ordinary,
    /// Preserve the record and surface its next review.
    Protected,
    /// A deferred deletion is due, even if ordinary retention has not expired.
    Purge,
}

/// One consistent view of policy and pending exceptions for all owners.
pub struct Retention {
    pub(super) mounts: Option<std::sync::Arc<atoll_control::server_privacy::Mounts>>,
    /// Policy effective in the current transaction.
    pub policy: Policy,
    /// Evaluation instant. A deadline equal to this instant has expired.
    pub now: Timestamp,
    holds: BTreeMap<RecordKey, Hold>,
    tracking: Option<Tracking>,
}

fn key(record: &impl Serialize) -> Result<BlobId, ApiError> {
    Ok(BlobId::digest(
        &serde_json::to_vec(record).map_err(|_| unavailable())?,
    ))
}

pub(super) fn days(value: u32) -> Duration {
    Duration::from_secs(u64::from(value) * 86_400)
}

impl Retention {
    /// Load the live policy from a trusted source transaction, for example
    /// when preserving evidence and scheduling its first review together.
    pub fn current(tx: &impl ReadTransaction) -> Result<Self, ApiError> {
        Self::load(tx, Timestamp::now())
    }

    pub(super) fn load(tx: &impl ReadTransaction, now: Timestamp) -> Result<Self, ApiError> {
        let mut holds = BTreeMap::new();
        tx.visit(HOLDS, |key, row| {
            holds.insert(key, row.value);
            Ok(())
        })?;
        Ok(Self {
            mounts: None,
            policy: policy(tx)?.1,
            now,
            holds,
            tracking: None,
        })
    }

    pub(super) fn record_holds(&mut self, key: &ErasureKey) {
        self.tracking = Some(Tracking {
            key: key.clone(),
            prepared_ids: BTreeMap::new(),
            actions: RefCell::default(),
            touched: RefCell::default(),
            replay: false,
            account_only: false,
        });
    }

    // The dry run allocated IDs for new holds. Reuse those IDs only.
    // Grounds, deadlines and eligibility are all computed again.
    pub(super) fn reuse_ids(&mut self, decisions: Decisions) -> Result<(), ApiError> {
        self.tracking.as_mut().ok_or_else(unavailable)?.prepared_ids = decisions
            .holds
            .into_iter()
            .map(|(key, hold)| (key, hold.exception.id))
            .collect();
        Ok(())
    }

    pub(super) fn action(
        &self,
        source: &str,
        record: &impl Serialize,
        proposed: ErasureAction,
    ) -> Result<ErasureAction, ApiError> {
        let Some(tracking) = &self.tracking else {
            return Ok(proposed);
        };
        let tag = tracking
            .key
            .digest("record", &format!("{source}/{}", key(record)?));
        if tracking.replay {
            // Records unknown at approval still go through their normal owner.
            return Ok(tracking
                .actions
                .borrow()
                .get(&tag)
                .copied()
                .unwrap_or(proposed));
        }
        tracking.actions.borrow_mut().insert(tag, proposed);
        Ok(proposed)
    }

    pub(super) fn decisions(&self, tx: &impl ReadTransaction) -> Result<Decisions, ApiError> {
        let mut decisions = Vec::new();
        let tracking = self.tracking.as_ref().ok_or_else(unavailable)?;
        for key in tracking.touched.borrow().iter() {
            if let Some(record) = tx.get(HOLDS, key)? {
                decisions.push((key.clone(), record.value));
            }
        }
        Ok(Decisions {
            holds: decisions,
            actions: tracking.actions.borrow().clone(),
        })
    }

    pub(super) fn replay(
        tx: &impl ReadTransaction,
        now: Timestamp,
        policy: Policy,
        key: &ErasureKey,
        decisions: Decisions,
        account_only: bool,
    ) -> Result<Self, ApiError> {
        let mut limits = Self::load(tx, now)?;
        limits.policy = policy;
        // An older copy can contain a hold released before erasure. Evaluate
        // the newer decisions, and only write back keys an owner recognizes.
        for hold in limits.holds.values_mut() {
            hold.released = true;
        }
        limits.holds.extend(decisions.holds);
        limits.tracking = Some(Tracking {
            replay: true,
            account_only,
            key: key.clone(),
            prepared_ids: BTreeMap::new(),
            actions: RefCell::new(decisions.actions),
            touched: RefCell::default(),
        });
        Ok(limits)
    }

    pub(super) fn is_replay(&self) -> bool {
        self.tracking.as_ref().is_some_and(|t| t.replay)
    }

    pub(super) fn account_only(&self) -> bool {
        self.tracking.as_ref().is_some_and(|t| t.account_only)
    }

    pub(super) fn restore_holds(self, tx: &mut WriteTx) -> Result<(), ApiError> {
        let tracking = self.tracking.ok_or_else(unavailable)?;
        for index in tracking.touched.into_inner() {
            if let Some(hold) = self.holds.get(&index).filter(|h| h.active(self.now)) {
                tx.put(HOLDS, &index, hold, None)?;
            } else {
                tx.delete(HOLDS, &index, None)?;
            }
        }
        Ok(())
    }

    /// Exclusive lower bound for exportable records of a given class.
    pub fn cutoff(&self, period_days: u32) -> Result<Timestamp, ApiError> {
        self.now
            .checked_sub(days(period_days))
            .ok_or_else(unavailable)
    }

    /// Use a stable opaque primary key, never free text or a person's name.
    pub fn disposition(
        &self,
        source: &str,
        record: &impl Serialize,
    ) -> Result<Disposition, ApiError> {
        if self.holds.is_empty() {
            return Ok(Disposition::Ordinary);
        }
        let index = (source.to_owned(), key(record)?.to_string());
        let Some(hold) = self.holds.get(&index) else {
            return Ok(Disposition::Ordinary);
        };
        if let Some(tracking) = &self.tracking {
            tracking.touched.borrow_mut().insert(index);
        }
        Ok(if hold.active(self.now) {
            Disposition::Protected
        } else {
            Disposition::Purge
        })
    }

    pub(super) fn grounds(
        &self,
        source: &str,
        record: &impl Serialize,
    ) -> Result<Option<Grounds>, ApiError> {
        Ok(self
            .holds
            .get(&(source.to_owned(), key(record)?.to_string()))
            .filter(|hold| hold.active(self.now))
            .map(|hold| hold.exception.reason))
    }

    // A shortened or revoked restriction can end before the original
    // exception deadline. Finish the review alongside the owner's deletion.
    pub(super) fn complete(
        &self,
        tx: &mut WriteTx,
        source: &str,
        record: &impl Serialize,
    ) -> Result<(), ApiError> {
        if !self.holds.is_empty() {
            let index = (source.to_owned(), key(record)?.to_string());
            if self.holds.contains_key(&index) {
                tx.delete(HOLDS, &index, None)?;
                if let Some(tracking) = &self.tracking {
                    tracking.touched.borrow_mut().remove(&index);
                }
            }
        }
        Ok(())
    }

    // The world owner's only preservation exception is an active native ban.
    // Finish a review when its last copy expires or the server revokes it.
    pub(super) fn reconcile_world_holds(
        &self,
        tx: &mut WriteTx,
        active: &HashMap<BlobId, (NetworkId, Option<Timestamp>)>,
        surveyed: &std::collections::HashSet<NetworkId>,
        complete: bool,
    ) -> Result<(), ApiError> {
        let mut current = std::collections::BTreeSet::new();
        for (binding, &(network, until)) in active {
            let hash = key(binding)?.to_string();
            let index = (world::NAME.to_owned(), hash.clone());
            current.insert(hash);
            if self.disposition(world::NAME, binding)? != Disposition::Protected {
                self.complete(tx, world::NAME, binding)?;
                let next = self.now.checked_add(days(30)).ok_or_else(unavailable)?;
                let review = until.map_or(next, |end| end.min(next));
                self.protect(tx, world::NAME, binding, Grounds::ActiveCase, review, until)?;
            }
            // Upgrade earlier holds when their restriction is next observed.
            let mut item = tx.get(HOLDS, &index)?.ok_or_else(unavailable)?;
            if item.value.world_network.is_none() {
                item.value.world_network = Some(network);
                tx.put(HOLDS, &index, &item.value, Some(item.version))?;
            }
        }
        for (index, hold) in &self.holds {
            // Only a legacy hold without a known owner needs a full survey.
            if index.0 == world::NAME
                && !current.contains(&index.1)
                && hold
                    .world_network
                    .map_or(complete, |owner| surveyed.contains(&owner))
            {
                tx.delete(HOLDS, index, None)?;
            }
        }
        Ok(())
    }

    /// Defer an eligible deletion, recording grounds and a mandatory review.
    /// Once released, the owning handler must delete on the next sweep.
    pub fn protect(
        &self,
        tx: &mut WriteTx,
        source: &'static str,
        record: &impl Serialize,
        reason: Grounds,
        review_at: Timestamp,
        until: Option<Timestamp>,
    ) -> Result<ExceptionId, ApiError> {
        if review_at <= self.now || until.is_some_and(|end| end < review_at) {
            return Err(invalid("Invalid exception deadline"));
        }
        let key = (source.to_owned(), key(record)?.to_string());
        if let Some(tracking) = &self.tracking {
            if !tracking.replay {
                tracking.touched.borrow_mut().insert(key.clone());
            } else if self
                .holds
                .get(&key)
                .is_some_and(|hold| !hold.active(self.now))
                && tracking.touched.borrow_mut().remove(&key)
            {
                // This copy may still have an open restriction or case.
                // Its owner must be able to record a fresh enforcement hold.
                tx.delete(HOLDS, &key, None)?;
            }
        }
        if let Some(existing) = tx.get(HOLDS, &key)? {
            let current = &existing.value.exception;
            if existing.value.active(self.now)
                && current.reason == reason
                && current.review_at == review_at
                && current.until == until
            {
                return Ok(current.id);
            }
            return Err(crate::conflict("Retention decision already recorded"));
        }
        let id = self
            .tracking
            .as_ref()
            .and_then(|tracking| tracking.prepared_ids.get(&key))
            .copied()
            .unwrap_or_else(ExceptionId::generate);
        let exception = Exception {
            id,
            revision: 1,
            source: source.into(),
            reason,
            review_at,
            until,
        };
        tx.put(
            HOLDS,
            &key,
            &Hold {
                exception,
                released: false,
                world_network: None,
            },
            Some(0),
        )?;
        Ok(id)
    }
}

pub(super) fn policy(tx: &impl ReadTransaction) -> Result<(u64, Policy), ApiError> {
    Ok(tx
        .get(POLICY, &())?
        .map(|row| (row.version, row.value))
        .unwrap_or_default())
}

pub(crate) fn audit_cutoff(tx: &impl ReadTransaction) -> Result<Timestamp, ApiError> {
    Timestamp::now()
        .checked_sub(days(policy(tx)?.1.audit))
        .ok_or_else(unavailable)
}

/// Read the live limit without loading unrelated holds in the access audit.
pub(crate) fn history_cutoff(
    tx: &impl ReadTransaction,
    now: Timestamp,
) -> Result<Timestamp, ApiError> {
    now.checked_sub(days(policy(tx)?.1.history))
        .ok_or_else(unavailable)
}

fn hold(
    tx: &impl ReadTransaction,
    id: ExceptionId,
    now: Timestamp,
) -> Result<(RecordKey, atoll_store::Record<Hold>), ApiError> {
    let mut found = None;
    let reviewing = restore_review_until(tx)?.is_some_and(|until| now < until);
    tx.visit(HOLDS, |key, row| {
        if row.value.exception.id == id
            && (row.value.active(now) || (reviewing && !row.value.released))
        {
            found = Some((key, row));
        }
        Ok(())
    })?;
    found.ok_or_else(|| invalid("Unknown active exception"))
}

// Keep indefinite holds open and never shorten a finite hold at renewal.
fn renewed_until(until: Option<Timestamp>, review_at: Timestamp) -> Option<Timestamp> {
    until.map(|end| end.max(review_at))
}

pub(super) fn review(
    tx: &impl ReadTransaction,
    change: &Change,
    now: Timestamp,
) -> Result<Preview, ApiError> {
    let (version, before) = policy(tx)?;
    let mut changes = json!({"policy":before,"change":change});
    let observed = match change {
        Change::Configure(p) => {
            if [
                p.messages,
                p.support,
                p.game_results,
                p.webhooks,
                p.evidence,
                p.staff_notes,
                p.audit,
                p.annotations,
                p.history,
                p.backups,
            ]
            .iter()
            .any(|n| !(1..=3650).contains(n))
                || p.private_messages > 3650
                || !(1..=168).contains(&p.export_hours)
            {
                return Err(invalid(
                    "Use 1–3650 days or 1–168 hours for exports. Only private messages allow zero.",
                ));
            }
            json!(version)
        }
        Change::Release {
            id,
            expected_revision,
        } => {
            let (index, current) = hold(tx, *id, now)?;
            if current.value.exception.revision != *expected_revision {
                return Err(crate::conflict(
                    "This hold changed. Refresh the list and review it again.",
                ));
            }
            changes["hold"] = json!(current.value.exception);
            if index.0 == world::NAME {
                return Err(invalid(
                    "End the restriction on the server. Its hold clears at the next sweep.",
                ));
            }
            if index.0 == sanctions::NAME
                && atoll_moderation::privacy::requires_enforcement(tx, now, |decision| {
                    Ok(key(&sanctions::enforcement(decision))?.to_string() == index.1)
                })?
            {
                return Err(invalid(
                    "End the restriction before releasing its enforcement hold",
                ));
            }
            json!([version, current.version])
        }
        Change::Renew {
            id,
            review_at,
            reason,
        } => {
            let (index, current) = hold(tx, *id, now)?;
            if index.0 == world::NAME
                && (*reason != Grounds::ActiveCase
                    || current
                        .value
                        .exception
                        .until
                        .is_some_and(|end| end < *review_at))
            {
                return Err(invalid("Review the active restriction before it ends"));
            }
            if *review_at <= now
                || *review_at > now.checked_add(days(365)).ok_or_else(unavailable)?
            {
                return Err(invalid("Set a future review within one year"));
            }
            let hold = &current.value.exception;
            changes["hold"] = json!(hold);
            changes["renewed_until"] = json!(renewed_until(hold.until, *review_at));
            json!([version, current.version])
        }
    };
    Ok(preview("privacy.retention", observed, changes))
}

pub(super) fn change(tx: &mut WriteTx, change: Change) -> Result<(), ApiError> {
    let now = Timestamp::now();
    review(tx, &change, now)?;
    match change {
        Change::Configure(policy) => {
            files::restrict_lifetime(tx, policy.export_hours)?;
            if policy.private_messages == 0 {
                atoll_chat::config::disable_private_capture(tx)?;
            }
            atoll_store::insights::restrict_history(tx, now, policy.history)?;
            tx.put(POLICY, &(), &policy, None)?;
        }
        Change::Release { id, .. } => {
            let (key, mut item) = hold(tx, id, now)?;
            item.value.released = true;
            tx.put(HOLDS, &key, &item.value, Some(item.version))?;
        }
        Change::Renew {
            id,
            reason,
            review_at,
        } => {
            let (key, mut item) = hold(tx, id, now)?;
            let exception = &mut item.value.exception;
            exception.revision = exception.revision.checked_add(1).ok_or_else(unavailable)?;
            exception.review_at = review_at;
            exception.reason = reason;
            exception.until = renewed_until(exception.until, review_at);
            tx.put(HOLDS, &key, &item.value, Some(item.version))?;
        }
    }
    tx.delete(NEXT, &(), None)?;
    Ok(())
}

impl Registry {
    pub(super) fn report(&self, tx: &Snapshot, now: Timestamp) -> Result<Report, ApiError> {
        let limits = Retention::load(tx, now)?;
        let mut eligible = BTreeMap::new();
        for source in &self.sources {
            eligible.insert(source.name.to_owned(), (source.preview)(tx, &limits)?);
        }
        let reviewing = restore_review_until(tx)?.is_some_and(|until| now < until);
        let mut protected: Vec<_> = limits
            .holds
            .into_values()
            .filter(|h| h.active(now) || (reviewing && !h.released))
            .map(|h| h.exception)
            .collect();
        protected.sort_by_key(|h| h.review_at);
        Ok(Report {
            policy: limits.policy,
            eligible,
            protected,
        })
    }

    pub(super) fn maintain(&self, store: &Store, now: Timestamp) -> Result<(), ApiError> {
        // Exclusive writer fences concurrent schedulers and policy updates.
        let sweep = store.write(|tx| {
            if tx.get(NEXT, &())?.is_some_and(|next| next.value > now) {
                return Ok(None);
            }
            if restore_review_until(tx)?.is_some_and(|until| now < until) {
                // Receipt delivery must continue, including for newly approved
                // erasures. Changing policy or restarting cannot end the pause.
                return Ok(Some(false));
            }
            let limits = Retention::load(tx, now)?;
            let mut removed = 0;
            for source in &self.sources {
                removed += (source.retain)(tx, &limits)?;
            }
            for (key, hold) in limits.holds {
                // A released case or appeal can still be open. Its owner
                // completes the pending deletion when resolution permits it.
                if !hold.active(now) && !matches!(key.0.as_str(), cases::NAME | appeals::NAME) {
                    tx.delete(HOLDS, &key, None)?;
                }
            }
            audit_sweep(tx, now, removed)?;
            tx.put(
                NEXT,
                &(),
                &now.checked_add(Duration::from_secs(60))
                    .ok_or_else(unavailable)?,
                None,
            )?;
            Ok(Some(true))
        })?;
        // The visibility boundary and the first part committed with the
        // regular sweep. Resume any remaining work even when NEXT is in
        // the future (a previous process may have stopped between parts).
        // The review after a restore pauses this work like every deletion by age.
        while sweep != Some(false) && store.read(atoll_store::insights::cleanup_pending)? {
            store.write(|tx| {
                let removed = atoll_store::insights::cleanup_batch(tx)?;
                if removed > 0 {
                    audit_sweep(tx, now, removed)?;
                }
                Ok(())
            })?;
        }
        if let Some(sweep) = sweep {
            // Only after references have durably disappeared. Garbage after
            // an interrupted collection is reclaimed by the next run.
            if files::collect(store).is_err() {
                tracing::warn!(
                    "Private export cleanup deferred. Check storage permissions. The next sweep will retry."
                );
            }
            let delivery = if sweep {
                world::collect(store, now)
            } else {
                world::finish_erasures(store, now)
            };
            if let Err(error) = delivery {
                if error.code != atoll_types::ErrorCode::Unavailable {
                    return Err(error);
                }
                // A damaged or disconnected private volume must not stop
                // the control host. Requests on the affected network stay
                // pending while healthy networks can finish their cleanup.
                tracing::warn!(
                    "World cleanup deferred. Check node storage and private game reports."
                );
            }
        }
        Ok(())
    }
}

fn audit_sweep(tx: &mut WriteTx, now: Timestamp, removed: usize) -> Result<(), ApiError> {
    let request_id = OperationId::generate();
    let operation = "privacy.retention.enforce";
    audit::append(
        tx,
        AuditRow {
            actor: "scheduler".into(),
            kind: PrincipalKind::Server,
            delegation: None,
            scope: "local".into(),
            operation: operation.into(),
            target: "retention".into(),
            request_id,
            timestamp: now,
            outcome: Outcome::Success,
            metadata: AuditMetadata {
                risk: Some(Risk::Write),
                ..Default::default()
            },
        },
    )?;
    tx.append("privacy.retention.enforced", (request_id, removed))?;
    Ok(())
}

pub(super) fn acknowledge(tx: &mut WriteTx, job: JobId, scope: String) -> Result<(), ApiError> {
    audit::append(
        tx,
        AuditRow {
            actor: "local".into(),
            kind: PrincipalKind::Local,
            delegation: None,
            scope,
            operation: "privacy.erasure.completed".into(),
            target: job.to_string(),
            request_id: OperationId::generate(),
            timestamp: Timestamp::now(),
            outcome: Outcome::Success,
            metadata: AuditMetadata {
                risk: Some(Risk::Destructive),
                ..Default::default()
            },
        },
    )
}

pub(super) fn outcome(
    tx: &mut WriteTx,
    ctx: &Context,
    input: &Request,
    erase: bool,
    job: JobId,
) -> Result<(), ApiError> {
    if erase {
        // Deliver committed filesystem work on the next maintenance pass.
        tx.delete(NEXT, &(), None)?;
    }
    if erase && tx.get(atoll_ops::privacy::WORLD_ERASURES, &job)?.is_none() {
        acknowledge(tx, job, ctx.principal.scope.clone())?;
    }
    let operation = match (erase, input.reason) {
        (true, Some(Reason::LegalObligation)) => "privacy.erasure.published.legal_obligation",
        (true, Some(Reason::SubjectRequest)) => "privacy.erasure.published.subject_request",
        (true, None) => "privacy.erasure.published.self",
        (false, Some(Reason::LegalObligation)) => "privacy.exported.legal_obligation",
        (false, Some(Reason::SubjectRequest)) => "privacy.exported.subject_request",
        (false, None) => "privacy.exported.self",
    };
    audit::append(
        tx,
        AuditRow {
            actor: ctx.principal.id.clone(),
            kind: ctx.principal.kind(),
            delegation: None,
            scope: ctx.principal.scope.clone(),
            operation: operation.into(),
            target: job.to_string(),
            request_id: ctx.request_id,
            timestamp: Timestamp::now(),
            outcome: Outcome::Success,
            metadata: AuditMetadata {
                risk: Some(if erase {
                    Risk::Destructive
                } else {
                    Risk::Write
                }),
                ..Default::default()
            },
        },
    )
}
