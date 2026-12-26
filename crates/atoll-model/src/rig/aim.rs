//! Views of one click. The client reports the click first and the view it
//! clicked with second, and a tick boundary can fall in between.

use super::{Refusal, Sight};

/// A click waiting for its decision, which takes at most two boundaries.
#[derive(Clone, Copy, Debug)]
pub struct Aim {
    /// View when the click arrived, until the first boundary used it.
    clicked: Option<Sight>,
}

impl Aim {
    /// Start with the view the server knew when the click arrived.
    pub fn new(clicked: Sight) -> Self {
        Self {
            clicked: Some(clicked),
        }
    }

    /// Decide at a tick boundary with the player's `current` view. `check`
    /// gets the views to try, best first. `None` keeps the click for the next
    /// boundary. That happens only once, and only if the rays met no box
    /// within reach. Drop the click after any other result.
    pub fn judge<T>(
        &mut self,
        current: Option<Sight>,
        check: impl FnOnce(&[Sight]) -> Result<T, Refusal>,
    ) -> Option<Result<T, Refusal>> {
        let clicked = self.clicked.take();
        let sights: Vec<Sight> = current.into_iter().chain(clicked).collect();
        match check(&sights) {
            Err(Refusal::Missed | Refusal::OutOfReach) if clicked.is_some() => None,
            result => Some(result),
        }
    }
}
