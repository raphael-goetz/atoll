//! Island people, the messenger, visiting wildlife and their boats.
//! Time is in seconds. All figures face right unless flipped.

mod animals;
mod boats;
mod people;
mod props;
mod tern;

pub use animals::{Animal, animal};
pub use boats::boat;
pub use people::{Act, Person, person, person_big, person_small};
pub use tern::{Bird, tern, tern_big, tern_small};

#[cfg(not(target_arch = "wasm32"))]
mod preview;
#[cfg(not(target_arch = "wasm32"))]
pub use preview::cast;

mod figures;
pub use figures::{FIGURES, figure, figure_size};
