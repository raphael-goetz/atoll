//! Appeals: own-sanction filing, limits, separation of duties, outcomes on
//! live enforcement, the case timeline and privacy, under a fixed clock.
#![cfg(test)]

use std::time::Duration;

use atoll_moderation::{
    appeals::{self, COOLDOWN, Decide, MAX_APPEALS, Outcome, Via, privacy},
    cases::{self, Edit, EventKind, Filing, Reporter, Resolution, Status},
    decisions::{Change, Confirmation, NetworkPolicy, RoleLimits, commit, configure, preview},
};
use atoll_store::{Storage, Store};
use atoll_types::{
    AccountId, ApiError, CaseId, ErrorCode, NetworkId, PlayerId, Timestamp,
    moderation::{Check, CheckContext, Explanation, SanctionId, SanctionKind, SanctionScope},
    players::PlayerRef,
    sanctions::{Issue, PreviewPolicy},
};

fn after(start: Timestamp, seconds: u64) -> Timestamp {
    start.checked_add(Duration::from_secs(seconds)).unwrap()
}

struct Net {
    store: Store,
    network: NetworkId,
    issuer: AccountId,
    reviewer: AccountId,
    other: AccountId,
    now: Timestamp,
    _dir: tempfile::TempDir,
}

impl Net {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let network = NetworkId::generate();
        let (issuer, reviewer, other) = (
            AccountId::generate(),
            AccountId::generate(),
            AccountId::generate(),
        );
        let day = 24 * 3600;
        let policy = NetworkPolicy {
            staff: [
                (issuer, RoleLimits::network(2, 90 * day)),
                (reviewer, RoleLimits::network(2, 90 * day)),
                (other, RoleLimits::network(2, 90 * day)),
            ]
            .into(),
            bindings: Default::default(),
        };
        store
            .write(|tx| Ok(configure(tx, network, &policy, 0)?))
            .unwrap();
        Self {
            store,
            network,
            issuer,
            reviewer,
            other,
            now: Timestamp::now(),
            _dir: dir,
        }
    }

    fn sanction(&self, subject: PlayerRef, kind: SanctionKind, case_id: CaseId) -> SanctionId {
        self.scheduled(
            subject,
            kind,
            case_id,
            self.now,
            Some(after(self.now, 30 * 24 * 3600)),
        )
    }

    fn scheduled(
        &self,
        subject: PlayerRef,
        kind: SanctionKind,
        case_id: CaseId,
        start: Timestamp,
        expires_at: Option<Timestamp>,
    ) -> SanctionId {
        let issue = Issue {
            subject,
            expected_revision: self.revision(subject),
            case_id,
            reason: "Synthetic violation".into(),
            address: None,
            kind,
            scope: SanctionScope::Network,
            explanation: Explanation::plain("Restricted"),
            starts_at: start,
            expires_at,
        };
        let confirmation = Confirmation {
            requester: self.issuer,
            reviewer: self.issuer,
            permanent: expires_at.is_none(),
        };
        self.store
            .write(|tx| {
                Ok(commit(
                    tx,
                    self.network,
                    confirmation,
                    Change::Issue(&issue),
                    self.now,
                )?)
            })
            .unwrap()
            .id
    }

    fn revision(&self, subject: PlayerRef) -> u64 {
        self.store
            .read(|tx| {
                Ok(atoll_moderation::decisions::list(
                    tx,
                    self.network,
                    atoll_types::sanctions::List { subject, after: 0 },
                )?)
            })
            .unwrap()
            .subject_revision
            .unwrap_or(0)
    }

    fn file(
        &self,
        subject: PlayerRef,
        sanction: SanctionId,
        at: Timestamp,
    ) -> Result<appeals::PlayerAppeal, ApiError> {
        self.store
            .write(|tx| {
                Ok(appeals::file(
                    tx,
                    self.network,
                    subject,
                    sanction,
                    "I did not do this",
                    Via::Web,
                    at,
                )?)
            })
            .map_err(Into::into)
    }

    fn case(&self, id: CaseId) -> cases::Case {
        self.store
            .read(|tx| Ok(cases::get(tx, self.network, id)?))
            .unwrap()
    }

    fn claim(&self, case: CaseId, by: AccountId, at: Timestamp) -> Result<cases::Case, ApiError> {
        let revision = self.case(case).revision;
        self.store
            .write(|tx| {
                Ok(cases::edit(
                    tx,
                    self.network,
                    case,
                    revision,
                    by,
                    Edit::Claim,
                    at,
                )?)
            })
            .map_err(Into::into)
    }

    fn decide(
        &self,
        appeal: appeals::PlayerAppeal,
        requester: AccountId,
        reviewer: AccountId,
        outcome: Outcome,
        at: Timestamp,
    ) -> Result<appeals::Decided, ApiError> {
        let case_id = self
            .store
            .read(|tx| Ok(appeals::get(tx, self.network, appeal.id)?))
            .unwrap()
            .case_id;
        let input = Decide {
            id: appeal.id,
            expected_revision: self.case(case_id).revision,
            outcome,
            reason: "Reviewed on appeal".into(),
            response: "We checked the logs".into(),
        };
        let confirmation = Confirmation {
            requester,
            reviewer,
            permanent: false,
        };
        self.store
            .write(|tx| Ok(appeals::decide(tx, self.network, confirmation, &input, at)?))
            .map_err(Into::into)
    }

    fn allowed(&self, subject: PlayerRef, check: Check, at: Timestamp) -> bool {
        let query = PreviewPolicy {
            context: CheckContext::new(subject, check),
            at: Some(at),
        };
        self.store
            .read(|tx| Ok(preview(tx, self.network, query)?))
            .unwrap()
            .allowed
    }
}

fn code<T>(result: Result<T, ApiError>) -> Option<ErrorCode> {
    result.err().map(|e| e.code)
}

#[test]
fn an_appeal_only_case_contributes_its_resolution_time() {
    let net = Net::new();
    let p = PlayerRef::generate();
    let id = CaseId::generate();
    let s = net.sanction(p, SanctionKind::Ban, id);
    let a = net.file(p, s, net.now).unwrap();
    let r = net.reviewer;
    let at = after(net.now, 90);
    net.claim(id, r, net.now).unwrap();
    net.decide(a, r, r, Outcome::Uphold, at).unwrap();
    let summary = net
        .store
        .read(|tx| {
            Ok(atoll_moderation::stats::support(
                tx,
                net.network,
                at,
                &Default::default(),
            )?)
        })
        .unwrap();
    assert_eq!(
        (summary.resolved, summary.median_resolution_seconds),
        (1, 90)
    );
}

#[test]
fn insights_count_accepted_statements_and_decisions_once() {
    use atoll_store::insights::{activity, oversight};
    use atoll_types::insights::Range;

    let net = Net::new();
    let end = after(net.now, 120);
    let activity = || {
        net.store
            .read(|tx| activity(tx, net.network, None, Range::Hours24, end))
            .unwrap()
    };
    for (offset, outcome) in [
        (60, Outcome::Uphold),
        (
            30,
            Outcome::Reduce {
                expires_at: after(net.now, 3600),
            },
        ),
        (0, Outcome::Lift),
    ] {
        let at = after(net.now, offset);
        let subject = PlayerRef::generate();
        let report = |reason: &str| {
            net.store
                .write(|tx| {
                    Ok(cases::open(
                        tx,
                        net.network,
                        net.issuer,
                        subject,
                        reason.into(),
                        &[],
                        at,
                    )?)
                })
                .unwrap()
        };
        let id = report("private statement").case_id;
        // A retry is suppressed by the source. A different statement joins.
        assert_eq!(report("private statement").case_id, id);
        assert_eq!(report("additional statement").case_id, id);
        let claimed = net.claim(id, net.issuer, at).unwrap();
        let ban = net.sanction(subject, SanctionKind::Ban, id);
        net.store
            .write(|tx| {
                Ok(cases::edit(
                    tx,
                    net.network,
                    id,
                    claimed.revision,
                    net.issuer,
                    Edit::Resolve(Resolution::Sanctioned(ban), "private note".into()),
                    at,
                )?)
            })
            .unwrap();
        assert_eq!(activity().unresolved, 0);
        let appeal = net.file(subject, ban, at).unwrap();
        net.claim(id, net.reviewer, at).unwrap();
        let open = activity();
        assert_eq!(open.unresolved, 1);
        assert_eq!(open.oldest_seconds, Some(120 - offset));
        net.decide(appeal, net.reviewer, net.reviewer, outcome, at)
            .unwrap();
        assert_eq!(activity().unresolved, 0);
    }

    let check = || {
        let totals = net
            .store
            .read(|tx| oversight(tx, net.network, Range::Hours24, end))
            .unwrap();
        assert_eq!(totals.repeat_reports, 3);
        assert_eq!((totals.upheld, totals.reduced, totals.lifted), (1, 1, 1));
        assert_eq!(totals.reversals, 2);
        let wire = serde_json::to_string(&totals).unwrap();
        for secret in ["private", "pref_", "statement", "We checked the logs"] {
            assert!(!wire.contains(secret));
        }
    };
    check();
    assert_eq!(activity().unresolved, 0);
}

#[test]
fn insights_count_a_new_appeal_after_retention_deleted_the_original_case() {
    use atoll_store::insights;
    use atoll_types::insights::Range;

    let net = Net::new();
    let subject = PlayerRef::generate();
    let id = net
        .store
        .write(|tx| {
            Ok(cases::open(
                tx,
                net.network,
                net.issuer,
                subject,
                "statement".into(),
                &[],
                net.now,
            )?
            .case_id)
        })
        .unwrap();
    let claimed = net.claim(id, net.issuer, net.now).unwrap();
    let ban = net.sanction(subject, SanctionKind::Ban, id);
    let cutoff = after(net.now, 86_400);
    let later = after(cutoff, 86_400);
    net.store
        .write(|tx| {
            cases::edit(
                tx,
                net.network,
                id,
                claimed.revision,
                net.issuer,
                Edit::Resolve(Resolution::Sanctioned(ban), "resolved".into()),
                net.now,
            )?;
            let swept = cases::privacy::retain(tx, later, cutoff, cutoff, cutoff, |_| {
                Ok(cases::privacy::Protection::Ordinary)
            })?;
            assert_eq!(swept.cases_deleted, [(net.network, id)]);
            assert!(insights::open_cases(tx, net.network)?.is_empty());
            Ok(())
        })
        .unwrap();
    net.file(subject, ban, later).unwrap();
    assert_eq!(net.case(id).revision, 1);
    net.store
        .read(|tx| {
            assert_eq!(insights::open_cases(tx, net.network)?, [id]);
            let report = insights::activity(tx, net.network, None, Range::Days90, later)?;
            assert_eq!((report.unresolved, report.oldest_seconds), (1, Some(0)));
            Ok(())
        })
        .unwrap();
}

#[test]
fn standing_respects_the_start_boundary() {
    let net = Net::new();
    let p = PlayerRef::generate();
    let start = after(net.now, 60);
    net.scheduled(
        p,
        SanctionKind::Ban,
        CaseId::generate(),
        start,
        Some(after(start, 3600)),
    );
    let active = |at| {
        net.store
            .read(|tx| Ok(appeals::standing(tx, net.network, p, at)?[0].active))
            .unwrap()
    };
    assert!(!active(net.now));
    assert!(active(start));
}

#[test]
fn only_the_sanctioned_player_appeals_within_the_limits() {
    let net = Net::new();
    let player = PlayerRef::generate();
    let case_id = CaseId::generate();
    let ban = net.sanction(player, SanctionKind::Ban, case_id);
    // Another player cannot appeal or even confirm the sanction exists.
    assert_eq!(
        code(net.file(PlayerRef::generate(), ban, net.now)),
        Some(ErrorCode::NotFound)
    );
    assert_eq!(
        code(net.file(player, SanctionId::generate(), net.now)),
        Some(ErrorCode::NotFound)
    );
    let appeal = net.file(player, ban, net.now).unwrap();
    assert!(appeal.outcome.is_none());
    // One pending appeal per sanction.
    assert_eq!(
        code(net.file(player, ban, net.now)),
        Some(ErrorCode::Conflict)
    );
    // A sanction without a reported case still gets a case for its appeal.
    let case = net.case(case_id);
    assert_eq!(case.status, Status::Open);
    assert!(
        matches!(case.timeline[0].kind, EventKind::AppealFiled { appeal: id, sanction, .. } if id == appeal.id && sanction == ban)
    );

    net.claim(case_id, net.reviewer, net.now).unwrap();
    net.decide(appeal, net.reviewer, net.reviewer, Outcome::Uphold, net.now)
        .unwrap();
    // A decision starts the cooldown.
    let soon = after(net.now, 3600);
    assert_eq!(
        code(net.file(player, ban, soon)),
        Some(ErrorCode::RateLimited)
    );
    let mut at = net.now;
    for _ in 1..MAX_APPEALS {
        at = at.checked_add(COOLDOWN).unwrap();
        let appeal = net.file(player, ban, at).unwrap();
        net.claim(case_id, net.other, at).unwrap();
        net.decide(appeal, net.other, net.other, Outcome::Uphold, at)
            .unwrap();
    }
    let later = at.checked_add(COOLDOWN).unwrap();
    assert_eq!(
        code(net.file(player, ban, later)),
        Some(ErrorCode::RateLimited)
    );
    let standing = net
        .store
        .read(|tx| Ok(appeals::standing(tx, net.network, player, later)?))
        .unwrap();
    assert_eq!(standing.len(), 1);
    assert_eq!(standing[0].appeals.len(), MAX_APPEALS);
    assert!(!standing[0].appealable);
    assert_eq!(
        standing[0].appeals[0].response.as_deref(),
        Some("We checked the logs")
    );
}

#[test]
fn a_direct_lift_cannot_strand_an_appeal() {
    let net = Net::new();
    let p = PlayerRef::generate();
    let id = CaseId::generate();
    let s = net.sanction(p, SanctionKind::Ban, id);
    let a = net.file(p, s, net.now).unwrap();
    let r = net.reviewer;
    let revoke = atoll_types::sanctions::Revoke {
        subject: p,
        id: s,
        expected_revision: net.revision(p),
        reason: "Reviewed".into(),
    };
    let parties = Confirmation {
        requester: r,
        reviewer: r,
        permanent: false,
    };
    let preview = net.store.read(|tx| {
        Ok(atoll_moderation::decisions::inspect(
            tx,
            net.network,
            r,
            Change::Revoke(&revoke),
            net.now,
        )?)
    });
    assert_eq!(
        code(preview.map_err(ApiError::from)),
        Some(ErrorCode::Conflict)
    );
    let result = net.store.write(|tx| {
        Ok(commit(
            tx,
            net.network,
            parties,
            Change::Revoke(&revoke),
            net.now,
        )?)
    });
    assert_eq!(
        code(result.map_err(ApiError::from)),
        Some(ErrorCode::Conflict)
    );
    net.claim(id, r, net.now).unwrap();
    net.decide(a, r, r, Outcome::Lift, net.now).unwrap();
    assert!(net.allowed(p, Check::Login, net.now));
}

#[test]
fn only_independent_staff_can_lift_a_contested_ban_after_its_case_was_purged() {
    use atoll_moderation::privacy as sanctions;
    use atoll_store::{Table, WriteTransaction};
    let net = Net::new();
    let subject = PlayerRef::generate();
    let case = CaseId::generate();
    let id = net.scheduled(subject, SanctionKind::Ban, case, net.now, None);
    net.file(subject, id, net.now).unwrap();
    let table: Table<(NetworkId, CaseId), cases::Case> = Table::new("moderation.cases", 1);
    net.store
        .write(|tx| {
            tx.delete(table, &(net.network, case), None)?;
            Ok(())
        })
        .unwrap();
    let revoke = atoll_types::sanctions::Revoke {
        subject,
        id,
        expected_revision: net.revision(subject),
        reason: "Reviewed".into(),
    };
    let lift = |requester, reviewer, permanent| {
        let parties = Confirmation {
            requester,
            reviewer,
            permanent,
        };
        net.store
            .write(|tx| {
                Ok(commit(
                    tx,
                    net.network,
                    parties,
                    Change::Revoke(&revoke),
                    net.now,
                )?)
            })
            .map_err(ApiError::from)
    };
    let r = net.reviewer;
    assert_eq!(code(lift(net.issuer, r, true)), Some(ErrorCode::Forbidden));
    assert_eq!(code(lift(r, net.issuer, true)), Some(ErrorCode::Forbidden));
    assert_eq!(code(lift(r, r, false)), Some(ErrorCode::Forbidden));
    assert!(!net.allowed(subject, Check::Login, net.now));
    lift(r, r, true).unwrap();
    assert!(net.allowed(subject, Check::Login, net.now));

    // As with a direct lift on older versions, no verdict is possible now.
    // The pending appeal must not retain the revoked sanction indefinitely.
    let later = after(net.now, 86_400);
    net.store
        .write(|tx| {
            let ordinary = |_| Ok(sanctions::Protection::Ordinary);
            assert_eq!(sanctions::preview(tx, later, net.now, ordinary)?, 1);
            assert_eq!(
                sanctions::retain(tx, later, net.now, ordinary)?,
                [(net.network, id)]
            );
            Ok(())
        })
        .unwrap();
}

#[test]
fn the_issuer_can_never_claim_or_decide_the_appeal() {
    let net = Net::new();
    let player = PlayerRef::generate();
    let case_id = CaseId::generate();
    let ban = net.sanction(player, SanctionKind::Ban, case_id);
    let appeal = net.file(player, ban, net.now).unwrap();
    assert_eq!(
        code(net.claim(case_id, net.issuer, net.now)),
        Some(ErrorCode::Forbidden)
    );
    // An unclaimed appeal cannot be decided, even by an independent reviewer.
    assert_eq!(
        code(net.decide(
            appeal.clone(),
            net.reviewer,
            net.reviewer,
            Outcome::Lift,
            net.now
        )),
        Some(ErrorCode::Forbidden)
    );
    net.claim(case_id, net.reviewer, net.now).unwrap();
    // Neither as requester nor as confirming reviewer, whatever the outcome.
    for outcome in [Outcome::Uphold, Outcome::Lift] {
        assert_eq!(
            code(net.decide(appeal.clone(), net.reviewer, net.issuer, outcome, net.now)),
            Some(ErrorCode::Forbidden)
        );
    }
    assert_eq!(
        code(net.decide(
            appeal.clone(),
            net.issuer,
            net.reviewer,
            Outcome::Lift,
            net.now
        )),
        Some(ErrorCode::Forbidden)
    );
    // The ordinary case resolution cannot bypass the pending appeal.
    let revision = net.case(case_id).revision;
    let resolve = net.store.write(|tx| {
        Ok(cases::edit(
            tx,
            net.network,
            case_id,
            revision,
            net.reviewer,
            Edit::Resolve(Resolution::NoAction, "closing".into()),
            net.now,
        )?)
    });
    assert_eq!(
        code(resolve.map_err(ApiError::from)),
        Some(ErrorCode::Conflict)
    );
    assert!(!net.allowed(player, Check::Login, net.now));
    net.decide(appeal, net.reviewer, net.reviewer, Outcome::Lift, net.now)
        .unwrap();
    assert!(net.allowed(player, Check::Login, net.now));
}

#[test]
fn an_issuer_claim_is_released_when_the_appeal_reopens_a_case() {
    let net = Net::new();
    let player = PlayerRef::generate();
    let filed = net
        .store
        .write(|tx| {
            Ok(cases::report(
                tx,
                net.network,
                Filing {
                    statement: CaseId::generate(),
                    reporter: Reporter::Player(PlayerRef::generate()),
                    subject: player,
                    reason: "griefing".into(),
                    evidence: vec![],
                    at: net.now,
                },
            )?)
        })
        .unwrap();
    net.claim(filed.case_id, net.issuer, net.now).unwrap();
    let ban = net.sanction(player, SanctionKind::Ban, filed.case_id);
    net.file(player, ban, net.now).unwrap();
    let case = net.case(filed.case_id);
    assert_eq!(case.status, Status::Open);
    assert_eq!(case.assignee, None);
}

#[test]
fn the_last_pending_appeal_closes_the_case() {
    let mut net = Net::new();
    let p = PlayerRef::generate();
    let id = CaseId::generate();
    let file = |net: &Net| {
        let s = net.sanction(p, SanctionKind::Ban, id);
        net.file(p, s, net.now).unwrap()
    };
    let a = file(&net);
    std::mem::swap(&mut net.issuer, &mut net.other);
    let b = file(&net);
    assert_eq!(
        code(net.claim(id, net.other, net.now)),
        Some(ErrorCode::Forbidden)
    );
    let r = net.reviewer;
    net.claim(id, r, net.now).unwrap();
    let decide = |a| net.decide(a, r, r, Outcome::Uphold, net.now).unwrap().case;
    assert_eq!(decide(b).status, Status::Claimed);
    assert_eq!(decide(a).status, Status::Resolved);
    assert_eq!(code(net.claim(id, r, net.now)), Some(ErrorCode::Conflict));
}

#[test]
fn a_prematurely_closed_case_can_be_claimed_for_its_remaining_appeal() {
    use atoll_store::{Table, WriteTransaction};
    let net = Net::new();
    let p = PlayerRef::generate();
    let id = CaseId::generate();
    let sanction = net.sanction(p, SanctionKind::Ban, id);
    let appeal = net.file(p, sanction, net.now).unwrap();
    let mut case = net.case(id);
    case.status = Status::Resolved;
    let table: Table<(NetworkId, CaseId), cases::Case> = Table::new("moderation.cases", 1);
    net.store
        .write(|tx| {
            tx.put(table, &(net.network, id), &case, None)?;
            Ok(())
        })
        .unwrap();
    let r = net.reviewer;
    net.claim(id, r, net.now).unwrap();
    let result = net.decide(appeal, r, r, Outcome::Uphold, net.now).unwrap();
    assert_eq!(result.case.status, Status::Resolved);
}

#[test]
fn reduce_and_lift_change_live_enforcement_and_the_timeline() {
    let net = Net::new();
    let player = PlayerRef::generate();
    let case_id = CaseId::generate();
    let mute = net.sanction(
        player,
        SanctionKind::Mute {
            channels: ["public".to_string()].into(),
        },
        case_id,
    );
    let chat = || Check::Chat {
        channel: "public".into(),
    };
    let hour = after(net.now, 3600);
    assert!(!net.allowed(player, chat(), hour));
    let appeal = net.file(player, mute, net.now).unwrap();
    net.claim(case_id, net.reviewer, net.now).unwrap();
    let end = after(net.now, 60);
    let decided = net
        .decide(
            appeal,
            net.reviewer,
            net.reviewer,
            Outcome::Reduce { expires_at: end },
            net.now,
        )
        .unwrap();
    let (_, receipt) = decided.amendment.unwrap();
    assert_eq!(receipt.id, mute);
    assert!(!net.allowed(player, chat(), net.now));
    assert!(net.allowed(player, chat(), hour));
    assert_eq!(decided.case.status, Status::Resolved);
    let kinds: Vec<_> = decided.case.timeline.iter().map(|e| e.revision).collect();
    assert_eq!(kinds, vec![1, 2, 3]);
    assert!(matches!(
        decided.case.timeline[2].kind,
        EventKind::AppealDecided { by, outcome: Outcome::Reduce { .. }, .. } if by == net.reviewer
    ));

    // A lifted ban admits the player again from the next check on.
    let other = PlayerRef::generate();
    let ban_case = CaseId::generate();
    let ban = net.sanction(other, SanctionKind::Ban, ban_case);
    let later = after(net.now, 10);
    assert!(!net.allowed(other, Check::Login, later));
    let appeal = net.file(other, ban, net.now).unwrap();
    net.claim(ban_case, net.other, net.now).unwrap();
    net.decide(appeal, net.other, net.reviewer, Outcome::Lift, net.now)
        .unwrap();
    assert!(net.allowed(other, Check::Login, later));
    // A lifted sanction cannot be appealed again.
    let far = net.now.checked_add(COOLDOWN).unwrap();
    assert_eq!(
        code(net.file(other, ban, far)),
        Some(ErrorCode::InvalidInput)
    );
}

#[test]
fn erasing_a_reviewer_honors_the_appellants_pending_deletion() {
    let net = Net::new();
    let player = PlayerRef::generate();
    let case = CaseId::generate();
    let ban = net.sanction(player, SanctionKind::Ban, case);
    let appeal = net.file(player, ban, net.now).unwrap();
    net.claim(case, net.reviewer, net.now).unwrap();
    net.decide(appeal, net.reviewer, net.reviewer, Outcome::Uphold, net.now)
        .unwrap();
    let reviewer = privacy::Subject {
        network: net.network,
        player: PlayerId(Default::default()),
        reference: PlayerRef::generate(),
        account: Some(net.reviewer),
    };
    net.store
        .write(|tx| {
            let removed = privacy::erase(tx, reviewer, |_| Ok(privacy::Protection::Pending))?;
            assert_eq!(removed.removed.len(), 1);
            let standing = appeals::standing(tx, net.network, player, net.now)?;
            assert!(standing[0].appeals.is_empty());
            Ok(())
        })
        .unwrap();
}

#[test]
fn an_appeal_keeps_its_sanction_until_the_response_expires() {
    use atoll_moderation::privacy as sanctions;
    let net = Net::new();
    let p = PlayerRef::generate();
    let id = CaseId::generate();
    let s = net.sanction(p, SanctionKind::Ban, id);
    let a = net.file(p, s, net.now).unwrap();
    let late = after(net.now, 400 * 86_400);
    let cutoff = after(net.now, 35 * 86_400);
    let sweep = |cut| {
        net.store
            .write(|tx| {
                Ok(sanctions::retain(tx, late, cut, |_| {
                    Ok(sanctions::Protection::Ordinary)
                })?)
            })
            .unwrap()
    };
    let preview = net
        .store
        .read(|tx| {
            Ok(sanctions::preview(tx, late, cutoff, |_| {
                Ok(sanctions::Protection::Ordinary)
            })?)
        })
        .unwrap();
    assert_eq!(preview, 0);
    assert!(sweep(cutoff).is_empty());
    let r = net.reviewer;
    net.claim(id, r, late).unwrap();
    net.decide(a, r, r, Outcome::Uphold, late).unwrap();
    assert!(sweep(cutoff).is_empty());
    assert_eq!(sweep(late), [(net.network, s)]);
}

#[test]
fn appeal_texts_follow_retention_and_erasure() {
    let net = Net::new();
    let player = PlayerRef::generate();
    let case_id = CaseId::generate();
    let ban = net.sanction(player, SanctionKind::Ban, case_id);
    let appeal = net.file(player, ban, net.now).unwrap();
    let who = privacy::Subject {
        network: net.network,
        player: "00000000-0000-0000-0000-000000000000"
            .parse::<PlayerId>()
            .unwrap(),
        reference: player,
        account: None,
    };
    let ordinary = |_| Ok(privacy::Protection::Ordinary);
    let rows = net
        .store
        .read(|tx| Ok(privacy::export(tx, who, net.now, ordinary)?))
        .unwrap();
    assert_eq!(rows[0]["statement"], "I did not do this");
    // A pending appeal is deferred and survives retention.
    let outcome = net
        .store
        .write(|tx| Ok(privacy::erase(tx, who, ordinary)?))
        .unwrap();
    assert_eq!(outcome.deferred.len(), 1);
    let far = after(net.now, 365 * 24 * 3600);
    let swept = net
        .store
        .write(|tx| Ok(privacy::retain(tx, far, ordinary)?))
        .unwrap();
    assert!(swept.is_empty());

    net.claim(case_id, net.reviewer, net.now).unwrap();
    net.decide(appeal, net.reviewer, net.reviewer, Outcome::Uphold, net.now)
        .unwrap();
    net.store
        .read(|tx| {
            let before = net.now.checked_sub(Duration::from_secs(1)).unwrap();
            let rows = privacy::export(tx, who, before, ordinary)?;
            assert_eq!(rows[0]["outcome"], "uphold");
            assert!(rows[0].get("response").is_none());
            assert!(privacy::export(tx, who, net.now, ordinary)?.is_empty());
            let released = |_| Ok(privacy::Protection::Pending);
            assert!(privacy::export(tx, who, before, released)?.is_empty());
            assert!(privacy::discover(tx, who)?);
            Ok(())
        })
        .unwrap();
    // The reviewer's identity is replaced; the decided appeal goes on erasure.
    let staff = privacy::Subject {
        account: Some(net.reviewer),
        reference: PlayerRef::generate(),
        ..who
    };
    assert!(
        net.store
            .read(|tx| Ok(privacy::discover(tx, staff)?))
            .unwrap()
    );
    net.store
        .write(|tx| Ok(privacy::erase(tx, staff, ordinary)?))
        .unwrap();
    assert!(
        !net.store
            .read(|tx| Ok(privacy::discover(tx, staff)?))
            .unwrap()
    );
    let before = net.now;
    assert_eq!(
        net.store
            .read(|tx| Ok(privacy::preview(tx, before, ordinary)?))
            .unwrap(),
        1
    );
    let removed = net
        .store
        .write(|tx| Ok(privacy::erase(tx, who, ordinary)?))
        .unwrap();
    assert_eq!(removed.removed.len(), 1);
    assert!(
        !net.store
            .read(|tx| Ok(privacy::discover(tx, who)?))
            .unwrap()
    );
    let standing = net
        .store
        .read(|tx| Ok(appeals::standing(tx, net.network, player, net.now)?))
        .unwrap();
    assert!(standing[0].appeals.is_empty());
}

#[test]
fn erasure_settles_a_held_appeal_without_deciding_the_sanction() {
    let net = Net::new();
    let player = PlayerRef::generate();
    let case = CaseId::generate();
    let ban = net.sanction(player, SanctionKind::Ban, case);
    let appeal = net.file(player, ban, net.now).unwrap().id;
    let who = privacy::Subject {
        network: net.network,
        player: PlayerId(Default::default()),
        reference: player,
        account: None,
    };
    net.store
        .write(|tx| {
            privacy::settle(tx, who, net.now)?;
            privacy::erase(tx, who, |_| Ok(privacy::Protection::Held))?;
            let saved = appeals::get(tx, net.network, appeal)?;
            assert_eq!(saved.settled_by_erasure, Some(net.now));
            assert!(saved.verdict.is_none());
            assert!(appeals::list(tx, net.network, true, 10)?.is_empty());
            let closed = cases::get(tx, net.network, case)?;
            assert_eq!(closed.status, Status::Resolved);
            assert!(atoll_store::insights::open_cases(tx, net.network)?.is_empty());
            assert!(matches!(closed.timeline.last().unwrap().kind,
            EventKind::AppealSettledByErasure { appeal: id } if id == appeal));
            assert_eq!(
                privacy::retain(tx, net.now, |_| Ok(privacy::Protection::Pending))?,
                vec![(net.network, appeal)]
            );
            Ok(())
        })
        .unwrap();
}

mod web {
    use super::*;
    use atoll_moderation::appeals::web::{self as codes, Issuer};
    use atoll_store::{ReadTransaction, Table};
    use atoll_types::AppealId;

    fn issuer(net: &Net) -> Issuer {
        Issuer::new(
            net.store.clone(),
            net.network,
            [41; 32],
            "https://play.example.org".into(),
        )
    }

    fn issue(net: &Net, player: PlayerRef, id: SanctionId) -> String {
        let message = issuer(net).issue(player, id, net.now).unwrap().unwrap();
        let code = message
            .strip_prefix("https://play.example.org/appeal\nCode: ")
            .unwrap();
        assert_eq!(code.split('-').map(str::len).collect::<Vec<_>>(), [4, 4, 4]);
        assert!(!code.contains(['O', '0', 'I', '1', 'L']));
        code.to_owned()
    }

    fn status(net: &Net, code: &str, now: Timestamp) -> Result<codes::Status, ApiError> {
        net.store
            .read(|tx| Ok(issuer(net).status(tx, code, "en", now)?))
            .map_err(Into::into)
    }

    fn file(net: &Net, code: &str, statement: &str, round: u8) -> Result<AppealId, ApiError> {
        net.store
            .write(|tx| Ok(issuer(net).file(tx, code, statement, round, net.now)?))
            .map_err(Into::into)
    }

    fn decide(
        net: &Net,
        case: CaseId,
        id: AppealId,
        outcome: Outcome,
        allow: bool,
    ) -> Result<(), ApiError> {
        decide_at(net, case, id, outcome, allow, net.now)
    }

    fn decide_at(
        net: &Net,
        case: CaseId,
        id: AppealId,
        outcome: Outcome,
        allow: bool,
        at: Timestamp,
    ) -> Result<(), ApiError> {
        let claim = net.claim(case, net.reviewer, at)?;
        let decision = Decide {
            id,
            expected_revision: claim.revision,
            outcome,
            reason: "Internal notes".into(),
            response: "We reviewed the record".into(),
        };
        let confirmation = Confirmation {
            requester: net.reviewer,
            reviewer: net.reviewer,
            permanent: false,
        };
        net.store
            .write(|tx| {
                appeals::decide_by_with_retry(
                    tx,
                    net.network,
                    confirmation,
                    Default::default(),
                    &decision,
                    at,
                    allow,
                )?;
                Ok(())
            })
            .map_err(Into::into)
    }

    #[test]
    fn only_a_current_direct_ban_gets_a_stable_code_across_restart() {
        let mut net = Net::new();
        let player = PlayerRef::generate();
        let ban = net.sanction(player, SanctionKind::Ban, CaseId::generate());
        let other = net.sanction(player, SanctionKind::Ban, CaseId::generate());
        let warn = net.sanction(
            player,
            SanctionKind::Mute {
                channels: ["public".into()].into(),
            },
            CaseId::generate(),
        );
        assert!(
            issuer(&net)
                .issue(PlayerRef::generate(), ban, net.now)
                .unwrap()
                .is_none()
        );
        assert!(issuer(&net).issue(player, warn, net.now).unwrap().is_none());
        let first = std::thread::scope(|scope| {
            let one = scope.spawn(|| issue(&net, player, ban));
            let two = scope.spawn(|| issue(&net, player, ban));
            let first = one.join().unwrap();
            assert_eq!(first, two.join().unwrap());
            first
        });
        assert_ne!(first, issue(&net, player, other));
        drop(net.store);
        net.store = Store::open(net._dir.path()).unwrap();
        assert_eq!(first, issue(&net, player, ban));
        let typed = first.to_lowercase().replace('-', " ");
        let view = status(&net, &typed, net.now).unwrap();
        assert_eq!(view.network, "play.example.org");
        assert_eq!(view.reason, "Restricted");
        assert!(view.can_file && !view.pending && view.answer.is_none());
        let end = view.expires_at.unwrap();
        assert_eq!(code(status(&net, &typed, end)), Some(ErrorCode::NotFound));
        assert!(issuer(&net).issue(player, ban, end).unwrap().is_none());
        net.store
            .write(|tx| {
                assert_eq!(codes::preview(tx, end)?, 2);
                assert_eq!(codes::retain(tx, end)?, 2);
                assert_eq!(codes::preview(tx, end)?, 0);
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn rejected_or_rolled_back_posts_leave_no_case_or_filing_and_a_race_has_one_winner() {
        let net = Net::new();
        let player = PlayerRef::generate();
        let case = CaseId::generate();
        let ban = net.sanction(player, SanctionKind::Ban, case);
        let token = issue(&net, player, ban);
        for bad in [
            " ".into(),
            "x".repeat(1001),
            "x\u{202e}y".into(),
            "x\0y".into(),
        ] {
            assert_eq!(
                code(file(&net, &token, &bad, 1)),
                Some(ErrorCode::InvalidInput)
            );
        }
        let failed: atoll_store::Result<()> = net.store.write(|tx| {
            issuer(&net).file(tx, &token, "The audit will fail", 1, net.now)?;
            Err(ApiError::new(ErrorCode::Unavailable, "Audit failed").into())
        });
        assert!(failed.is_err());
        net.store
            .read(|tx| {
                assert!(cases::get(tx, net.network, case).is_err());
                assert!(appeals::list(tx, net.network, false, 10)?.is_empty());
                Ok(())
            })
            .unwrap();
        let statement = "ü".repeat(1000);
        std::thread::scope(|scope| {
            let one = scope.spawn(|| file(&net, &token, &statement, 1));
            let two = scope.spawn(|| file(&net, &token, &statement, 1));
            let results = [one.join().unwrap(), two.join().unwrap()];
            assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
            assert!(
                results
                    .iter()
                    .any(|r| matches!(r, Err(e) if e.code == ErrorCode::Conflict))
            );
        });
        assert!(status(&net, &token, net.now).unwrap().pending);
        assert_eq!(net.case(case).timeline.len(), 1);
        assert!(matches!(
            net.case(case).timeline[0].kind,
            EventKind::AppealFiled {
                via: Some(Via::Code),
                ..
            }
        ));
        assert_eq!(
            code(net.claim(case, net.issuer, net.now)),
            Some(ErrorCode::Forbidden)
        );
    }

    #[test]
    fn a_reviewed_retry_is_single_use_and_a_lift_leaves_only_a_short_receipt() {
        let net = Net::new();
        let player = PlayerRef::generate();
        let case = CaseId::generate();
        let ban = net.sanction(player, SanctionKind::Ban, case);
        let token = issue(&net, player, ban);
        let first = file(&net, &token, "Check\r\nthe time", 1).unwrap();
        let end = after(net.now, 3600);
        decide(&net, case, first, Outcome::Reduce { expires_at: end }, true).unwrap();
        let view = status(&net, &token, net.now).unwrap();
        assert_eq!(view.expires_at, Some(end));
        assert!(view.can_file && view.round == 2);
        assert_eq!(
            code(file(&net, &token, "Old POST", 1)),
            Some(ErrorCode::Conflict)
        );
        let second = file(&net, &token, "Another detail", 2).unwrap();
        assert_eq!(
            code(decide(&net, case, second, Outcome::Uphold, true)),
            Some(ErrorCode::InvalidInput)
        );
        net.store
            .read(|tx| {
                assert_eq!(
                    appeals::get(tx, net.network, first)?.statement,
                    "Check the time"
                );
                Ok(())
            })
            .unwrap();
        decide(&net, case, second, Outcome::Lift, false).unwrap();
        assert!(net.allowed(player, Check::Login, net.now));
        let view = status(&net, &token, net.now).unwrap();
        assert!(!view.active && !view.can_file && view.reason.is_empty());
        assert_eq!(
            view.answer,
            Some((Outcome::Lift, "We reviewed the record".into()))
        );
        assert!(file(&net, &token, "Again", 3).is_err());
        assert!(status(&net, &token, after(net.now, 86400)).is_err());
    }

    #[test]
    fn nobody_is_invited_to_appeal_a_ban_that_has_ended() {
        let net = Net::new();
        let player = PlayerRef::generate();
        let case = CaseId::generate();
        let ban = net.sanction(player, SanctionKind::Ban, case);
        let token = issue(&net, player, ban);
        let id = file(&net, &token, "Please check", 1).unwrap();
        let end = status(&net, &token, net.now).unwrap().expires_at.unwrap();
        let claim = net.claim(case, net.reviewer, net.now).unwrap();
        let answer = Decide {
            id,
            expected_revision: claim.revision,
            outcome: Outcome::Uphold,
            reason: "Internal notes".into(),
            response: "Tell us more".into(),
        };
        let plan = |at| {
            net.store
                .read(|tx| {
                    let review = appeals::inspect(tx, net.network, net.reviewer, &answer, at)?;
                    Ok(review.check_retry(answer.outcome)?)
                })
                .map_err(ApiError::from)
        };
        // The ban can also run out between the question and the confirmation.
        plan(end.checked_sub(Duration::from_secs(1)).unwrap()).unwrap();
        assert_eq!(code(plan(end)), Some(ErrorCode::InvalidInput));
        let invited = decide_at(&net, case, id, Outcome::Uphold, true, end);
        assert_eq!(code(invited), Some(ErrorCode::InvalidInput));
        decide_at(&net, case, id, Outcome::Uphold, false, end).unwrap();
    }

    #[test]
    fn a_kept_first_answer_does_not_return_when_the_second_is_deleted() {
        let net = Net::new();
        let player = PlayerRef::generate();
        let case = CaseId::generate();
        let ban = net.sanction(player, SanctionKind::Ban, case);
        let token = issue(&net, player, ban);
        let first = file(&net, &token, "Please check", 1).unwrap();
        decide(&net, case, first, Outcome::Uphold, true).unwrap();
        let second = file(&net, &token, "Another detail", 2).unwrap();
        decide(&net, case, second, Outcome::Uphold, false).unwrap();
        assert!(status(&net, &token, net.now).unwrap().answer.is_some());
        let removed = net
            .store
            .write(|tx| {
                Ok(privacy::retain(tx, net.now, |(_, id)| {
                    Ok(if id == first {
                        privacy::Protection::Held
                    } else {
                        privacy::Protection::Ordinary
                    })
                })?)
            })
            .unwrap();
        assert_eq!(removed, [(net.network, second)]);
        let view = status(&net, &token, net.now).unwrap();
        assert!(view.answer.is_none() && !view.pending && !view.can_file);
    }

    #[test]
    fn taking_back_an_ended_ban_does_not_revive_its_code() {
        let net = Net::new();
        let player = PlayerRef::generate();
        let case = CaseId::generate();
        let ban = net.sanction(player, SanctionKind::Ban, case);
        let token = issue(&net, player, ban);
        let id = file(&net, &token, "Please check", 1).unwrap();
        // The ban runs out before anybody answers, and no sweep runs until then.
        let end = status(&net, &token, net.now).unwrap().expires_at.unwrap();
        let late = after(end, 60);
        decide_at(&net, case, id, Outcome::Lift, false, late).unwrap();
        assert_eq!(code(status(&net, &token, late)), Some(ErrorCode::NotFound));
        let expired = net.store.read(|tx| Ok(codes::preview(tx, late)?)).unwrap();
        assert_eq!(expired, 1);
    }

    #[test]
    fn an_earlier_appeal_in_another_way_still_counts_after_its_sweep() {
        let past: Table<(NetworkId, SanctionId), Via> = Table::new("moderation.appeals.past", 1);
        let ordinary = |_| Ok(privacy::Protection::Ordinary);
        let net = Net::new();
        let player = PlayerRef::generate();
        let case = CaseId::generate();
        let ban = net.sanction(player, SanctionKind::Ban, case);
        let token = issue(&net, player, ban);
        let earlier = net.file(player, ban, net.now).unwrap();
        assert!(!status(&net, &token, net.now).unwrap().can_file);
        net.claim(case, net.reviewer, net.now).unwrap();
        let staff = net.reviewer;
        net.decide(earlier, staff, staff, Outcome::Uphold, net.now)
            .unwrap();
        net.store
            .write(|tx| {
                assert_eq!(privacy::retain(tx, net.now, ordinary)?.len(), 1);
                assert_eq!(tx.scan(past)?.len(), 1);
                Ok(())
            })
            .unwrap();
        assert!(!status(&net, &token, net.now).unwrap().can_file);
        assert_eq!(
            code(file(&net, &token, "Please check", 1)),
            Some(ErrorCode::Conflict)
        );
        // What remains goes with the ban, and an appeal that outlives the ban
        // leaves nothing behind.
        let ended = after(net.now, 365 * 24 * 3600);
        let later = after(net.now, COOLDOWN.as_secs());
        let kept = net.file(player, ban, later).unwrap();
        net.claim(case, staff, later).unwrap();
        net.decide(kept, staff, staff, Outcome::Uphold, later)
            .unwrap();
        net.store
            .write(|tx| {
                let sanctions = atoll_moderation::privacy::retain(tx, ended, ended, |_| {
                    Ok(privacy::Protection::Ordinary)
                })?;
                assert_eq!(sanctions, [(net.network, ban)]);
                assert!(tx.scan(past)?.is_empty());
                assert_eq!(privacy::retain(tx, ended, ordinary)?.len(), 1);
                assert!(tx.scan(past)?.is_empty());
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn a_sweep_does_not_grant_another_filing_and_erasure_revokes_the_code() {
        let net = Net::new();
        let player = PlayerRef::generate();
        let case = CaseId::generate();
        let ban = net.sanction(player, SanctionKind::Ban, case);
        let token = issue(&net, player, ban);
        let first = file(&net, &token, "Please check", 1).unwrap();
        decide(&net, case, first, Outcome::Uphold, false).unwrap();
        let view = status(&net, &token, net.now).unwrap();
        assert_eq!(
            view.answer,
            Some((Outcome::Uphold, "We reviewed the record".into()))
        );
        assert!(!view.can_file);
        assert!(file(&net, &token, "Again", 2).is_err());
        let later = net.now.checked_add(COOLDOWN).unwrap();
        assert_eq!(
            code(net.file(player, ban, later)),
            Some(ErrorCode::RateLimited)
        );
        net.store
            .write(|tx| {
                privacy::retain(tx, net.now, |_| Ok(privacy::Protection::Ordinary))?;
                Ok(())
            })
            .unwrap();
        assert!(!status(&net, &token, net.now).unwrap().can_file);
        assert_eq!(
            code(net.file(player, ban, later)),
            Some(ErrorCode::RateLimited)
        );
        net.store
            .read(|tx| {
                let standing = appeals::standing(tx, net.network, player, later)?;
                assert!(!standing[0].appealable);
                assert!(standing[0].appeals.is_empty());
                Ok(())
            })
            .unwrap();
        erase(&net, player);
        assert!(status(&net, &token, net.now).is_err());
        assert!(!net.allowed(player, Check::Login, net.now));
        assert_ne!(issue(&net, player, ban), token);
        nothing_left(&net, player, ban);
    }

    #[test]
    fn a_new_code_after_an_erasure_does_not_grant_another_filing() {
        for invited in [None, Some(false), Some(true)] {
            let net = Net::new();
            let player = PlayerRef::generate();
            let case = CaseId::generate();
            let ban = net.sanction(player, SanctionKind::Ban, case);
            let token = issue(&net, player, ban);
            let first = file(&net, &token, "Please check", 1).unwrap();
            if let Some(allow) = invited {
                decide(&net, case, first, Outcome::Uphold, allow).unwrap();
                assert_eq!(status(&net, &token, net.now).unwrap().can_file, allow);
            }
            erase(&net, player);
            assert!(status(&net, &token, net.now).is_err());
            nothing_left(&net, player, ban);
        }
    }

    /// What the privacy registry does for a player who is still banned.
    fn erase(net: &Net, player: PlayerRef) {
        let who = privacy::Subject {
            network: net.network,
            player: PlayerId(Default::default()),
            reference: player,
            account: None,
        };
        net.store
            .write(|tx| {
                privacy::settle(tx, who, net.now)?;
                privacy::erase(tx, who, |_| Ok(privacy::Protection::Ordinary))?;
                atoll_moderation::privacy::erase(tx, who, net.now, |_| {
                    Ok(privacy::Protection::Ordinary)
                })?;
                Ok(())
            })
            .unwrap();
    }

    /// The code of the next refusal works, but nothing can be sent any more.
    fn nothing_left(net: &Net, player: PlayerRef, ban: SanctionId) {
        let token = issue(net, player, ban);
        let view = status(net, &token, net.now).unwrap();
        assert!(view.active && !view.can_file && !view.pending && view.answer.is_none());
        for round in [1, 2] {
            assert_eq!(
                code(file(net, &token, "Again", round)),
                Some(ErrorCode::Conflict)
            );
        }
        let later = net.now.checked_add(COOLDOWN).unwrap();
        assert_eq!(
            code(net.file(player, ban, later)),
            Some(ErrorCode::RateLimited)
        );
    }
}
