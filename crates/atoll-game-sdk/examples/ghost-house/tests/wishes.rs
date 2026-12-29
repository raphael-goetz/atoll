//! Play the gathering through the same joins, item uses and ticks as a match.
use super::*;
use atoll_game_sdk::RoundOutcome;

const NOTICE: &str = "Nobody wanted to haunt. The house chose you.";

fn join(g: &mut Game, id: u32) {
    g.player_joined(Player {
        id,
        name: format!("Guest{id}"),
    });
}

fn gather(count: u32, settings: &[(&str, &str)]) -> Game {
    let mut g = Game::create(info(settings)).unwrap();
    for id in 1..=count {
        join(&mut g, id);
    }
    g.round_started(1);
    g
}

fn click(g: &mut Game, player: u32, slot: u8, item: &str) {
    g.on_input(InputEvent::ItemUsed(ItemUse {
        player,
        item: item.into(),
        slot,
    }));
}

fn wish(g: &mut Game, player: u32, slot: u8) {
    click(g, player, slot, assets::WISH_ITEMS[usize::from(slot)].0);
}

#[test]
fn every_mix_fills_three_places_from_volunteers_then_either_then_the_rest() {
    // Each base-three digit is a person's wish. Include every seating
    // order so the first or last handle never wins by accident.
    for pattern in 0..3_usize.pow(6) {
        let mut g = gather(6, &[("ghosts", "3")]);
        g.tick(1);
        let mut digits = pattern;
        let mut groups = [0; 3];
        let mut choices = [0; 6];
        for (i, choice) in choices.iter_mut().enumerate() {
            *choice = digits % 3;
            digits /= 3;
            groups[*choice] += 1;
            match *choice {
                0 => wish(&mut g, i as u32 + 1, 0),
                1 => {}
                _ => wish(&mut g, i as u32 + 1, 1),
            }
        }
        let start = if groups[1] == 0 { 2 } else { 160 };
        g.tick(start);
        assert_eq!(state(&g).started, start);
        let volunteers = groups[0].min(3);
        let either = groups[1].min(3 - volunteers);
        let mut drawn = [0; 3];
        let mut drafted = Vec::new();
        for s in &state(&g).seats {
            let group = choices[s.id as usize - 1];
            if s.ghost {
                drawn[group] += 1;
                if group == 2 {
                    drafted.push(Some(s.id));
                }
            }
            assert_eq!(g.game().history[&s.name], u64::from(!s.ghost));
        }
        assert_eq!(
            drawn,
            [volunteers, either, 3 - volunteers - either],
            "{choices:?}"
        );
        for tick in start + 1..=start + 3 {
            g.tick(tick);
        }
        let mut told = Vec::new();
        for action in g.mock().take() {
            if let Action::Message(viewer, text) = action {
                assert!(viewer.is_some(), "public message: {text}");
                if text == NOTICE {
                    told.push(viewer);
                }
            }
        }
        assert_eq!(told, drafted, "{choices:?}");
    }
}

#[test]
fn only_the_last_valid_click_counts_and_hiding_gets_its_full_clock() {
    let mut g = gather(2, &[]);
    g.tick(1);
    let offered = g.mock().take();
    assert!(
        offered
            .iter()
            .any(|a| matches!(a, Action::Title(None, Some(card))
        if card.text == "Haunt or be haunted?" && card.stay == 160))
    );
    assert!(offered.contains(&Action::AllowDamage(0, 0, false)));
    for id in 1..=2 {
        assert!(
            offered
                .iter()
                .any(|a| matches!(a, Action::Equip(p, kit, items)
            if *p == id && kit == "wish" && items.len() == 2
            && items.iter().enumerate().all(|(i, item)| item.slot == i as u32
                && item.item == assets::WISH_ITEMS[i].0)))
        );
        for slot in 0..2 {
            assert!(offered.contains(&Action::LockSlot(id, slot, true)));
        }
    }
    wish(&mut g, 1, 0);
    wish(&mut g, 1, 1);
    click(&mut g, 2, 1, assets::WISH_ITEMS[0].0);
    click(&mut g, 2, 0, Kind::Runner.item());
    click(&mut g, 2, 40, assets::WISH_ITEMS[1].0);
    wish(&mut g, 99, 0);
    g.tick(2);
    assert!(g.game().round.is_none());
    assert_eq!(
        g.mock().take(),
        [
            Action::Message(
                Some(1),
                "Your wish · Haunt. Right-click 2 to switch.".into()
            ),
            Action::Message(
                Some(1),
                "Your wish · Be haunted. Right-click 1 to switch.".into()
            ),
        ]
    );
    wish(&mut g, 2, 0);
    g.tick(3);
    let r = state(&g);
    assert_eq!((r.started, r.choice_end, r.deadline), (3, 303, 903));
    assert_eq!(r.seats[0].id, 2);
    assert!(r.seats[0].ghost && !r.seats[0].drafted);
    g.tick(4);
    wish(&mut g, 1, 1);
    assert_eq!(state(&g).seats[1].kind, None);
    assert!(g.mock().take().contains(&Action::Title(None, None)));
}

#[test]
fn a_refused_hand_is_retried_and_a_partial_pack_uses_both_vanilla_items() {
    let mut g = gather(2, &[]);
    let face = format!("cnt_{:026}", 1);
    g.mock()
        .items
        .insert(assets::WISH_ITEMS[0].1.into(), face.clone());
    g.mock().refuse_next.set(Some(HostError::LimitExceeded));
    g.tick(1);
    wish(&mut g, 1, 0);
    wish(&mut g, 2, 1);
    g.tick(2);
    assert!(g.game().round.is_none());
    click(&mut g, 1, 0, &face);
    g.tick(3);
    assert!(g.game().round.is_none());
    wish(&mut g, 1, 0);
    g.tick(4);
    assert_eq!(state(&g).seats[0].id, 1);
}

#[test]
fn arrivals_share_the_deadline_and_a_reconnect_gets_a_fresh_hand() {
    let mut g = gather(3, &[]);
    g.tick(1);
    wish(&mut g, 1, 0);
    g.tick(80);
    g.mock().take();
    g.player_left(1);
    g.player_joined(Player {
        id: 4,
        name: "Guest1".into(),
    });
    join(&mut g, 5);
    g.tick(81);
    let late = g.mock().take();
    for id in [4, 5] {
        assert!(
            late.iter()
                .any(|a| matches!(a, Action::Title(Some(p), Some(card))
            if *p == id && card.stay == 80))
        );
        assert!(
            late.iter()
                .any(|a| matches!(a, Action::Equip(p, kit, _) if *p == id && kit == "wish"))
        );
    }
    wish(&mut g, 1, 0);
    wish(&mut g, 5, 0);
    wish(&mut g, 2, 1);
    wish(&mut g, 3, 1);
    g.tick(159);
    assert!(g.game().round.is_none());
    g.tick(160);
    assert_eq!(state(&g).seats.len(), 4);
    assert_eq!(state(&g).seats[0].id, 5);
    assert_eq!(state(&g).seat(1), None);
    assert!(state(&g).seat(4).is_some());
}

#[test]
fn a_departure_can_complete_the_draw_or_restore_the_solo_wait() {
    let mut g = gather(3, &[]);
    g.tick(1);
    wish(&mut g, 1, 0);
    wish(&mut g, 2, 1);
    g.player_left(3);
    g.tick(2);
    assert_eq!(state(&g).seats.len(), 2);
    assert_eq!(state(&g).seats[0].id, 1);
    assert!(!g.game().history.contains_key("Guest3"));

    let mut g = gather(2, &[]);
    g.tick(1);
    wish(&mut g, 1, 0);
    g.player_left(2);
    g.tick(2);
    let calls = g.mock().take();
    assert!(calls.contains(&Action::Title(None, None)));
    assert!(calls.contains(&Action::BossBar(None, 0, None)));
    assert!(
        calls
            .iter()
            .any(|a| matches!(a, Action::Equip(1, _, slots) if slots.is_empty()))
    );
    g.tick(61);
    assert!(g.game().round.is_none());
    g.tick(62);
    assert!(state(&g).hunter.is_some());
    assert!(!state(&g).seats[0].ghost);
}

#[test]
fn unchosen_and_disabled_draws_match_and_no_wish_leaks_into_another_round() {
    let mut off = gather(4, &[("wish_seconds", "0")]);
    let mut idle = gather(4, &[("timing", "45 6 120 10 15 3 30 20")]);
    idle.tick(1);
    idle.tick(159);
    assert!(idle.game().round.is_none());
    idle.tick(160);
    assert_eq!(state(&off).started, 0);
    assert!(
        !off.mock()
            .take()
            .iter()
            .any(|a| matches!(a, Action::Title(..)))
    );
    for (a, b) in state(&off).seats.iter().zip(&state(&idle).seats) {
        assert_eq!((a.id, a.ghost, a.lock_at), (b.id, b.ghost, b.lock_at));
    }
    let mut g = gather(2, &[("timing", "45 6 120 10 15 3 30 20 1")]);
    g.tick(1);
    wish(&mut g, 1, 1);
    wish(&mut g, 2, 1);
    g.tick(2);
    assert!(state(&g).seats[0].drafted);
    g.round_ended(1, RoundOutcome::Aborted);
    g.round_started(2);
    g.tick(21);
    assert!(g.game().round.is_none());
    g.tick(22);
    assert!(!state(&g).seats[0].drafted);
}

#[test]
fn the_house_never_asks_when_there_is_no_human_ghost() {
    for (count, mode) in [(1, "1"), (3, "2")] {
        let mut g = gather(count, &[("house", mode)]);
        if count == 1 {
            g.tick(60);
        }
        assert!(state(&g).hunter.is_some());
        assert!(
            !g.mock()
                .take()
                .iter()
                .any(|a| matches!(a, Action::Title(..) | Action::Equip(..)))
        );
    }
}
