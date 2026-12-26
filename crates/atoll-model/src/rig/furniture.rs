//! Placement geometry shared by Build, map validation and matches.

use atoll_content::Furniture;

use super::Affine;

/// A furniture shape with the origin convention of its compiled model.
pub struct FurniturePose<'a> {
    /// Placement and collision rules from the registry.
    pub shape: &'a Furniture,
    /// Java models have their display half a block above the origin.
    pub java: bool,
}

/// How far a stored number may be from the one a piece would have.
const CLOSE: f64 = 1e-3;

impl FurniturePose<'_> {
    /// Where the model stands before the piece is turned.
    fn base(&self) -> Affine {
        let display = &self.shape.display;
        let base = Affine::trs(
            display.translation.map(f64::from),
            display.rotation.map(f64::from),
            [1.; 3],
        );
        if self.java {
            base.compose(Affine::trs([0., 0.5, 0.], [0.; 3], [1.; 3]))
        } else {
            base
        }
    }

    /// The model of a piece with this turn, relative to its origin, as three
    /// rows of an affine map.
    #[must_use]
    pub fn transform(&self, turn: f64) -> [[f32; 4]; 3] {
        let placed = Affine::trs([0.; 3], [0., turn, 0.], [1.; 3]).compose(self.base());
        std::array::from_fn(|row| {
            let [x, y, z] = placed.linear[row];
            [x, y, z, placed.translation[row]].map(|v| v as f32)
        })
    }

    /// Recover the occupied cell and snapped turn, rejecting unsupported poses.
    #[must_use]
    pub fn resolve(&self, origin: [f64; 3], transform: [[f32; 4]; 3]) -> Option<([i32; 3], f64)> {
        // Leave room for the cells of the turned model before converting
        // to the engine's integer coordinates.
        let margin = 2. * f64::from(atoll_content::MAX_FURNITURE_REACH);
        let range = (f64::from(i32::MIN) + margin)..=(f64::from(i32::MAX) - margin);
        if !origin.iter().all(|n| range.contains(n)) {
            return None;
        }
        // Take the model's own rotation away again. The first row of what is
        // left holds the cosine and the sine of the turn.
        let base = self.base().linear;
        let left = |column: usize| -> f64 {
            (0..3)
                .map(|k| f64::from(transform[0][k]) * base[column][k])
                .sum()
        };
        let turn = self
            .shape
            .rotation
            .snap(left(2).atan2(left(0)).to_degrees());
        let same = self
            .transform(turn)
            .iter()
            .flatten()
            .zip(transform.iter().flatten())
            .all(|(a, b)| (f64::from(*a) - f64::from(*b)).abs() < CLOSE);
        let cell = [
            origin[0].floor() as i32,
            (origin[1] - CLOSE).ceil() as i32,
            origin[2].floor() as i32,
        ];
        let centered = [0, 2]
            .iter()
            .all(|&axis| (origin[axis] - f64::from(cell[axis]) - 0.5).abs() < CLOSE);
        (same && centered).then_some((cell, turn))
    }
}
