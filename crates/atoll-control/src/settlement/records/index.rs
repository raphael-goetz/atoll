//! The version index is also the indirection used by opaque cursors.
//! It keeps the store's monotone revision even when erasure removes all data.

use std::collections::BTreeMap;

use atoll_types::{ContentId, ReleaseId};

use super::{
    Address, ApiError, BTreeSet, BlobId, Calendar, Deserialize, Error, ErrorCode, NetworkId,
    Period, Pins, PlayerRef, RECORDS, ReadTransaction, Result, Saved, Serialize, Table, Timestamp,
    WriteTransaction, WriteTx, check, digest, touch_prefixes, usage,
};

pub(super) type Subject = (NetworkId, PlayerRef);
pub(super) const VERSIONS: Table<BlobId, Option<Index>> = Table::new("parts.record_versions", 1);
pub(super) const SUBJECTS: Table<(Subject, BlobId), ()> = Table::new("parts.record_players", 1);
pub(super) const DUE: Table<((), (String, BlobId)), ()> = Table::new("parts.record_expiry", 1);
pub(super) const ENROLMENTS: Table<Subject, BTreeMap<ContentId, Enrolment>> =
    Table::new("parts.enrolments", 1);
// Collection runs under the common writer. Count references on insertion
// and removal so the collector never decodes live record payloads there.
pub(super) const RELEASES: Table<(NetworkId, ReleaseId), u64> =
    Table::new("parts.record_releases", 1);

#[derive(Serialize, Deserialize)]
pub(super) struct Index {
    pub network: NetworkId,
    // After ordinary deletion keep only enough metadata to honour a later
    // erasure of the record account. Privacy cleanup clears the index value.
    pub address: Option<Address>,
    pub subjects: BTreeSet<PlayerRef>,
    pub expires: Timestamp,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Enrolment {
    pins: Pins,
    records: u64,
    // The end of the outbox when the player took this entry up. Rows of an
    // earlier version count from the beginning.
    #[serde(default)]
    since: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    period: Option<Period>,
    // The end of the period does not count while this is set.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    kept: bool,
}

impl Enrolment {
    /// Compare with the end only, never with the name of today. A clock that
    /// is a few seconds behind must not end anything, and one that goes back
    /// must not start a day twice.
    fn runs(&self, now: Timestamp) -> bool {
        self.kept || self.period.as_ref().is_none_or(|period| now < period.ends)
    }
}

fn current(tx: &impl ReadTransaction, subject: Subject) -> Result<BTreeMap<ContentId, Enrolment>> {
    let entries = tx.get(ENROLMENTS, &subject)?;
    let mut entries = entries.map(|row| row.value).unwrap_or_default();
    if entries.values().any(|entry| entry.period.is_some()) {
        let now = Calendar::read(tx, subject.0)?.now();
        entries.retain(|_, entry| entry.runs(now));
    }
    Ok(entries)
}

/// All entries to consider for a player's round. There is one pin per
/// enrolment even when several records track it, bounded on creation. What
/// belongs to an earlier day or week is over.
pub fn enrolments(
    tx: &impl ReadTransaction,
    network: NetworkId,
    player: PlayerRef,
) -> Result<Vec<Pins>> {
    let entries = current(tx, (network, player))?;
    Ok(entries.into_values().map(|entry| entry.pins).collect())
}

/// The entries that the player had taken up before an event. It can arrive
/// late, and a round of yesterday must not count for an entry of today.
pub fn enrolled(
    tx: &impl ReadTransaction,
    network: NetworkId,
    player: PlayerRef,
    event: u64,
) -> Result<Vec<Pins>> {
    let entries = current(tx, (network, player))?;
    Ok(entries
        .into_values()
        .filter(|entry| entry.since < event)
        .map(|entry| entry.pins)
        .collect())
}

/// The period of an entry that the player has taken up and that is not over.
pub(super) fn running(
    tx: &impl ReadTransaction,
    subject: Subject,
    root: ContentId,
    calendar: &Calendar,
) -> Result<Option<Option<Period>>> {
    let entries = tx.get(ENROLMENTS, &subject)?;
    let entry = entries.and_then(|mut row| row.value.remove(&root));
    let entry = entry.filter(|entry| entry.runs(calendar.now()));
    Ok(entry.map(|entry| entry.period))
}

/// Whether an entry stays with the player although this period is over.
pub(super) fn kept(
    tx: &impl ReadTransaction,
    subject: Subject,
    root: ContentId,
    period: &Period,
) -> Result<bool> {
    let entries = tx.get(ENROLMENTS, &subject)?;
    let entry = entries.and_then(|mut row| row.value.remove(&root));
    Ok(entry.is_some_and(|entry| entry.kept && entry.period.as_ref() == Some(period)))
}

/// Remember whether something is still to be collected.
pub(super) fn keep(tx: &mut WriteTx, subject: Subject, root: ContentId, kept: bool) -> Result<()> {
    let entries = tx.get(ENROLMENTS, &subject)?;
    let mut entries = entries.map(|row| row.value).unwrap_or_default();
    let Some(entry) = entries.get_mut(&root).filter(|entry| entry.kept != kept) else {
        return Ok(());
    };
    entry.kept = kept;
    tx.put(ENROLMENTS, &subject, &entries, None)?;
    Ok(())
}

/// Include the graph of every record about a player and an entry, also of
/// disabled parts, in the same snapshot used for release collection.
pub fn retained_releases(
    tx: &impl ReadTransaction,
    network: NetworkId,
) -> Result<BTreeSet<ReleaseId>> {
    let mut releases = BTreeSet::new();
    tx.visit_group(RELEASES, &network, |release, _| {
        releases.insert(release);
        Ok(())
    })?;
    Ok(releases)
}

pub(super) fn deadline(at: Timestamp) -> String {
    // Preserve nanoseconds even when the RFC 3339 fraction has fewer digits.
    let nanos = (at.into_jiff().as_nanosecond() ^ i128::MIN) as u128;
    format!("{nanos:032x}")
}

fn enrol(tx: &mut WriteTx, network: NetworkId, row: &Saved, adding: bool) -> Result<()> {
    let Some(pins) = row.pins.as_ref() else {
        return Ok(());
    };
    let key = (network, pins.release);
    let references = tx.get(RELEASES, &key)?.map_or(0, |row| row.value);
    let count = if adding {
        if references == 0 {
            // Collection may have committed between preparing this delivery
            // and acquiring the first durable reference to its graph.
            atoll_kraken::retention::require_retained(tx, network, pins.release)?;
        }
        references.checked_add(1).ok_or(Error::Exhausted)?
    } else {
        references
            .checked_sub(1)
            .ok_or(Error::Corrupt("missing part release pin"))?
    };
    if count == 0 {
        tx.delete(RELEASES, &key, None)?;
    } else {
        tx.put(RELEASES, &key, &count, None)?;
    }

    let Some(owner) = row.owner else {
        return Ok(());
    };
    let subject = (network, owner);
    let mut entries = tx
        .get(ENROLMENTS, &subject)?
        .map(|e| e.value)
        .unwrap_or_default();
    if adding {
        let since = tx.outbox_tail()?;
        if entries.values().any(|entry| entry.period.is_some()) {
            // What is over makes room, and for the next day of the same entry.
            let now = Calendar::read(tx, network)?.now();
            entries.retain(|_, entry| entry.runs(now));
        }
        let enrolment = entries.entry(pins.root.id).or_insert_with(|| Enrolment {
            pins: pins.clone(),
            records: 0,
            since,
            period: row.period.clone(),
            kept: false,
        });
        if &enrolment.pins != pins || enrolment.period != row.period {
            return Err(crate::conflict("Keep the original release for this enrolment").into());
        }
        enrolment.records = enrolment.records.checked_add(1).ok_or(Error::Exhausted)?;
        // A single round fans out to at most one page of enrolments. Never
        // accept a record if that would silently skip somebody's progress.
        if entries.len() > 256 {
            return Err(ApiError::new(
                ErrorCode::RateLimited,
                "A player can have up to 256 enrolments",
            )
            .into());
        }
    } else {
        let enrolment = entries
            .get_mut(&pins.root.id)
            .filter(|entry| entry.period == row.period);
        let Some(enrolment) = enrolment else {
            // The day is over, and its place can already belong to the next.
            return match row.period {
                Some(_) => Ok(()),
                None => Err(Error::Corrupt("missing part enrolment")),
            };
        };
        enrolment.records = enrolment
            .records
            .checked_sub(1)
            .ok_or(Error::Corrupt("missing part enrolment record"))?;
        if enrolment.records == 0 {
            entries.remove(&pins.root.id);
        }
    }
    if entries.is_empty() {
        tx.delete(ENROLMENTS, &subject, None)?;
    } else {
        tx.put(ENROLMENTS, &subject, &entries, None)?;
    }
    Ok(())
}

pub(super) fn replace(
    tx: &mut WriteTx,
    id: BlobId,
    expected: u64,
    next: Option<Index>,
    mut saved: Option<Saved>,
    // The record belongs to a day or a week that is over.
    over: bool,
) -> Result<()> {
    let previous = tx.get(VERSIONS, &id)?;
    check(expected, previous.as_ref().map_or(0, |row| row.version))?;
    let old = previous.and_then(|row| row.value);
    let address = next.as_ref().and_then(|index| index.address.as_ref());
    let mut before = None;
    let mut enrolled = false;
    if let Some(old) = &old {
        for &player in &old.subjects {
            tx.delete(SUBJECTS, &((old.network, player), id), None)?;
        }
        tx.delete(DUE, &((), (deadline(old.expires), id)), None)?;
        if let Some(key) = &old.address {
            let previous = tx
                .get(RECORDS, key)?
                .ok_or(Error::Corrupt("missing part record"))?;
            if address == Some(key) {
                if over || saved.as_ref().is_some_and(|s| s.pins.is_none()) {
                    // An earlier build saved a version with the records for
                    // everybody. Such a record gives it up here.
                    enrol(tx, old.network, &previous.value, false)?;
                } else if saved.as_ref().is_none_or(|s| {
                    s.pins != previous.value.pins
                        || s.owner != previous.value.owner
                        || s.period != previous.value.period
                }) {
                    return Err(crate::conflict(
                        "Keep the original owner and release for this record",
                    )
                    .into());
                }
                enrolled = !over;
                before = Some(previous.value);
            } else {
                enrol(tx, old.network, &previous.value, false)?;
                usage::count(tx, key, Some(&previous.value), None)?;
                tx.delete(RECORDS, key, Some(previous.version))?;
                touch_prefixes(tx, key)?;
            }
        }
    }
    let version = tx.put(VERSIONS, &id, &next, Some(expected))?;
    if let Some(index) = &next {
        for &player in &index.subjects {
            tx.put(SUBJECTS, &((index.network, player), id), &(), Some(0))?;
        }
        tx.put(DUE, &((), (deadline(index.expires), id)), &(), Some(0))?;
        if let Some(key) = address {
            let value = saved
                .as_mut()
                .ok_or(Error::Corrupt("missing part proposal"))?;
            if digest(key)? != id {
                return Err(Error::Corrupt("wrong part record key"));
            }
            if !enrolled {
                enrol(tx, index.network, value, true)?;
            }
            usage::count(tx, key, before.as_ref(), Some(value))?;
            value.version = version;
            tx.put(RECORDS, key, value, None)?;
            touch_prefixes(tx, key)?;
        }
    }
    Ok(())
}
