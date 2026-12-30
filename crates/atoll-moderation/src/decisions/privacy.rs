//! Privacy owner for the decision tables and their enforcement replicas.
//! Supply a verified subject and the installation's retention decisions.
//! The caller commits returned exceptions in the same erasure transaction.

use std::{collections::BTreeSet, sync::LazyLock};

use atoll_store::BlobId;
use atoll_types::PlayerId;
use serde_json::{Value, json};

use super::*;
use crate::appeals::{APPEALED, web};
use crate::feed::privacy::mandatory;

/// A network-local player and, when independently verified, a staff account.
#[derive(Clone, Copy)]
pub struct Subject {
    /// Network in which the player was verified.
    pub network: NetworkId,
    /// Verified game identity, used only for the enforcement binding.
    pub player: PlayerId,
    /// Network-local subject of a decision.
    pub reference: PlayerRef,
    /// Installation-wide issuer or reviewer, when linked.
    pub account: Option<AccountId>,
}

/// Stable decision key used for retention exceptions.
pub type Key = (NetworkId, SanctionId);

/// Disposition supplied by the privacy registry.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Protection {
    /// Apply ordinary retention or erase on request.
    Ordinary,
    /// Independent case or legal preservation.
    Held,
    /// Deferred erasure, due as soon as enforcement ends.
    Pending,
}

/// The action taken by the owner at approval. A restored record may
/// still be open or enforceable even though approval came after closure.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ErasureAction {
    /// Remove the record and its indexes.
    Delete,
    /// Remove the subject's references from another person's record.
    Redact,
    /// Preserve evidence without enforcing a restriction.
    Keep,
    /// Preserve evidence and enforce until the approved deadline.
    Enforce(Option<Timestamp>),
}

/// Results to record with the erasure, never part of a player archive.
#[derive(Default)]
pub struct Outcome {
    /// Still needed for enforcement, with the current exclusive deadline.
    pub deferred: Vec<(Key, Option<Timestamp>)>,
    /// Removed decisions, including any superseded exceptions.
    pub removed: Vec<Key>,
}

// A new profile normally receives a fresh reference. Retain the minimum
// association needed to prevent evasion on the next verified login.
const BINDINGS: Table<(NetworkId, BlobId), PlayerRef> =
    Table::new("moderation.enforcement_bindings", 1);
// A closed case on legal hold still has a subject index, even if it has no
// login binding. Remember to remove that index when the final hold ends.
const DEFERRED: Table<(NetworkId, PlayerRef), ()> = Table::new("moderation.deferred_erasure", 1);

/// Primary stores, issue indexes, enforcement projections and edge replicas.
pub static TABLES: LazyLock<Vec<&'static str>> = LazyLock::new(|| {
    let mut names = vec![
        POLICY.name,
        RECORDS.name,
        COUNT.name,
        INDEX.name,
        BINDINGS.name,
        DEFERRED.name,
    ];
    names.extend_from_slice(feed::privacy::TABLES);
    names.extend_from_slice(web::TABLES);
    names
});

fn binding(network: NetworkId, player: PlayerId) -> (NetworkId, BlobId) {
    let mut scoped = [0; 32];
    scoped[..16].copy_from_slice(&network.into_ulid().to_bytes());
    scoped[16..].copy_from_slice(player.0.as_bytes());
    (network, BlobId::digest(&scoped))
}

/// The reference of an erased player while a restriction remains in force.
/// Asking does not hand it over, so a refused login can ask every time.
pub fn held_reference(
    tx: &impl ReadTransaction,
    network: NetworkId,
    player: PlayerId,
    now: Timestamp,
) -> Result<Option<PlayerRef>, ApiError> {
    let Some(row) = tx.get(BINDINGS, &binding(network, player))? else {
        return Ok(None);
    };
    Ok(feed::privacy::has_restriction(tx, network, row.value, now)?.then_some(row.value))
}

/// Claim a held reference only for a verified new profile and only while a
/// restriction remains in force. A failed login rolls back this handoff.
pub fn resume_reference(
    tx: &mut impl WriteTransaction,
    network: NetworkId,
    player: PlayerId,
    now: Timestamp,
) -> Result<Option<PlayerRef>, ApiError> {
    let key = binding(network, player);
    let Some(row) = tx.get(BINDINGS, &key)? else {
        return Ok(None);
    };
    tx.delete(BINDINGS, &key, Some(row.version))?;
    if !feed::privacy::has_restriction(tx, network, row.value, now)? {
        feed::pairs::unlink(tx, network, row.value, now)?;
        return Ok(None);
    }
    // This reference has a live profile again. Keep its revision fence even
    // after the old decision is purged.
    tx.delete(DEFERRED, &(network, row.value), None)?;
    Ok(Some(row.value))
}

fn decisions(record: &Sanction) -> impl Iterator<Item = &Decision> {
    std::iter::once(&record.issuance).chain(record.adjustments.iter().map(|a| &a.decision))
}

fn actor_matches(record: &Sanction, who: Subject) -> bool {
    who.account
        .is_some_and(|id| decisions(record).any(|d| d.requested_by == id || d.confirmed_by == id))
}

fn related(network: NetworkId, record: &Sanction, who: Subject) -> bool {
    network == who.network
        && (record.original.subject == who.reference
            || record.original.address_exemptions.contains(&who.reference))
        || actor_matches(record, who)
}

fn policy_matches(network: NetworkId, policy: &NetworkPolicy, who: Subject) -> bool {
    (network == who.network && policy.bindings.contains_key(&who.reference))
        || who.account.is_some_and(|id| policy.staff.contains_key(&id))
}

/// Include expired records, staff authority and indirect exemption references.
pub fn discover(tx: &impl ReadTransaction, who: Subject) -> Result<bool, ApiError> {
    let mut found = feed::pairs::partner(tx, who.network, who.reference)?.is_some()
        || tx
            .get(BINDINGS, &binding(who.network, who.player))?
            .is_some()
        || tx
            .get(COUNT, &(who.network, Some(who.reference)))?
            .is_some();
    tx.visit(RECORDS, |(network, _), row| {
        found |= related(network, &row.value, who);
        Ok(())
    })?;
    tx.visit(POLICY, |network, row| {
        found |= policy_matches(network, &row.value, who);
        Ok(())
    })?;
    Ok(found)
}

fn kind(terms: &Restriction) -> &'static str {
    match terms.kind {
        SanctionKind::Warn => "warn",
        SanctionKind::Kick { .. } => "kick",
        SanctionKind::Ban => "ban",
        SanctionKind::Mute { .. } => "mute",
        SanctionKind::Confine { .. } => "confine",
    }
}

/// Check a redacted review key without disclosing its subject. Releasing a
/// privacy hold must not end enforcement or discard a deferred erasure.
pub fn requires_enforcement(
    tx: &impl ReadTransaction,
    now: Timestamp,
    matches: impl Fn(Key) -> Result<bool, ApiError>,
) -> Result<bool, ApiError> {
    let mut required = false;
    tx.visit(RECORDS, |key, row| {
        if matches(key)? {
            required = current(&row.value).is_some_and(|r| mandatory(&r, now));
        }
        Ok(())
    })?;
    Ok(required)
}

fn last_decision(record: &Sanction) -> Timestamp {
    record
        .adjustments
        .last()
        .map_or(record.issuance.decided_at, |a| a.decision.decided_at)
}

fn expired(record: &Sanction, now: Timestamp, cutoff: Timestamp) -> bool {
    let decided = last_decision(record);
    match current(record) {
        None => decided <= cutoff,
        Some(terms) => {
            !mandatory(&terms, now)
                && decided.max(terms.expires_at.unwrap_or(terms.starts_at)) <= cutoff
        }
    }
}

/// Project only the subject's own action and dates, or the linked staff
/// member's roles. Never serialize complete decisions, parameters or text.
pub fn export(
    tx: &impl ReadTransaction,
    who: Subject,
    now: Timestamp,
    cutoff: Timestamp,
) -> Result<Vec<Value>, ApiError> {
    let mut rows = vec![];
    if feed::pairs::partner(tx, who.network, who.reference)?.is_some() {
        rows.push(json!({"role":"linked_account","kind":"shared_bans"}));
    }
    tx.visit(RECORDS, |(network, _), row| {
        let record = row.value;
        if network == who.network
            && record.original.subject == who.reference
            && let Some(terms) = current(&record)
            && terms.expires_at.is_none_or(|end| end > now)
            && !expired(&record, now, cutoff)
        {
            rows.push(json!({"role":"subject","kind":kind(&terms),
                "starts_at":terms.starts_at,"expires_at":terms.expires_at}));
        }
        if let Some(id) = who.account {
            for decision in decisions(&record).filter(|d| d.decided_at > cutoff) {
                for (actor, role) in [
                    (decision.requested_by, "requester"),
                    (decision.confirmed_by, "reviewer"),
                ] {
                    if id == actor {
                        rows.push(json!({"role":role, "decided_at":decision.decided_at}));
                    }
                }
            }
        }
        Ok(())
    })?;
    Ok(rows)
}

fn redact_staff(record: &mut Sanction, account: AccountId, replacement: AccountId) {
    let decisions = std::iter::once(&mut record.issuance)
        .chain(record.adjustments.iter_mut().map(|a| &mut a.decision));
    for d in decisions {
        if d.requested_by == account {
            d.requested_by = replacement;
            d.reason.clear();
        }
        if d.confirmed_by == account {
            d.confirmed_by = replacement;
        }
    }
}

fn remove_authority(tx: &mut impl WriteTransaction, who: Subject) -> Result<(), ApiError> {
    let mut updates = Vec::new();
    tx.visit(POLICY, |network, mut row| {
        if policy_matches(network, &row.value, who) {
            if network == who.network {
                row.value.bindings.remove(&who.reference);
            }
            if let Some(id) = who.account {
                row.value.staff.remove(&id);
                row.value.bindings.retain(|_, staff| *staff != id);
            }
            updates.push((network, row));
        }
        Ok(())
    })?;
    for (network, row) in updates {
        configure(tx, network, &row.value, row.version)?;
    }
    Ok(())
}

#[derive(Default)]
struct Cleanup {
    removed: BTreeSet<SanctionId>,
    forgotten: BTreeSet<PlayerRef>,
}

fn purge(
    tx: &mut impl WriteTransaction,
    network: NetworkId,
    cleanup: &Cleanup,
) -> Result<(), ApiError> {
    let mut indexes = vec![];
    tx.visit(INDEX, |key, row| {
        let ((scope, _), _) = key;
        if scope == network && row.value.is_some_and(|id| cleanup.removed.contains(&id)) {
            indexes.push((key, row.version));
        }
        Ok(())
    })?;
    for (key, version) in indexes {
        tx.put(INDEX, &key, &None, Some(version))?;
    }
    for &id in &cleanup.removed {
        web::forget(tx, (network, id))?;
        tx.delete(APPEALED, &(network, id), None)?;
        tx.delete(RECORDS, &(network, id), None)?;
    }
    for &subject in &cleanup.forgotten {
        let key = (network, Some(subject));
        let total = count(tx, key)?;
        let mut remaining = false;
        for position in 1..=total {
            remaining |= tx
                .get(INDEX, &(key, position))?
                .ok_or_else(missing)?
                .value
                .is_some();
        }
        if remaining {
            tx.put(DEFERRED, &(network, subject), &(), None)?;
        } else {
            for position in 1..=total {
                tx.delete(INDEX, &(key, position), None)?;
            }
            tx.delete(COUNT, &key, None)?;
            tx.delete(DEFERRED, &(network, subject), None)?;
        }
    }
    feed::privacy::purge(tx, network, &cleanup.removed, &cleanup.forgotten)
}

/// Remove eligible cases and related authority, preserving active and
/// separately protected decisions. Never treat a privacy request as a reversal.
pub fn erase(
    tx: &mut impl WriteTransaction,
    who: Subject,
    now: Timestamp,
    protection: impl Fn(Key) -> Result<Protection, ApiError>,
) -> Result<Outcome, ApiError> {
    erase_with(tx, who, now, protection, |_, action| Ok(action))
}

/// Erase using the recorded action when restoring an earlier snapshot.
pub fn erase_with(
    tx: &mut impl WriteTransaction,
    who: Subject,
    now: Timestamp,
    protection: impl Fn(Key) -> Result<Protection, ApiError>,
    decide: impl Fn(Key, ErasureAction) -> Result<ErasureAction, ApiError>,
) -> Result<Outcome, ApiError> {
    let mut result = Outcome::default();
    let mut cleanup = Cleanup::default();
    cleanup.forgotten.insert(who.reference);
    let mut update = vec![];
    let mut revoke_codes = vec![];
    let mut required = !feed::pairs::erase(tx, who.network, who.reference, now)?;
    let mut lifted = BTreeSet::new();
    tx.visit(RECORDS, |key, row| {
        let record = &row.value;
        if !related(key.0, record, who) {
            return Ok(());
        }
        if key.0 == who.network && record.original.subject == who.reference {
            revoke_codes.push(key);
            // A legal hold is independent of the enforcement deadline.
            let preservation = protection(key)?;
            let proposed = match current(record).filter(|r| mandatory(r, now)) {
                Some(terms) => ErasureAction::Enforce(terms.expires_at),
                None if preservation == Protection::Held => ErasureAction::Keep,
                None => ErasureAction::Delete,
            };
            match decide(key, proposed)? {
                ErasureAction::Enforce(end) => {
                    required = true;
                    result.deferred.push((key, end));
                }
                ErasureAction::Delete => {
                    result.removed.push(key);
                    cleanup.removed.insert(key.1);
                    return Ok(());
                }
                ErasureAction::Keep if matches!(proposed, ErasureAction::Enforce(_)) => {
                    // Preserve independently held evidence, never its stale ban.
                    lifted.insert(key.1);
                }
                ErasureAction::Keep | ErasureAction::Redact => {}
            }
        } else {
            decide(key, ErasureAction::Redact)?;
        }
        if actor_matches(record, who)
            || (key.0 == who.network && record.original.address_exemptions.contains(&who.reference))
        {
            update.push(key);
        }
        Ok(())
    })?;
    for key in revoke_codes {
        web::forget(tx, key)?;
    }
    let replacement = AccountId::generate();
    for key in update {
        let mut row = tx.get(RECORDS, &key)?.ok_or_else(missing)?;
        if let Some(id) = who.account {
            redact_staff(&mut row.value, id, replacement);
        }
        if key.0 == who.network {
            row.value.original.address_exemptions.remove(&who.reference);
        }
        tx.put(RECORDS, &key, &row.value, Some(row.version))?;
    }
    remove_authority(tx, who)?;
    let link = binding(who.network, who.player);
    if required {
        tx.put(BINDINGS, &link, &who.reference, None)?;
    } else {
        tx.delete(BINDINGS, &link, None)?;
    }
    feed::privacy::purge(tx, who.network, &lifted, &BTreeSet::new())?;
    purge(tx, who.network, &cleanup)?;
    Ok(result)
}

fn eligible(
    tx: &impl ReadTransaction,
    now: Timestamp,
    cutoff: Timestamp,
    protection: impl Fn(Key) -> Result<Protection, ApiError>,
) -> Result<Vec<Key>, ApiError> {
    let mut keys = vec![];
    tx.visit(RECORDS, |key, row| {
        let remove = match protection(key)? {
            Protection::Held => false,
            Protection::Ordinary => {
                expired(&row.value, now, cutoff)
                    && !crate::appeals::for_sanction(tx, key.0, key.1)?
                        .iter()
                        .any(|a| {
                            // A legacy direct lift left no terms for an appeal
                            // verdict. It must not extend sanction retention.
                            (a.pending() && current(&row.value).is_some())
                                || a.verdict.as_ref().is_some_and(|v| v.decided_at > cutoff)
                        })
            }
            Protection::Pending => current(&row.value).is_none_or(|r| !mandatory(&r, now)),
        };
        if remove {
            keys.push(key);
        }
        Ok(())
    })?;
    Ok(keys)
}

/// Count decision rows selected by the same predicate as [retain].
pub fn preview(
    tx: &impl ReadTransaction,
    now: Timestamp,
    cutoff: Timestamp,
    protection: impl Fn(Key) -> Result<Protection, ApiError>,
) -> Result<usize, ApiError> {
    Ok(eligible(tx, now, cutoff, protection)?.len())
}

/// Prune ended decisions, their replay data and stale enforcement bindings.
pub fn retain(
    tx: &mut impl WriteTransaction,
    now: Timestamp,
    cutoff: Timestamp,
    protection: impl Fn(Key) -> Result<Protection, ApiError>,
) -> Result<Vec<Key>, ApiError> {
    let removed = eligible(tx, now, cutoff, protection)?;
    feed::pairs::retain(tx, now)?;
    let mut networks: BTreeMap<_, Cleanup> = BTreeMap::new();
    for &(network, id) in &removed {
        let cleanup = networks.entry(network).or_default();
        cleanup.removed.insert(id);
        let subject = record(tx, network, id)?.original.subject;
        if tx.get(DEFERRED, &(network, subject))?.is_some() {
            cleanup.forgotten.insert(subject);
        }
    }
    for (key, row) in tx.scan(BINDINGS)? {
        if !feed::privacy::has_restriction(tx, key.0, row.value, now)? {
            feed::pairs::unlink(tx, key.0, row.value, now)?;
            networks
                .entry(key.0)
                .or_default()
                .forgotten
                .insert(row.value);
            tx.delete(BINDINGS, &key, Some(row.version))?;
        }
    }
    for (network, cleanup) in networks {
        purge(tx, network, &cleanup)?;
    }
    Ok(removed)
}
