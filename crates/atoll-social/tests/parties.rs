//! Two edge handles contending at the same control-plane writer.
#![cfg(test)]

use std::{sync::Barrier, thread, time::Duration};

use atoll_social::{Change, commit, maintain, reservation_roster, roster};
use atoll_store::{ReadTransaction, Storage};
use atoll_types::{
    ErrorCode,
    players::PlayerRef,
    social::{Activity, PartyAction, PartyId, PartyInvite, PartyRoster, SessionEvent},
};

mod common;
use common::{Network, invite};

fn accept(offer: PartyInvite) -> Change {
    Change::Party(PartyAction::Accept {
        party: offer.party,
        invite: offer.id,
    })
}

impl Network {
    fn tail(&self) -> u64 {
        self.store.read(|tx| tx.outbox_tail()).unwrap()
    }

    fn roster(&self, party: PartyId) -> PartyRoster {
        self.store
            .read(|tx| Ok(roster(tx, self.id, party, self.now)?))
            .unwrap()
            .unwrap()
    }

    fn reserve(&self, party: PartyId, revision: u64) -> atoll_store::Result<PartyRoster> {
        self.store
            .write(|tx| Ok(reservation_roster(tx, self.id, party, revision, self.now)?))
    }

    fn race(&self, changes: [(PlayerRef, Change); 2]) -> [bool; 2] {
        let before = self.tail();
        let start = Barrier::new(2);
        let committed = thread::scope(|scope| {
            let workers = changes.map(|(actor, change)| {
                let store = self.store.clone();
                let start = &start;
                scope.spawn(move || {
                    start.wait();
                    store.write(|tx| Ok(commit(tx, self.id, actor, &change, self.now)?))
                })
            });
            workers.map(|worker| match worker.join().unwrap() {
                Ok(_) => true,
                Err(atoll_store::Error::Rejected(error)) => {
                    assert!(matches!(
                        error.code,
                        ErrorCode::Conflict | ErrorCode::Forbidden
                    ));
                    false
                }
                Err(error) => panic!("unexpected storage failure: {error}"),
            })
        });
        assert_eq!(
            self.tail() - before,
            committed.iter().filter(|&&c| c).count() as u64
        );
        committed
    }
}

#[test]
fn competing_leaders_can_offer_but_only_one_can_gain_the_member() {
    let net = Network::new();
    let [a, b, player] = std::array::from_fn(|_| PlayerRef::generate());
    net.connect(player, Activity::Lobby);
    for leader in [a, b] {
        net.connect(leader, Activity::WaitingGame);
        net.change(leader, Change::Party(PartyAction::Create))
            .unwrap();
        net.befriend(leader, player);
    }
    assert_eq!(
        net.race([(a, invite(player)), (b, invite(player))]),
        [true, true]
    );
    let offers = net.view(player).invites;
    assert_eq!(offers.len(), 2);
    let winners = net.race([(player, accept(offers[0])), (player, accept(offers[1]))]);
    assert_ne!(winners[0], winners[1]);
    let joined = net.view(player);
    assert!(joined.invites.is_empty());
    let party = joined.party.unwrap();
    for (offer, won) in offers.iter().zip(winners) {
        let leader = net.view(offer.inviter).party.unwrap();
        assert_eq!(leader.party, offer.party);
        assert_eq!(leader.party == party.party, won);
        assert_eq!(leader.members.contains(&player), won);
        assert_eq!(leader.revision, if won { 2 } else { 1 });
        assert!(leader.invites.is_empty());
    }
    net.change(player, Change::Party(PartyAction::Leave))
        .unwrap();
    for offer in offers {
        assert!(net.change(player, accept(offer)).is_err());
    }
}

#[test]
fn one_pending_generation_can_be_accepted_or_revoked_once() {
    let net = Network::new();
    let [leader, player] = std::array::from_fn(|_| PlayerRef::generate());
    net.connect(leader, Activity::Lobby);
    net.connect(player, Activity::Lobby);
    net.befriend(leader, player);
    net.change(leader, Change::Party(PartyAction::Create))
        .unwrap();
    let [first, second] = net.race([(leader, invite(player)), (leader, invite(player))]);
    assert_ne!(first, second);
    let offers = net.view(player).invites;
    assert_eq!(offers.len(), 1);
    let offer = offers[0];
    let [accepted, revoked] = net.race([
        (player, accept(offer)),
        (
            leader,
            Change::Party(PartyAction::Revoke { invite: offer.id }),
        ),
    ]);
    assert_ne!(accepted, revoked);
    let result = net.view(player);
    assert_eq!(result.party.is_some(), accepted);
    assert!(result.invites.is_empty());
    assert_eq!(net.roster(offer.party).members.contains(&player), accepted);
    assert!(net.view(leader).party.unwrap().invites.is_empty());
}

#[test]
fn two_recipients_race_for_the_last_seat_without_a_partial_join() {
    let net = Network::new();
    let [leader, a, b] = std::array::from_fn(|_| PlayerRef::generate());
    net.connect(leader, Activity::Lobby);
    net.change(leader, Change::Party(PartyAction::Create))
        .unwrap();
    for _ in 1..15 {
        let player = PlayerRef::generate();
        net.connect(player, Activity::Lobby);
        net.add_member(leader, player);
    }
    for player in [a, b] {
        net.connect(player, Activity::Lobby);
        net.befriend(leader, player);
        net.change(leader, invite(player)).unwrap();
    }
    let party = net.view(leader).party.unwrap();
    let before = net.reserve(party.party, party.revision).unwrap();
    assert_eq!(before.members.len(), 15);
    let winners = net.race([a, b].map(|p| (p, accept(net.view(p).invites[0]))));
    assert_ne!(winners[0], winners[1]);
    assert!(net.reserve(party.party, party.revision).is_err());
    let after = net.reserve(party.party, party.revision + 1).unwrap();
    assert_eq!(after.members.len(), 16);
    assert!(after.members.starts_with(&before.members));
    for (player, won) in [a, b].into_iter().zip(winners) {
        assert_eq!(net.view(player).party.is_some(), won);
        assert_eq!(after.members.contains(&player), won);
    }
}

#[test]
fn reconnect_before_grace_keeps_the_roster_but_at_expiry_requires_a_new_offer() {
    let mut net = Network::new();
    let [leader, member] = std::array::from_fn(|_| PlayerRef::generate());
    let (epoch, _) = net.connect(leader, Activity::Lobby);
    net.connect(member, Activity::Lobby);
    net.change(leader, Change::Party(PartyAction::Create))
        .unwrap();
    net.add_member(leader, member);
    let party = net.view(member).party.unwrap().party;
    let original = net.roster(party);
    assert_eq!(net.reserve(party, original.revision).unwrap(), original);

    net.event(leader, SessionEvent::Disconnected { epoch });
    let held = net.roster(party);
    assert_eq!(held.members, original.members);
    assert!(net.reserve(party, held.revision).is_err());
    let deadline = held.reconnecting[&leader];
    let timer = net.store.clone();
    net.now = deadline.checked_sub(Duration::from_nanos(1)).unwrap();
    let (epoch, _) = net.connect(leader, Activity::Lobby);
    net.now = deadline;
    maintain(&timer, net.now).unwrap();
    assert_eq!(net.reserve(party, original.revision).unwrap(), original);

    net.event(leader, SessionEvent::Disconnected { epoch });
    net.now = net.roster(party).reconnecting[&leader];
    net.connect(leader, Activity::Lobby);
    let successor = net.roster(party);
    assert_eq!(successor.leader, member);
    assert_eq!(successor.members, [member]);
    assert!(net.view(leader).party.is_none());
    assert!(net.reserve(party, original.revision).is_err());
    assert_eq!(net.reserve(party, successor.revision).unwrap(), successor);
}

#[test]
fn racing_timers_expire_offers_and_grace_once_even_after_delayed_polling() {
    let mut net = Network::new();
    let [leader, member, guest] = std::array::from_fn(|_| PlayerRef::generate());
    let (epoch, _) = net.connect(leader, Activity::Lobby);
    net.connect(member, Activity::Lobby);
    net.connect(guest, Activity::Lobby);
    net.change(leader, Change::Party(PartyAction::Create))
        .unwrap();
    net.add_member(leader, member);
    net.befriend(leader, guest);
    net.change(leader, invite(guest)).unwrap();
    let offer = net.view(guest).invites[0];
    net.event(leader, SessionEvent::Disconnected { epoch });
    let holding = net.roster(offer.party);
    let grace = holding.reconnecting[&leader];
    assert!(offer.expires_at < grace);
    for at in [offer.expires_at, grace] {
        net.now = at;
        // A slow timer cannot extend either deadline, even for one read.
        let before = net.tail();
        assert!(net.view(guest).invites.is_empty());
        assert!(net.change(guest, accept(offer)).is_err());
        assert_eq!(net.view(leader).party.is_none(), at == grace);
        assert_eq!(net.tail(), before);
        let start = Barrier::new(2);
        thread::scope(|scope| {
            for store in [net.store.clone(), net.store.clone()] {
                let start = &start;
                scope.spawn(move || {
                    start.wait();
                    maintain(&store, at).unwrap();
                });
            }
        });
        maintain(&net.store, at).unwrap();
        assert_eq!(net.tail(), before + 1);
    }
    let final_roster = net.roster(offer.party);
    assert_eq!(final_roster.members, [member]);
    assert_eq!(final_roster.leader, member);
    assert_eq!(final_roster.revision, holding.revision + 1);
}

#[test]
fn offline_creation_cannot_hold_a_seat_forever_even_across_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let network = atoll_types::NetworkId::generate();
    let player = PlayerRef::generate();
    let now = atoll_types::Timestamp::now();
    let store = atoll_store::Store::open(dir.path()).unwrap();
    let (id, deadline) = store
        .write(|tx| {
            commit(
                tx,
                network,
                player,
                &Change::Party(PartyAction::Create),
                now,
            )?;
            let view = atoll_social::overview(tx, network, player, now)?;
            let id = view.party.unwrap().party;
            Ok((
                id,
                roster(tx, network, id, now)?.unwrap().reconnecting[&player],
            ))
        })
        .unwrap();
    drop(store);
    let reopened = atoll_store::Store::open(dir.path()).unwrap();
    maintain(&reopened, deadline).unwrap();
    reopened
        .read(|tx| {
            assert!(roster(tx, network, id, deadline)?.is_none());
            assert!(
                atoll_social::overview(tx, network, player, deadline)?
                    .party
                    .is_none()
            );
            assert_eq!(tx.outbox_tail()?, 2);
            Ok(())
        })
        .unwrap();
}

#[test]
fn blocking_the_leader_cannot_prevent_moderation_of_an_existing_member() {
    use atoll_types::social::{FriendAction, FriendChange};
    let net = Network::new();
    let [leader, member] = std::array::from_fn(|_| PlayerRef::generate());
    net.connect(leader, Activity::Lobby);
    net.connect(member, Activity::Lobby);
    net.change(leader, Change::Party(PartyAction::Create))
        .unwrap();
    net.add_member(leader, member);
    net.change(
        member,
        Change::Friend(FriendChange {
            action: FriendAction::Block,
            target: leader,
        }),
    )
    .unwrap();
    assert_eq!(net.view(leader).party.unwrap().members, [leader]);
    net.change(
        leader,
        Change::Party(PartyAction::Mute {
            member,
            muted: true,
        }),
    )
    .unwrap();
    net.change(leader, Change::Party(PartyAction::Kick { member }))
        .unwrap();
    assert!(net.view(member).party.is_none());
}
