use crate::tests::{Game, begin_hunt, move_to, state, with_options};
use atoll_game_sdk::{DownInfo, InputEvent, Player, Vec3, play::Action};

const FLOOR: Vec3 = Vec3 {
    x: 8.5,
    y: 64.,
    z: 2.5,
};

fn down(g: &mut Game, seat: usize) {
    g.on_input(InputEvent::Down(DownInfo {
        player: state(g).seats[seat].id,
        attacker: None,
    }));
}

#[test]
fn death_and_expired_reservations_leave_the_whole_pile_on_the_last_safe_floor() {
    for left in [false, true] {
        let mut g = with_options(3, &[]);
        begin_hunt(&mut g);
        let now = state(&g).since;
        move_to(&mut g, 1, FLOOR);
        g.tick(now + 1);
        g.mock().unsafe_ground = true;
        move_to(&mut g, 1, Vec3 { y: 50., ..FLOOR });
        g.tick(now + 2);
        if left {
            g.player_left(state(&g).seats[1].id);
            g.tick(now + 602);
        } else {
            down(&mut g, 1);
        }
        let seat = &state(&g).seats[1];
        assert_eq!((seat.pos, seat.dropped), (FLOOR, 3));
        g.mock().unsafe_ground = false;
        move_to(&mut g, 2, FLOOR);
        g.tick(now + 603);
        assert_eq!(state(&g).seats[2].keys, 6);
        assert_eq!(state(&g).seats[1].dropped, 0);
    }
}

#[test]
fn a_returning_player_cannot_collect_a_pile_from_the_arrival_sample() {
    let mut g = with_options(3, &[]);
    begin_hunt(&mut g);
    let now = state(&g).since;
    let lobby = state(&g).seats[1].pos;
    down(&mut g, 1);
    let seat = &state(&g).seats[2];
    let (id, name, saved) = (seat.id, seat.name.clone(), seat.pos);
    g.player_left(id);
    g.player_joined(Player { id: 99, name });
    move_to(&mut g, 2, lobby);
    for tick in [now + 1, now + 2] {
        g.tick(tick);
        assert_eq!(state(&g).seats[1].dropped, 3);
    }
    assert!(g.mock().take().contains(&Action::Teleport(99, saved)));
    move_to(&mut g, 2, saved);
    g.tick(now + 3);
    move_to(&mut g, 2, lobby);
    g.tick(now + 4);
    assert_eq!(state(&g).seats[2].keys, 6);
}

#[test]
fn crossing_the_last_block_or_falling_below_the_world_returns_either_side_to_safety() {
    for outside in [
        Vec3 { x: 40., ..FLOOR },
        Vec3 { z: -40.01, ..FLOOR },
        Vec3 { y: -65., ..FLOOR },
    ] {
        for i in [0, 1] {
            let mut g = with_options(2, &[("bounds", "-40 -64 -40 39 99 39")]);
            begin_hunt(&mut g);
            let now = state(&g).since;
            let id = state(&g).seats[i].id;
            let edge = Vec3 { x: 39.5, ..FLOOR };
            move_to(&mut g, i, edge);
            g.tick(now + 1);
            g.mock().take();
            move_to(&mut g, i, outside);
            g.tick(now + 2);
            assert!(g.mock().take().contains(&Action::Teleport(id, edge)));
            assert_eq!(state(&g).seats[i].pos, edge);
        }
    }
}
