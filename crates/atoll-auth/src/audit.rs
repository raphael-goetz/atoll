//! Append-only audit records. Only the sequence counter is ever updated.

use atoll_ops::audit::{AuditQuery, AuditRow};
use atoll_store::{ReadTransaction, Table, WriteTransaction, WriteTx};
use atoll_types::{ApiError, Cursor, ErrorCode, Page};

const HEAD: Table<(), u64> = Table::new("auth.audit_head", 1);
const ROWS: Table<u64, AuditRow> = Table::new("auth.audit_rows", 1);

// Bound work even for a sparse filter over a long history.
const SCAN_BUDGET: u64 = 512;

pub(crate) fn append(tx: &mut WriteTx, row: AuditRow) -> Result<(), ApiError> {
    let head = tx.get(HEAD, &())?;
    let sequence = head
        .as_ref()
        .map_or(0, |h| h.value)
        .checked_add(1)
        .ok_or(atoll_store::Error::Exhausted)?;
    tx.put(ROWS, &sequence, &row, Some(0))?;
    tx.put(HEAD, &(), &sequence, Some(head.map_or(0, |h| h.version)))?;
    Ok(())
}

fn matches(row: &AuditRow, q: &AuditQuery) -> bool {
    q.actor.as_ref().is_none_or(|v| v == &row.actor)
        && q.kind.is_none_or(|v| v == row.kind)
        && q.delegation
            .as_ref()
            .is_none_or(|v| Some(v) == row.delegation.as_ref())
        && q.operation.as_ref().is_none_or(|v| v == &row.operation)
        && q.scope.as_ref().is_none_or(|v| v == &row.scope)
        && q.target.as_ref().is_none_or(|v| v == &row.target)
        && q.request_id.is_none_or(|v| v == row.request_id)
        && q.outcome.is_none_or(|v| v == row.outcome)
        && q.from.is_none_or(|v| v <= row.timestamp)
        && q.until.is_none_or(|v| row.timestamp < v)
}

pub(crate) fn query(
    tx: &impl ReadTransaction,
    mut input: AuditQuery,
) -> Result<Page<AuditRow>, ApiError> {
    let limit = usize::from(input.limit.take().unwrap_or(50));
    if !(1..=100).contains(&limit) || input.from.zip(input.until).is_some_and(|(a, b)| a >= b) {
        return Err(ApiError::new(
            ErrorCode::InvalidInput,
            "Invalid audit query bounds",
        ));
    }

    // A continuation is only a position. The caller must enforce audit access
    // and constrain scope on every page. Bind it to the effective filters to
    // catch accidental reuse, and never advance past the current head.
    let cursor = input.cursor.take();
    let filters = serde_json::to_vec(&input)
        .map_err(|_| ApiError::new(ErrorCode::Internal, "Could not encode audit filters"))?;
    let fingerprint = blake3::hash(&filters).to_hex();
    let head = tx.get(HEAD, &())?.map_or(0, |h| h.value);
    let mut next = match cursor {
        None => head,
        Some(cursor) => cursor
            .as_str()
            .split_once('.')
            .filter(|(_, digest)| *digest == fingerprint.as_str())
            .and_then(|(position, _)| position.parse::<u64>().ok())
            .filter(|position| (1..=head).contains(position))
            .ok_or_else(|| ApiError::new(ErrorCode::InvalidInput, "Invalid audit cursor"))?,
    };

    let stop = next.saturating_sub(SCAN_BUDGET);
    let mut items = Vec::with_capacity(limit);
    while next > stop {
        let row = tx
            .get(ROWS, &next)?
            .ok_or_else(|| ApiError::new(ErrorCode::Internal, "Incomplete audit history"))?
            .value;
        if matches(&row, &input) {
            if items.len() == limit {
                break;
            }
            items.push(row);
        }
        next -= 1;
    }
    let next_cursor = (next > 0).then(|| Cursor::new(format!("{next}.{fingerprint}")));
    Ok(Page { items, next_cursor })
}

#[cfg(test)]
mod tests {
    use atoll_ops::{PrincipalKind, audit::Outcome};
    use atoll_store::{Storage, Store};
    use atoll_types::{AccountId, OperationId, Timestamp};

    use super::*;

    fn event(outcome: Outcome) -> AuditRow {
        AuditRow {
            actor: AccountId::generate().to_string(),
            kind: PrincipalKind::Staff,
            delegation: None,
            operation: "account.disable".into(),
            scope: "local".into(),
            target: AccountId::generate().to_string(),
            request_id: OperationId::generate(),
            timestamp: Timestamp::now(),
            outcome,
            metadata: Default::default(),
        }
    }

    #[test]
    fn history_and_domain_state_commit_or_roll_back_together() {
        const STATE: Table<(), bool> = Table::new("test.state", 1);
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let row = event(Outcome::Success);
        let stage = |tx: &mut WriteTx| -> atoll_store::Result<()> {
            tx.put(STATE, &(), &true, Some(0))?;
            append(tx, row.clone())?;
            Ok(())
        };
        let result = store.write::<()>(|tx| {
            stage(tx)?;
            Err(ApiError::new(ErrorCode::Conflict, "Abort").into())
        });
        assert!(result.is_err());
        store
            .read(|tx| {
                assert!(tx.get(STATE, &())?.is_none());
                assert!(tx.get(HEAD, &())?.is_none());
                assert!(tx.get(ROWS, &1)?.is_none());
                Ok(())
            })
            .unwrap();
        store.write(stage).unwrap();
        drop(store);
        Store::open(dir.path())
            .unwrap()
            .read(|tx| {
                assert!(tx.get(STATE, &())?.unwrap().value);
                assert_eq!(query(tx, AuditQuery::default())?.items, vec![row]);
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn filters_and_pagination_are_stable_across_appends() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let first = event(Outcome::Denied);
        let last = event(Outcome::Denied);
        store
            .write(|tx| {
                append(tx, first.clone())?;
                append(tx, event(Outcome::Success))?;
                append(tx, last.clone())?;
                Ok(())
            })
            .unwrap();
        let read = |q| store.read(|tx| Ok(query(tx, q)?)).map_err(ApiError::from);
        let mut filter = AuditQuery {
            outcome: Some(Outcome::Denied),
            from: Some(first.timestamp),
            limit: Some(1),
            ..Default::default()
        };
        let page = read(filter.clone()).unwrap();
        assert_eq!(page.items, vec![last]);
        filter.cursor = page.next_cursor;
        assert!(filter.cursor.is_some());
        store
            .write(|tx| Ok(append(tx, event(Outcome::Denied))?))
            .unwrap();
        let tail = read(filter.clone()).unwrap();
        assert_eq!(tail.items, vec![first]);
        assert!(tail.next_cursor.is_none());
        filter.scope = Some("other".into());
        assert_eq!(read(filter).unwrap_err().code, ErrorCode::InvalidInput);
        for invalid in [
            AuditQuery {
                limit: Some(0),
                ..Default::default()
            },
            AuditQuery {
                limit: Some(101),
                ..Default::default()
            },
            AuditQuery {
                cursor: Some(Cursor::new("invalid")),
                ..Default::default()
            },
        ] {
            assert_eq!(read(invalid).unwrap_err().code, ErrorCode::InvalidInput);
        }
    }
}
