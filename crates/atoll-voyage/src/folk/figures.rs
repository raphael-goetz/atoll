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
