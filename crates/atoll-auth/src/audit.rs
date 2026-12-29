//! Append-only audit records with explicit, irreversible retention pruning.

use std::ops::ControlFlow;

use atoll_ops::{
    PrincipalKind,
    audit::{AuditQuery, AuditRow, Outcome},
};
use atoll_store::{
    ReadTransaction, Table, WriteTransaction, WriteTx,
    insights::{self, Fact},
};
use atoll_types::{
    AccountId, ApiError, Cursor, ErrorCode, Mode, NetworkId, Page, Risk, players::PlayerRef,
};

const HEAD: Table<(), u64> = Table::new("auth.audit_head", 1);
pub(crate) const ROWS: Table<u64, AuditRow> = Table::new("auth.audit_rows", 1);
// A hold can keep one old row while newer rows expire. Track those holes
// without retaining their payloads. Collapse contiguous holes into one counter
// so the cost of a normal scan stays bounded by the retained history.
const PRUNED_THROUGH: Table<(), u64> = Table::new("auth.audit_pruned_through", 1);
const PRUNED: Table<u64, ()> = Table::new("auth.audit_pruned", 1);

// Sequences of committed changes, newest first. Rows before the first indexed
// one are still found, by the same bounded scan as every other filter.
const CHANGES: Table<((), String), u64> = Table::new("auth.audit_changes", 1);
const CHANGES_FROM: Table<(), u64> = Table::new("auth.audit_changes_from", 1);

/// Events that nobody decided about: running nodes and the scheduler commit
/// them, and the proxy reports what players do. A name that is missing here is
/// shown as a change, so somebody notices it.
const ROUTINE: &[&str] = &[
    "group.reconcile",
    "group.rollout.advance",
    // The operation that started the job has its own row.
    "job.publish",
    "node.access",
    "node.heartbeat",
    "node.live",
    "node.report",
    "node.results",
    // How an observation ended. Its start is on record as a change.
    "observe.cancelled",
    "observe.interrupted",
    "observe.restored",
    "observe.unrestored",
    "player.activity",
    "player.disconnect",
    "player.linked_session",
    "player.login",
    "player.presence",
    "player.profile",
    "player.scene.arrival",
    // What players do among themselves, such as a friend request.
    "player.social",
    "player.social_peer",
    "player.transfer",
    "privacy.retention.enforce",
];

// Bound work even for a sparse filter over a long history.
const SCAN_BUDGET: u64 = 512;

/// What a row says in place of a player. Rows stay when a player is erased.
pub(crate) const PLAYER: &str = "player";

pub(crate) fn append(tx: &mut WriteTx, mut row: AuditRow) -> Result<(), ApiError> {
    // Apply the same rule to committed player requests, rejected calls and
    // reads. A network-scoped player reference must remain erasable.
    // The actor of a menu click names a network, not a person, so it stays.
    let menu = row.actor.split_once(':');
    let menu = menu.is_some_and(|(name, network)| {
        name == crate::players::menus::ACTOR && network.parse::<NetworkId>().is_ok()
    });
    if row.kind == PrincipalKind::Local && !menu && row.actor.parse::<AccountId>().is_err() {
        row.delegation = None;
        row.actor = if row.actor.starts_with(PlayerRef::PREFIX) {
            PLAYER.into()
        } else {
            "local".into()
        };
    }
    if row.target.starts_with(PlayerRef::PREFIX) {
        row.target = PLAYER.into();
    }
    let head = tx.get(HEAD, &())?;
    let sequence = head
        .as_ref()
        .map_or(0, |h| h.value)
        .checked_add(1)
        .ok_or(atoll_store::Error::Exhausted)?;
    tx.put(ROWS, &sequence, &row, Some(0))?;
    tx.put(HEAD, &(), &sequence, Some(head.map_or(0, |h| h.version)))?;
    if tx.get(CHANGES_FROM, &())?.is_none() {
        tx.put(CHANGES_FROM, &(), &sequence, Some(0))?;
    }
    if committed(&row) {
        tx.put(CHANGES, &change_key(sequence), &sequence, Some(0))?;
    }
    if let Some((network, id, fact)) = projection(&row) {
        insights::record(tx, network, id, row.timestamp, fact)?;
    }
    Ok(())
}

// Only a delivery that exhausted all retries is a failure. The registry also
// audits successful previews from agent surfaces, which change nothing. Use
// the server's plan ID for commits: callers can reuse a request ID across
// accounts. Webhook failures have their own worker-issued request IDs.
fn projection(row: &AuditRow) -> Option<(NetworkId, [u8; 16], Fact)> {
    let (id, fact) = match (row.operation.as_str(), row.outcome) {
        ("webhook.delivery.failed", Outcome::Failed) => {
            (row.request_id.into_ulid(), Fact::DeliveryFailure)
        }
        ("chat.filter.override" | "economy.adjust", Outcome::Success)
            if row.metadata.risk.is_some_and(|risk| risk != Risk::Read)
                && row
                    .metadata
                    .request
                    .as_ref()
                    .is_none_or(|r| r.mode == Mode::Apply) =>
        {
            let fact = if row.operation == "chat.filter.override" {
                Fact::FilterOverride
            } else {
                Fact::EconomyAdjustment
            };
            (row.metadata.plan_id?.into_ulid(), fact)
        }
        _ => return None,
    };
    Some((
        row.scope.strip_prefix("network:")?.parse().ok()?,
        id.to_bytes(),
        fact,
    ))
}

fn change_key(sequence: u64) -> ((), String) {
    ((), format!("{:016x}", !sequence))
}

// An agent surface also records its plans, which change nothing. Atoll draws
// the picture of a saved map by itself, staff can also ask for one.
fn committed(row: &AuditRow) -> bool {
    row.outcome == Outcome::Success
        && row.metadata.risk.is_some_and(|risk| risk != Risk::Read)
        && row
            .metadata
            .request
            .as_ref()
            .is_none_or(|request| request.mode == Mode::Apply)
        && !ROUTINE.contains(&row.operation.as_str())
        && !(row.kind == PrincipalKind::Local && row.operation == "map.render")
}

fn floor(tx: &impl ReadTransaction) -> Result<u64, ApiError> {
    Ok(tx.get(PRUNED_THROUGH, &())?.map_or(0, |row| row.value))
}

/// Remove a record selected by the retention policy. Never reuse its sequence.
pub(crate) fn remove(tx: &mut WriteTx, sequence: u64) -> Result<(), ApiError> {
    if !tx.delete(ROWS, &sequence, None)? {
        return Ok(());
    }
    tx.delete(CHANGES, &change_key(sequence), None)?;
    if floor(tx)?.checked_add(1) != Some(sequence) {
        tx.put(PRUNED, &sequence, &(), Some(0))?;
        return Ok(());
    }
    let mut through = sequence;
    while let Some(next) = through.checked_add(1)
        && tx.delete(PRUNED, &next, None)?
    {
        through = next;
    }
    tx.put(PRUNED_THROUGH, &(), &through, None)?;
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
        && (q.changes != Some(true) || committed(row))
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

    let continued = |next: u64| Cursor::new(format!("{next}.{fingerprint}"));
    let floor = floor(tx)?;
    let cutoff = crate::privacy::audit_cutoff(tx)?;
    let mut items = Vec::with_capacity(limit);
    let indexed = tx.get(CHANGES_FROM, &())?.map_or(u64::MAX, |row| row.value);
    if input.changes == Some(true) && next >= indexed {
        let mut budget = SCAN_BUDGET;
        let mut rest = None;
        tx.visit_group_from(CHANGES, &(), Some(&change_key(next).1), |_, change| {
            let sequence = change.value;
            if budget == 0 {
                rest = Some(sequence);
                return Ok(ControlFlow::Break(()));
            }
            budget -= 1;
            if let Some(row) = tx.get(ROWS, &sequence)?.map(|record| record.value)
                && row.timestamp > cutoff
                && matches(&row, &input)
            {
                if items.len() == limit {
                    rest = Some(sequence);
                    return Ok(ControlFlow::Break(()));
                }
                items.push(row);
            }
            Ok(ControlFlow::Continue(()))
        })?;
        // Changes from before the index are found by the scan below. Leave a
        // full page as it is and look for them on the next one.
        next = rest.unwrap_or(indexed - 1);
        if rest.is_some() || items.len() == limit {
            let next_cursor = (next > floor).then(|| continued(next));
            return Ok(Page { items, next_cursor });
        }
    }
    let stop = next.saturating_sub(SCAN_BUDGET).max(floor);
    while next > stop {
        let Some(record) = tx.get(ROWS, &next)? else {
            if tx.get(PRUNED, &next)?.is_none() {
                return Err(ApiError::new(
                    ErrorCode::Internal,
                    "Incomplete audit history",
                ));
            }
            next -= 1;
            continue;
        };
        let row = record.value;
        if row.timestamp > cutoff && matches(&row, &input) {
            if items.len() == limit {
                break;
            }
            items.push(row);
        }
        next -= 1;
    }
    let next_cursor = (next > floor).then(|| continued(next));
    Ok(Page { items, next_cursor })
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use atoll_ops::audit::AuditRequest;
    use atoll_store::{Storage, Store};
    use atoll_types::{OperationId, PlanId, Timestamp, insights::Range};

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
    fn insights_replay_commits_and_final_failures_without_counting_previews_or_denials() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let network = NetworkId::generate();
        let now = Timestamp::now();
        let mut failure = event(Outcome::Failed);
        failure.kind = PrincipalKind::Local;
        failure.scope = format!("network:{network}");
        failure.operation = "webhook.delivery.failed".into();
        failure.timestamp = now;
        let mut change = event(Outcome::Success);
        change.scope.clone_from(&failure.scope);
        change.operation = "economy.adjust".into();
        change.metadata.risk = Some(Risk::Write);
        change.metadata.plan_id = Some(PlanId::generate());
        change.timestamp = now.checked_sub(Duration::from_secs(3600)).unwrap();
        change.target = "private-target".into();
        let mut preview = change.clone();
        preview.request_id = OperationId::generate();
        preview.metadata.plan_id = Some(PlanId::generate());
        preview.metadata.request = Some(AuditRequest {
            mode: Mode::Plan,
            ..Default::default()
        });
        let mut denied = change.clone();
        denied.request_id = OperationId::generate();
        denied.metadata.plan_id = Some(PlanId::generate());
        denied.outcome = Outcome::Denied;
        let mut filter = change.clone();
        filter.operation = "chat.filter.override".into();
        filter.request_id = OperationId::generate();
        filter.metadata.plan_id = Some(PlanId::generate());
        let mut foreign = failure.clone();
        foreign.scope = format!("network:{}", NetworkId::generate());
        foreign.request_id = OperationId::generate();
        store
            .write(|tx| {
                append(tx, failure.clone())?;
                append(tx, failure)?;
                for row in [foreign, preview, denied, change.clone(), change, filter] {
                    append(tx, row)?;
                }
                let summary = insights::oversight(tx, network, Range::Hours24, now)?;
                assert_eq!(summary.delivery_failures, 1);
                assert_eq!(summary.filter_overrides, 1);
                assert_eq!(summary.economy_adjustments, 1);
                assert!(!serde_json::to_string(&summary)?.contains("private-target"));
                Ok(())
            })
            .unwrap();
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
    fn changes_are_found_behind_any_number_of_reads_and_also_from_before_the_index() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let change = |name: &str| {
            let mut row = event(Outcome::Success);
            row.operation = name.into();
            row.metadata.risk = Some(Risk::Write);
            row
        };
        let mut read = event(Outcome::Success);
        read.metadata.risk = Some(Risk::Read);
        let mut plan = change("game.publish");
        plan.metadata.request = Some(AuditRequest {
            mode: Mode::Plan,
            ..Default::default()
        });
        let mut denied = change("game.publish");
        denied.outcome = Outcome::Denied;
        let mut edge = change("player.transfer");
        edge.kind = PrincipalKind::Server;
        store
            .write(|tx| {
                append(tx, change("first"))?;
                append(tx, read.clone())?;
                // As an older version left them: rows without an index.
                tx.delete(CHANGES, &change_key(1), None)?;
                tx.delete(CHANGES_FROM, &(), None)?;
                append(tx, change("second"))?;
                for _ in 0..3 * SCAN_BUDGET {
                    append(tx, read.clone())?;
                }
                append(tx, change("third"))?;
                for row in [plan, denied, edge] {
                    append(tx, row)?;
                }
                Ok(())
            })
            .unwrap();
        let page = |cursor, limit| {
            let input = AuditQuery {
                changes: Some(true),
                limit: Some(limit),
                cursor,
                ..Default::default()
            };
            let page = store.read(|tx| Ok(query(tx, input)?)).unwrap();
            let names: Vec<_> = page.items.into_iter().map(|row| row.operation).collect();
            (names, page.next_cursor)
        };
        assert_eq!(
            page(None, 10),
            (vec!["third".into(), "second".into(), "first".into()], None)
        );
        let (names, next) = page(None, 1);
        assert_eq!(names, ["third"]);
        let (names, next) = page(next, 1);
        assert_eq!(names, ["second"]);
        assert_eq!(page(next, 1), (vec!["first".into()], None));

        // A row that expired takes its index entry with it.
        store
            .write(|tx| {
                remove(tx, 3)?;
                assert!(tx.get(CHANGES, &change_key(3))?.is_none());
                Ok(())
            })
            .unwrap();
        assert_eq!(page(None, 2).0, ["third", "first"]);
    }

    #[test]
    fn a_staff_link_is_a_change_and_a_finished_job_is_not() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let shown = [
            (PrincipalKind::Server, "player.link.staff"),
            (PrincipalKind::Server, "player.unlink.staff"),
            (PrincipalKind::Server, "player.link.discord"),
            (PrincipalKind::Server, "player.unlink.discord"),
            (PrincipalKind::Server, "privacy.replayed.self"),
            (PrincipalKind::Server, "moderation.case.report"),
            (PrincipalKind::Server, "moderation.appeal.file"),
            (PrincipalKind::Server, "support.send"),
            (PrincipalKind::Server, "something.new"),
            (PrincipalKind::Node, "node.enroll"),
            (PrincipalKind::Staff, "map.render"),
        ];
        let hidden = [
            (PrincipalKind::Server, "player.login"),
            (PrincipalKind::Server, "player.transfer"),
            (PrincipalKind::Server, "player.disconnect"),
            (PrincipalKind::Server, "player.activity"),
            (PrincipalKind::Server, "player.presence"),
            (PrincipalKind::Server, "player.social_peer"),
            (PrincipalKind::Server, "privacy.retention.enforce"),
            (PrincipalKind::Node, "node.heartbeat"),
            (PrincipalKind::Local, "map.render"),
            (PrincipalKind::Local, "job.publish"),
            (PrincipalKind::Staff, "job.publish"),
        ];
        store
            .write(|tx| {
                for (kind, name) in shown.into_iter().chain(hidden) {
                    let mut row = event(Outcome::Success);
                    row.kind = kind;
                    row.operation = name.into();
                    row.metadata.risk = Some(Risk::Write);
                    append(tx, row)?;
                }
                Ok(())
            })
            .unwrap();
        let input = AuditQuery {
            changes: Some(true),
            limit: Some(50),
            ..Default::default()
        };
        let page = store.read(|tx| Ok(query(tx, input)?)).unwrap();
        let mut names: Vec<_> = page.items.into_iter().map(|row| row.operation).collect();
        names.reverse();
        assert_eq!(names, shown.map(|(_, name)| name));
    }

    #[test]
    fn expiry_and_pruning_preserve_cursors_and_detect_unmarked_gaps() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let mut expired = event(Outcome::Success);
        expired.timestamp = "1970-01-01T00:00:00Z".parse().unwrap();
        let first = event(Outcome::Denied);
        let last = event(Outcome::Success);
        store
            .write(|tx| {
                append(tx, first.clone())?;
                append(tx, expired)?;
                append(tx, last.clone())?;
                let page = query(tx, AuditQuery::default())?;
                assert_eq!(page.items, [last.clone(), first.clone()]);
                let page = query(
                    tx,
                    AuditQuery {
                        limit: Some(1),
                        ..Default::default()
                    },
                )?;
                assert_eq!(page.items, std::slice::from_ref(&last));
                assert!(page.next_cursor.is_some());
                remove(tx, 2)?;
                let tail = query(
                    tx,
                    AuditQuery {
                        cursor: page.next_cursor,
                        ..Default::default()
                    },
                )?;
                assert_eq!(tail.items, [first]);
                assert_eq!(floor(tx)?, 0);
                remove(tx, 1)?;
                remove(tx, 1)?;
                assert_eq!(floor(tx)?, 2);
                assert!(tx.get(PRUNED, &2)?.is_none());
                assert_eq!(query(tx, AuditQuery::default())?.items, [last]);
                tx.delete(ROWS, &3, None)?;
                assert_eq!(
                    query(tx, AuditQuery::default()).unwrap_err().code,
                    ErrorCode::Internal
                );
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn player_references_are_absent_from_reads_denials_and_commits() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let marker = PlayerRef::from_ulid(42_u128.into()).to_string();
        store
            .write(|tx| {
                for outcome in [Outcome::Success, Outcome::Denied, Outcome::Failed] {
                    let mut row = event(outcome);
                    row.kind = PrincipalKind::Local;
                    row.actor.clone_from(&marker);
                    row.delegation = Some(marker.clone());
                    row.target.clone_from(&marker);
                    assert!(!format!("{row:?}").contains(&marker));
                    append(tx, row)?;
                }
                let page = query(tx, AuditQuery::default())?;
                assert_eq!(page.items.len(), 3);
                assert!(page.items.iter().all(|row| row.actor == "player"));
                assert!(!serde_json::to_string(&page)?.contains(&marker));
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
