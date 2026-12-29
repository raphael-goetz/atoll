use super::super::{House, tests::round};
use super::*;
use atoll_game_sdk::{
    DownInfo, GameEvent, InputEvent, Player, TimerFired,
    play::{Action, MockGame},
};

const EAST: Vec3 = Vec3 {
    x: 1.0,
    y: 0.0,
    z: 0.0,
};
const HALL: Vec3 = Vec3 {
    x: 0.5,
    y: 64.0,
    z: 13.5,
};

fn seats(game: &MockGame<House>) -> &[Seat] {
    let Some(round) = &game.game().round else {
        panic!("Missing round");
    };
    &round.seats
}

fn click(game: &mut MockGame<House>, id: PlayerId, item: &str, slot: u8) {
    game.on_input(InputEvent::ItemUsed(ItemUse {
        player: id,
        item: item.into(),
        slot,
    }));
}

fn start(kind: Kind, count: u32) -> (MockGame<House>, u64) {
    let mut game = round(count);
    let Some(round) = &game.game().round else {
        panic!("Missing hiding phase");
    };
    let hunt = round.deadline;
    let players: Vec<_> = round.seats.iter().map(|s| (s.id, s.ghost)).collect();
    for (id, ghost) in players {
        game.mock().positions.insert(id, HALL);
        game.mock().look.insert(id, EAST);
        if !ghost {
            click(&mut game, id, kind.item(), kind as u8);
        }
    }
    game.tick(hunt);
    game.tick(hunt + 1);
    assert!(seats(&game).iter().all(|s| s.ghost || s.kind == Some(kind)));
    game.mock().take();
    (game, hunt + 1)
}

fn scheduled(actions: &[Action], ticks: u32) -> GameEvent {
    for action in actions {
        if let Action::After(delay, tag, id) = *action
            && delay == ticks
        {
            return GameEvent::Timer(TimerFired { id, tag });
        }
    }
    panic!("No timer due in {ticks} ticks");
}

#[test]
fn dash_checks_the_hand_and_rejects_repeated_clicks_until_ready() {
    let (mut game, now) = start(Kind::Runner, 2);
    let runner = seats(&game)[1].id;
    let item = Kind::Runner.item();
    let push = Action::Push(runner, Vec3 { x: 1.5, ..EAST });
    click(&mut game, runner, item, 1);
    click(&mut game, runner, Kind::Shade.item(), 0);
    click(&mut game, runner, item, 0);
    click(&mut game, runner, item, 0);
    game.tick(now + 399);
    click(&mut game, runner, item, 0);
    let calls = game.mock().take();
    assert_eq!(calls.iter().filter(|a| **a == push).count(), 1);
    assert!(calls.contains(&Action::ItemCooldown(runner, item.into(), 400)));
    game.tick(now + 400);
    click(&mut game, runner, item, 0);
    assert!(game.mock().take().contains(&push));
}

#[test]
fn a_returning_shade_keeps_the_original_expiry_and_cooldown() {
    let (mut game, now) = start(Kind::Shade, 2);
    let shade = &seats(&game)[1];
    let (id, name) = (shade.id, shade.name.clone());
    click(&mut game, id, Kind::Shade.item(), 0);
    let actions = game.mock().take();
    assert!(actions.contains(&Action::Hide(id, None, true)));
    let expiry = scheduled(&actions, 100);
    game.player_left(id);
    game.tick(now + 20);
    let back = 101;
    game.player_joined(Player { id: back, name });
    let calls = game.mock().take();
    assert!(calls.contains(&Action::Hide(back, None, true)));
    assert!(calls.contains(&Action::ItemCooldown(back, Kind::Shade.item().into(), 880)));
    game.tick(now + 100);
    game.on_event(expiry);
    assert!(
        game.mock()
            .take()
            .contains(&Action::Hide(back, None, false))
    );
}

#[test]
fn sight_is_private_and_frenzy_has_an_independent_clock() {
    let (mut game, now) = start(Kind::Runner, 4);
    let ghost = seats(&game)[0].id;
    click(&mut game, ghost, assets::GHOST_ITEMS[1], 2);
    click(&mut game, ghost, assets::GHOST_ITEMS[2], 3);
    let calls = game.mock().take();
    assert!(calls.contains(&Action::Effect(ghost, Status::Strength, 120, 1)));
    assert!(calls.contains(&Action::Effect(ghost, Status::Speed, 120, 1)));
    assert_eq!(seats(&game)[0].power.frenzy_until, now + 120);
    let expiry = scheduled(&calls, 60);
    game.tick(now + 60);
    game.on_event(expiry);
    let cleared = game.mock().take();
    for s in &seats(&game)[1..] {
        assert!(calls.contains(&Action::Glow(s.id, ghost, true)));
        assert!(cleared.contains(&Action::Glow(s.id, ghost, false)));
    }
    assert_eq!(
        calls
            .iter()
            .filter(|a| matches!(a, Action::Glow(..)))
            .count(),
        3
    );
}

#[test]
fn step_uses_the_swept_endpoint_and_a_failed_query_does_not_spend_it() {
    let (mut game, now) = start(Kind::Runner, 2);
    let ghost = seats(&game)[0].id;
    let item = assets::GHOST_ITEMS[3];
    game.mock().destination = None;
    for _ in 0..16 {
        click(&mut game, ghost, item, 4);
    }
    let blocked = game.mock().take();
    assert_eq!(
        blocked
            .iter()
            .filter(|a| matches!(a, Action::FreeWay(..)))
            .count(),
        1
    );
    assert!(
        !blocked
            .iter()
            .any(|a| matches!(a, Action::Teleport(..) | Action::ItemCooldown(..)))
    );
    game.tick(now + 1);
    let wall = Vec3 {
        x: HALL.x + 1.75,
        ..HALL
    };
    game.mock().destination = Some(wall);
    click(&mut game, ghost, item, 4);
    let calls = game.mock().take();
    assert!(calls.contains(&Action::FreeWay(HALL, EAST, 8.0)));
    assert!(calls.contains(&Action::Teleport(ghost, wall)));
}

#[test]
fn wisp_uses_who_is_in_range_when_it_lands() {
    let (mut game, now) = start(Kind::Runner, 3);
    let ghost = seats(&game)[0].id;
    let hit = seats(&game)[1].id;
    let safe = seats(&game)[2].id;
    let end = Vec3 {
        x: HALL.x + 8.0,
        ..HALL
    };
    game.mock().destination = Some(end);
    click(&mut game, ghost, assets::GHOST_ITEMS[0], 1);
    let impact = scheduled(&game.mock().take(), 4);
    game.mock().positions.insert(hit, end);
    game.tick(now + 4);
    game.on_event(impact);
    let calls = game.mock().take();
    for (effect, level) in [(Status::Slowness, 2), (Status::Blindness, 1)] {
        assert!(calls.contains(&Action::Effect(hit, effect, 60, level)));
        assert!(!calls.contains(&Action::Effect(safe, effect, 60, level)));
    }
    assert!(calls.contains(&Action::Sound(None, Sound::new(assets::SHRIEK).at(end))));
}

#[test]
fn a_trap_fires_once_and_warns_only_the_haunted() {
    let (mut game, now) = start(Kind::Trapper, 3);
    let ghost = seats(&game)[0].id;
    let trapper = seats(&game)[1].id;
    click(&mut game, trapper, Kind::Trapper.item(), 0);
    game.tick(now + 1);
    game.tick(now + 2);
    let slow = Action::Effect(ghost, Status::Slowness, 60, 3);
    assert_eq!(game.mock().take().iter().filter(|a| **a == slow).count(), 1);
    assert!(status(&seats(&game)[2], now + 2).contains("Snare at"));
    assert!(!status(&seats(&game)[0], now + 2).contains("Snare at"));
    assert!(!status(&seats(&game)[2], now + 61).contains("Snare at"));
}

#[test]
fn sense_tracks_the_ghost_then_stops() {
    let (mut game, now) = start(Kind::Medium, 2);
    let ghost = seats(&game)[0].id;
    let medium = seats(&game)[1].id;
    click(&mut game, medium, Kind::Medium.item(), 0);
    game.mock().positions.insert(
        ghost,
        Vec3 {
            x: HALL.x + 12.0,
            ..HALL
        },
    );
    game.tick(now + 1);
    assert_eq!(status(&seats(&game)[1], now + 1), "Ghost E · 12 blocks");
    game.mock().positions.insert(
        ghost,
        Vec3 {
            z: HALL.z - 5.0,
            ..HALL
        },
    );
    game.tick(now + 2);
    assert_eq!(status(&seats(&game)[1], now + 2), "Ghost N · 5 blocks");
    assert_eq!(status(&seats(&game)[1], now + 100), "Sense 35s");
}

#[test]
fn a_locksmith_sees_a_private_trail_that_changes_after_pickup() {
    let (mut game, now) = start(Kind::Locksmith, 2);
    let id = seats(&game)[1].id;
    click(&mut game, id, Kind::Locksmith.item(), 0);
    let next = now + (6 - now % 5) % 5 + 5;
    game.tick(next);
    let mut seat = seats(&game)[1].clone();
    assert!(
        game.mock()
            .take()
            .contains(&Action::Particles(Some(id), trail(&seat)))
    );
    seat.key_at = Vec3 {
        x: HALL.x + 3.0,
        ..HALL
    };
    seat.lock_at = Vec3 {
        x: HALL.x - 3.0,
        ..HALL
    };
    assert_eq!(trail(&seat).end, Some(seat.key_at));
    seat.found = true;
    assert_eq!(trail(&seat).end, Some(seat.lock_at));
}

#[test]
fn simultaneous_medics_share_heal_calls_without_healing_ghosts() {
    let (mut game, now) = start(Kind::Medic, 16);
    let allies: Vec<_> = seats(&game)
        .iter()
        .filter(|s| !s.ghost)
        .map(|s| s.id)
        .collect();
    for id in &allies {
        click(&mut game, *id, Kind::Medic.item(), 0);
    }
    let mut calls = game.mock().take();
    for dt in [1, 2] {
        game.tick(now + dt);
        let flush = game.mock().take();
        assert!(
            flush
                .iter()
                .filter(|a| matches!(a, Action::Heal(..)))
                .count()
                <= 12
        );
        calls.extend(flush);
    }
    let healed: Vec<_> = calls
        .iter()
        .filter(|a| matches!(a, Action::Heal(..)))
        .collect();
    assert_eq!(healed.len(), allies.len() * 2);
    for id in &allies {
        assert!(calls.contains(&Action::Heal(*id, 8.0)));
        assert!(calls.contains(&Action::Heal(*id, 8.0 * (allies.len() - 1) as f32)));
    }
}

#[test]
fn ending_the_round_cancels_both_ghost_timers() {
    let (mut game, now) = start(Kind::Runner, 2);
    let ghost = seats(&game)[0].id;
    let haunted = seats(&game)[1].id;
    game.mock().destination = Some(Vec3 {
        x: HALL.x + 12.0,
        ..HALL
    });
    click(&mut game, ghost, assets::GHOST_ITEMS[0], 1);
    click(&mut game, ghost, assets::GHOST_ITEMS[1], 2);
    let calls = game.mock().take();
    let timers: Vec<_> = calls
        .iter()
        .filter_map(|a| match a {
            Action::After(_, _, id) => Some(*id),
            _ => None,
        })
        .collect();
    assert_eq!(timers.len(), 2);
    game.on_input(InputEvent::Down(DownInfo {
        player: haunted,
        attacker: Some(ghost),
    }));
    game.tick(now + 1);
    let calls = game.mock().take();
    assert!(timers.iter().all(|id| calls.contains(&Action::Cancel(*id))));
}

#[test]
fn refused_visibility_clears_retry_only_the_missing_viewer_pairs() {
    let (mut game, now) = start(Kind::Shade, 16);
    let ghost = seats(&game)[0].id;
    let shade = seats(&game)[2].id;
    click(&mut game, shade, Kind::Shade.item(), 0);
    let fade = scheduled(&game.mock().take(), 100);
    game.tick(now + 40);
    click(&mut game, ghost, assets::GHOST_ITEMS[1], 2);
    let sight = scheduled(&game.mock().take(), 60);
    game.tick(now + 100);
    game.mock().take();
    for expiry in [fade, sight] {
        game.mock().refuse_next.set(Some(HostError::LimitExceeded));
        game.on_event(expiry);
    }
    let first = game.mock().take();
    assert_eq!(
        first
            .iter()
            .filter(|a| matches!(a, Action::Glow(_, _, false)))
            .count(),
        13
    );
    assert!(!first.contains(&Action::Hide(shade, None, false)));
    game.tick(now + 101);
    let retry = game.mock().take();
    assert!(retry.contains(&Action::Glow(shade, ghost, false)));
    assert!(retry.contains(&Action::Hide(shade, None, false)));
    assert_eq!(
        retry
            .iter()
            .filter(|a| matches!(a, Action::Glow(..)))
            .count(),
        1
    );
    game.tick(now + 102);
    assert!(
        !game
            .mock()
            .take()
            .iter()
            .any(|a| matches!(a, Action::Glow(..) | Action::Hide(..)))
    );
}
