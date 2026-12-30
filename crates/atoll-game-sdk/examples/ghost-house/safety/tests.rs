use crate::tests::{Game, begin_hunt, move_to, state, with_options};
use atoll_game_sdk::{DownInfo, InputEvent, Vec3, play::Action};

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
