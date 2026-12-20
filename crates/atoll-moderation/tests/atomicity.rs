//! Inject a failure after each staged write, including the final notification.
#![cfg(test)]

use atoll_moderation::{
    decisions::{Change, Confirmation, NetworkPolicy, RoleLimits, commit, configure, list, search},
    feed::Feed,
};
use atoll_store::{
    Error, ReadTransaction, Record, Result, Storage, Store, Table, WriteTransaction,
};
use atoll_types::{
    AccountId, ApiError, CaseId, ErrorCode, NetworkId, Timestamp,
    moderation::{AddressRange, Explanation, SanctionKind, SanctionScope},
    players::PlayerRef,
    sanctions::{Issue, List, Search},
};
use serde::{Serialize, de::DeserializeOwned};

struct FailAfter<'a, T> {
    tx: &'a mut T,
    remaining: usize,
}

fn injected() -> ApiError {
    ApiError::new(ErrorCode::Unavailable, "Injected failure")
}

impl<T> FailAfter<'_, T> {
    fn staged<R>(&mut self, value: R) -> Result<R> {
        self.remaining -= 1;
        if self.remaining == 0 {
            return Err(injected().into());
        }
        Ok(value)
    }
}

impl<T: ReadTransaction> ReadTransaction for FailAfter<'_, T> {
    fn visit<K: ToOwned + ?Sized, V: DeserializeOwned>(
        &self,
        table: Table<K, V>,
        visit: impl FnMut(K::Owned, Record<V>) -> Result<()>,
    ) -> Result<()>
    where
        K::Owned: DeserializeOwned,
    {
        // Like get, a scan stages no writes and consumes no fault slot.
        self.tx.visit(table, visit)
    }

    fn outbox_tail(&self) -> Result<u64> {
        self.tx.outbox_tail()
    }

    fn get<K: Serialize + ?Sized, V: DeserializeOwned>(
        &self,
        table: Table<K, V>,
        key: &K,
    ) -> Result<Option<Record<V>>> {
        self.tx.get(table, key)
    }

    fn schema_version(&self, name: &str) -> Result<Option<u32>> {
        self.tx.schema_version(name)
    }
}

impl<T: WriteTransaction> WriteTransaction for FailAfter<'_, T> {
    fn put<K: Serialize + ?Sized, V: Serialize + DeserializeOwned>(
        &mut self,
        table: Table<K, V>,
        key: &K,
        value: &V,
        version: Option<u64>,
    ) -> Result<u64> {
        let revision = self.tx.put(table, key, value, version)?;
        self.staged(revision)
    }

    fn delete<K: Serialize + ?Sized, V>(
        &mut self,
        table: Table<K, V>,
        key: &K,
        version: Option<u64>,
    ) -> Result<bool> {
        let deleted = self.tx.delete(table, key, version)?;
        self.staged(deleted)
    }

    fn append(&mut self, topic: &str, payload: impl Serialize) -> Result<u64> {
        let sequence = self.tx.append(topic, payload)?;
        self.staged(sequence)
    }
}

#[test]
fn visits_see_staged_writes_and_leave_the_fault_counter_unchanged() -> Result<()> {
    const ROWS: Table<u64, u64> = Table::new("test.staged", 1);
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    store.write(|tx| {
        let mut fault = FailAfter { tx, remaining: 2 };
        fault.put(ROWS, &1, &7, Some(0))?;
        let rows = fault.scan(ROWS)?;
        assert_eq!(rows.len(), 1);
        assert_eq!((rows[0].0, rows[0].1.value), (1, 7));
        let rejected = fault.visit(ROWS, |_, _| Err(Error::Exhausted));
        assert!(matches!(rejected, Err(Error::Exhausted)));
        assert_eq!(fault.remaining, 1);
        Ok(())
    })
}

#[test]
fn each_failed_write_rolls_back_before_retry_and_restart() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let network = NetworkId::generate();
    let issuer = AccountId::generate();
    let subject = PlayerRef::generate();
    let mut limits = RoleLimits::network(1, 3600);
    limits.address_ranges = true;
    let policy = NetworkPolicy {
        staff: [(issuer, limits)].into(),
        bindings: Default::default(),
    };
    Store::open(dir.path())?.write(|tx| Ok(configure(tx, network, &policy, 0)?))?;
    let now = Timestamp::now();
    let issue = Issue {
        subject,
        expected_revision: 0,
        case_id: CaseId::generate(),
        reason: "Synthetic decision".into(),
        address: Some(AddressRange {
            ipv6: false,
            prefix: 32,
            token: [1; 32],
        }),
        kind: SanctionKind::Ban,
        scope: SanctionScope::Network,
        explanation: Explanation::plain("Access suspended"),
        starts_at: now,
        expires_at: None,
    };
    let change = Change::Issue(&issue);

    // The first attempt past the last write succeeds. Reopen after every
    // attempt so an accidentally committed prefix is visible before retrying.
    let mut remaining = 1;
    loop {
        let result = Store::open(dir.path())?.write(|tx| {
            let confirmation = Confirmation {
                requester: issuer,
                reviewer: issuer,
                permanent: true,
            };
            let mut fault = FailAfter { tx, remaining };
            let receipt = commit(&mut fault, network, confirmation, change, now)?;
            assert_eq!(fault.remaining, 1);
            Ok(receipt)
        });
        let store = Store::open(dir.path())?;
        let feed = Feed::new(store.clone(), network);
        let snapshot = feed.snapshot()?;
        let page = feed.deltas(0)?;
        let history = store.read(|tx| Ok(list(tx, network, List { subject, after: 0 })?))?;
        let tail = store.read(ReadTransaction::outbox_tail)?;
        match result {
            Err(Error::Rejected(error)) if error == injected() => {
                assert_eq!((snapshot.head, page.head, tail), (0, 0, 0));
                assert!(snapshot.policies.is_empty() && page.changes.is_empty());
                assert!(history.items.is_empty());
                assert_eq!(history.subject_revision, Some(0));
                store.read(|tx| {
                    // Even a row written before either index must disappear.
                    assert_eq!(tx.schema_version("moderation.sanctions")?, None);
                    assert_eq!(tx.schema_version("moderation.range_subjects")?, None);
                    assert!(search(tx, network, Search::default())?.items.is_empty());
                    Ok(())
                })?;
                remaining += 1;
            }
            Err(error) => return Err(error),
            Ok(receipt) => {
                assert_eq!((snapshot.head, page.head, tail), (1, 1, 1));
                assert_eq!(history.subject_revision, Some(1));
                assert_eq!(history.items.len(), 1);
                assert_eq!(history.items[0].original.id, receipt.id);
                assert_eq!(page.changes.len(), 1);
                assert_eq!(
                    page.changes[0].projection.restrictions,
                    snapshot.policies[&subject].restrictions
                );
                assert_eq!(snapshot.policies[&subject].restrictions[0].id, receipt.id);
                return Ok(());
            }
        }
    }
}
