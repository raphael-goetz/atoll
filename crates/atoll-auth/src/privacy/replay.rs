//! Restore decisions are matched against the restored directory, never
//! against names, current account links or credentials supplied by a caller.

use atoll_ops::{
    PrincipalKind, Risk,
    audit::{AuditMetadata, AuditRow, Outcome},
    jobs::JobId,
    privacy::{Policy, Reason},
};
use atoll_store::{
    ReadTransaction, Storage, Store, Table, WriteTransaction, WriteTx,
    backup::{Erasure, ErasureKey, FILE_ERASURES, REPLAY},
};
use atoll_types::{ApiError, ErrorCode, NetworkId, OperationId, PlayerId, Timestamp};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{
    Registry, Retention, Target, files,
    retention::{Decisions, days},
    unavailable,
};
use crate::{accounts, audit, players};

#[cfg(test)]
mod tests;

// Keep startup fenced if the process dies after committing the final deletion
// but before sweeping expired exceptions and collecting private export files.
pub(super) const CLEANUP: Table<(), ()> = Table::new("privacy.replay_cleanup", 1);

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Rules {
    version: u8,
    key_check: String,
    network: NetworkId,
    player: String,
    reference: String,
    account: Option<String>,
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
    tx: &impl ReadTransaction,
    who: Target,
    job: JobId,
    limits: &Retention,
    reason: Option<Reason>,
) -> Result<Erasure, ApiError> {
    let network = who.subject.network;
    let expire_at = limits
        .now
        .checked_add(days(limits.policy.backups))
        .ok_or_else(unavailable)?;
    let mut rules = Rules {
        version: 1,
        key_check: String::new(),
        network,
        player: player_digest(key, network, who.subject.player),
        reference: key.digest("reference", &who.reference),
        account: who.account.map(|id| key.digest("account", &id)),
        reason,
        policy: limits.policy,
        holds: limits.decisions(tx)?,
        owners: registry.sources.iter().map(|s| s.name.to_owned()).collect(),
    };
    rules.key_check = rules.check(key, job, limits.now, expire_at)?;
    Ok(Erasure {
        repository: None,
        generations: None,
        erased_at: limits.now,
        expire_at,
        replay: Some(serde_json::to_value(rules).map_err(|_| unavailable())?),
    })
}

pub(super) fn record(
    registry: &Registry,
    store: &Store,
    tx: &mut WriteTx,
    who: Target,
    job: JobId,
    limits: &Retention,
    reason: Option<Reason>,
) -> Result<(), ApiError> {
    let key = store.erasure_key()?;
    let local_node = store
        .data_dir()
        .join("node")
        .try_exists()
        .map_err(atoll_store::Error::from)?;
    // Capture winner names before the player owner removes the directory.
    let network = who.subject.network;
    let winners: Vec<_> = if local_node {
        players::known_names(tx, who.subject)?
            .into_iter()
            .map(|name| {
                key.digest(
                    "winner",
                    &format!("{network}/{}", name.to_ascii_lowercase()),
                )
            })
            .collect()
    } else {
        Vec::new()
    };
    registry
        .erase(tx, who, limits, job)
        .map_err(|(_, error)| error)?;
    let mut entry = decision(registry, &key, tx, who, job, limits, reason)?;
    if local_node {
        // The local node may still own live worlds. Queue only what the
        // offline file pass and the backup filter need until it has stopped.
        let player = player_digest(&key, network, who.subject.player);
        let material =
            serde_json::to_string(&(1u8, network, &player, &winners)).map_err(|_| unavailable())?;
        let files = Erasure {
            erased_at: entry.erased_at,
            expire_at: entry.expire_at,
            repository: None,
            generations: None,
            replay: Some(json!({
                "version": 1,
                "network": network,
                "player": player,
                "winners": winners,
                "key_check": key.digest("file-selector", &material),
            })),
        };
        tx.put(FILE_ERASURES, &job.to_string(), &files, Some(0))?;
    }
    atoll_ops::backups::record_erasure(store, tx, &job.to_string(), &mut entry)?;
    files::schedule_backup_expiry(tx, job, &entry)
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
            job,
            erased_at,
            expire_at,
            self.network,
            &self.player,
            &self.reference,
            &self.account,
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

    /// Apply every staged erasure before opening listeners. The file owner
    /// must durably remove matching game identities and winner names and be
    /// safe to repeat after a crash. It must not open another store writer.
    /// A failed owner leaves this decision staged and blocks startup.
    pub fn replay(
        &self,
        store: &Store,
        mut worlds: impl FnMut(
            &dyn Fn(NetworkId, PlayerId) -> bool,
            &dyn Fn(NetworkId, &str) -> bool,
        ) -> Result<(), ApiError>,
    ) -> Result<usize, ApiError> {
        self.check().map_err(|_| unavailable())?;
        let (mut pending, cleanup) = store.read(|tx| {
            let mut work = Vec::new();
            tx.visit(REPLAY, |id, row| {
                work.push((row.value.erased_at, id));
                Ok(())
            })?;
            Ok((work, tx.get(CLEANUP, &())?.is_some()))
        })?;
        if pending.is_empty() && !cleanup {
            return Ok(0);
        }
        pending.sort_unstable();
        let total = pending.len();
        let key = store
            .erasure_key()
            .map_err(|_| failed("the erasure key", 0, total))?;
        let mut applied = 0;
        for (_, id) in pending {
            let mut owner = "the decision";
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
                        || rules.key_check
                            != rules.check(&key, job, entry.erased_at, entry.expire_at)?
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
                    owner = "the restored directory";
                    let found = rules.resolve(tx, &key)?;
                    let names = match found {
                        Some((who, false)) => players::known_names(tx, who.subject)?,
                        _ => Vec::new(),
                    };
                    // World checkpoints may contain the player even when the
                    // store snapshot predates their first login.
                    owner = "world files";
                    worlds(
                        &|network, player| rules.matches(&key, network, player),
                        &|network, name| {
                            network == rules.network
                                && names.iter().any(|n| n.eq_ignore_ascii_case(name))
                        },
                    )?;
                    if let Some((who, account_only)) = found {
                        owner = "retention";
                        let limits = Retention::replay(
                            tx,
                            entry.erased_at,
                            rules.policy,
                            rules.holds,
                            account_only,
                        )?;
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
                    tx.put(CLEANUP, &(), &(), None)?;
                    tx.delete(REPLAY, &id, Some(row.version))?;
                    Ok(true)
                })
                .map_err(|_| failed(owner, applied, total))?;
            applied += usize::from(committed);
        }
        self.maintain(store, Timestamp::now())
            .map_err(|_| failed("retention and private exports", applied, total))?;
        store.write(|tx| tx.delete(CLEANUP, &(), None))?;
        Ok(applied)
    }
}
