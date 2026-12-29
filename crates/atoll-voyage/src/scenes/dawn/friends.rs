//! The friends on the bluff. Each strip shares its first eleven poses, from
//! watching the harbour through the turn to a wave with smiling eyes.

use crate::art::dawn::{
    FRIENDS_BLUE, FRIENDS_CAPE, FRIENDS_LILAC, FRIENDS_MEADOW, FRIENDS_RED, FRIENDS_SATCHEL,
};
use atoll_tide::{Frame, Strip, ease::wave};

// Horizontal registration with the painted shadows, and order of noticing the visitor.
const FRIENDS: [(&Strip, i32, f32); 5] = [
    (&FRIENDS_CAPE, -51, 0.881),
    (&FRIENDS_SATCHEL, -26, 0.850),
    (&FRIENDS_RED, 2, 0.800),
    (&FRIENDS_BLUE, 27, 0.828),
    (&FRIENDS_LILAC, 52, 0.867),
];

/// Return the patch of grass where the tern can settle.
pub(super) fn draw(f: &mut Frame, t: f32, at: f32, dx: i32, dy: i32) -> (i32, i32) {
    let cx = f.w() / 2 - (f.w() / 40).min(12) + dx;
    let ground = f.h() - 17 + dy;
    // The asymmetric slope has extra paint below the frame for parallax.
    f.draw(&FRIENDS_MEADOW, cx + 20, ground + 24);
    for (i, (strip, x, turn)) in FRIENDS.into_iter().enumerate() {
        f.draw(strip.at(pose(i, t, at - turn)), cx + x, ground);
    }
    ((cx + 78).min(f.w() - 10), ground - 1)
}

fn pose(i: usize, t: f32, turn: f32) -> usize {
    if turn < 0.0 {
        return watching(i, t);
    }
    // Turn the head first, then pivot the shoulders before raising the hand.
    if turn < 0.092 {
        return 2 + (turn / 0.023) as usize;
    }
    let clock = t + i as f32 * 0.43;
    if clock.rem_euclid(4.1 + i as f32 * 0.27) > 3.91 + i as f32 * 0.27 {
        return 10;
    }
    let beat = wave(clock, 1.15 + i as f32 * 0.09);
    6 + ((beat + 1.0) * 1.5).round() as usize
}

fn watching(i: usize, t: f32) -> usize {
    let breath = wave(t + i as f32 * 0.68, 3.2 + i as f32 * 0.29);
    match i {
        0 => {
            // A glance left, the arm extends, then settles back into the cape.
            let point = (t.rem_euclid(13.7) - 4.3).abs();
            if point < 1.3 {
                return [20, 19, 18, 17][((point - 0.9).max(0.0) * 10.0) as usize];
            }
            let wind = wave(t, 2.8) * 2.0 + wave(t, 1.7);
            [11, 12, 13, usize::from(breath > 0.3), 14, 15, 16][(wind.round() + 3.0) as usize]
        }
        4 => {
            // Two little kicks and a rest.
            let kick = t.rem_euclid(5.3);
            if kick < 2.4 {
                return [0, 11, 12, 13, 12, 11][(kick * 5.0) as usize % 6];
            }
            usize::from(breath > 0.3)
        }
        _ => usize::from(breath > 0.3),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_friend_has_every_pose_and_waves_at_the_end() {
        for (i, (strip, _, turn)) in FRIENDS.into_iter().enumerate() {
            for tick in 0..500 {
                let t = tick as f32 / 30.0;
                assert!(watching(i, t) < strip.len());
                let greeting = pose(i, t, 1.0 - turn);
                assert!((6..=10).contains(&greeting));
                assert!(greeting < strip.len());
            }
        }
    }
}
