//! Decision limits and independently reversible restrictions under a fixed clock.
#![cfg(test)]

use std::{net::Ipv4Addr, time::Duration};

use atoll_moderation::{
    decisions::{
        Change, Confirmation, INDEPENDENT_ADVICE, Managers, NetworkPolicy, RoleLimits, commit,
        commit_by, configure, explain, list, preview,
    },
    feed::Feed,
    policy::{address_range, address_tokens},
};
use atoll_store::{Storage, Store};
use atoll_types::{
    AccountId, ApiError, CaseId, ErrorCode, GroupId, NetworkId, Timestamp,
    moderation::{Check, CheckContext, Explanation, SanctionKind, SanctionScope},
    players::PlayerRef,
    sanctions::{Explain, Issue, List, PreviewPolicy, Receipt, Reduce, Revoke},
};

fn after(start: Timestamp, seconds: u64) -> Timestamp {
    start.checked_add(Duration::from_secs(seconds)).unwrap()
}

fn ban(subject: PlayerRef, now: Timestamp) -> Issue {
    Issue {
        subject,
        expected_revision: 0,
        case_id: CaseId::generate(),
        reason: "Synthetic policy violation".into(),
        address: None,
        kind: SanctionKind::Ban,
        scope: SanctionScope::Network,
        explanation: Explanation::plain("Access suspended"),
        starts_at: now,
        expires_at: Some(after(now, 60)),
    }
}

fn submit(
    store: &Store,
    network: NetworkId,
    now: Timestamp,
    requester: AccountId,
    reviewer: AccountId,
    change: Change<'_>,
) -> Result<Receipt, ApiError> {
    let confirmation = Confirmation {
        requester,
        reviewer,
        permanent: false,
    };
    store
        .write(|tx| Ok(commit(tx, network, confirmation, change, now)?))
        .map_err(Into::into)
}

fn rejected(result: Result<Receipt, ApiError>, expected: ErrorCode) {
    assert_eq!(result.err().map(|e| e.code), Some(expected));
}

#[test]
fn rank_scope_duration_and_revision_are_checked_before_writing() -> atoll_store::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let network = NetworkId::generate();
    let now = Timestamp::now();
    let group = SanctionScope::Group(GroupId::generate());
    let mut policy = NetworkPolicy::default();
    let [actor, peer, senior, junior] = std::array::from_fn(|_| PlayerRef::generate());
    for (player, rank) in [(actor, 2), (peer, 2), (senior, 3), (junior, 1)] {
        let account = AccountId::generate();
        let mut limits = RoleLimits::network(rank, 60);
        limits.scopes = vec![group.clone()];
        policy.staff.insert(account, limits);
        policy.bindings.insert(player, account);
    }
    store.write(|tx| Ok(configure(tx, network, &policy, 0)?))?;
    let issuer = policy.bindings[&actor];
    let issue = |input: &Issue| submit(&store, network, now, issuer, issuer, Change::Issue(input));
    let mut input = ban(junior, now);
    rejected(issue(&input), ErrorCode::Forbidden);
    input.scope = SanctionScope::Group(GroupId::generate());
    rejected(issue(&input), ErrorCode::Forbidden);
    input.scope = group;
    for subject in [actor, peer, senior] {
        input.subject = subject;
        rejected(issue(&input), ErrorCode::Forbidden);
    }
    input.subject = junior;
    input.expires_at = after(now, 60).checked_add(Duration::from_nanos(1));
    rejected(issue(&input), ErrorCode::Forbidden);
    input.expires_at = Some(now);
    rejected(issue(&input), ErrorCode::InvalidInput);
    input.expires_at = Some(after(now, 60));
    assert_eq!(issue(&input)?.revision, 1);
    rejected(issue(&input), ErrorCode::Conflict);
    assert_eq!(Feed::new(store, network).snapshot()?.head, 1);
    Ok(())
}

#[test]
fn address_authority_is_required_for_both_parties_and_preserves_staff_protection()
-> atoll_store::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let network = NetworkId::generate();
    let now = Timestamp::now();
    let issuer = AccountId::generate();
    let reviewer = AccountId::generate();
    let protected = PlayerRef::generate();
    let mut limits = RoleLimits::network(2, 60);
    limits.address_ranges = true;
    let policy = NetworkPolicy {
        staff: [(issuer, limits), (reviewer, RoleLimits::network(2, 60))].into(),
        bindings: [(protected, reviewer)].into(),
    };
    store.write(|tx| Ok(configure(tx, network, &policy, 0)?))?;
    let peer = Ipv4Addr::LOCALHOST.into();
    let mut input = ban(PlayerRef::generate(), now);
    input.address = Some(address_range(&[0; 32], network, peer, 24)?);
    let issue = |from, by| submit(&store, network, now, from, by, Change::Issue(&input));
    rejected(issue(issuer, reviewer), ErrorCode::Forbidden);
    rejected(issue(reviewer, issuer), ErrorCode::Forbidden);
    let first = issue(issuer, issuer)?;
    for (subject, allowed) in [(protected, true), (PlayerRef::generate(), false)] {
        let mut context = CheckContext::new(subject, Check::Login);
        context.addresses = address_tokens(&[0; 32], network, peer);
        let query = PreviewPolicy {
            context,
            at: Some(now),
        };
        let result = store.read(|tx| Ok(preview(tx, network, query)?))?;
        assert_eq!(result.allowed, allowed);
        assert!(!result.incomplete);
    }
    let later = after(now, 60);
    let mut replacement = ban(input.subject, later);
    replacement.expected_revision = first.revision;
    submit(
        &store,
        network,
        later,
        issuer,
        issuer,
        Change::Issue(&replacement),
    )?;
    let snapshot = Feed::new(store.clone(), network).snapshot()?;
    assert_eq!(snapshot.policies[&input.subject].restrictions.len(), 1);
    // Historical inspection still knows the expired terms, without revealing
    // which staff characters were exempt from secondary matches.
    let details = store.read(|tx| Ok(explain(tx, network, Explain { id: first.id })?))?;
    assert_eq!(details.sanction.original.address, input.address);
    assert!(details.sanction.original.address_exemptions.is_empty());
    Ok(())
}

#[test]
fn a_timed_reduction_checks_the_proposed_end() -> atoll_store::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let n = NetworkId::generate();
    let at = Timestamp::now();
    let (a, b) = (AccountId::generate(), AccountId::generate());
    let policy = NetworkPolicy {
        staff: [
            (a, RoleLimits::network(2, 60)),
            (b, RoleLimits::network(2, 10)),
        ]
        .into(),
        bindings: Default::default(),
    };
    store.write(|tx| Ok(configure(tx, n, &policy, 0)?))?;
    let subject = PlayerRef::generate();
    let first = submit(&store, n, at, a, a, Change::Issue(&ban(subject, at)))?;
    let reduce = |seconds| {
        let r = Reduce {
            subject,
            id: first.id,
            expected_revision: 1,
            expires_at: after(at, seconds),
            reason: "Review".into(),
        };
        submit(&store, n, at, b, b, Change::Reduce(&r))
    };
    rejected(reduce(11), ErrorCode::Forbidden);
    assert_eq!(reduce(10)?.revision, 2);
    Ok(())
}

#[test]
fn a_role_shortens_a_ban_that_is_older_than_its_limit() -> atoll_store::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let network = NetworkId::generate();
    let now = Timestamp::now();
    let subject = PlayerRef::generate();
    let [issuer, reviewer] = std::array::from_fn(|_| AccountId::generate());
    let policy = NetworkPolicy {
        staff: [issuer, reviewer]
            .map(|id| (id, RoleLimits::network(2, 60)))
            .into(),
        bindings: Default::default(),
    };
    store.write(|tx| Ok(configure(tx, network, &policy, 0)?))?;
    let decide = |by, at, change: Change<'_>| {
        let confirmation = Confirmation {
            requester: by,
            reviewer: by,
            permanent: true,
        };
        store
            .write(|tx| Ok(commit(tx, network, confirmation, change, at)?))
            .map_err(ApiError::from)
    };
    let mut endless = ban(subject, now);
    endless.expires_at = None;
    let first = decide(issuer, now, Change::Issue(&endless))?;
    // Much later than any length this role may set.
    let later = after(now, 5_000);
    let shorten = |seconds| Reduce {
        subject,
        id: first.id,
        expected_revision: 1,
        expires_at: after(later, seconds),
        reason: "Review".into(),
    };
    let long = decide(reviewer, later, Change::Reduce(&shorten(61)));
    rejected(long, ErrorCode::Forbidden);
    assert_eq!(
        decide(reviewer, later, Change::Reduce(&shorten(60)))?.revision,
        2
    );
    Ok(())
}

#[test]
fn independent_review_preserves_overlapping_terms_and_original_history() -> atoll_store::Result<()>
{
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let network = NetworkId::generate();
    let now = Timestamp::now();
    let subject = PlayerRef::generate();
    let group = GroupId::generate();
    let [issuer, reviewer] = std::array::from_fn(|_| AccountId::generate());
    let policy = NetworkPolicy {
        staff: [issuer, reviewer]
            .map(|id| (id, RoleLimits::network(2, 60)))
            .into(),
        bindings: Default::default(),
    };
    let version = store.write(|tx| Ok(configure(tx, network, &policy, 0)?))?;
    let decide = |by, change: Change<'_>| submit(&store, network, now, issuer, by, change);
    let mut input = ban(subject, now);
    let network_ban = decide(issuer, Change::Issue(&input))?;
    input.scope = SanctionScope::Group(group);
    input.expected_revision = network_ban.revision;
    let group_ban = decide(issuer, Change::Issue(&input))?;
    input.kind = SanctionKind::Mute {
        channels: ["direct".into()].into(),
    };
    input.explanation = Explanation::plain("Direct messages disabled");
    input.expected_revision = group_ban.revision;
    let group_mute = decide(issuer, Change::Issue(&input))?;
    input.scope = SanctionScope::Network;
    input.expected_revision = group_mute.revision;
    let network_mute = decide(issuer, Change::Issue(&input))?;

    let check = |check, seconds| {
        let mut context = CheckContext::new(subject, check);
        context.group = Some(group);
        let query = PreviewPolicy {
            context,
            at: Some(after(now, seconds)),
        };
        store.read(|tx| Ok(preview(tx, network, query)?))
    };
    let direct = || Check::Chat {
        channel: "direct".into(),
    };
    assert_eq!(check(direct(), 0)?.effects.len(), 4);
    let mut reduction = Reduce {
        subject,
        id: network_ban.id,
        expected_revision: network_mute.revision,
        expires_at: after(now, 15),
        reason: "Shorten after review".into(),
    };
    let conflicted = decide(issuer, Change::Reduce(&reduction)).err().unwrap();
    assert_eq!(conflicted.code, ErrorCode::Forbidden);
    assert_eq!(conflicted.guidance(), Some(INDEPENDENT_ADVICE));
    for seconds in [0, 60, 61] {
        reduction.expires_at = after(now, seconds);
        rejected(
            decide(reviewer, Change::Reduce(&reduction)),
            ErrorCode::InvalidInput,
        );
    }
    reduction.expires_at = after(now, 15);
    let reduced = decide(reviewer, Change::Reduce(&reduction))?;
    assert_eq!(check(Check::Login, 15)?.effects[0].id, group_ban.id);
    let mut revoke = Revoke {
        subject,
        id: group_ban.id,
        expected_revision: reduced.revision,
        reason: "Withdraw after review".into(),
    };
    rejected(
        decide(issuer, Change::Revoke(&revoke)),
        ErrorCode::Forbidden,
    );
    let withdrawn = decide(reviewer, Change::Revoke(&revoke))?;
    rejected(
        decide(reviewer, Change::Revoke(&revoke)),
        ErrorCode::Conflict,
    );
    revoke.expected_revision = withdrawn.revision;
    rejected(
        decide(reviewer, Change::Revoke(&revoke)),
        ErrorCode::Conflict,
    );
    assert_eq!(check(Check::Transfer, 14)?.effects[0].id, network_ban.id);
    assert!(check(Check::Transfer, 15)?.allowed);
    assert_eq!(check(direct(), 15)?.effects.len(), 2);
    revoke.id = group_mute.id;
    let last = decide(reviewer, Change::Revoke(&revoke))?;
    assert_eq!(check(direct(), 59)?.effects[0].id, network_mute.id);
    assert!(check(direct(), 60)?.allowed);
    drop(store);

    let store = Store::open(dir.path())?;
    assert_eq!(Feed::new(store.clone(), network).snapshot()?.head, 7);
    store.read(|tx| {
        let history = list(tx, network, List { subject, after: 0 })?;
        assert_eq!(history.subject_revision, Some(last.revision));
        assert_eq!(history.items.len(), 4);
        let first = explain(tx, network, Explain { id: network_ban.id })?;
        assert_eq!(first.sanction.original.expires_at, Some(after(now, 60)));
        assert_eq!(
            first.sanction.original.explanation,
            Explanation::plain("Access suspended")
        );
        assert_eq!(first.sanction.issuance.policy_revision, version);
        assert_eq!(first.current.unwrap().expires_at, Some(after(now, 15)));
        assert_eq!(
            first.sanction.adjustments[0].decision.confirmed_by,
            reviewer
        );
        let removed = explain(tx, network, Explain { id: group_ban.id })?;
        assert!(removed.current.is_none());
        assert_eq!(
            removed.sanction.adjustments[0].decision.revision,
            withdrawn.revision
        );
        Ok(())
    })
}

#[test]
fn only_one_person_with_the_rights_of_an_owner_reverses_their_own_decision()
-> atoll_store::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let network = NetworkId::generate();
    let now = "2026-01-01T00:00:00Z".parse().unwrap();
    let [owner, other] = [AccountId::generate(), AccountId::generate()];
    let subject = PlayerRef::generate();
    let issue = ban(subject, now);
    // One of them asked for the ban and the other one confirmed it.
    let issued = submit(&store, network, now, owner, other, Change::Issue(&issue))?;
    let revoke = Revoke {
        subject,
        id: issued.id,
        expected_revision: issued.revision,
        reason: "My mistake".into(),
    };
    let submit = |requester, reviewer, owner| {
        let confirmation = Confirmation {
            requester,
            reviewer,
            permanent: true,
        };
        let managers = Managers {
            requester: true,
            reviewer: true,
            owner,
        };
        store
            .write(|tx| {
                Ok(commit_by(
                    tx,
                    network,
                    confirmation,
                    managers,
                    Change::Revoke(&revoke),
                    now,
                )?)
            })
            .map_err(ApiError::from)
    };
    rejected(submit(owner, owner, false), ErrorCode::Forbidden);
    rejected(submit(other, other, false), ErrorCode::Forbidden);
    rejected(submit(other, owner, true), ErrorCode::Forbidden);
    submit(owner, owner, true)?;
    let details = store.read(|tx| Ok(explain(tx, network, Explain { id: issued.id })?))?;
    assert!(details.current.is_none());
    assert!(details.sanction.adjustments[0].own_decision);
    Ok(())
}
