//! Restore decisions are matched against the restored directory, never
//! against names, current account links or credentials supplied by a caller.

use atoll_ops::{
    Context, PrincipalKind, Risk,
    audit::{AuditMetadata, AuditRow, Outcome},
    jobs::{JobId, Step},
    privacy::{Policy, Reason, Request},
};
use atoll_store::{
    ReadTransaction, Storage, Store, Table, WriteTransaction, WriteTx,
    backup::{Erasure, ErasureKey, REPLAY, REVIEW_PENDING},
};
use atoll_types::{ApiError, ErrorCode, NetworkId, OperationId, PlayerId, Timestamp};
use serde::{Deserialize, Serialize};

use super::{
    Registry, Retention, Target, files,
    retention::{Decisions, days},
    unavailable,
};
use crate::{accounts, audit, players};

#[cfg(test)]
mod tests;

// Keep startup fenced if the process dies after committing the final deletion
// but before delivering world erasures and collecting private export files.
pub(super) const CLEANUP: Table<(), ()> = Table::new("privacy.replay_cleanup", 1);

const SEQUENCE: Table<(), u64> = Table::new("privacy.erasure_sequence", 1);

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Rules {
    version: u8,
    sequence: u64,
    key_check: String,
    network: NetworkId,
    player: String,
    reference: String,
    account: Option<String>,
    world: atoll_control::server_privacy::Erasure,
    rounds: Vec<atoll_store::BlobId>,
    reason: Option<Reason>,
    policy: Policy,
    holds: Decisions,
    owners: Vec<String>,
}

fn player_digest(key: &ErasureKey, network: NetworkId, player: PlayerId) -> String {
    key.digest("player", &format!("{network}/{player}"))
}

fn decision(
    registry: &Registry,
    key: &ErasureKey,
    tx: &mut WriteTx,
    who: Target,
    job: JobId,
    limits: &Retention,
    reason: Option<Reason>,
) -> Result<Erasure, ApiError> {
    let network = who.subject.network;
    let rounds = atoll_control::privacy::Subject {
        network,
        player: who.subject.player,
        names: &players::known_names(tx, who.subject)?,
    }
    .selectors();
    registry
        .erase(tx, who, limits, job)
        .map_err(|(_, error)| error)?;
    let expire_at = limits
        .now
        .checked_add(days(limits.policy.backups))
        .ok_or_else(unavailable)?;
    // Allocate and authenticate the order in the same commit as the erasure.
    let sequence = tx
        .get(SEQUENCE, &())?
        .map_or(0, |row| row.value)
        .checked_add(1)
        .ok_or_else(unavailable)?;
    tx.put(SEQUENCE, &(), &sequence, None)?;
    let mut rules = Rules {
        sequence,
        rounds,
        version: 1,
        key_check: String::new(),
        network,
        player: player_digest(key, network, who.subject.player),
        reference: key.digest("reference", &who.reference),
        world: atoll_control::server_privacy::Erasure::new(network, who.subject.player),
        account: who.account.map(|id| key.digest("account", &id)),
        reason,
        policy: limits.policy,
        holds: limits.decisions(tx)?,
        owners: registry.sources.iter().map(|s| s.name.to_owned()).collect(),
    };
    rules.key_check = rules.check(key, job, limits.now, expire_at)?;
    Ok(Erasure {
        subject: Some(files::backup_subject(who.reference)),
        repository: None,
        generations: None,
        erased_at: limits.now,
        expire_at,
        replay: Some(serde_json::to_value(rules).map_err(|_| unavailable())?),
    })
}

struct Prepared {
    key: ErasureKey,
    decision: Erasure,
    backup: atoll_ops::backups::PreparedErasure,
}

pub(super) fn prepare(
    registry: &Registry,
    ctx: &Context,
    input: &Request,
    job: JobId,
    checkpoint: usize,
) -> Result<Step, ApiError> {
    let store = super::store(ctx)?;
    let network = store.read(|tx| Ok(super::target(tx, ctx, input, true)?.subject.network))?;
    // Open the volumes outside the store writer. A missing one must not burn
    // the retry budget of an approved erasure.
    let Ok(mounts) = super::world::prepare(store, network) else {
        return Ok(Step::Yield {
            checkpoint: serde_json::json!(checkpoint),
            retry_after: std::time::Duration::from_secs(5),
        });
    };
    let key = store.erasure_key()?;
    let mut entry = store.preview_write(|tx| {
        let who = super::target(tx, ctx, input, true)?;
        let mut limits = Retention::load(tx, Timestamp::now())?;
        limits.mounts = Some(mounts);
        limits.record_holds(&key);
        Ok(decision(
            registry,
            &key,
            tx,
            who,
            job,
            &limits,
            input.reason,
        )?)
    })?;
    let Some(backup) =
        atoll_ops::backups::prepare_erasure(store, &key, &job.to_string(), &mut entry)?
    else {
        return Ok(Step::Yield {
            checkpoint: serde_json::json!(checkpoint),
            retry_after: std::time::Duration::from_secs(1),
        });
    };
    Ok(Step::prepared(
        serde_json::Value::Null,
        Prepared {
            key,
            decision: entry,
            backup,
        },
        |prepared| prepared.backup.finish(),
    ))
}

pub(super) fn record(
    registry: &Registry,
    ctx: &Context,
    tx: &mut WriteTx,
    who: Target,
    job: JobId,
    reason: Option<Reason>,
) -> Result<(), ApiError> {
    let prepared = ctx.service::<std::sync::Arc<Prepared>>()?;
    prepared.backup.check(tx)?;
    let entry = &prepared.decision;
    let rules: Rules = serde_json::from_value(entry.replay.clone().ok_or_else(unavailable)?)
        .map_err(|_| unavailable())?;
    let mut limits = Retention::load(tx, entry.erased_at)?;
    limits.mounts = Some(
        ctx.service::<std::sync::Arc<atoll_control::server_privacy::Mounts>>()?
            .clone(),
    );
    limits.record_holds(&prepared.key);
    limits.reuse_ids(rules.holds)?;
    // Approval, authorization and binding have all been rechecked by now.
    // Any intervening change to selectors, order, outcomes or holds aborts
    // this transaction. A later preparation reconciles the uncommitted draft.
    let actual = decision(registry, &prepared.key, tx, who, job, &limits, reason)?;
    if actual.replay != entry.replay {
        return Err(crate::conflict(
            "Erasure decisions changed. Review the request again",
        ));
    }
    files::schedule_backup_expiry(tx, job, entry)
}

impl Rules {
    // Bind the typed decision to this installation even after restore has
    // staged it in the store. Repository membership is added later by the
    // publisher under its own authenticated generation list.
    fn check(
        &self,
        key: &ErasureKey,
        job: JobId,
        erased_at: Timestamp,
        expire_at: Timestamp,
    ) -> Result<String, ApiError> {
        let material = serde_json::to_string(&(
            self.version,
            self.sequence,
            job,
            erased_at,
            expire_at,
            self.network,
            &self.player,
            &self.reference,
            &self.account,
            &self.world,
            &self.rounds,
            self.reason,
            self.policy,
            &self.holds,
            &self.owners,
        ))
        .map_err(|_| unavailable())?;
        Ok(key.digest("decision", &material))
    }

    fn matches(&self, key: &ErasureKey, network: NetworkId, player: PlayerId) -> bool {
        network == self.network && player_digest(key, network, player) == self.player
    }

    fn resolve(
        &self,
        tx: &impl ReadTransaction,
        key: &ErasureKey,
    ) -> Result<Option<(Target, bool)>, ApiError> {
        let player = players::privacy::restored_player(
            tx,
            self.network,
            |id| self.matches(key, self.network, id),
            |reference| key.digest("reference", &reference) == self.reference,
        )?;
        let mut account = None;
        if let Some(tag) = &self.account {
            tx.visit(accounts::ACCOUNTS, |id, _| {
                if key.digest("account", &id) == *tag {
                    account = Some(id);
                }
                Ok(())
            })?;
        }
        let (subject, reference) = match player {
            Some(found) => found,
            None if account.is_some() => players::privacy::absent_player(tx, self.network)?,
            None => return Ok(None),
        };
        Ok(Some((
            Target {
                subject,
                reference,
                account,
            },
            player.is_none(),
        )))
    }
}

fn audit_replay(
    tx: &mut WriteTx,
    job: JobId,
    network: NetworkId,
    reason: Option<Reason>,
) -> Result<(), ApiError> {
    let operation = match reason {
        Some(Reason::LegalObligation) => "privacy.replayed.legal_obligation",
        Some(Reason::SubjectRequest) => "privacy.replayed.subject_request",
        None => "privacy.replayed.self",
    };
    audit::append(
        tx,
        AuditRow {
            actor: "restore".into(),
            kind: PrincipalKind::Server,
            delegation: None,
            scope: format!("network:{network}"),
            operation: operation.into(),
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

fn failed(owner: &str, applied: usize, total: usize) -> ApiError {
    ApiError::new(
        ErrorCode::Unavailable,
        format!(
            "Erasure replay stopped at {owner} after {applied} of {total} decisions. Repair the problem and restart Atoll"
        ),
    )
}

impl Registry {
    pub(super) fn erase(
        &self,
        tx: &mut WriteTx,
        who: Target,
        limits: &Retention,
        job: JobId,
    ) -> Result<(), (&'static str, ApiError)> {
        for source in &self.sources {
            (source.erase)(tx, who, limits, job).map_err(|error| (source.name, error))?;
        }
        Ok(())
    }

    /// Commit the staged decisions and finish the registered world's
    /// durable queue before any listener starts.
    pub fn replay(&self, store: &Store) -> Result<usize, ApiError> {
        self.check().map_err(|_| unavailable())?;
        let (mut pending, cleanup) = store.read(|tx| {
            let mut work = Vec::new();
            tx.visit(REPLAY, |id, row| {
                let sequence = row
                    .value
                    .replay
                    .as_ref()
                    .and_then(|rules| rules.get("sequence"))
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or_default();
                work.push((sequence, id));
                Ok(())
            })?;
            Ok((
                work,
                tx.get(CLEANUP, &())?.is_some() || tx.get(REVIEW_PENDING, &())?.is_some(),
            ))
        })?;
        if pending.is_empty() && !cleanup {
            return Ok(0);
        }
        pending.sort_unstable();
        let total = pending.len();
        let key = (total > 0)
            .then(|| store.erasure_key())
            .transpose()
            .map_err(|_| failed("the erasure key", 0, total))?;
        let mut applied = 0;
        for (sequence, id) in pending {
            let key = key.as_ref().ok_or_else(unavailable)?;
            let mut owner = "the decision";
            // Open the volumes before the writer. The decision is checked
            // first below, so a missing volume is reported as its owner.
            let network = store.read(|tx| {
                Ok(tx.get(REPLAY, &id)?.and_then(|row| {
                    let network = row.value.replay?.get("network")?.clone();
                    serde_json::from_value::<NetworkId>(network).ok()
                }))
            })?;
            let mounts = network.and_then(|network| super::world::prepare(store, network).ok());
            let committed = store
                .write(|tx| {
                    let Some(row) = tx.get(REPLAY, &id)? else {
                        return Ok(false);
                    };
                    let entry = row.value;
                    let job: JobId = id.parse().map_err(|_| unavailable())?;
                    let rules: Rules =
                        serde_json::from_value(entry.replay.clone().ok_or_else(unavailable)?)?;
                    if rules.version != 1
                        || rules.sequence != sequence
                        || rules.key_check
                            != rules.check(key, job, entry.erased_at, entry.expire_at)?
                    {
                        return Err(unavailable().into());
                    }
                    owner = "the privacy inventory";
                    if rules
                        .owners
                        .iter()
                        .any(|name| !self.sources.iter().any(|s| s.name == name))
                    {
                        return Err(unavailable().into());
                    }
                    owner = "game_results";
                    atoll_control::privacy::restore_selectors(
                        tx,
                        rules.network,
                        &rules.rounds,
                        entry.erased_at,
                    )?;
                    if sequence <= tx.get(SEQUENCE, &())?.map_or(0, |r| r.value) {
                        // This snapshot already committed the database erasure.
                        // Only the matching outstanding handoff may run again.
                        let deadline = tx.get(files::BACKUPS, &job)?.ok_or_else(unavailable)?;
                        if deadline.value.erased_at != entry.erased_at
                            || deadline.value.expire_at != entry.expire_at
                        {
                            return Err(unavailable().into());
                        }
                        owner = "world";
                        // Preserve the original host pins. Delivery recreates
                        // missing journals and acknowledges the same job.
                        tx.get(atoll_ops::privacy::WORLD_ERASURES, &job)?
                            .ok_or_else(unavailable)?;
                        tx.put(CLEANUP, &(), &(), None)?;
                        tx.delete(REPLAY, &id, Some(row.version))?;
                        return Ok(true);
                    }
                    owner = "the restored directory";
                    let found = rules.resolve(tx, key)?;
                    // Files may be newer than the directory snapshot. Use
                    // the world owner's sealed selector even without a profile.
                    if found.is_none_or(|(_, account_only)| account_only) {
                        owner = "world";
                        let mounts = mounts.as_deref().ok_or_else(unavailable)?;
                        super::world::queue(tx, JobId::generate(), rules.world, mounts)?;
                    }
                    if let Some((who, account_only)) = found {
                        owner = "retention";
                        let mut limits = Retention::replay(
                            tx,
                            entry.erased_at,
                            rules.policy,
                            key,
                            rules.holds,
                            account_only,
                        )?;
                        limits.mounts = mounts.clone();
                        // No live job owns this replay. A pending copy of the
                        // original request must be cancelled like any other.
                        self.erase(tx, who, &limits, JobId::generate()).map_err(
                            |(source, error)| {
                                owner = source;
                                error
                            },
                        )?;
                        limits.restore_holds(tx)?;
                    }
                    owner = "backup expiry";
                    files::schedule_backup_expiry(tx, job, &entry)?;
                    owner = "the audit log";
                    audit_replay(tx, job, rules.network, rules.reason)?;
                    owner = "the store commit";
                    tx.put(SEQUENCE, &(), &sequence, None)?;
                    tx.put(CLEANUP, &(), &(), None)?;
                    tx.delete(REPLAY, &id, Some(row.version))?;
                    Ok(true)
                })
                .map_err(|_| failed(owner, applied, total))?;
            applied += usize::from(committed);
        }
        files::collect(store).map_err(|_| failed("private exports", applied, total))?;
        super::world::finish_erasures(store, Timestamp::now())
            .map_err(|_| failed("world", applied, total))?;
        store.write(|tx| {
            if !tx.scan(atoll_ops::privacy::WORLD_ERASURES)?.is_empty() {
                return Err(failed("world", applied, total).into());
            }
            let review_until = Timestamp::now()
                .checked_add(days(1))
                .ok_or_else(unavailable)?;
            tx.put(super::retention::REVIEW_UNTIL, &(), &review_until, None)?;
            // The backup may hold a session that ended since, for example
            // because its owner changed a password that somebody else knew.
            if tx.get(REVIEW_PENDING, &())?.is_some() {
                crate::credentials::end_sessions(tx, |_, _| true)?;
            }
            tx.delete(REVIEW_PENDING, &(), None)?;
            tx.delete(CLEANUP, &(), None)
        })?;
        Ok(applied)
    }
}
