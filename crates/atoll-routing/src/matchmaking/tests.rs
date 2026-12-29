use super::*;

fn rules() -> Rules {
    Rules {
        revision: 1,
        teams: 2,
        team_size: 2,
        seed: 4,
        friendly_fire: false,
        capabilities: ["java".into()].into(),
        rating: None,
        max_latency_ms: None,
        prepare_seconds: 15,
        round_seconds: 300,
    }
}

fn entry(group: GroupId, rules: &Rules, sequence: u64, size: usize) -> Entry<'_> {
    Entry {
        group,
        rules,
        sequence,
        age_seconds: 0,
        players: (0..size)
            .map(|_| Player {
                id: ReservationId::generate(),
                facts: Facts::default(),
            })
            .collect(),
    }
}

#[test]
fn an_unfillable_leading_solo_does_not_block_the_oldest_pairs() {
    let rules = Rules {
        team_size: 8,
        ..rules()
    };
    let group = GroupId::generate();
    let mut tickets = vec![entry(group, &rules, 1, 1)];
    tickets.extend((2..=21).map(|id| entry(group, &rules, id, 2)));
    let roster = select(group, &rules, &tickets).unwrap();
    assert_eq!(roster.teams.len(), 16);
    for pair in &tickets[1..=8] {
        assert_eq!(
            roster.teams[&pair.players[0].id],
            roster.teams[&pair.players[1].id]
        );
    }

    // As soon as a second solo makes that first arrival feasible, it wins.
    tickets.push(entry(group, &rules, 22, 1));
    let next = select(group, &rules, &tickets).unwrap();
    assert!(next.teams.contains_key(&tickets[0].players[0].id));
    assert!(next.teams.contains_key(&tickets[21].players[0].id));
}

#[test]
fn team_tie_does_not_skip_an_older_fixed_party() {
    let rules = rules();
    let group = GroupId::generate();
    let mut tickets = [
        entry(group, &rules, 1, 1),
        entry(group, &rules, 2, 2),
        entry(group, &rules, 3, 1),
        entry(group, &rules, 4, 1),
    ];
    tickets[1].players[0].facts.team = Some(2);
    let roster = select(group, &rules, &tickets).unwrap();
    assert_eq!(roster.teams.len(), 4);
    for player in &tickets[1].players {
        assert_eq!(roster.teams[&player.id], 2);
    }
    assert_eq!(roster.teams[&tickets[0].players[0].id], 1);
    assert_eq!(roster.teams[&tickets[2].players[0].id], 1);
    assert!(!roster.teams.contains_key(&tickets[3].players[0].id));
    tickets.reverse();
    assert_eq!(select(group, &rules, &tickets).unwrap(), roster);
}

#[test]
fn a_deferred_ticket_cannot_also_take_a_seat() {
    let rules = rules();
    let group = GroupId::generate();
    let mut bad = entry(group, &rules, 1, 1);
    let good = entry(group, &rules, 2, 2);
    bad.players[0].id = good.players[0].id;
    bad.players[0].facts.team = Some(0);
    let entries = [bad, good, entry(group, &rules, 3, 2)];
    assert_eq!(select(group, &rules, &entries), Err(Deferred::Invalid));
}

#[test]
fn incompatible_parties_and_duplicate_tickets_never_split() {
    let rules = rules();
    let group = GroupId::generate();
    let mut tickets = [entry(group, &rules, 1, 2), entry(group, &rules, 2, 2)];
    tickets[0].players[0].facts.team = Some(1);
    tickets[0].players[1].facts.team = Some(2);
    assert_eq!(select(group, &rules, &tickets), Err(Deferred::Team));
    tickets[0].players[0].facts.team = Some(2);
    tickets[1].players[1].facts.team = Some(2);
    assert_eq!(select(group, &rules, &tickets), Err(Deferred::Team));
    tickets[1].players[1] = tickets[0].players[1];
    assert_eq!(select(group, &rules, &tickets), Err(Deferred::Invalid));
    assert_eq!(
        select(group, &rules, &[entry(group, &rules, 1, 4)]),
        Err(Deferred::Team)
    );
}

#[test]
fn widening_keeps_latency_revision_and_capability_boundaries() {
    let window = RatingWindow {
        initial: 50,
        increment: 25,
        every_seconds: 10,
        maximum: 500,
    };
    assert_eq!(window.margin(u64::MAX), 500);
    let rules = Rules {
        rating: Some(window),
        max_latency_ms: Some(100),
        ..rules()
    };
    let group = GroupId::generate();
    let mut tickets: Vec<_> = (1..=4).map(|id| entry(group, &rules, id, 1)).collect();
    for ticket in &mut tickets {
        ticket.players[0].facts = Facts {
            rating: Some(1000),
            latency_ms: Some(90),
            team: None,
        };
    }
    tickets[3].players[0].facts.rating = Some(1075);
    tickets[0].age_seconds = 9;
    assert_eq!(select(group, &rules, &tickets), Err(Deferred::Rating));
    tickets[0].age_seconds = 10;
    assert_eq!(select(group, &rules, &tickets).unwrap().teams.len(), 4);
    tickets[3].players[0].facts.latency_ms = Some(101);
    assert_eq!(select(group, &rules, &tickets), Err(Deferred::Latency));
    let other = Rules {
        revision: 2,
        ..rules.clone()
    };
    tickets[3].rules = &other;
    assert_eq!(select(group, &rules, &tickets), Err(Deferred::Population));
    let other = Rules {
        capabilities: BTreeSet::new(),
        ..rules.clone()
    };
    tickets[3].rules = &other;
    assert_eq!(select(group, &rules, &tickets), Err(Deferred::Population));
}

#[test]
fn private_round_transfers_host_and_expires_named_invitations() {
    use atoll_types::{Timestamp, players::PlayerRef};
    use private::{PrivateRound, Refusal, ReplayRewards};
    use std::time::Duration;

    let group = GroupId::generate();
    let [a, b, c, d] = std::array::from_fn(|_| PlayerRef::generate());
    let mut round = PrivateRound::open(
        group,
        rules(),
        a,
        ReservationId::generate(),
        ReplayRewards::Disabled,
    )
    .unwrap();
    let now = Timestamp::now();
    let ttl = Duration::from_secs(30);
    let expired = now.checked_add(ttl).unwrap();
    let id = round.invite(a, b, now, ttl).unwrap();
    assert_eq!(round.invite(a, b, now, ttl), Ok(id));
    assert_eq!(
        round.accept(c, id, ReservationId::generate(), now),
        Err(Refusal::Denied)
    );
    assert_eq!(
        round.accept(b, id, ReservationId::generate(), expired),
        Err(Refusal::Expired)
    );
    for player in [b, c] {
        let invitation = round.invite(a, player, expired, ttl).unwrap();
        round
            .accept(player, invitation, ReservationId::generate(), expired)
            .unwrap();
    }
    let old = round.invite(a, d, expired, ttl).unwrap();
    round.leave(a).unwrap();
    assert_eq!(round.host(), Some(b));
    assert_eq!(
        round.accept(d, old, ReservationId::generate(), expired),
        Err(Refusal::Denied)
    );
    assert_eq!(round.invite(a, d, expired, ttl), Err(Refusal::Denied));
    assert_ne!(round.invite(b, d, expired, ttl).unwrap(), old);
}

#[test]
fn sealed_challenge_reuses_selection_and_replay_policy_without_reusing_tickets() {
    use atoll_types::{Timestamp, players::PlayerRef};
    use private::{PrivateRound, Refusal, ReplayRewards};
    use std::time::Duration;

    let group = GroupId::generate();
    let mode = Rules {
        team_size: 1,
        ..rules()
    };
    let [a, b, c] = std::array::from_fn(|_| PlayerRef::generate());
    let first = [entry(group, &mode, 1, 1), entry(group, &mode, 2, 1)];
    let second = [entry(group, &mode, 3, 1), entry(group, &mode, 4, 1)];
    let mut duel = PrivateRound::open(
        group,
        mode.clone(),
        a,
        first[0].players[0].id,
        ReplayRewards::Disabled,
    )
    .unwrap();
    let now = Timestamp::now();
    let ttl = Duration::from_secs(30);
    let id = duel.invite(a, b, now, ttl).unwrap();
    duel.accept(b, id, first[1].players[0].id, now).unwrap();
    assert_eq!(duel.seal(a, &second), Err(Refusal::Denied));
    let sealed = duel.seal(a, &first).unwrap();
    assert_eq!(sealed.roster, select(group, &mode, &first).unwrap());
    assert!(sealed.rewards);
    assert_eq!(duel.seal(a, &first).unwrap(), sealed);
    assert!(duel.rematch(c, second[0].players[0].id).is_err());
    let mut next = duel.rematch(b, second[0].players[0].id).unwrap();
    assert!(duel.rematch(a, second[1].players[0].id).is_err());
    assert_eq!(next.invite(b, c, now, ttl), Err(Refusal::Denied));
    let id = next.invite(b, a, now, ttl).unwrap();
    assert_eq!(
        next.accept(a, id, first[0].players[0].id, now),
        Err(Refusal::Denied)
    );
    next.accept(a, id, second[1].players[0].id, now).unwrap();
    let replay = next.seal(b, &second).unwrap();
    assert_ne!(sealed.round, replay.round);
    assert_eq!(replay.previous, Some(sealed.round));
    assert!(!replay.rewards);
}

#[test]
fn one_team_can_start_alone_or_take_the_largest_complete_party_roster() {
    let group = GroupId::generate();
    let mode = Rules {
        teams: 1,
        team_size: 4,
        ..rules()
    };
    let solo = entry(group, &mode, 1, 1);
    let entrants = [solo, entry(group, &mode, 2, 2), entry(group, &mode, 3, 2)];
    assert_eq!(
        select(group, &mode, &entrants[..1]),
        Err(Deferred::Population)
    );
    assert_eq!(
        select_ready(group, &mode, &entrants[..1], 1)
            .unwrap()
            .teams
            .len(),
        1
    );
    assert_eq!(
        select_ready(group, &mode, &entrants[..2], 1)
            .unwrap()
            .teams
            .len(),
        3
    );
    let full = select_ready(group, &mode, &entrants, 1).unwrap();
    assert_eq!(full.teams.len(), 4);
    assert!(!full.teams.contains_key(&entrants[0].players[0].id));
    assert_eq!(
        select_ready(group, &mode, &entrants[..1], 2),
        Err(Deferred::Population)
    );
    assert_eq!(
        select_ready(group, &rules(), &[], 1),
        Err(Deferred::Invalid)
    );
}
