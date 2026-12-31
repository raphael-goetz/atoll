//! Remove personal data from every replayable copy of a restriction. The
//! authority and each local edge own separate transactions and stores.

use atoll_types::moderation::{SanctionId, SanctionKind};

use super::*;
use crate::edge;

// Head, subject count, compaction and edge progress are network totals only.
pub(crate) const TABLES: &[&str] = &[
    pairs::PAIRS.name,
    SUBJECTS.name,
    CURRENT.name,
    RANGE_SUBJECTS.name,
    JOURNAL.name,
    edge::SUBJECT.name,
    edge::POLICY.name,
    edge::DELIVERED.name,
];

#[derive(Default, Serialize, Deserialize)]
pub(super) struct Compaction {
    // The next journal row must follow this reset cursor.
    through: u64,
    // Every head increment not attributed to a surviving projection.
    pub(super) retired: u64,
}

const COMPACTION: Table<NetworkId, Compaction> = Table::new("moderation.compaction", 1);

pub(super) fn compaction(
    tx: &impl ReadTransaction,
    network: NetworkId,
) -> Result<Compaction, ApiError> {
    Ok(tx
        .get(COMPACTION, &network)?
        .map(|r| r.value)
        .unwrap_or_default())
}

/// Keep the original enforcement reference for current and scheduled
/// restrictions. A warning or epoch-specific kick is never a standing ban.
pub(crate) fn has_restriction(
    tx: &impl ReadTransaction,
    network: NetworkId,
    subject: PlayerRef,
    now: Timestamp,
) -> Result<bool, ApiError> {
    if let Some(other) = pairs::partner(tx, network, subject)?
        && pairs::banned(tx, network, other, now)?
    {
        return Ok(true);
    }
    Ok(for_subject(tx, network, subject)?
        .iter()
        .any(|term| mandatory(term, now)))
}

pub(crate) fn mandatory(term: &Restriction, now: Timestamp) -> bool {
    matches!(
        term.kind,
        SanctionKind::Ban | SanctionKind::Mute { .. } | SanctionKind::Confine { .. }
    ) && term.expires_at.is_none_or(|end| end > now)
}

fn scrub(
    projection: &mut Projection,
    removed: &BTreeSet<SanctionId>,
    forgotten: &BTreeSet<PlayerRef>,
    detached: &BTreeSet<PlayerRef>,
) -> bool {
    let mut changed = projection
        .ban_partner
        .is_some_and(|p| detached.contains(&p));
    if changed {
        projection.ban_partner = None;
    }
    projection.restrictions.retain_mut(|term| {
        if removed.contains(&term.id) {
            changed = true;
            return false;
        }
        let before = term.address_exemptions.len();
        term.address_exemptions.retain(|p| !forgotten.contains(p));
        changed |= term.address_exemptions.len() != before;
        true
    });
    changed
}

/// Run inside the same writer as decision deletion. Keep surviving subject
/// revisions monotonic, including when only an address exemption changed.
pub(crate) fn purge(
    tx: &mut impl WriteTransaction,
    network: NetworkId,
    removed: &BTreeSet<SanctionId>,
    forgotten: &BTreeSet<PlayerRef>,
) -> Result<(), ApiError> {
    if removed.is_empty() && forgotten.is_empty() {
        return Ok(());
    }
    let mut reset = compaction(tx, network)?;
    let mut detached = BTreeSet::new();
    for &player in forgotten {
        if pairs::partner(tx, network, player)?.is_none() {
            detached.insert(player);
        }
    }
    let count = subject_count(tx, network)?;
    let mut kept = 0;
    let mut dropped = BTreeSet::new();
    for index in 0..count {
        let (subject, mut projection) = indexed(tx, network, index)?;
        let changed = scrub(&mut projection, removed, forgotten, &detached);
        if forgotten.contains(&subject) && projection.restrictions.is_empty() {
            reset.retired = reset
                .retired
                .checked_add(projection.revision)
                .ok_or_else(gap)?;
            tx.delete(CURRENT, &(network, subject), None)?;
            dropped.insert(subject);
            continue;
        }
        if kept != index {
            tx.put(SUBJECTS, &(network, kept), &subject, None)?;
        }
        kept += 1;
        if changed {
            publish(
                tx,
                network,
                subject,
                projection.revision.checked_add(1).ok_or_else(gap)?,
                projection.restrictions,
            )?;
        }
    }

    let last = head(tx, network)?;
    for offset in reset.through..last {
        let key = (network, offset + 1);
        if !dropped.is_empty() {
            tx.delete(JOURNAL, &key, None)?;
        } else if let Some(mut row) = tx.get(JOURNAL, &key)?
            && scrub(&mut row.value.projection, removed, forgotten, &detached)
        {
            tx.put(JOURNAL, &key, &row.value, Some(row.version))?;
        }
    }
    if dropped.is_empty() {
        return Ok(());
    }

    for index in kept..count {
        tx.delete(SUBJECTS, &(network, index), None)?;
    }
    tx.put(SUBJECT_COUNT, &network, &kept, None)?;
    if let Some(mut ranges) = tx.get(RANGE_SUBJECTS, &network)? {
        ranges.value.retain(|p| !dropped.contains(p));
        tx.put(
            RANGE_SUBJECTS,
            &network,
            &ranges.value,
            Some(ranges.version),
        )?;
    }
    // A replayable tombstone would itself retain the forgotten reference.
    // Leave a deliberate gap so even an edge at the previous head has to
    // install a replacement snapshot before resuming incremental delivery.
    reset.through = last.checked_add(1).ok_or_else(gap)?;
    reset.retired = reset.retired.checked_add(1).ok_or_else(gap)?;
    tx.put(COMPACTION, &network, &reset, None)?;
    tx.put(HEAD, &network, &reset.through, None)?;
    tx.append(TOPIC, (network, reset.through))?;
    Ok(())
}
