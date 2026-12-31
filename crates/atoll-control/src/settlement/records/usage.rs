//! What a part has saved, one row per state. The rows change together with
//! the records, so an update never has to walk through them.

use atoll_part::Key;

use super::{
    Address, Deserialize, Error, Group, NetworkId, ReadTransaction, Result, Serialize, State,
    Table, WriteTransaction, WriteTx,
};

type Row = ((NetworkId, String), String);
pub(super) const USAGE: Table<Row, Usage> = Table::new("parts.record_usage", 1);

/// All records of a state have the same form. It ends with the last of them.
#[derive(Serialize, Deserialize)]
pub(super) struct Usage {
    schema: u32,
    columns: Vec<Key>,
    records: u64,
}

fn row((network, part, state): &Group) -> Row {
    ((*network, part.clone()), state.clone())
}

impl State {
    fn reads(&self, saved: &Usage) -> bool {
        saved.schema == self.schema && saved.columns == self.columns
    }

    /// The version of the saved records, if this declaration cannot read
    /// them. An update has to be refused as long as there are any.
    pub fn outdated(&self, tx: &impl ReadTransaction) -> Result<Option<u32>> {
        let saved = tx.get(USAGE, &row(&self.group))?.map(|row| row.value);
        Ok(saved
            .filter(|saved| !self.reads(saved))
            .map(|saved| saved.schema))
    }

    /// Never save a second form beside the first. Nothing could read both.
    pub(super) fn claim(&self, tx: &mut WriteTx) -> Result<()> {
        let key = row(&self.group);
        if let Some(row) = tx.get(USAGE, &key)? {
            return if self.reads(&row.value) {
                Ok(())
            } else {
                Err(super::outdated())
            };
        }
        let usage = Usage {
            schema: self.schema,
            columns: self.columns.clone(),
            records: 0,
        };
        tx.put(USAGE, &key, &usage, Some(0))?;
        Ok(())
    }
}

/// One record of this state appeared.
pub(super) fn add(tx: &mut WriteTx, (group, _): &Address) -> Result<()> {
    let key = row(group);
    let mut usage = tx
        .get(USAGE, &key)?
        .ok_or(Error::Corrupt("missing part record form"))?
        .value;
    usage.records = usage.records.checked_add(1).ok_or(Error::Exhausted)?;
    tx.put(USAGE, &key, &usage, None)?;
    Ok(())
}

/// One record is gone. A wrong count must never stop an erasure.
pub(super) fn remove(tx: &mut WriteTx, (group, _): &Address) -> Result<()> {
    let key = row(group);
    let Some(row) = tx.get(USAGE, &key)? else {
        return Ok(());
    };
    let mut usage = row.value;
    usage.records = usage.records.saturating_sub(1);
    if usage.records == 0 {
        tx.delete(USAGE, &key, None)?;
    } else {
        tx.put(USAGE, &key, &usage, None)?;
    }
    Ok(())
}
