//! Lanterns to leeward, in D. Five eight-bar phrases, 4/4 at 96 bpm.
//! Each bar stores bass and three close upper voices, then the air as
//! (sixteenth, pitch, duration in sixteenths). Gaps are breaths.

use super::synth::Part::{self, *};

const D2: u8 = 38;
const E2: u8 = 40;
const FS2: u8 = 42;
const G2: u8 = 43;
const A2: u8 = 45;
const B2: u8 = 47;
const CS3: u8 = 49;
const D3: u8 = 50;
const FS3: u8 = 54;
const G3: u8 = 55;
const A3: u8 = 57;
const B3: u8 = 59;
const CS4: u8 = 61;
const D4: u8 = 62;
const E4: u8 = 64;
const FS4: u8 = 66;
const G4: u8 = 67;
const A4: u8 = 69;
const B4: u8 = 71;
const CS5: u8 = 73;
const D5: u8 = 74;
const E5: u8 = 76;
const FS5: u8 = 78;
const G5: u8 = 79;
const A5: u8 = 81;
const B5: u8 = 83;

struct Bar([u8; 4], &'static [(u8, u8, u8)]);

// The tern's call: a fourth up from the upbeat, a step, a long glide.
// The second flight reaches the high A. At the end it settles back on D.
#[rustfmt::skip]
const CALL: [Bar; 8] = [
    Bar([ D2, A3, D4, FS4], &[(2,A4,2), (4,D5,5), (9,E5,1), (10,FS5,5)]),
    Bar([CS3, A3, CS4, E4], &[(0,E5,5), (6,CS5,2), (8,A4,3), (11,B4,2)]),
    Bar([ B2, A3, D4, FS4], &[(0,FS4,3), (3,A4,1), (4,D5,5), (10,FS5,2), (12,E5,3)]),
    Bar([ G2, B3, D4, E4],  &[(0,B4,6), (6,A4,2), (8,G4,5)]),
    Bar([FS2, A3, D4, FS4], &[(2,A4,2), (4,D5,5), (9,E5,1), (10,A5,3), (13,FS5,2)]),
    Bar([ E2, G3, B3, D4],  &[(0,G5,4), (5,E5,2), (8,B4,6)]),
    Bar([ A2, A3, D4, E4],  &[(0,B4,3), (3,D5,1), (4,E5,6), (11,B4,2), (13,A4,2)]),
    Bar([ D2, A3, D4, FS4], &[(0,D5,10)]),
];

// A game of tag over a descending bass, then a long breath.
#[rustfmt::skip]
const FLAGS: [Bar; 8] = [
    Bar([ G2, G3, B3, D4],  &[(0,B4,2), (3,D5,3), (7,G5,1), (8,A5,3), (12,G5,2)]),
    Bar([FS2, FS3, A3, D4], &[(0,FS5,3), (4,D5,2), (7,A4,1), (8,D5,2), (11,E5,3)]),
    Bar([ E2, G3, B3, D4],  &[(0,G5,2), (3,E5,3), (7,B4,1), (8,D5,3), (12,B4,2)]),
    Bar([ A2, A3, CS4, E4], &[(0,CS5,4), (4,B4,2), (6,A4,6), (14,E5,2)]),
    Bar([ B2, A3, D4, FS4], &[(0,FS5,5), (6,D5,2), (8,B4,4), (12,A4,3)]),
    Bar([FS2, A3, CS4, E4], &[(0,CS5,3), (3,E5,1), (4,FS5,7)]),
    Bar([ G2, G3, B3, D4],  &[(0,G5,3), (4,B5,2), (7,A5,1), (8,G5,4), (12,D5,2)]),
    Bar([ A2, A3, CS4, E4], &[(0,E5,8), (9,CS5,2), (11,A4,3)]),
];

// The submerged answer, in the lower register. The last A is a pickup.
#[rustfmt::skip]
const SOUNDINGS: [Bar; 8] = [
    Bar([ B2, FS3, B3, D4], &[(0,D5,6), (8,B4,3), (11,A4,2)]),
    Bar([ A2, A3, CS4, E4], &[(0,CS5,7), (8,A4,4)]),
    Bar([ G2, G3, B3, D4],  &[(2,G4,2), (4,B4,6), (10,A4,2), (12,G4,3)]),
    Bar([FS2, FS3, A3, D4], &[(0,FS4,9), (12,A4,2)]),
    Bar([ E2, G3, B3, D4],  &[(0,G4,4), (4,B4,3), (8,E5,4), (12,D5,2)]),
    Bar([ D3, A3, D4, FS4], &[(0,A4,4), (4,D5,3), (8,FS5,6)]),
    Bar([ G2, G3, B3, D4],  &[(0,G5,3), (4,D5,3), (8,B4,4), (12,D5,2)]),
    Bar([ A2, A3, CS4, E4], &[(0,CS5,4), (4,B4,3), (8,A4,6)]),
];

fn phrase(bar: usize) -> &'static Bar {
    let line = match bar / 8 {
        1 => &FLAGS,
        2 if bar < 20 => &SOUNDINGS,
        2 => return &CALL[bar - 20],
        3 => &SOUNDINGS,
        _ => &CALL,
    };
    &line[bar % 8]
}

// Interactive strikes climb the upper voices of the chord currently
// sounding. Changing the starting inversion gives four distinct responses.
pub(super) fn ornament(bar: usize, inversion: usize) -> [u8; 4] {
    let chord = phrase(bar).0;
    std::array::from_fn(|i| {
        let step = i + inversion;
        chord[1 + step % 3] + 12 * (1 + step / 3) as u8
    })
}

// Two measures of 3/4 in the time of one common-time bar. Keep the notes
// of the air in order, but give the bellows time to breathe on beat three.
fn waltz(notes: usize) -> &'static [(u8, u8)] {
    match notes {
        1 => &[(0, 35)],
        2 => &[(0, 18), (24, 16)],
        3 => &[(0, 15), (16, 7), (24, 18)],
        4 => &[(0, 14), (16, 7), (24, 11), (36, 8)],
        _ => &[(0, 11), (12, 4), (16, 7), (24, 14), (40, 7)],
    }
}

// 48 ticks per bar allows both sixteenths and two bars of waltz time.
// The visitor can move either way at any moment. Every player follows
// this same clock even while their part is out of the mix.
pub(super) fn play(bar: usize, tick: u8, mut note: impl FnMut(Part, u8, u8, f32, f32)) {
    let &Bar([root, low, middle, high], air) = phrase(bar);
    let home = bar % 8 == 7;
    let swell = if home { 0.85 } else { 1.0 };
    if tick == 0 {
        // Tie shared upper voices across each pair of bars. On a common
        // tone the strings change underneath one continuous pad oscillator.
        let first = bar.is_multiple_of(2);
        let neighbour = phrase(if first { bar + 1 } else { bar - 1 });
        for (pitch, pan) in [(low, -0.5), (middle, 0.3), (high, 0.55)] {
            if !neighbour.0[1..].contains(&pitch) {
                note(Pad, pitch, 52, swell, pan);
            } else if first {
                note(Pad, pitch, 100, swell, pan);
            }
        }
        // Avoid doubling a sustained unison, especially in the inversions.
        if [low, middle, high].contains(&(root + 12)) {
            note(Pad, root, 51, 0.72, -0.15);
        } else {
            note(Pad, root + 12, 51, 0.92, -0.15);
        }
        note(Bass, root, if home { 39 } else { 24 }, 1.0, 0.0);
        match bar % 4 {
            0 => note(Whale, root + 12, 92, 1.0, -0.4),
            2 => note(WhaleReply, root + 24, 76, 0.57, 0.48),
            _ => {}
        }
    }
    if tick == 30 && !home {
        note(Bass, root + 12, 12, 0.58, 0.0);
    }

    // At dusk the upper strings sketch the bird's rising fourth, just as
    // the master comes up. Answer from the other side four bars later.
    let turn = if bar % 3 == 1 { high } else { middle };
    match tick {
        0 => note(Strings, root + 12, 31, 1.0, -0.25),
        6 if bar == 0 => note(Strings, A4, 17, 0.79, -0.31),
        12 if bar == 0 => note(Strings, D5, 23, 0.84, 0.26),
        23 if bar == 0 => note(Strings, FS4, 20, 0.63, -0.18),
        30 if bar == 0 => note(Strings, FS5, 17, 0.47, 0.54),
        _ if bar == 0 => {}
        9 if bar == 4 => note(Strings, A4, 17, 0.72, 0.38),
        15 if bar == 4 => note(Strings, D5, 20, 0.68, -0.34),
        18 if bar == 4 => {}
        9 => note(Strings, turn, 22, 0.77, 0.25),
        18 if !home => note(Strings, low + 12, 23, 0.66, -0.4),
        27 if bar.is_multiple_of(2) => note(Strings, high, 20, 0.74, 0.45),
        33 if !home => note(Strings, middle, 13, 0.6, 0.1),
        42 if bar % 4 == 2 => note(Strings, high + 12, 6, 0.42, 0.4),
        _ => {}
    }
    match tick {
        6 if bar.is_multiple_of(2) => note(Glass, high + 12, 42, 0.88, 0.5),
        31 if bar.is_multiple_of(4) => note(Glass, low + 12, 17, 0.58, -0.39),
        15 if bar % 4 == 1 => note(Glass, high + 12, 27, 0.55, 0.12),
        24 if bar % 2 == 1 => note(Glass, middle + 12, 24, 0.74, -0.45),
        36 if home => note(Glass, low + 12, 12, 0.62, 0.25),
        _ => {}
    }

    for &(start, pitch, length) in air {
        if tick == start * 3 {
            let weight = if length <= 2 { 0.74 } else { 1.0 };
            note(Flute, pitch, length * 3, weight, 0.08);
            note(Pipe, pitch, length * 2, weight, 0.16);
            note(
                BoxBell,
                pitch,
                (length * 3 + 9).min(48 - tick),
                weight,
                -0.12,
            );
        }
    }
    for (&(_, pitch, _), &(start, length)) in air.iter().zip(waltz(air.len())) {
        if tick == start {
            let weight = if tick.is_multiple_of(24) { 0.93 } else { 0.72 };
            note(Reed, pitch, length, weight, 0.24);
        }
    }
    match tick {
        0 | 24 => note(Waltz, root + if tick == 0 { 0 } else { 12 }, 7, 1.0, 0.0),
        8 | 16 | 32 | 40 => {
            note(Waltz, middle, 5, 0.42, -0.35);
            note(Waltz, high, 5, 0.38, -0.18);
        }
        _ => {}
    }
    match tick {
        0 | 27 => note(Kick, D2, 6, if tick == 0 { 1.0 } else { 0.7 }, 0.0),
        12 if !home => note(Rim, D4, 4, 0.69, -0.25),
        36 if !home => note(Rim, D4, 4, 0.8, -0.25),
        6 | 30 if !home => note(Brush, D4, 3, 0.69, 0.48),
        // Lay back on the second and fourth upbeats. A short pickup
        // leads into the answer, then the brushes rest at the cadence.
        19 | 43 if !home => note(Brush, D4, 3, 0.45, 0.33),
        46 if bar % 4 == 2 => note(Brush, D4, 2, 0.32, 0.12),
        _ => {}
    }
}
