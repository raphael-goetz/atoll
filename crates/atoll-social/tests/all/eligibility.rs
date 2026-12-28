//! Cross-server eligibility against committed sessions, parties and sanctions.
#![cfg(test)]

use std::{collections::BTreeSet, net::Ipv4Addr, time::Duration};

use atoll_moderation::{
    decisions::{self, Confirmation, NetworkPolicy, RoleLimits},
    policy::{address_range, address_tokens},
};
use atoll_social::{Change, admission_allowed, audience, follow, waiting_groups};
use atoll_store::Storage;
use atoll_types::{
    AccountId, CaseId, GroupId, InstanceId, Timestamp,
    moderation::{AddressRange, Check, Explanation, SanctionKind, SanctionScope},
    players::{PlayerRef, SessionEpoch},
    sanctions::Issue,
    social::{
        Activity, AudienceAction, FollowOutcome, FollowRequest, FriendAction, FriendChange, Hide,
        MoveRequest, MoveTarget, PartyAction, SessionEvent,
    },
};

use crate::common::{Network, invite};

impl Network {
    fn restrict(&self, subject: PlayerRef, kind: SanctionKind, scope: SanctionScope) -> Timestamp {
        self.restrict_range(subject, kind, scope, None)
    }

    fn restrict_range(
        &self,
        subject: PlayerRef,
        kind: SanctionKind,
        scope: SanctionScope,
        address: Option<AddressRange>,
    ) -> Timestamp {
        let issuer = AccountId::generate();
        let known = self
            .store
            .read(|tx| Ok(decisions::configuration(tx, self.id)?))
            .unwrap();
        let revision = known.map_or(0, |row| row.version);
        let mut policy = NetworkPolicy::default();
        let mut limits = RoleLimits::network(1, 60);
        limits.address_ranges = address.is_some();
        policy.staff.insert(issuer, limits);
        let expiry = self.now.checked_add(Duration::from_secs(60)).unwrap();
        let issue = Issue {
            subject,
            expected_revision: 0,
            case_id: CaseId::generate(),
            reason: "Synthetic policy violation".into(),
            address,
            kind,
            scope,
            explanation: Explanation::plain("Restricted"),
            starts_at: self.now,
            expires_at: Some(expiry),
        };
        let confirmation = Confirmation {
            requester: issuer,
            reviewer: issuer,
            permanent: false,
        };
        self.store
            .write(|tx| {
                decisions::configure(tx, self.id, &policy, revision)?;
                decisions::commit(
                    tx,
                    self.id,
                    confirmation,
                    decisions::Change::Issue(&issue),
                    self.now,
                )?;
                Ok(())
            })
            .unwrap();
        expiry
    }
}

#[test]
fn admission_requires_the_current_epoch_and_checks_the_proposed_destination() {
    for by_group in [true, false] {
        let net = Network::new();
        let player = PlayerRef::generate();
        let (epoch, source) = net.connect(player, Activity::Lobby);
        let target = (GroupId::generate(), InstanceId::generate());
        let allowed = |epoch, destination, check, now| {
            net.store
                .read(|tx| {
                    Ok(admission_allowed(
                        tx,
                        net.id,
                        player,
                        epoch,
                        destination,
                        check,
                        now,
                    )?)
                })
                .unwrap()
        };
        assert!(allowed(epoch, target, Check::Login, net.now));
        assert!(!allowed(epoch, target, Check::Help, net.now));
        assert!(!allowed(
            SessionEpoch::generate(),
            target,
            Check::Login,
            net.now
        ));
        let scope = if by_group {
            SanctionScope::Group(target.0)
        } else {
            SanctionScope::Server(target.1)
        };
        let expiry = net.restrict(player, SanctionKind::Ban, scope);
        for action in [
            Check::Login,
            Check::Reconnect,
            Check::Fallback,
            Check::Transfer,
            Check::QuickJoin,
            Check::PartyMove,
            Check::Follow,
            Check::StaffTransfer,
        ] {
            assert!(!allowed(epoch, target, action.clone(), net.now));
            assert!(allowed(
                epoch,
                (GroupId::generate(), source),
                action.clone(),
                net.now
            ));
            assert!(allowed(epoch, target, action, expiry));
        }
        net.event(player, SessionEvent::Disconnected { epoch });
        assert!(!allowed(epoch, target, Check::Reconnect, expiry));
        let (next, _) = net.connect(player, Activity::Queue);
        assert!(!allowed(epoch, target, Check::Reconnect, expiry));
        assert!(allowed(next, target, Check::Reconnect, expiry));
    }
}

#[test]
fn follow_rechecks_both_activities_roster_epoch_and_destination_sanctions() {
    let net = Network::new();
    let [leader, member, third] = std::array::from_fn(|_| PlayerRef::generate());
    let (leader_epoch, _) = net.connect(leader, Activity::WaitingGame);
    let (member_epoch, _) = net.connect(member, Activity::Lobby);
    net.change(leader, Change::Party(PartyAction::Create))
        .unwrap();
    net.add_member(leader, member);
    let party = net.view(member).party.unwrap();
    let mut request = FollowRequest {
        follower_epoch: member_epoch,
        leader,
        party: party.party,
        membership_revision: party.revision,
        leader_epoch,
    };
    let check = |request| {
        net.store
            .read(|tx| Ok(follow(tx, net.id, member, request, net.now)?))
            .unwrap()
    };
    let eligible = |request| {
        FollowOutcome::Eligible(MoveRequest {
            player: member,
            epoch: member_epoch,
            target: MoveTarget::PartyLeader(request),
        })
    };
    assert_eq!(check(request), eligible(request));
    assert_eq!(
        check(FollowRequest {
            follower_epoch: leader_epoch,
            ..request
        }),
        FollowOutcome::Stale
    );
    net.activity(member, member_epoch, Activity::ActiveGame, 2);
    assert_eq!(check(request), FollowOutcome::Ineligible);
    net.activity(member, member_epoch, Activity::Lobby, 3);
    net.activity(leader, leader_epoch, Activity::ActiveGame, 2);
    assert_eq!(check(request), FollowOutcome::Ineligible);
    net.activity(leader, leader_epoch, Activity::WaitingGame, 3);
    assert_eq!(check(request), eligible(request));

    net.connect(third, Activity::Lobby);
    net.add_member(leader, third);
    assert_eq!(check(request), FollowOutcome::Stale);
    request.membership_revision = net.view(member).party.unwrap().revision;
    assert_eq!(check(request), eligible(request));
    let (new_epoch, destination) = net.connect(leader, Activity::Lobby);
    assert_eq!(check(request), FollowOutcome::Stale);
    let hide = |hidden| {
        net.change(
            leader,
            Change::Hide(Hide {
                target: leader,
                hidden,
            }),
        )
        .unwrap();
    };
    hide(true);
    // Neither a stale request nor a current one can probe a concealed leader.
    assert_eq!(check(request), FollowOutcome::Unavailable);
    request.leader_epoch = new_epoch;
    assert_eq!(check(request), FollowOutcome::Unavailable);
    let view = net.view(member);
    assert!(!view.friends.contains(&leader));
    let visible_party = view.party.unwrap();
    assert!(visible_party.leader.is_none());
    assert!(!visible_party.members.contains(&leader));
    hide(false);
    assert_eq!(check(request), eligible(request));
    net.restrict(
        member,
        SanctionKind::Ban,
        SanctionScope::Server(destination),
    );
    assert_eq!(check(request), FollowOutcome::Unavailable);
}

#[test]
fn lifting_a_party_mute_cannot_lift_a_network_mute() {
    let net = Network::new();
    let [leader, member] = std::array::from_fn(|_| PlayerRef::generate());
    net.connect(leader, Activity::Lobby);
    net.connect(member, Activity::WaitingGame);
    net.change(leader, Change::Party(PartyAction::Create))
        .unwrap();
    net.add_member(leader, member);
    let allowed = |action, now| {
        net.store
            .read(|tx| Ok(audience(tx, net.id, member, leader, action, now)?))
            .unwrap()
    };
    let mute = |muted| {
        net.change(leader, Change::Party(PartyAction::Mute { member, muted }))
            .unwrap();
    };
    assert!(allowed(AudienceAction::PartyMessage, net.now));
    mute(true);
    assert!(!allowed(AudienceAction::PartyMessage, net.now));
    let expiry = net.restrict(
        member,
        SanctionKind::Mute {
            channels: ["party".into()].into(),
        },
        SanctionScope::Network,
    );
    mute(false);
    assert!(net.view(leader).party.unwrap().muted.is_empty());
    assert!(!allowed(AudienceAction::PartyMessage, net.now));
    assert!(allowed(AudienceAction::DirectMessage, net.now));
    assert!(allowed(AudienceAction::PartyMessage, expiry));
}

#[test]
fn network_ban_stops_new_requests_and_party_invites_until_exclusive_expiry() {
    let mut net = Network::new();
    let [leader, friend, stranger] = std::array::from_fn(|_| PlayerRef::generate());
    for player in [leader, friend, stranger] {
        net.connect(player, Activity::Lobby);
    }
    net.befriend(leader, friend);
    net.change(leader, Change::Party(PartyAction::Create))
        .unwrap();
    let request = || {
        Change::Friend(FriendChange {
            target: stranger,
            action: FriendAction::Request,
        })
    };
    let expiry = net.restrict(leader, SanctionKind::Ban, SanctionScope::Network);
    assert!(net.change(leader, request()).is_err());
    assert!(net.change(leader, invite(friend)).is_err());
    assert!(net.view(friend).invites.is_empty());
    net.now = expiry;
    net.change(leader, request()).unwrap();
    net.change(leader, invite(friend)).unwrap();
    assert_eq!(net.view(friend).invites.len(), 1);
}

#[test]
fn contact_checks_use_the_final_channel() {
    for (channel, may_request, may_invite) in [("direct", false, true), ("party", true, false)] {
        let net = Network::new();
        let [leader, friend, stranger] = std::array::from_fn(|_| PlayerRef::generate());
        for player in [leader, friend, stranger] {
            net.connect(player, Activity::Lobby);
        }
        net.befriend(leader, friend);
        net.change(leader, Change::Party(PartyAction::Create))
            .unwrap();
        net.restrict(
            leader,
            SanctionKind::Mute {
                channels: [channel.into()].into(),
            },
            SanctionScope::Channel(channel.into()),
        );
        let request = Change::Friend(FriendChange {
            target: stranger,
            action: FriendAction::Request,
        });
        assert_eq!(net.change(leader, request).is_ok(), may_request);
        assert_eq!(net.change(leader, invite(friend)).is_ok(), may_invite);
        assert_eq!(net.view(stranger).incoming.contains(&leader), may_request);
        assert_eq!(net.view(friend).invites.len(), usize::from(may_invite));
    }
}

#[test]
fn live_peer_selectors_distinguish_an_unrelated_session_and_expire_on_transfer() {
    let net = Network::new();
    let [subject, viewer, target] = std::array::from_fn(|_| PlayerRef::generate());
    let (epoch, _) = net.connect(viewer, Activity::Lobby);
    net.connect(target, Activity::Lobby);
    let key = [1; 32];
    let restricted = Ipv4Addr::LOCALHOST.into();
    let other = Ipv4Addr::UNSPECIFIED.into();
    let range = address_range(&key, net.id, restricted, 32).unwrap();
    net.restrict_range(
        subject,
        SanctionKind::Ban,
        SanctionScope::Network,
        Some(range),
    );
    let check = || {
        net.store
            .read(|tx| {
                Ok(audience(
                    tx,
                    net.id,
                    viewer,
                    target,
                    AudienceAction::Lookup,
                    net.now,
                )?)
            })
            .unwrap()
    };
    let bind = |epoch, peer| {
        net.store.write(|tx| {
            let tokens = address_tokens(&key, net.id, peer);
            Ok(atoll_social::bind_peer(tx, net.id, viewer, epoch, tokens)?)
        })
    };
    let destination = (GroupId::generate(), InstanceId::generate());
    let admit = |epoch| {
        net.store
            .read(|tx| {
                Ok(admission_allowed(
                    tx,
                    net.id,
                    viewer,
                    epoch,
                    destination,
                    Check::QuickJoin,
                    net.now,
                )?)
            })
            .unwrap()
    };
    assert!(!check());
    assert!(!admit(epoch));
    bind(epoch, other).unwrap();
    assert!(check());
    assert!(admit(epoch));
    assert!(bind(epoch, restricted).is_err());
    let (next, _) = net.connect(viewer, Activity::Queue);
    assert!(!check());
    assert!(!admit(next));
    assert!(bind(epoch, other).is_err());
    bind(next, restricted).unwrap();
    assert!(!check());
    assert!(!admit(next));
}

#[test]
fn one_reading_answers_for_every_group_a_player_could_wait_for() {
    let net = Network::new();
    let player = PlayerRef::generate();
    let (epoch, server) = net.connect(player, Activity::Lobby);
    let proxy = InstanceId::generate();
    let groups: [GroupId; 3] = std::array::from_fn(|_| GroupId::generate());
    let allowed = |epoch| {
        net.store
            .read(|tx| {
                let groups = groups.iter().copied();
                Ok(waiting_groups(
                    tx, net.id, player, epoch, proxy, groups, net.now,
                )?)
            })
            .unwrap()
    };
    assert_eq!(allowed(epoch), BTreeSet::from(groups));
    assert!(allowed(SessionEpoch::generate()).is_empty());

    // Many people whose address is banned from one game each.
    let key = [1; 32];
    for host in 1..=100_u8 {
        let peer = Ipv4Addr::new(192, 0, 2, host).into();
        let range = address_range(&key, net.id, peer, 32).unwrap();
        let scope = SanctionScope::Group(groups[usize::from(host) % 2]);
        let stranger = PlayerRef::generate();
        net.restrict_range(stranger, SanctionKind::Ban, scope, Some(range));
    }
    // Without the player's own address nobody can tell, so both stay shut.
    assert_eq!(allowed(epoch), BTreeSet::from([groups[2]]));
    let peer = Ipv4Addr::new(192, 0, 2, 7).into();
    let tokens = address_tokens(&key, net.id, peer);
    net.store
        .write(|tx| Ok(atoll_social::bind_peer(tx, net.id, player, epoch, tokens)?))
        .unwrap();
    assert_eq!(allowed(epoch), BTreeSet::from([groups[0], groups[2]]));

    // Confined to the server they are on, they may not wait anywhere.
    let kind = SanctionKind::Confine {
        destination: server,
    };
    net.restrict(player, kind, SanctionScope::Network);
    assert!(allowed(epoch).is_empty());
}
