//! Report filing, deduplication, revision-checked claims and evidence integrity.
#![cfg(test)]

use std::time::Duration;

use atoll_moderation::cases::{
    self, Edit, EventKind, EvidenceStatus, Filing, Priority, REPORT_LIMIT, Reporter, Resolution,
    Status,
};
use atoll_moderation::decisions::{self, Change, Confirmation, NetworkPolicy, RoleLimits};
use atoll_store::{Storage, Store};
use atoll_types::{
    AccountId, CaseId, ErrorCode, NetworkId, Timestamp,
    chat::{
        CaseSnapshot, DeliveryRecord, Dispatch, Displayed, Evidence, MessageId, Outcome,
        Presentation, Representation,
    },
    moderation::{Explanation, SanctionKind, SanctionScope},
    players::PlayerRef,
    sanctions::Issue,
};

fn snapshot(statement: CaseId, sender: PlayerRef, reporter: PlayerRef) -> CaseSnapshot {
    let at = Timestamp::now();
    let evidence = Evidence {
        dispatch: Dispatch {
            record: DeliveryRecord {
                id: MessageId::generate(),
                at,
                sender,
                channel: "public".into(),
                configuration_revision: 0,
                filter: "default".into(),
                filter_revision: 1,
                outcomes: vec![Outcome::Attempted, Outcome::Delivered],
                delivered: 1,
            },
            displayed: vec![Displayed {
                display: Representation {
                    text: "synthetic insult".into(),
                    presentation: Presentation::Unsigned,
                },
                recipients: vec![reporter],
            }],
        },
        held_text: None,
    };
    let bytes = serde_json::to_vec(&(statement, at, &evidence)).unwrap();
    CaseSnapshot {
        case_id: statement,
        frozen_at: at,
        evidence,
        digest: blake3::hash(&bytes).to_hex().to_string(),
    }
}

fn filing(reporter: PlayerRef, subject: PlayerRef, reason: &str, evidence: bool) -> Filing {
    let statement = CaseId::generate();
    Filing {
        statement,
        reporter: Reporter::Player(reporter),
        subject,
        reason: reason.into(),
        evidence: if evidence {
            vec![snapshot(statement, subject, reporter)]
        } else {
            vec![]
        },
        at: Timestamp::now(),
    }
}

#[test]
fn reports_join_one_open_case_and_keep_distinct_statements() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let network = NetworkId::generate();
    let subject = PlayerRef::generate();
    let [a, b, c] = [(); 3].map(|()| PlayerRef::generate());

    let first = store
        .write(|tx| {
            Ok(cases::report(
                tx,
                network,
                filing(a, subject, "spam", true),
            )?)
        })
        .unwrap();
    assert!(first.created);
    assert_eq!(first.evidence, EvidenceStatus::Preserved);
    // The same statement again changes nothing and spends no quota.
    let repeat = store
        .write(|tx| {
            Ok(cases::report(
                tx,
                network,
                filing(a, subject, "spam", false),
            )?)
        })
        .unwrap();
    assert_eq!(repeat.case_id, first.case_id);
    assert!(!repeat.created);
    assert_eq!(repeat.evidence, EvidenceStatus::Preserved);
    for reporter in [b, c] {
        let joined = store
            .write(|tx| {
                Ok(cases::report(
                    tx,
                    network,
                    filing(reporter, subject, "abuse", false),
                )?)
            })
            .unwrap();
        assert_eq!(joined.case_id, first.case_id);
        assert_eq!(joined.evidence, EvidenceStatus::Unavailable);
    }
    let case = store
        .read(|tx| Ok(cases::get(tx, network, first.case_id)?))
        .unwrap();
    let statements = case
        .timeline
        .iter()
        .filter(|e| matches!(e.kind, EventKind::Reported { .. }))
        .count();
    assert_eq!(statements, 3);
    assert_eq!(case.priority, Priority::High);
    assert_eq!(case.status, Status::Open);
    assert_eq!(case.evidence.len(), 1);
    assert!(cases::verify(&case.evidence[0]));
    let revisions: Vec<u64> = case.timeline.iter().map(|e| e.revision).collect();
    assert_eq!(revisions, (1..=case.revision).collect::<Vec<_>>());

    // Self-reports and evidence frozen for another statement are refused.
    let own = filing(a, a, "me", false);
    let error = store
        .write(|tx| Ok(cases::report(tx, network, own)?))
        .expect_err("self-report was accepted");
    assert_eq!(code(error), ErrorCode::InvalidInput);
    let mut forged = filing(b, subject, "forged", true);
    forged.evidence[0].evidence.dispatch.displayed[0]
        .display
        .text = "altered".into();
    assert!(!cases::verify(&forged.evidence[0]));
    let error = store
        .write(|tx| Ok(cases::report(tx, network, forged)?))
        .expect_err("altered evidence was accepted");
    assert_eq!(code(error), ErrorCode::InvalidInput);
}

fn code(error: atoll_store::Error) -> ErrorCode {
    atoll_types::ApiError::from(error).code
}

#[test]
fn new_sources_join_the_case_and_are_bound_to_its_identity() -> atoll_store::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let network = NetworkId::generate();
    let subject = PlayerRef::generate();
    let reporter = PlayerRef::generate();
    let file = |input| store.write(|tx| Ok(cases::report(tx, network, input)?));
    let first = file(filing(reporter, subject, "spam", false))?;
    assert_eq!(first.evidence, EvidenceStatus::Unavailable);
    let mut second = filing(reporter, subject, "spam", true);
    let source = second.evidence[0].clone();
    second.evidence.push(source.clone());
    let added = file(second)?;
    assert_eq!(added.evidence, EvidenceStatus::Preserved);
    let mut retry = filing(reporter, subject, "spam", false);
    retry.statement = source.case_id;
    retry.evidence.push(source);
    assert_eq!(file(retry)?, added);
    let case = store.read(|tx| Ok(cases::get(tx, network, first.case_id)?))?;
    assert_eq!(case.revision, 3);
    assert_eq!(case.evidence.len(), 1);
    let snapshot = &case.evidence[0];
    assert_eq!(snapshot.case_id, first.case_id);
    assert!(case.intact(snapshot));
    let unrelated = self::snapshot(CaseId::generate(), subject, reporter);
    assert!(cases::verify(&unrelated));
    assert!(!case.intact(&unrelated));
    let rehashed = self::snapshot(first.case_id, subject, reporter);
    assert!(cases::verify(&rehashed));
    assert!(!case.intact(&rehashed));
    Ok(())
}

#[test]
fn valid_digests_cannot_substitute_other_players_or_channels() -> atoll_store::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let network = NetworkId::generate();
    let subject = PlayerRef::generate();
    let reporter = PlayerRef::generate();
    for (author, recipient, channel) in [
        (PlayerRef::generate(), reporter, "public"),
        (subject, PlayerRef::generate(), "public"),
        (subject, reporter, "direct"),
    ] {
        let mut input = filing(reporter, subject, "spam", false);
        let mut source = snapshot(input.statement, author, recipient);
        source.evidence.dispatch.record.channel = channel.into();
        let bytes =
            serde_json::to_vec(&(source.case_id, source.frozen_at, &source.evidence)).unwrap();
        source.digest = blake3::hash(&bytes).to_hex().to_string();
        assert!(cases::verify(&source));
        input.evidence.push(source);
        let error = store
            .write(|tx| Ok(cases::report(tx, network, input)?))
            .expect_err("unrelated source was accepted");
        assert_eq!(code(error), ErrorCode::InvalidInput);
    }
    assert!(
        store
            .read(|tx| Ok(cases::list(tx, network, None, 1)?))?
            .is_empty()
    );
    Ok(())
}

#[test]
fn sanction_resolution_checks_the_case_and_subject_before_closing() -> atoll_store::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let network = NetworkId::generate();
    let subject = PlayerRef::generate();
    let actor = AccountId::generate();
    let now = Timestamp::now();
    let input = filing(PlayerRef::generate(), subject, "spam", false);
    let policy = NetworkPolicy {
        staff: [(actor, RoleLimits::network(1, 60))].into(),
        ..NetworkPolicy::default()
    };
    let case = store.write(|tx| {
        decisions::configure(tx, network, &policy, 0)?;
        let filed = cases::report(tx, network, input)?;
        Ok(cases::edit(
            tx,
            network,
            filed.case_id,
            1,
            actor,
            Edit::Claim,
            now,
        )?)
    })?;
    for (target, case_id, expected_revision) in [
        (PlayerRef::generate(), case.id, 0),
        (subject, CaseId::generate(), 0),
        (subject, case.id, 1),
    ] {
        let input = Issue {
            subject: target,
            expected_revision,
            case_id,
            reason: "Synthetic warning".into(),
            address: None,
            kind: SanctionKind::Warn,
            scope: SanctionScope::Network,
            explanation: Explanation::plain("Please review the rules"),
            starts_at: now,
            expires_at: None,
        };
        let approval = Confirmation {
            requester: actor,
            reviewer: actor,
            permanent: false,
        };
        let receipt = store.write(|tx| {
            Ok(decisions::commit(
                tx,
                network,
                approval,
                Change::Issue(&input),
                now,
            )?)
        })?;
        let resolution = Edit::Resolve(Resolution::Sanctioned(receipt.id), "Reviewed".into());
        let result = store.write(|tx| {
            Ok(cases::edit(
                tx,
                network,
                case.id,
                case.revision,
                actor,
                resolution,
                now,
            )?)
        });
        if target == subject && case_id == case.id {
            assert_eq!(result?.status, Status::Resolved);
        } else {
            assert_eq!(result.err().map(code), Some(ErrorCode::InvalidInput));
        }
    }
    Ok(())
}

#[test]
fn concurrent_claims_leave_one_owner_and_resolution_needs_the_claim() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let network = NetworkId::generate();
    let subject = PlayerRef::generate();
    let filed = store
        .write(|tx| {
            Ok(cases::report(
                tx,
                network,
                filing(PlayerRef::generate(), subject, "cheating", false),
            )?)
        })
        .unwrap();
    let revision = store
        .read(|tx| Ok(cases::get(tx, network, filed.case_id)?))
        .unwrap()
        .revision;
    let [first, second] = [(); 2].map(|()| AccountId::generate());
    let claim = |staff| {
        let store = store.clone();
        std::thread::spawn(move || {
            store
                .write(|tx| {
                    Ok(cases::edit(
                        tx,
                        network,
                        filed.case_id,
                        revision,
                        staff,
                        Edit::Claim,
                        Timestamp::now(),
                    )?)
                })
                .map_err(code)
        })
    };
    let results = [claim(first), claim(second)].map(|h| h.join().unwrap());
    assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
    let loser = results.iter().find_map(|r| r.as_ref().err()).copied();
    assert_eq!(loser, Some(ErrorCode::Conflict));
    let case = store
        .read(|tx| Ok(cases::get(tx, network, filed.case_id)?))
        .unwrap();
    let owner = case.assignee.unwrap();
    let other = if owner == first { second } else { first };
    let claims = case
        .timeline
        .iter()
        .filter(|e| matches!(e.kind, EventKind::Claimed { .. }))
        .count();
    assert_eq!(claims, 1);

    // The winner's retry is idempotent. The refreshed loser still conflicts.
    let at = Timestamp::now();
    let retried = store
        .write(|tx| {
            Ok(cases::edit(
                tx,
                network,
                case.id,
                revision,
                owner,
                Edit::Claim,
                at,
            )?)
        })
        .unwrap();
    assert_eq!(retried.revision, case.revision);
    let refreshed = store
        .write(|tx| {
            Ok(cases::edit(
                tx,
                network,
                case.id,
                case.revision,
                other,
                Edit::Claim,
                at,
            )?)
        })
        .err()
        .expect("expected an error");
    assert_eq!(code(refreshed), ErrorCode::Conflict);
    let resolve = |staff, revision| {
        store.write(|tx| {
            Ok(cases::edit(
                tx,
                network,
                case.id,
                revision,
                staff,
                Edit::Resolve(Resolution::NoAction, "Reviewed".into()),
                at,
            )?)
        })
    };
    let error = resolve(other, case.revision)
        .err()
        .expect("expected an error");
    assert_eq!(code(error), ErrorCode::Forbidden);
    let commented = store
        .write(|tx| {
            Ok(cases::edit(
                tx,
                network,
                case.id,
                case.revision,
                other,
                Edit::Comment("Second opinion".into()),
                at,
            )?)
        })
        .unwrap();
    let resolved = resolve(owner, commented.revision).unwrap();
    assert_eq!(resolved.status, Status::Resolved);

    // A resolved case is closed. The next report opens a new one.
    let next = store
        .write(|tx| {
            Ok(cases::report(
                tx,
                network,
                filing(PlayerRef::generate(), subject, "again", false),
            )?)
        })
        .unwrap();
    assert!(next.created);
    assert_ne!(next.case_id, case.id);
    let open = store
        .read(|tx| Ok(cases::list(tx, network, Some(Status::Open), 10)?))
        .unwrap();
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].id, next.case_id);
}

#[test]
fn reporters_are_rate_limited_without_sanctioning_the_subject() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let network = NetworkId::generate();
    let reporter = PlayerRef::generate();
    for _ in 0..REPORT_LIMIT {
        store
            .write(|tx| {
                Ok(cases::report(
                    tx,
                    network,
                    filing(reporter, PlayerRef::generate(), "spam", false),
                )?)
            })
            .unwrap();
    }
    let error = store
        .write(|tx| {
            Ok(cases::report(
                tx,
                network,
                filing(reporter, PlayerRef::generate(), "spam", false),
            )?)
        })
        .expect_err("report quota was exceeded");
    assert_eq!(code(error), ErrorCode::RateLimited);
    // A later window accepts the reporter again.
    let mut later = filing(reporter, PlayerRef::generate(), "spam", false);
    later.at = Timestamp::now()
        .checked_add(Duration::from_secs(601))
        .unwrap();
    store
        .write(|tx| Ok(cases::report(tx, network, later)?))
        .unwrap();
    let all = store
        .read(|tx| Ok(cases::list(tx, network, None, 100)?))
        .unwrap();
    assert_eq!(all.len(), REPORT_LIMIT + 1);
    assert!(all.iter().all(|c| c.status == Status::Open));
}
