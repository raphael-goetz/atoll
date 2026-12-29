//! Transparent characters for the edges of cards. The host owns the clock
//! and converts the pointer into pixels of the individual figure.

use super::{animals, people, props, tern};
use atoll_tide::Frame;

// Keep the export order, dimensions and dispatch table together. Each
// figure can be used without creating one of the full-page scenes.
macro_rules! gallery {
    ($($name:literal => ($w:literal,$h:literal)),+ $(,)?) => {
        /// All available figures, in presentation order.
        pub const FIGURES: &[&str] = &[$($name),+];

        /// Native size in pixels, including space for motion.
        #[must_use]
        pub fn figure_size(name:&str)->Option<(i32,i32)> {
            match name {
                $($name => Some(($w,$h)),)+
                _=>None,
            }
        }
    };
}

gallery! {
    "tern-perch" => (110,84),
    "tern-land" => (150,110),
    "builder" => (96,76),
    "runner-red" => (100,84),
    "runner-blue" => (100,84),
    "painter" => (100,80),
    "helper" => (88,76),
    "guard" => (88,80),
    "sprig" => (72,80),
    "cat" => (96,64),
    "lantern" => (60,80),
    "chest" => (80,76),
    "tree" => (96,104),
    "portal" => (96,100),
    "friends" => (128,72),
}

/// Draw a figure on a transparent frame of its [native size](figure_size).
/// Time is in seconds. Pass a local pointer, or none for ambient acting.
/// The host can hold tap high briefly to show a character's reaction.
pub fn figure(frame: &mut Frame, name: &str, time: f32, look: Option<(i32, i32)>, tap: bool) {
    frame.clear(0);
    match name {
        "tern-perch" | "tern-land" => tern::card(frame, name == "tern-land", time, look, tap),
        "builder" | "runner-red" | "runner-blue" | "painter" | "helper" | "guard" | "friends" => {
            people::card(frame, name, time, look, tap)
        }
        "sprig" | "cat" => animals::card(frame, name == "cat", time, look, tap),
        "lantern" | "chest" | "tree" | "portal" => props::card(frame, name, time, look, tap),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use atoll_tide::ink;

    #[test]
    fn every_entry_has_a_transparent_poster_and_a_tap_reaction() {
        for (i, &name) in FIGURES.iter().enumerate() {
            assert!(!FIGURES[..i].contains(&name), "duplicate {name}");
            let (w, h) = figure_size(name).unwrap();
            let mut poster = Frame::new(w, h);
            poster.clear(ink::RED_5);
            figure(&mut poster, name, 0., None, false);
            let coverage = (0..h)
                .map(|row| poster.row(row).iter().filter(|&&c| c != 0).count())
                .sum::<usize>();
            assert!(
                (100..(w * h) as usize).contains(&coverage),
                "{name} coverage {coverage}"
            );
            let mut reaction = Frame::new(w, h);
            figure(&mut reaction, name, 0., None, true);
            assert!(
                (0..h).any(|row| poster.row(row) != reaction.row(row)),
                "tap on {name}"
            );
            figure(&mut reaction, name, 0., None, false);
            for row in 0..h {
                assert_eq!(
                    poster.row(row),
                    reaction.row(row),
                    "{name} retained ink at {row}"
                );
            }
        }
        let mut frame = Frame::new(1, 1);
        frame.clear(ink::RED_5);
        assert_eq!(figure_size("unknown"), None);
        figure(&mut frame, "unknown", 0., None, true);
        assert_eq!(frame.get(0, 0), 0);
    }

    #[test]
    fn offscreen_pointers_and_clipped_cards_are_safe() {
        let mut frame = Frame::new(7, 11);
        for &name in FIGURES {
            for (time, tap) in [(-0.2, false), (0.5, true), (2.3, false), (8.2, true)] {
                for pointer in [(i32::MIN, i32::MAX), (i32::MAX, i32::MIN)] {
                    figure(&mut frame, name, time, Some(pointer), tap);
                }
            }
        }
    }

    #[test]
    fn section_figures_keep_their_silhouettes_and_ledge() {
        for name in [
            "runner-red",
            "painter",
            "helper",
            "tern-perch",
            "chest",
            "cat",
        ] {
            let (w, h) = figure_size(name).unwrap();
            let mut f = Frame::new(w, h);
            for tap in [false, true] {
                for tick in 0..192 {
                    let time = tick as f32 / 12.;
                    let look = [None, Some((0, h)), Some((w, 0))][tick % 3];
                    figure(&mut f, name, time, look, tap);
                    let top = f.row(0).iter().any(|&v| v != 0);
                    let side = (0..h).any(|y| f.get(0, y) != 0 || f.get(w - 1, y) != 0);
                    assert!(
                        !top && !side,
                        "{name} at {time}, tapped {tap}: top {top}, side {side}"
                    );
                    if name == "runner-red" && tap {
                        // Both feet leave the ground in the flight phase.
                        continue;
                    }
                    let row = if name == "cat" { 39 } else { h - 1 };
                    assert!(
                        f.row(row).iter().any(|&v| v != 0),
                        "{name} at {time}, tapped {tap}"
                    );
                }
            }
        }
    }
}
