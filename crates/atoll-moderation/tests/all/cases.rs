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
fn two_delivery_records_can_attest_one_line() -> atoll_store::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let network = NetworkId::generate();
    let p = PlayerRef::generate();
    let a = filing(PlayerRef::generate(), p, "report", true);
    let message = a.evidence[0].evidence.dispatch.record.id;
    let relayed = |text: &str| {
        let mut filing = filing(PlayerRef::generate(), p, "report", true);
        let s = &mut filing.evidence[0];
        s.evidence.dispatch.record.id = message;
        s.evidence.dispatch.record.outcomes = vec![Outcome::Received, Outcome::Delivered];
        s.evidence.dispatch.displayed[0].display.text = text.into();
        let bytes = serde_json::to_vec(&(s.case_id, s.frozen_at, &s.evidence)).unwrap();
        s.digest = blake3::hash(&bytes).to_hex().to_string();
        filing
    };
    store.write(|tx| {
        let id = cases::report(tx, network, a)?.case_id;
        assert_eq!(
            cases::report(tx, network, relayed("synthetic insult"))?.case_id,
            id
        );
        let case = cases::get(tx, network, id)?;
        assert_eq!(case.evidence.len(), 2);
        assert!(case.evidence.iter().all(|s| case.intact(s)));
        Ok(())
    })?;
    let error = store
        .write(|tx| Ok(cases::report(tx, network, relayed("different text"))?))
        .unwrap_err();
    assert_eq!(code(error), ErrorCode::InvalidInput);
    Ok(())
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

mod retention {
    use super::*;
    use atoll_moderation::cases::privacy::{self, Protection, Subject};
    use atoll_types::PlayerId;

    const DAY: Duration = Duration::from_secs(86_400);

    fn after(base: Timestamp, days: u64) -> Timestamp {
        base.checked_add(DAY * days as u32).unwrap()
    }

    fn cutoff(now: Timestamp, days: u64) -> Timestamp {
        now.checked_sub(DAY * days as u32).unwrap()
    }

    // File one evidenced report, claim it and resolve it at `resolved`.
    fn resolved_case(
        store: &Store,
        network: NetworkId,
        reporter: PlayerRef,
        subject: PlayerRef,
        resolved: Timestamp,
    ) -> CaseId {
        let staff = AccountId::generate();
        let filed = store
            .write(|tx| {
                Ok(cases::report(
                    tx,
                    network,
                    filing(reporter, subject, "spam", true),
                )?)
            })
            .unwrap();
        for change in [
            Edit::Claim,
            Edit::Resolve(Resolution::NoAction, "ok".into()),
        ] {
            store
                .write(|tx| {
                    let revision = cases::get(tx, network, filed.case_id)?.revision;
                    Ok(cases::edit(
                        tx,
                        network,
                        filed.case_id,
                        revision,
                        staff,
                        change,
                        resolved,
                    )?)
                })
                .unwrap();
        }
        filed.case_id
    }

    #[test]
    fn an_erasure_repeated_in_an_older_copy_takes_an_open_case_out_of_every_list() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let network = NetworkId::generate();
        let now = Timestamp::now();
        let who = Subject {
            network,
            player: PlayerId(Default::default()),
            reference: PlayerRef::generate(),
            account: None,
        };
        let open = |subject| {
            let filing = filing(PlayerRef::generate(), subject, "spam", false);
            store
                .write(|tx| Ok(cases::report(tx, network, filing)?.case_id))
                .unwrap()
        };
        let id = open(who.reference);
        let other = open(PlayerRef::generate());
        store
            .write(|tx| {
                // The copy is from before the case was closed and erased.
                let outcome = privacy::erase_with(
                    tx,
                    who,
                    now,
                    |_| Ok(Protection::Ordinary),
                    |_, _| Ok(privacy::ErasureAction::Delete),
                )?;
                assert_eq!(outcome.removed, [(network, id)]);
                Ok(())
            })
            .unwrap();
        store
            .read(|tx| {
                let mut listed = vec![];
                cases::visit_unresolved(tx, network, |case| listed.push(case.id))?;
                assert_eq!(listed, [other]);
                assert_eq!(atoll_store::insights::open_cases(tx, network)?, [other]);
                Ok(())
            })
            .unwrap();
        // The count follows too. It would refuse to go below nothing.
        let next = open(who.reference);
        assert_ne!(next, id);
    }

    #[test]
    fn reporter_erasure_never_cancels_the_subjects_deferred_deletion() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let network = NetworkId::generate();
        let now = Timestamp::now();
        let reporter = Subject {
            network,
            player: PlayerId(Default::default()),
            reference: PlayerRef::generate(),
            account: None,
        };
        let id = resolved_case(
            &store,
            network,
            reporter.reference,
            PlayerRef::generate(),
            now,
        );
        let pending = |_| Ok(Protection::Pending);
        store
            .write(|tx| {
                assert!(privacy::export(tx, reporter, cutoff(now, 365), pending)?.is_empty());
                let outcome = privacy::erase(tx, reporter, now, pending)?;
                assert_eq!(outcome.removed, [(network, id)]);
                assert!(cases::get(tx, network, id).is_err());
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn staff_references_leave_with_the_evidence() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let network = NetworkId::generate();
        let staff = AccountId::generate();
        let base = Timestamp::now();
        let references = ["chat log 12:04".to_owned(), "screenshot 7".to_owned()];
        let id = store
            .write(|tx| {
                let filed = cases::open(
                    tx,
                    network,
                    staff,
                    PlayerRef::generate(),
                    "Griefing".into(),
                    &references,
                    base,
                )?;
                for change in [
                    Edit::Claim,
                    Edit::Resolve(Resolution::NoAction, "ok".into()),
                ] {
                    let revision = cases::get(tx, network, filed.case_id)?.revision;
                    cases::edit(tx, network, filed.case_id, revision, staff, change, base)?;
                }
                Ok(filed.case_id)
            })
            .unwrap();
        let get = || store.read(|tx| Ok(cases::get(tx, network, id)?)).unwrap();
        assert!(get().has_evidence());
        let swept = sweep(&store, after(base, 180), None);
        assert_eq!(swept.evidence_erased, vec![(network, id)]);
        let erased = get();
        assert!(!erased.has_evidence());
        assert_eq!(
            erased.timeline.last().unwrap().kind,
            EventKind::EvidenceErased { count: 2 }
        );
        assert!(
            sweep(&store, after(base, 181), None)
                .evidence_erased
                .is_empty()
        );
    }

    #[test]
    fn an_erasure_request_clears_evidence_references() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let network = NetworkId::generate();
        let staff = AccountId::generate();
        let base = Timestamp::now();
        let id = store
            .write(|tx| {
                let id = cases::open(
                    tx,
                    network,
                    staff,
                    PlayerRef::generate(),
                    "Griefing".into(),
                    &["chat log 12:04".to_owned(), "screenshot 7".to_owned()],
                    base,
                )?
                .case_id;
                for change in [
                    Edit::Claim,
                    Edit::Resolve(Resolution::NoAction, "ok".into()),
                ] {
                    let revision = cases::get(tx, network, id)?.revision;
                    cases::edit(tx, network, id, revision, staff, change, base)?;
                }
                Ok(id)
            })
            .unwrap();
        let get = || store.read(|tx| Ok(cases::get(tx, network, id)?)).unwrap();
        assert!(get().has_evidence());
        let who = Subject {
            network,
            player: "00000000-0000-4000-8000-000000000003"
                .parse::<PlayerId>()
                .unwrap(),
            reference: PlayerRef::generate(),
            account: Some(staff),
        };
        let outcome = store
            .write(|tx| Ok(privacy::erase(tx, who, base, |_| Ok(Protection::Ordinary))?))
            .unwrap();
        assert_eq!(outcome.removed, [(network, id)]);
        let erased = get();
        assert!(!erased.has_evidence());
        assert!(erased.timeline.iter().all(|event| match &event.kind {
            EventKind::EvidenceReferenced { reference } => reference.is_empty(),
            _ => true,
        }));
        assert_eq!(
            erased.timeline.last().unwrap().kind,
            EventKind::EvidenceErased { count: 2 }
        );
    }

    #[test]
    fn erasing_a_moderator_unlinks_the_cases_moved_from_and_to_them() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let network = NetworkId::generate();
        let [leaver, manager, heir] = [(); 3].map(|()| AccountId::generate());
        let base = Timestamp::now();
        let id = store
            .write(|tx| {
                let id = cases::open(
                    tx,
                    network,
                    manager,
                    PlayerRef::generate(),
                    "Griefing".into(),
                    &[],
                    base,
                )?
                .case_id;
                let at = cases::get(tx, network, id)?.revision;
                cases::reassign(tx, network, id, at, manager, Some(leaver), base)?;
                assert_eq!(
                    cases::release_claims(tx, network, manager, leaver, base)?,
                    [id]
                );
                let at = cases::get(tx, network, id)?.revision;
                cases::reassign(tx, network, id, at, manager, Some(heir), base)?;
                let at = cases::get(tx, network, id)?.revision;
                let close = Edit::Resolve(Resolution::NoAction, "ok".into());
                cases::edit(tx, network, id, at, heir, close, base)?;
                Ok(id)
            })
            .unwrap();
        let who = Subject {
            network,
            player: "00000000-0000-4000-8000-000000000002"
                .parse::<PlayerId>()
                .unwrap(),
            reference: PlayerRef::generate(),
            account: Some(leaver),
        };
        let exported = store
            .read(|tx| {
                Ok(privacy::export(tx, who, cutoff(base, 365), |_| {
                    Ok(Protection::Ordinary)
                })?)
            })
            .unwrap();
        assert_eq!(exported.len(), 2);
        store
            .write(|tx| Ok(privacy::erase(tx, who, base, |_| Ok(Protection::Ordinary))?))
            .unwrap();
        assert!(!store.read(|tx| Ok(privacy::discover(tx, who)?)).unwrap());
        let case = store.read(|tx| Ok(cases::get(tx, network, id)?)).unwrap();
        let moves: Vec<_> = case
            .timeline
            .iter()
            .filter_map(|event| match event.kind {
                EventKind::Reassigned { by, from, to } => Some((by, from, to)),
                _ => None,
            })
            .collect();
        assert_eq!(moves.len(), 3);
        assert!(moves.iter().all(|(by, _, _)| *by == manager));
        assert!(moves[0].2.is_some_and(|to| to != leaver));
        assert_eq!(moves[0].2, moves[1].1);
        assert_eq!(moves[2], (manager, None, Some(heir)));
    }

    fn sweep(store: &Store, now: Timestamp, held: Option<CaseId>) -> privacy::Swept {
        store
            .write(|tx| {
                let protection = |(_, id): privacy::Key| {
                    Ok(if Some(id) == held {
                        Protection::Held
                    } else {
                        Protection::Ordinary
                    })
                };
                let preview = privacy::preview(
                    tx,
                    now,
                    cutoff(now, 180),
                    cutoff(now, 365),
                    cutoff(now, 90),
                    protection,
                )?;
                let swept = privacy::retain(
                    tx,
                    now,
                    cutoff(now, 180),
                    cutoff(now, 365),
                    cutoff(now, 90),
                    protection,
                )?;
                assert_eq!(preview, swept.len());
                Ok(swept)
            })
            .unwrap()
    }

    #[test]
    fn notes_expire_by_write_time_and_holds_do_not_extend_exports() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let network = NetworkId::generate();
        let base = Timestamp::now();
        let staff = AccountId::generate();
        let player = PlayerRef::generate();
        let id = store
            .write(|tx| {
                let id =
                    cases::open(tx, network, staff, player, "Report".into(), &[], base)?.case_id;
                let mut revision = cases::get(tx, network, id)?.revision;
                for change in [Edit::Claim, Edit::Comment("Private observation".into())] {
                    revision =
                        cases::edit(tx, network, id, revision, staff, change, base)?.revision;
                }
                let resolve = Edit::Resolve(Resolution::NoAction, "Private conclusion".into());
                cases::edit(tx, network, id, revision, staff, resolve, after(base, 1))?;
                Ok(id)
            })
            .unwrap();
        let saved = || {
            store
                .read(|tx| Ok(serde_json::to_string(&cases::get(tx, network, id)?)?))
                .unwrap()
        };
        assert!(
            sweep(&store, after(base, 90), Some(id))
                .notes_erased
                .is_empty()
        );
        assert!(saved().contains("Private observation"));
        assert_eq!(
            sweep(&store, after(base, 90), None).notes_erased,
            [(network, id)]
        );
        assert!(!saved().contains("Private observation"));
        assert!(saved().contains("Private conclusion"));
        assert_eq!(
            sweep(&store, after(base, 91), None).notes_erased,
            [(network, id)]
        );
        assert!(!saved().contains("Private conclusion"));
        assert!(sweep(&store, after(base, 91), None).notes_erased.is_empty());
        let who = Subject {
            network,
            player: PlayerId(Default::default()),
            reference: player,
            account: None,
        };
        store
            .read(|tx| {
                let ordinary = |_| Ok(Protection::Ordinary);
                assert_eq!(privacy::export(tx, who, base, ordinary)?.len(), 1);
                assert!(privacy::export(tx, who, after(base, 1), ordinary)?.is_empty());
                assert!(privacy::discover(tx, who)?);
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn preserved_evidence_is_erased_after_resolution_and_the_case_after_its_period() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let network = NetworkId::generate();
        let base = Timestamp::now();
        let open = store
            .write(|tx| {
                Ok(cases::report(
                    tx,
                    network,
                    filing(PlayerRef::generate(), PlayerRef::generate(), "spam", true),
                )?)
            })
            .unwrap()
            .case_id;
        let done = resolved_case(
            &store,
            network,
            PlayerRef::generate(),
            PlayerRef::generate(),
            base,
        );
        let held = resolved_case(
            &store,
            network,
            PlayerRef::generate(),
            PlayerRef::generate(),
            base,
        );
        let get = |id| store.read(|tx| Ok(cases::get(tx, network, id)?)).unwrap();
        let before = get(done);
        assert!(before.intact(&before.evidence[0]));

        // One second before the evidence period ends nothing changes.
        let early = after(base, 180)
            .checked_sub(Duration::from_secs(1))
            .unwrap();
        let swept = sweep(&store, early, Some(held));
        assert!(swept.evidence_erased.is_empty() && swept.cases_deleted.is_empty());
        assert_eq!(get(done).evidence.len(), 1);

        // At the exact boundary the resolved case loses its snapshots only.
        let swept = sweep(&store, after(base, 180), Some(held));
        assert_eq!(swept.evidence_erased, vec![(network, done)]);
        let erased = get(done);
        assert!(erased.evidence.is_empty());
        assert!(erased.timeline.iter().any(|e| matches!(
            &e.kind,
            EventKind::EvidenceAttached { digest, .. } if *digest == before.evidence[0].digest
        )));
        let last = erased.timeline.last().unwrap();
        assert_eq!(last.kind, EventKind::EvidenceErased { count: 1 });
        assert_eq!(last.revision, erased.revision);
        assert_eq!(last.at, after(base, 180));
        // An open case and a held case keep their evidence.
        assert_eq!(get(open).evidence.len(), 1);
        assert_eq!(get(held).evidence.len(), 1);
        // A second sweep is idempotent.
        assert!(
            sweep(&store, after(base, 200), Some(held))
                .evidence_erased
                .is_empty()
        );

        let swept = sweep(&store, after(base, 365), Some(held));
        assert_eq!(swept.cases_deleted, vec![(network, done)]);
        let missing = store.read(|tx| Ok(cases::get(tx, network, done)?));
        assert_eq!(code(missing.err().unwrap()), ErrorCode::NotFound);
        assert_eq!(get(held).evidence.len(), 1);
        assert_eq!(get(open).evidence.len(), 1);
        // Releasing the hold makes the deletion due at once.
        store
            .write(|tx| {
                let swept = privacy::retain(
                    tx,
                    after(base, 400),
                    cutoff(after(base, 400), 180),
                    cutoff(after(base, 400), 365),
                    cutoff(after(base, 400), 90),
                    |(_, id)| {
                        Ok(if id == held {
                            Protection::Pending
                        } else {
                            Protection::Ordinary
                        })
                    },
                )?;
                assert_eq!(swept.cases_deleted, vec![(network, held)]);
                Ok(())
            })
            .unwrap();
        assert_eq!(get(open).evidence.len(), 1);
    }

    #[test]
    fn erasure_deletes_resolved_cases_redacts_reports_and_defers_open_cases() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let network = NetworkId::generate();
        let player = PlayerRef::generate();
        let who = Subject {
            network,
            player: "00000000-0000-4000-8000-000000000001"
                .parse::<PlayerId>()
                .unwrap(),
            reference: player,
            account: None,
        };
        let base = Timestamp::now();
        let about = resolved_case(&store, network, PlayerRef::generate(), player, base);
        let other = PlayerRef::generate();
        let filed_by = resolved_case(&store, network, player, other, base);
        let open = store
            .write(|tx| {
                Ok(cases::report(
                    tx,
                    network,
                    filing(player, PlayerRef::generate(), "spam", true),
                )?)
            })
            .unwrap()
            .case_id;
        let unrelated = resolved_case(
            &store,
            network,
            PlayerRef::generate(),
            PlayerRef::generate(),
            base,
        );
        let exported = store
            .read(|tx| {
                Ok(privacy::export(tx, who, cutoff(base, 365), |_| {
                    Ok(Protection::Ordinary)
                })?)
            })
            .unwrap();
        assert_eq!(exported.len(), 3);
        assert!(exported.iter().all(|row| row.get("evidence").is_none()));
        assert!(store.read(|tx| Ok(privacy::discover(tx, who)?)).unwrap());

        let outcome = store
            .write(|tx| Ok(privacy::erase(tx, who, base, |_| Ok(Protection::Ordinary))?))
            .unwrap();
        assert_eq!(outcome.deferred, vec![(network, open)]);
        let mut removed = outcome.removed.clone();
        removed.sort();
        let mut expected = vec![(network, about), (network, filed_by)];
        expected.sort();
        assert_eq!(removed, expected);

        let get = |id| store.read(|tx| Ok(cases::get(tx, network, id)?));
        assert_eq!(code(get(about).err().unwrap()), ErrorCode::NotFound);
        let redacted = get(filed_by).unwrap();
        assert_eq!(redacted.subject, other);
        assert!(redacted.evidence.is_empty());
        assert!(redacted.timeline.iter().all(|e| match &e.kind {
            EventKind::Reported {
                reporter, reason, ..
            } => *reporter != Reporter::Player(player) && reason.is_empty(),
            _ => true,
        }));
        // The open case keeps its evidence for the recorded exception.
        assert_eq!(get(open).unwrap().evidence.len(), 1);
        assert_eq!(get(unrelated).unwrap().evidence.len(), 1);
        // Only the deferred open case still refers to the subject.
        let exported = store
            .read(|tx| {
                Ok(privacy::export(tx, who, cutoff(base, 365), |_| {
                    Ok(Protection::Ordinary)
                })?)
            })
            .unwrap();
        assert_eq!(exported.len(), 1);
    }
}
