//! Records owned by a network part. A guest receives a snapshot and opaque
//! handles only. Every write and its secondary indexes share the settlement
//! writer, including erasure, expiry and the last version of an absent key.
//!
//! What a player took up for one day or one week is over at its end. From
//! then on its records read as absent, and the next change starts anew.

mod index;
mod key;
mod privacy;
mod tally;
#[cfg(test)]
mod tests;
mod usage;

use std::{collections::BTreeSet, ops::ControlFlow, time::Duration};

use atoll_part::{Contribution, Definition, Key, KeyKind, Kind, Pace};
use atoll_store::{BlobId, Error, ReadTransaction, Result, Table, WriteTransaction, WriteTx};
use atoll_types::{ApiError, ErrorCode, NetworkId, Timestamp, players::PlayerRef};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::Pins;
use crate::calendar::{Calendar, Period};
use index::{Index, Subject, VERSIONS, replace};
pub use index::{enrolled, enrolments, retained_releases};
pub use privacy::{TABLES, discover, erase, expired, export, retain};
pub use tally::Tally;
pub use usage::{full, saved};

type Group = (NetworkId, String, String);
type Address = (Group, String);
const RECORDS: Table<Address, Saved> = Table::new("parts.records", 1);
// One fence for each proper prefix, including the empty prefix. A page
// recheck is one lookup even when a new key precedes every returned row.
const PREFIXES: Table<BlobId, ()> = Table::new("parts.prefixes", 1);
const MAX_RECORD_BYTES: usize = 64 * 1024;
// The guest receives JSON strings inside its delivery. Leave space for
// escaping, handles and the pinned definitions in the 1 MiB call budget.
const MAX_PAGE_BYTES: usize = 256 * 1024;

#[derive(Serialize, Deserialize)]
struct Saved {
    version: u64,
    schema: u32,
    key: Value,
    value: Value,
    changed_at: Timestamp,
    owner: Option<PlayerRef>,
    pins: Option<Pins>,
    /// The day or the week in which the player took the entry up.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    period: Option<Period>,
}

/// One checked state declaration, scoped to its actual provider and network.
#[derive(Clone, Debug)]
pub struct State {
    group: Group,
    columns: Vec<Key>,
    schema: u32,
    players: Vec<String>,
    retention: Duration,
    pace: Pace,
    keeps: Option<(String, Value)>,
}

/// Exact snapshot, including a version for a missing record.
#[derive(Clone, Debug)]
pub struct Row {
    address: Address,
    id: BlobId,
    /// Complete resolved key, in the form named by the part.
    pub key: Value,
    /// The JSON value, or absence. JSON null is a value.
    pub value: Option<Value>,
    /// Zero only before the very first write to this key.
    pub version: u64,
    /// Shared across records of this player and entry. Empty if ambiguous.
    pub enrolment: String,
    /// The original published graph for an existing record about a player and
    /// an entry.
    pub pins: Option<Pins>,
    term: Option<Term>,
}

/// The day or the week that a stored record belongs to.
#[derive(Clone, Debug)]
struct Term {
    network: NetworkId,
    period: Period,
    /// It was over at the time of reading, so the row looks like an absent
    /// record.
    over: bool,
    /// The day no longer counts, because something is still to be collected.
    kept: bool,
}

impl Row {
    /// An account owner, independent of the delivery's ephemeral handle.
    pub fn identity(&self) -> String {
        self.id.to_string()
    }

    /// Check even an absent record or a record read only to evaluate a fact.
    pub fn recheck(&self, tx: &impl ReadTransaction) -> Result<()> {
        check(
            self.version,
            tx.get(VERSIONS, &self.id)?.map_or(0, |v| v.version),
        )?;
        // Midnight can come between a look at the record and the answer.
        // Whoever reads it again sees that the day is over.
        if let Some(term) = self.term.as_ref().filter(|term| !term.over && !term.kept)
            && Calendar::read(tx, term.network)?.now() >= term.period.ends
        {
            return Err(Error::Conflict {
                expected: self.version,
                actual: self.version,
            });
        }
        Ok(())
    }

    fn over(&self) -> bool {
        self.term.as_ref().is_some_and(|term| term.over)
    }
}

/// One bounded, ordered page. A changed prefix invalidates its cursor.
#[derive(Clone, Debug)]
pub struct Page {
    prefix: BlobId,
    version: u64,
    /// Live records in declaration order.
    pub rows: Vec<Row>,
    /// Pass back to continue on the same prefix at the same version.
    pub next_cursor: Option<String>,
}

impl Page {
    /// The selected prefix and its version, without any record key.
    pub fn observed(&self) -> (String, u64) {
        (self.prefix.to_string(), self.version)
    }

    /// Reject changes to values or membership, including an empty page.
    pub fn recheck(&self, tx: &impl ReadTransaction) -> Result<()> {
        check(
            self.version,
            tx.get(PREFIXES, &self.prefix)?.map_or(0, |v| v.version),
        )
    }
}

fn check(expected: u64, actual: u64) -> Result<()> {
    if expected != actual {
        return Err(Error::Conflict { expected, actual });
    }
    Ok(())
}

fn invalid(message: &'static str) -> Error {
    ApiError::new(ErrorCode::InvalidInput, message).into()
}

fn outdated() -> Error {
    crate::conflict("The saved records of this part have another version").into()
}

fn digest(value: &impl Serialize) -> Result<BlobId> {
    Ok(BlobId::digest(&serde_json::to_vec(value)?))
}

impl State {
    /// Bind a checked declaration to its local state schema.
    pub fn new(
        network: NetworkId,
        part: &str,
        item: &Contribution,
        definition: &Definition,
    ) -> Result<Self> {
        let Kind::State {
            key,
            retention_days,
        } = &item.kind
        else {
            return Err(invalid("Choose a record declared by this part"));
        };
        if *retention_days == 0 || key.len() > 8 || definition.version == 0 {
            return Err(invalid(
                "Check the record key, version and retention period",
            ));
        }
        Ok(Self {
            group: (network, part.to_owned(), item.id.clone()),
            columns: key.clone(),
            schema: definition.version,
            players: definition.players.clone(),
            retention: Duration::from_secs(u64::from(*retention_days) * 86_400),
            pace: Pace::Once,
            keeps: None,
        })
    }

    /// How often the entry of the next new record starts over. A record that
    /// exists keeps the day or the week in which it began.
    pub fn paced(mut self, pace: Pace) -> Self {
        self.pace = pace;
        self
    }

    /// A record stays after its day or week while this field has this value.
    /// So does everything else that the player keeps about the same entry.
    pub fn kept_while(mut self, field: String, equals: Value) -> Self {
        self.keeps = Some((field, equals));
        self
    }

    /// Qualified name of the declaration.
    pub fn id(&self) -> &str {
        &self.group.2
    }

    /// Resolve an exact, typed key, including an empty network key.
    pub fn get(&self, tx: &impl ReadTransaction, key: &Value) -> Result<Row> {
        let address = (self.group.clone(), self.encode(key, false)?);
        if let Some(record) = tx.get(RECORDS, &address)? {
            return self.snapshot(tx, address, record.value);
        }
        let id = digest(&address)?;
        let version = tx.get(VERSIONS, &id)?.map_or(0, |v| v.version);
        Ok(Row {
            address,
            id,
            key: key.clone(),
            value: None,
            version,
            enrolment: self.enrolment(key, None)?,
            pins: None,
            term: None,
        })
    }

    fn snapshot(&self, tx: &impl ReadTransaction, address: Address, saved: Saved) -> Result<Row> {
        if saved.schema != self.schema || self.encode(&saved.key, false)? != address.1 {
            return Err(outdated());
        }
        let term = self.term(tx, &saved)?;
        let over = term.as_ref().is_some_and(|term| term.over);
        let period = saved.period.filter(|_| !over);
        Ok(Row {
            id: digest(&address)?,
            address,
            enrolment: self.enrolment(&saved.key, period.as_ref())?,
            key: saved.key,
            value: Some(saved.value).filter(|_| !over),
            version: saved.version,
            pins: saved.pins.filter(|_| !over && self.personal()),
            term,
        })
    }

    fn term(&self, tx: &impl ReadTransaction, saved: &Saved) -> Result<Option<Term>> {
        let Some(period) = saved.period.clone() else {
            return Ok(None);
        };
        let network = self.group.0;
        let ended = Calendar::read(tx, network)?.now() >= period.ends;
        let kept = ended
            && match (&self.keeps, saved.owner, &saved.pins) {
                (Some((field, equals)), ..) => saved.value.pointer(field) == Some(equals),
                (None, Some(owner), Some(pins)) => {
                    index::kept(tx, (network, owner), pins.root.id, &period)?
                }
                _ => false,
            };
        Ok(Some(Term {
            network,
            period,
            over: ended && !kept,
            kept,
        }))
    }

    /// Read one page under a proper prefix of the declared columns, which can
    /// span several entries. Continuations keep that scope without putting
    /// player keys in the cursor.
    /// Leave out what belongs to an earlier day or week.
    pub fn page(
        &self,
        tx: &impl ReadTransaction,
        prefix: &Value,
        limit: u16,
        cursor: Option<&str>,
    ) -> Result<Page> {
        if !(1..=256).contains(&limit) {
            return Err(invalid("Choose a page of 1 to 256 records"));
        }
        let start = self.encode(prefix, true)?;
        let scope = digest(&(&self.group, &start))?;
        let version = tx.get(PREFIXES, &scope)?.map_or(0, |v| v.version);
        let token = |id: BlobId| -> Result<String> {
            Ok(format!("{id}.{}", digest(&(scope, version, limit, id))?))
        };
        let from = if let Some(cursor) = cursor {
            let stale = || crate::conflict("The record page changed. Start again");
            let id = cursor
                .split_once('.')
                .and_then(|(id, _)| id.parse().ok())
                .ok_or_else(stale)?;
            if token(id)? != cursor {
                return Err(stale().into());
            }
            tx.get(VERSIONS, &id)?
                .and_then(|row| row.value?.address)
                .filter(|(group, key)| group == &self.group && key.starts_with(&start))
                .ok_or_else(stale)?
                .1
        } else {
            start.clone()
        };

        let mut page = Page {
            prefix: scope,
            version,
            rows: Vec::new(),
            next_cursor: None,
        };
        let mut bytes = 0;
        let mut last = None;
        tx.visit_group_from(RECORDS, &self.group, Some(&from), |key, record| {
            if !key.starts_with(&start) {
                return Ok(ControlFlow::Break(()));
            }
            if cursor.is_some() && key == from {
                return Ok(ControlFlow::Continue(()));
            }
            bytes += serde_json::to_vec(&record.value)?.len();
            if page.rows.len() == usize::from(limit) || bytes > MAX_PAGE_BYTES {
                let last = last.ok_or(Error::Corrupt("oversized part record"))?;
                page.next_cursor = Some(token(last)?);
                return Ok(ControlFlow::Break(()));
            }
            let row = self.snapshot(tx, (self.group.clone(), key), record.value)?;
            last = Some(row.id);
            if !row.over() {
                page.rows.push(row);
            }
            Ok(ControlFlow::Continue(()))
        })?;
        Ok(page)
    }

    /// Apply a schema-checked proposal. The host checks guest handles, every
    /// expected version and the complete read set before the first change.
    /// Propagate all errors to roll back the enclosing transaction.
    pub fn change(
        &self,
        tx: &mut WriteTx,
        row: &Row,
        value: Option<Value>,
        pins: Option<&Pins>,
        now: Timestamp,
    ) -> Result<()> {
        if row.address.0 != self.group || self.encode(&row.key, false)? != row.address.1 {
            return Err(invalid("Change only a record supplied to this part"));
        }
        row.recheck(tx)?;
        let mut subjects = self.key_players(&row.key)?;
        let saved = if let Some(value) = value {
            if serde_json::to_vec(&value)?.len() > MAX_RECORD_BYTES {
                return Err(invalid("Keep a record within 64 KiB"));
            }
            self.add_players(&value, &mut subjects)?;
            self.check_marks(&row.key, &value, &subjects)?;
            self.claim(tx)?;
            let owner = self.owner(&row.key)?;
            let pins = self.pins(row, pins)?;
            let period = match (&row.term, owner, &pins) {
                (Some(term), ..) if !term.over => Some(term.period.clone()),
                (_, Some(owner), Some(pins)) if row.value.is_none() => {
                    self.period(tx, (self.group.0, owner), pins)?
                }
                // A stock or a count of the entry itself starts over with it.
                (_, None, _) if row.value.is_none() && self.alone() => {
                    Calendar::read(tx, self.group.0)?.period(self.pace)?
                }
                _ => None,
            };
            Some(Saved {
                version: 0, // Assigned by the durable version index below.
                schema: self.schema,
                key: row.key.clone(),
                value,
                changed_at: now,
                owner,
                pins,
                period,
            })
        } else {
            if row.value.is_none() {
                return Err(invalid("Choose an existing record to delete"));
            }
            None
        };
        let index = Index {
            network: self.group.0,
            address: saved.as_ref().map(|_| row.address.clone()),
            subjects,
            expires: now
                .checked_add(self.retention)
                .ok_or_else(|| invalid("Choose a shorter retention period for this record"))?,
        };
        let (pins, paced, value) = match &saved {
            Some(saved) => (&saved.pins, saved.period.is_some(), Some(&saved.value)),
            None => (&row.pins, row.term.is_some(), None),
        };
        let mut keep = None;
        if let (Some((field, equals)), true, Some(pins)) = (&self.keeps, paced, pins)
            && let Some(owner) = self.owner(&row.key)?
        {
            let kept = value.and_then(|value| value.pointer(field)) == Some(equals);
            keep = Some(((self.group.0, owner), pins.root.id, kept));
        }
        replace(tx, row.id, row.version, Some(index), saved, row.over())?;
        if let Some((subject, root, kept)) = keep {
            index::keep(tx, subject, root, kept)?;
        }
        Ok(())
    }

    /// All records of a player about one entry share one day or week. The
    /// first of them sets it.
    fn period(&self, tx: &WriteTx, subject: Subject, pins: &Pins) -> Result<Option<Period>> {
        let calendar = Calendar::read(tx, subject.0)?;
        Ok(
            match index::running(tx, subject, pins.root.id, &calendar)? {
                Some(period) => period,
                None => calendar.period(self.pace)?,
            },
        )
    }
}

fn touch_prefixes(tx: &mut WriteTx, (group, key): &Address) -> Result<()> {
    let mut offset = 0;
    for column in key.split_inclusive('!') {
        tx.put(PREFIXES, &digest(&(group, &key[..offset]))?, &(), None)?;
        offset += column.len();
    }
    Ok(())
}
