//! What a part has saved, one row per state. The rows change together with
//! the records, so an update never has to walk through them.

use atoll_part::Key;

use super::{
    Address, ApiError, Deserialize, Error, ErrorCode, Group, MAX_RECORD_BYTES, NetworkId,
    ReadTransaction, Result, Saved, Serialize, State, Table, WriteTransaction, WriteTx,
};

type Row = ((NetworkId, String), String);
pub(super) const USAGE: Table<Row, Usage> = Table::new("parts.record_usage", 1);

// The most that one part keeps in one network. A hundred records of 400
// bytes for each of 100,000 players are not more than this.
pub(super) const MAX_RECORDS: u64 = 10_000_000;
pub(super) const MAX_BYTES: u64 = 4 << 30;

/// All records of a state have the same form. It ends with the last of them.
#[derive(Serialize, Deserialize)]
pub(super) struct Usage {
    pub(super) schema: u32,
    pub(super) columns: Vec<Key>,
    pub(super) records: u64,
    /// Keys and values as they are saved, without the indexes.
    pub(super) bytes: u64,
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
            bytes: 0,
        };
        tx.put(USAGE, &key, &usage, Some(0))?;
        Ok(())
    }
}

// Records and bytes of one part, over all of its states.
fn total(tx: &impl ReadTransaction, part: &(NetworkId, String)) -> Result<(u64, u64)> {
    let mut sum = (0_u64, 0_u64);
    tx.visit_group(USAGE, part, |_, row| {
        sum.0 = sum.0.saturating_add(row.value.records);
        sum.1 = sum.1.saturating_add(row.value.bytes);
        Ok(())
    })?;
    Ok(sum)
}

/// How many records this part has in this network.
pub fn saved(tx: &impl ReadTransaction, network: NetworkId, part: &str) -> Result<u64> {
    Ok(total(tx, &(network, part.to_owned()))?.0)
}

/// Whether this part has no room for another record in this network.
pub fn full(tx: &impl ReadTransaction, network: NetworkId, part: &str) -> Result<bool> {
    let (records, bytes) = total(tx, &(network, part.to_owned()))?;
    Ok(records >= MAX_RECORDS || bytes.saturating_add(MAX_RECORD_BYTES as u64) > MAX_BYTES)
}

/// One record appears, changes or goes. Only growth can meet the limit. A
/// wrong count must never stop an erasure.
pub(super) fn count(
    tx: &mut WriteTx,
    key: &Address,
    before: Option<&Saved>,
    after: Option<&Saved>,
) -> Result<()> {
    let size = |saved: Option<&Saved>| -> Result<u64> {
        let Some(saved) = saved else { return Ok(0) };
        Ok((key.1.len() + serde_json::to_vec(&saved.value)?.len()) as u64)
    };
    let (old, new) = (size(before)?, size(after)?);
    let row = row(&key.0);
    let Some(mut usage) = tx.get(USAGE, &row)?.map(|row| row.value) else {
        return match after {
            Some(_) => Err(Error::Corrupt("missing part record form")),
            None => Ok(()),
        };
    };
    usage.records = usage.records.saturating_sub(before.is_some().into());
    usage.records = usage.records.saturating_add(after.is_some().into());
    usage.bytes = usage.bytes.saturating_sub(old).saturating_add(new);
    if usage.records == 0 {
        tx.delete(USAGE, &row, None)?;
        return Ok(());
    }
    tx.put(USAGE, &row, &usage, None)?;
    if new > old {
        let (records, bytes) = total(tx, &row.0)?;
        if records > MAX_RECORDS || bytes > MAX_BYTES {
            // The error ends the transaction, and with it this count.
            return Err(ApiError::new(
                ErrorCode::Unavailable,
                "This part has saved 10 million records or 4 GiB in this network and cannot add more",
            )
            .into());
        }
    }
    Ok(())
}
