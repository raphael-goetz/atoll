//! Exercise both projections of every edge, including retries, races and erasure.
#![cfg(test)]

use std::{sync::Barrier, thread};

use atoll_social::{
    Change, audience, commit, invite_delivery, lookup, privacy, session, subscribe,
};
use atoll_store::{EventStream, Storage};
use atoll_types::{
    NetworkId,
    players::{PlayerRef, SessionEpoch},
    social::{
        Activity, AudienceAction, Category,
        FriendAction::{self, *},
        FriendChange, Hide, InviteOutcome, PartyAction, Preferences, SessionEvent, SocialEvent,
        SocialEventKind, Visibility,
    },
};

use crate::common::{Network, invite};

fn edge(target: PlayerRef, action: FriendAction) -> Change {
    Change::Friend(FriendChange { target, action })
}

impl Network {
    fn assert_severed(&self, a: PlayerRef, b: PlayerRef) {
        for (actor, target) in [(a, b), (b, a)] {
            let view = self.view(actor);
            assert!(!view.friends.contains(&target));
            assert!(!view.incoming.contains(&target));
            assert!(!view.outgoing.contains(&target));
            assert!(view.invites.is_empty());
            assert!(self.change(actor, edge(target, Accept)).is_err());
            assert!(self.change(actor, edge(target, Request)).is_err());
            self.store
                .read(|tx| {
                    assert!(lookup(tx, self.id, Some(actor), target, self.now)?.is_none());
                    assert!(!audience(
                        tx,
                        self.id,
                        actor,
                        target,
                        AudienceAction::DirectMessage,
                        self.now
                    )?);
                    Ok(())
                })
                .unwrap();
        }
    }
}

#[test]
fn refusal_withdrawal_removal_and_two_independent_blocks() {
    let net = Network::new();
    let [a, b] = [PlayerRef::generate(), PlayerRef::generate()];
    net.connect(a, Activity::Lobby);
    net.connect(b, Activity::Queue);
    assert!(net.change(a, edge(a, Request)).is_err());
    net.change(a, edge(b, Request)).unwrap();
    assert!(net.change(a, edge(b, Request)).is_err());
    assert!(net.change(b, edge(a, Request)).is_err());
    assert!(net.change(a, edge(b, Accept)).is_err());
    assert_eq!(net.view(b).incoming, [a]);
    net.change(b, edge(a, Refuse)).unwrap();
    assert!(net.view(a).outgoing.is_empty());
    assert!(net.view(b).incoming.is_empty());
    net.change(a, edge(b, Request)).unwrap();
    net.change(a, edge(b, Remove)).unwrap();
    assert!(net.change(b, edge(a, Accept)).is_err());
    net.befriend(a, b);
    assert_eq!(net.view(a).friends, [b]);
    assert_eq!(net.view(b).friends, [a]);
    net.change(a, edge(b, Remove)).unwrap();
    assert!(net.view(a).friends.is_empty());
    assert!(net.view(b).friends.is_empty());

    for (actor, peer) in [(a, b), (b, a)] {
        net.change(a, edge(b, Request)).unwrap();
        net.change(actor, edge(peer, Block)).unwrap();
        net.assert_severed(a, b);
        net.change(peer, edge(actor, Block)).unwrap();
        net.change(actor, edge(peer, Unblock)).unwrap();
        net.assert_severed(a, b);
        net.change(peer, edge(actor, Unblock)).unwrap();
        assert!(net.view(a).outgoing.is_empty());
    }
}

#[test]
fn acceptance_racing_block_never_resurrects_friendship_on_reconnect() {
    let net = Network::new();
    let [a, b] = [PlayerRef::generate(), PlayerRef::generate()];
    net.connect(a, Activity::Lobby);
    net.connect(b, Activity::WaitingGame);
    net.change(a, edge(b, Request)).unwrap();
    let start = Barrier::new(2);
    thread::scope(|scope| {
        let accepting = scope.spawn(|| {
            start.wait();
            net.change(b, edge(a, Accept))
        });
        start.wait();
        net.change(a, edge(b, Block)).unwrap();
        let _won_before_block = accepting.join().unwrap().is_ok();
    });
    net.connect(a, Activity::Queue);
    net.connect(b, Activity::Lobby);
    net.assert_severed(a, b);
    net.change(a, edge(b, Unblock)).unwrap();
    assert!(net.view(a).friends.is_empty());
    assert!(net.view(b).friends.is_empty());
    net.befriend(b, a);
}

#[tokio::test]
async fn block_cancels_the_invitation_with_one_network_local_replayable_event() {
    let net = Network::new();
    let [a, b] = [PlayerRef::generate(), PlayerRef::generate()];
    net.connect(a, Activity::Lobby);
    let (epoch, _) = net.connect(b, Activity::WaitingGame);
    net.befriend(a, b);
    net.change(a, Change::Party(PartyAction::Create)).unwrap();
    net.change(a, invite(b)).unwrap();
    let offer = net.view(b).invites[0];
    let deliver = |epoch, at| {
        net.store
            .read(|tx| Ok(invite_delivery(tx, net.id, b, epoch, &offer, at)?))
            .unwrap()
    };
    assert_eq!(deliver(epoch, net.now), InviteOutcome::Pending);
    assert_eq!(
        deliver(SessionEpoch::generate(), net.now),
        InviteOutcome::Unavailable
    );
    assert_eq!(deliver(epoch, offer.expires_at), InviteOutcome::Expired);
    let cursor = net.tail();
    net.store
        .write(|tx| {
            commit(tx, NetworkId::generate(), b, &edge(a, Request), net.now)?;
            Ok(())
        })
        .unwrap();
    let mut live = subscribe(&net.store, net.id, cursor);
    net.change(b, edge(a, Block)).unwrap();
    assert_eq!(deliver(epoch, net.now), InviteOutcome::Unavailable);
    let after = net.tail();
    assert_eq!(after, cursor + 2);
    net.change(b, edge(a, Block)).unwrap();
    assert_eq!(net.tail(), after);
    let mut replay = subscribe(&net.store, net.id, cursor);
    let event = live.recv().await.unwrap().unwrap();
    assert_eq!(event.seq, after);
    assert_eq!(Some(event.clone()), replay.recv().await.unwrap());
    assert!(!event.payload.to_string().contains(PlayerRef::PREFIX));
    let payload: SocialEvent = serde_json::from_value(event.payload).unwrap();
    assert_eq!(payload.network, net.id);
    assert_eq!(payload.kind, SocialEventKind::Relationship);
    assert!(net.view(a).party.unwrap().invites.is_empty());
    net.assert_severed(a, b);
    net.change(b, edge(a, Unblock)).unwrap();
    net.befriend(a, b);
    assert!(
        net.change(
            b,
            Change::Party(PartyAction::Accept {
                party: offer.party,
                invite: offer.id
            })
        )
        .is_err()
    );
}

#[test]
fn presence_is_fenced_and_filtered_for_each_viewer() {
    let net = Network::new();
    let [a, b, stranger] = std::array::from_fn(|_| PlayerRef::generate());
    let (old, _) = net.connect(a, Activity::Lobby);
    net.connect(b, Activity::Lobby);
    net.connect(stranger, Activity::Queue);
    net.befriend(a, b);
    let inspect = |viewer| {
        net.store
            .read(|tx| Ok(lookup(tx, net.id, viewer, a, net.now)?))
            .unwrap()
    };
    assert_eq!(
        inspect(Some(stranger)).unwrap().destination,
        Some(Category::Lobby)
    );
    let configure = |visibility| {
        net.change(
            a,
            Change::Preferences(Preferences {
                visibility,
                ..Preferences::default()
            }),
        )
        .unwrap();
    };
    configure(Visibility::Friends);
    assert!(inspect(Some(stranger)).is_none());
    let (current, _) = net.connect(a, Activity::ActiveGame);
    assert_eq!(inspect(Some(b)).unwrap().destination, Some(Category::Game));
    net.activity(a, current, Activity::Queue, 2);
    let tail = net.tail();
    net.activity(a, current, Activity::Queue, 2);
    for event in [
        SessionEvent::Disconnected { epoch: old },
        SessionEvent::Activity {
            epoch: current,
            activity: Activity::Lobby,
            sequence: 1,
            group: None,
        },
        SessionEvent::Activity {
            epoch: current,
            activity: Activity::Lobby,
            sequence: 2,
            group: None,
        },
    ] {
        assert!(
            net.store
                .write(|tx| Ok(session(tx, net.id, a, event, net.now)?))
                .is_err()
        );
    }
    assert_eq!(net.tail(), tail);
    assert_eq!(inspect(Some(b)).unwrap().destination, Some(Category::Queue));
    configure(Visibility::Nobody);
    assert!(inspect(Some(b)).is_none());
    assert!(inspect(None).unwrap().online);
    net.event(a, SessionEvent::Disconnected { epoch: current });
    let offline = inspect(None).unwrap();
    assert!(!offline.online);
    assert!(offline.destination.is_none());
    net.change(
        a,
        Change::Hide(Hide {
            target: a,
            hidden: true,
        }),
    )
    .unwrap();
    assert!(inspect(None).is_none());
    assert!(net.view(b).friends.is_empty());
}

#[test]
fn a_unilateral_block_is_discovered_and_erased_without_alerting_its_target() {
    let net = Network::new();
    let [blocker, target] = std::array::from_fn(|_| PlayerRef::generate());
    net.change(blocker, edge(target, Block)).unwrap();
    net.store
        .write(|tx| {
            assert!(privacy::discover(tx, net.id, target)?);
            assert!(!privacy::discover(tx, NetworkId::generate(), target)?);
            assert!(privacy::export(tx, net.id, target, net.now)?.is_none());
            privacy::erase(tx, net.id, target)?;
            assert!(!privacy::discover(tx, net.id, target)?);
            Ok(())
        })
        .unwrap();
    assert!(net.view(blocker).blocked.is_empty());
}

#[test]
fn erasure_removes_incoming_blocks_invites_and_membership_without_exporting_peers() {
    let net = Network::new();
    let [leader, member, guest, blocker] = std::array::from_fn(|_| PlayerRef::generate());
    for id in [leader, member, guest, blocker] {
        net.connect(id, Activity::Lobby);
    }
    net.change(leader, Change::Party(PartyAction::Create))
        .unwrap();
    net.add_member(leader, member);
    net.befriend(leader, guest);
    net.change(leader, invite(guest)).unwrap();
    net.change(blocker, edge(leader, Block)).unwrap();
    net.store
        .write(|tx| {
            let data = privacy::export(tx, net.id, leader, net.now)?.unwrap();
            assert_eq!(data["friends"], 2);
            assert!(!data.to_string().contains(PlayerRef::PREFIX));
            privacy::erase(tx, net.id, leader)?;
            assert!(!privacy::discover(tx, net.id, leader)?);
            Ok(())
        })
        .unwrap();
    assert!(net.view(blocker).blocked.is_empty());
    assert!(net.view(guest).invites.is_empty());
    assert!(net.view(guest).friends.is_empty());
    let party = net.view(member).party.unwrap();
    assert_eq!(party.members, [member]);
    assert_eq!(party.leader, Some(member));
}

#[test]
fn request_quotas_bound_both_sides_and_release_space_after_refusal() {
    let net = Network::new();
    let [sender, recipient, extra] = std::array::from_fn(|_| PlayerRef::generate());
    let others: [PlayerRef; 64] = std::array::from_fn(|_| PlayerRef::generate());
    net.store
        .write(|tx| {
            for peer in others {
                commit(tx, net.id, sender, &edge(peer, Request), net.now)?;
                commit(tx, net.id, peer, &edge(recipient, Request), net.now)?;
            }
            Ok(())
        })
        .unwrap();
    let tail = net.tail();
    assert!(net.change(sender, edge(extra, Request)).is_err());
    assert!(net.change(extra, edge(recipient, Request)).is_err());
    assert_eq!(net.tail(), tail);
    net.change(others[0], edge(sender, Refuse)).unwrap();
    net.change(recipient, edge(others[0], Refuse)).unwrap();
    net.change(sender, edge(recipient, Request)).unwrap();
    assert_eq!(net.view(sender).outgoing.len(), 64);
    assert_eq!(net.view(recipient).incoming.len(), 64);
}
