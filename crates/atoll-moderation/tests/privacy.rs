//! Exercise privacy ownership through the same decision and history APIs as staff.
#![cfg(test)]

use std::time::Duration;

use atoll_moderation::{
    decisions::{
        Change, Confirmation, NetworkPolicy, RoleLimits, commit, configuration, configure, explain,
        list, search,
    },
    privacy::{Protection, Subject, discover, erase, export, preview, retain},
};
use atoll_store::{Storage, Store, WriteTransaction};
use atoll_types::{
    AccountId, ApiError, CaseId, NetworkId, Timestamp,
    moderation::{Explanation, SanctionKind, SanctionScope},
    players::PlayerRef,
    sanctions::{Explain, Issue, List, Receipt, Reduce, Revoke, Search},
};

#[derive(Clone, Copy)]
struct Cases {
    subject: Subject,
    requester: AccountId,
    reviewer: AccountId,
    independent: AccountId,
    bound: PlayerRef,
    start: Timestamp,
}

impl Cases {
    fn new() -> Self {
        Self {
            subject: Subject {
                network: NetworkId::generate(),
                player: "00000000-0000-4000-8000-000000000001".parse().unwrap(),
                reference: PlayerRef::generate(),
                account: None,
            },
            requester: AccountId::generate(),
            reviewer: AccountId::generate(),
            independent: AccountId::generate(),
            bound: PlayerRef::generate(),
            start: Timestamp::now(),
        }
    }

    fn at(&self, seconds: u64) -> Timestamp {
        self.start
            .checked_add(Duration::from_secs(seconds))
            .unwrap()
    }

    fn install(&self, tx: &mut impl WriteTransaction) -> Result<(), ApiError> {
        let policy = NetworkPolicy {
            staff: [self.requester, self.reviewer, self.independent]
                .map(|actor| (actor, RoleLimits::network(2, 3600)))
                .into(),
            bindings: [(self.bound, self.reviewer)].into(),
        };
        configure(tx, self.subject.network, &policy, 0)?;
        Ok(())
    }

    fn issue(
        &self,
        tx: &mut impl WriteTransaction,
        expected_revision: u64,
        kind: SanctionKind,
        start: u64,
        end: Option<u64>,
        decided: u64,
    ) -> Result<Receipt, ApiError> {
        let input = Issue {
            subject: self.subject.reference,
            expected_revision,
            case_id: CaseId::generate(),
            reason: "Private rationale".into(),
            address: None,
            kind,
            scope: SanctionScope::Network,
            explanation: Explanation::plain("Private explanation"),
            starts_at: self.at(start),
            expires_at: end.map(|seconds| self.at(seconds)),
        };
        commit(
            tx,
            self.subject.network,
            Confirmation {
                requester: self.requester,
                reviewer: self.reviewer,
                permanent: true,
            },
            Change::Issue(&input),
            self.at(decided),
        )
    }

    fn amend(
        &self,
        tx: &mut impl WriteTransaction,
        change: Change<'_>,
        decided: u64,
    ) -> Result<Receipt, ApiError> {
        commit(
            tx,
            self.subject.network,
            Confirmation {
                requester: self.reviewer,
                reviewer: self.independent,
                permanent: true,
            },
            change,
            self.at(decided),
        )
    }
}

#[test]
fn erasing_a_reviewer_unlinks_their_roles_without_erasing_the_players_decision()
-> atoll_store::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let f = Cases::new();
    let player = f.subject;
    let staff = Subject {
        player: "00000000-0000-4000-8000-000000000002".parse().unwrap(),
        reference: f.bound,
        account: Some(f.reviewer),
        ..player
    };
    let now = f.at(5);
    let cutoff = f.start.checked_sub(Duration::from_secs(1)).unwrap();
    let id = store.write(|tx| {
        f.install(tx)?;
        let ban = f.issue(tx, 0, SanctionKind::Ban, 0, Some(100), 0)?;
        let reduction = Reduce {
            subject: player.reference,
            id: ban.id,
            expected_revision: ban.revision,
            expires_at: f.at(50),
            reason: "Private adjustment".into(),
        };
        f.amend(tx, Change::Reduce(&reduction), 1)?;
        Ok(ban.id)
    })?;
    store.read(|tx| {
        let case = explain(tx, player.network, Explain { id })?.sanction;
        for owner in [player, staff] {
            assert!(discover(tx, owner)?);
            let rows = export(tx, owner, now, cutoff)?;
            if owner.account.is_some() {
                assert_eq!(rows.len(), 2);
                assert!(rows.iter().any(|row| row["role"] == "reviewer"));
                assert!(rows.iter().any(|row| row["role"] == "requester"));
            } else {
                assert_eq!(rows.len(), 1);
                assert_eq!(rows[0]["role"], "subject");
                assert_eq!(rows[0]["kind"], "ban");
                assert_eq!(rows[0]["expires_at"], serde_json::json!(f.at(50)));
            }
            let wire = serde_json::to_string(&rows)?;
            for marker in [
                f.requester.to_string(),
                f.reviewer.to_string(),
                f.independent.to_string(),
                player.reference.to_string(),
                staff.reference.to_string(),
                case.case_id.to_string(),
                id.to_string(),
                "Private".to_owned(),
            ] {
                assert!(!wire.contains(&marker));
            }
        }
        Ok(())
    })?;
    store.write(|tx| {
        erase(tx, staff, now, |_| Ok(Protection::Ordinary))?;
        Ok(())
    })?;
    store.read(|tx| {
        assert!(!discover(tx, staff)?);
        assert!(discover(tx, player)?);
        let policy = configuration(tx, player.network)?.unwrap().value;
        assert!(!policy.staff.contains_key(&f.reviewer));
        assert!(!policy.bindings.contains_key(&f.bound));
        assert!(policy.staff.contains_key(&f.requester));
        assert!(policy.staff.contains_key(&f.independent));
        let details = explain(tx, player.network, Explain { id })?;
        assert_eq!(details.current.unwrap().expires_at, Some(f.at(50)));
        let case = details.sanction;
        assert_eq!(case.original.subject, player.reference);
        assert_eq!(case.issuance.requested_by, f.requester);
        assert_ne!(case.issuance.confirmed_by, f.reviewer);
        assert_eq!(case.adjustments[0].decision.confirmed_by, f.independent);
        assert_ne!(case.adjustments[0].decision.requested_by, f.reviewer);
        Ok(())
    })
}

#[test]
fn erasing_a_subject_purges_one_shots_expired_and_revoked_decisions_only_in_scope()
-> atoll_store::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let f = Cases::new();
    let mut other = f;
    other.subject.network = NetworkId::generate();
    let now = f.at(20);
    store.write(|tx| {
        for cases in [f, other] {
            cases.install(tx)?;
            cases.issue(tx, 0, SanctionKind::Warn, 0, None, 0)?;
            cases.issue(tx, 1, SanctionKind::Ban, 0, Some(10), 0)?;
            let ban = cases.issue(tx, 2, SanctionKind::Ban, 0, None, 0)?;
            let reversal = Revoke {
                subject: cases.subject.reference,
                id: ban.id,
                expected_revision: ban.revision,
                reason: "Reviewed".into(),
            };
            cases.amend(tx, Change::Revoke(&reversal), 5)?;
        }
        Ok(())
    })?;
    store.write(|tx| {
        let result = erase(tx, f.subject, now, |_| Ok(Protection::Ordinary))?;
        assert_eq!(result.removed.len(), 3);
        assert!(result.deferred.is_empty());
        Ok(())
    })?;
    store.read(|tx| {
        assert!(!discover(tx, f.subject)?);
        assert!(discover(tx, other.subject)?);
        let query = || List {
            subject: f.subject.reference,
            after: 0,
        };
        assert!(list(tx, f.subject.network, query())?.items.is_empty());
        assert!(
            search(tx, f.subject.network, Search::default())?
                .items
                .is_empty()
        );
        assert_eq!(list(tx, other.subject.network, query())?.items.len(), 3);
        assert_eq!(
            search(tx, other.subject.network, Search::default())?
                .items
                .len(),
            3
        );
        Ok(())
    })
}

#[test]
fn retention_uses_the_effective_end_reversal_or_later_one_shot_date() -> atoll_store::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let f = Cases::new();
    let now = f.at(20);
    let cutoff = f.at(10);
    let expired = store.write(|tx| {
        f.install(tx)?;
        let timed = f.issue(tx, 0, SanctionKind::Ban, 0, Some(10), 0)?;
        let shorter = f.issue(tx, 1, SanctionKind::Ban, 0, Some(100), 0)?;
        let reversal = f.issue(tx, 2, SanctionKind::Ban, 0, None, 0)?;
        let later_reversal = f.issue(tx, 3, SanctionKind::Ban, 0, None, 0)?;
        let warning = f.issue(tx, 4, SanctionKind::Warn, 10, None, 0)?;
        f.issue(tx, 5, SanctionKind::Warn, 11, None, 0)?;
        f.issue(tx, 6, SanctionKind::Ban, 0, Some(11), 0)?;
        f.issue(tx, 7, SanctionKind::Ban, 0, None, 0)?;
        let reduction = Reduce {
            subject: f.subject.reference,
            id: shorter.id,
            expected_revision: 8,
            expires_at: cutoff,
            reason: "Shorten term".into(),
        };
        f.amend(tx, Change::Reduce(&reduction), 5)?;
        for (index, ban) in [reversal.id, later_reversal.id].into_iter().enumerate() {
            let revoke = Revoke {
                subject: f.subject.reference,
                id: ban,
                expected_revision: 9 + index as u64,
                reason: "Withdraw decision".into(),
            };
            f.amend(tx, Change::Revoke(&revoke), 10 + index as u64)?;
        }
        f.issue(tx, 11, SanctionKind::Warn, 0, None, 11)?;
        Ok([timed.id, shorter.id, reversal.id, warning.id])
    })?;
    store.read(|tx| {
        let rows = export(tx, f.subject, now, cutoff)?;
        // The two recent warnings and permanent ban remain exportable.
        // Both timed bans have ended, even the one still within retention.
        assert_eq!(rows.len(), 3);
        assert_eq!(rows.iter().filter(|row| row["kind"] == "warn").count(), 2);
        assert_eq!(rows.iter().filter(|row| row["kind"] == "ban").count(), 1);
        assert_eq!(preview(tx, now, cutoff, |_| Ok(Protection::Ordinary))?, 4);
        Ok(())
    })?;
    store.write(|tx| {
        let removed = retain(tx, now, cutoff, |_| Ok(Protection::Ordinary))?;
        assert_eq!(removed.len(), expired.len());
        for id in expired {
            assert!(removed.contains(&(f.subject.network, id)));
        }
        assert_eq!(preview(tx, now, f.at(11), |_| Ok(Protection::Ordinary))?, 4);
        Ok(())
    })
}

#[test]
fn pending_player_erasure_waits_for_the_exclusive_end_of_a_scheduled_ban() -> atoll_store::Result<()>
{
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let f = Cases::new();
    let until = f.at(30);
    let key = store.write(|tx| {
        f.install(tx)?;
        let ban = f.issue(tx, 0, SanctionKind::Ban, 10, Some(30), 0)?;
        let key = (f.subject.network, ban.id);
        let outcome = erase(tx, f.subject, f.at(5), |_| Ok(Protection::Ordinary))?;
        assert_eq!(outcome.deferred, [(key, Some(until))]);
        assert!(outcome.removed.is_empty());
        Ok(key)
    })?;
    store.read(|tx| {
        assert!(discover(tx, f.subject)?);
        assert_eq!(
            preview(tx, f.at(29), f.start, |_| Ok(Protection::Pending))?,
            0
        );
        assert_eq!(preview(tx, until, f.start, |_| Ok(Protection::Pending))?, 1);
        assert_eq!(
            preview(tx, until, f.start, |_| Ok(Protection::Ordinary))?,
            0
        );
        Ok(())
    })?;
    store.write(|tx| {
        let removed = retain(tx, until, f.start, |_| Ok(Protection::Pending))?;
        assert_eq!(removed, [key]);
        assert!(!discover(tx, f.subject)?);
        Ok(())
    })
}

#[test]
fn releasing_a_hold_finishes_erasure_of_the_last_closed_case_and_its_indexes()
-> atoll_store::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let f = Cases::new();
    let now = f.at(20);
    let key = store.write(|tx| {
        f.install(tx)?;
        let warning = f.issue(tx, 0, SanctionKind::Warn, 0, None, 0)?;
        let result = erase(tx, f.subject, now, |_| Ok(Protection::Held))?;
        assert!(result.removed.is_empty());
        assert!(retain(tx, now, f.at(10), |_| Ok(Protection::Held))?.is_empty());
        assert!(discover(tx, f.subject)?);
        Ok((f.subject.network, warning.id))
    })?;
    store.write(|tx| {
        let removed = retain(tx, now, f.at(10), |_| Ok(Protection::Pending))?;
        assert_eq!(removed, [key]);
        assert!(!discover(tx, f.subject)?);
        Ok(())
    })
}

#[test]
fn removing_a_full_window_preserves_both_history_continuations() -> atoll_store::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let f = Cases::new();
    let network = f.subject.network;
    let now = f.at(20);
    let cutoff = f.at(10);
    let last = store.write(|tx| {
        f.install(tx)?;
        for expected in 0..32 {
            f.issue(tx, expected, SanctionKind::Warn, 0, None, 0)?;
        }
        Ok(f.issue(tx, 32, SanctionKind::Ban, 0, None, 0)?.id)
    })?;
    let query = |after| List {
        subject: f.subject.reference,
        after,
    };
    let cursor = store.read(|tx| {
        let first = list(tx, network, query(0))?;
        assert_eq!(first.items.len(), 32);
        assert_eq!(first.next_after, Some(32));
        assert_eq!(
            search(tx, network, Search::default())?.next_after,
            first.next_after
        );
        assert_eq!(preview(tx, now, cutoff, |_| Ok(Protection::Ordinary))?, 32);
        assert_eq!(preview(tx, now, cutoff, |_| Ok(Protection::Held))?, 0);
        Ok(first.next_after.unwrap())
    })?;
    store.write(|tx| {
        assert!(retain(tx, now, cutoff, |_| Ok(Protection::Held))?.is_empty());
        assert_eq!(list(tx, network, query(0))?.items.len(), 32);
        let removed = retain(tx, now, cutoff, |_| Ok(Protection::Ordinary))?;
        assert_eq!(removed.len(), 32);
        assert!(removed.iter().all(|&(n, id)| n == network && id != last));
        Ok(())
    })?;
    store.read(|tx| {
        for page in [
            list(tx, network, query(0))?,
            search(tx, network, Search::default())?,
        ] {
            assert!(page.items.is_empty());
            assert_eq!(page.next_after, Some(cursor));
        }
        let rest = Search {
            after: cursor,
            ..Search::default()
        };
        for page in [
            list(tx, network, query(cursor))?,
            search(tx, network, rest)?,
        ] {
            assert_eq!(page.items.len(), 1);
            assert_eq!(page.items[0].original.id, last);
            assert_eq!(page.next_after, None);
        }
        assert_eq!(preview(tx, now, cutoff, |_| Ok(Protection::Ordinary))?, 0);
        Ok(())
    })
}
