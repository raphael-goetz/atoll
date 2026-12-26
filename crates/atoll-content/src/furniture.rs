//! Geometry of placed furniture: how a piece may turn and which cells of the
//! block grid its collision boxes fill. The editor, the release check and the
//! server use the same rules.

use std::collections::BTreeSet;

use crate::{Bounds, Furniture, Rotation};

/// Most block cells one placed piece may fill.
pub const MAX_FURNITURE_CELLS: usize = 64;

/// Farthest that a box, a seat or the model of a piece may lie from its origin
/// along one axis, in blocks. A piece at the edge of a chunk then reaches into
/// the next chunk at most, and players can still click what they see.
pub const MAX_FURNITURE_REACH: f32 = 8.;

// Boxes that only touch a cell's border do not fill it.
const TOUCH: f64 = 1e-4;

impl Rotation {
    /// Degrees between two directions. `None` for a piece that never turns.
    #[must_use]
    pub fn step(self) -> Option<f64> {
        match self {
            Self::Fixed => None,
            Self::Cardinal => Some(90.),
            Self::SixteenWay => Some(22.5),
            Self::Free => Some(15.),
        }
    }

    /// The nearest allowed turn, in degrees from 0 up to 360. Only
    /// [`Self::Free`] keeps an angle between two steps, to a thousandth of a
    /// degree. A map stores less than that of it, and a piece from a map must
    /// not come back on the other side of [`quarter`]'s border.
    #[must_use]
    pub fn snap(self, degrees: f64) -> f64 {
        let turn = match self {
            Self::Fixed => 0.,
            Self::Free => (degrees * 1000.).round() / 1000.,
            Self::Cardinal => (degrees / 90.).round() * 90.,
            Self::SixteenWay => (degrees / 22.5).round() * 22.5,
        };
        let turn = turn.rem_euclid(360.);
        // rem_euclid can round a tiny negative angle up to the full turn.
        if turn.is_finite() && turn < 360. {
            turn
        } else {
            0.
        }
    }
}

/// The quarter turn whose cells a piece fills: the nearest one. Halfway, at 45,
/// 135, 225 and 315 degrees, it is the next one counterclockwise.
#[must_use]
pub fn quarter(degrees: f64) -> f64 {
    ((degrees + 45.) / 90.).floor().rem_euclid(4.) * 90.
}

/// Turn a point about the vertical axis, counterclockwise from above.
#[must_use]
pub fn turned([x, y, z]: [f64; 3], degrees: f64) -> [f64; 3] {
    // Exact for quarter turns, so a box on a cell's border stays there.
    let (sin, cos) = match degrees.rem_euclid(360.) {
        0. => (0., 1.),
        90. => (1., 0.),
        180. => (0., -1.),
        270. => (-1., 0.),
        other => other.to_radians().sin_cos(),
    };
    [x * cos + z * sin, y, z * cos - x * sin]
}

impl Furniture {
    /// The cells that a piece with this turn fills, relative to the cell it
    /// was placed in. The piece's origin is the middle of that cell's floor.
    /// A slanted piece fills those of its [`quarter`] turn, so a slim one
    /// never blocks its neighbours. Stops after one cell more than
    /// [`MAX_FURNITURE_CELLS`], so an oversized piece costs no more than a
    /// valid one.
    #[must_use]
    pub fn cells(&self, degrees: f64) -> BTreeSet<[i32; 3]> {
        self.filled(quarter(degrees), MAX_FURNITURE_CELLS)
    }

    /// The cells that the collision boxes touch at exactly this turn. Whoever
    /// turns the piece needs the right to build in all of them, although a
    /// slanted piece does not fill them all.
    #[must_use]
    pub fn reach(&self, degrees: f64) -> BTreeSet<[i32; 3]> {
        // A turned cell touches no more than nine.
        self.filled(degrees, 9 * MAX_FURNITURE_CELLS)
    }

    fn filled(&self, degrees: f64, limit: usize) -> BTreeSet<[i32; 3]> {
        let mut cells = BTreeSet::new();
        for bounds in &self.collision_boxes {
            if !fill(bounds, degrees, limit, &mut cells) {
                break;
            }
        }
        cells
    }

    /// The largest number of cells over the directions this piece can take.
    #[must_use]
    pub fn most_cells(&self) -> usize {
        let quarters = if self.rotation.step().is_some() { 4 } else { 1 };
        (0..quarters)
            .map(|quarter| self.cells(f64::from(quarter) * 90.).len())
            .max()
            .unwrap_or(0)
    }
}

// Whether the limit still holds after this box.
fn fill(bounds: &Bounds, degrees: f64, limit: usize, cells: &mut BTreeSet<[i32; 3]>) -> bool {
    let low = bounds.min.map(f64::from);
    let high = bounds.max.map(f64::from);
    let corners = [
        [low[0], low[2]],
        [low[0], high[2]],
        [high[0], low[2]],
        [high[0], high[2]],
    ]
    .map(|[x, z]| {
        let [x, _, z] = turned([x, 0., z], degrees);
        [x + 0.5, z + 0.5]
    });
    // Direction of the box's own sides. Together with the grid's axes these
    // are all separating axes of two rectangles.
    let [sx, _, sz] = turned([1., 0., 0.], degrees);
    let axes = [[1., 0.], [0., 1.], [sx, sz], [-sz, sx]];
    let extent = |points: &[[f64; 2]; 4], [ax, az]: [f64; 2]| {
        let values = points.map(|[x, z]| x * ax + z * az);
        (
            values.into_iter().fold(f64::INFINITY, f64::min),
            values.into_iter().fold(f64::NEG_INFINITY, f64::max),
        )
    };
    let spans = [
        extent(&corners, [1., 0.]),
        (low[1], high[1]),
        extent(&corners, [0., 1.]),
    ]
    .map(|(from, to)| ((from + TOUCH).floor() as i32, (to - TOUCH).floor() as i32));
    // A box this long is over the limit whatever its other sides are. Do not
    // walk its whole surroundings to count them.
    if let Some(axis) = spans
        .iter()
        .position(|(from, to)| to.saturating_sub(*from) >= limit as i32)
    {
        cells.extend((0..=limit as i32).map(|step| {
            let mut cell = [0; 3];
            cell[axis] = spans[axis].0.saturating_add(step);
            cell
        }));
        return false;
    }
    for x in spans[0].0..=spans[0].1 {
        for z in spans[2].0..=spans[2].1 {
            let (fx, fz) = (f64::from(x), f64::from(z));
            let cell = [[fx, fz], [fx, fz + 1.], [fx + 1., fz], [fx + 1., fz + 1.]];
            let apart = axes.iter().any(|axis| {
                let (a, b) = (extent(&corners, *axis), extent(&cell, *axis));
                a.1 <= b.0 + TOUCH || b.1 <= a.0 + TOUCH
            });
            if apart {
                continue;
            }
            for y in spans[1].0..=spans[1].1 {
                cells.insert([x, y, z]);
                if cells.len() > limit {
                    return false;
                }
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn piece(boxes: serde_json::Value) -> Furniture {
        serde_json::from_value(json!({
            "model": {"path": "demo:bench.json", "hash": "a".repeat(64)},
            "rotation": "sixteen_way", "collision_boxes": boxes
        }))
        .unwrap()
    }

    #[test]
    fn a_quarter_turn_moves_the_second_cell_around_the_first() {
        // Two blocks long to the east.
        let bench = piece(json!([{"min": [-0.5, 0, -0.5], "max": [1.5, 1, 0.5]}]));
        let cells = |degrees| bench.cells(degrees).into_iter().collect::<Vec<_>>();
        assert_eq!(cells(0.), [[0, 0, 0], [1, 0, 0]]);
        assert_eq!(cells(90.), [[0, 0, -1], [0, 0, 0]]);
        assert_eq!(cells(180.), [[-1, 0, 0], [0, 0, 0]]);
        assert_eq!(cells(270.), [[0, 0, 0], [0, 0, 1]]);
    }

    #[test]
    fn a_slanted_piece_fills_the_cells_of_the_nearest_quarter_turn() {
        let beam = piece(json!([{"min": [-1.5, 0, -0.1], "max": [2.5, 0.4, 0.1]}]));
        for (degrees, quarter) in [
            (0., 0.),
            (44.999, 0.),
            (45., 90.),
            (134.999, 90.),
            (135., 180.),
            (225., 270.),
            (314.999, 270.),
            (315., 0.),
            (359.999, 0.),
        ] {
            assert_eq!(beam.cells(degrees), beam.cells(quarter), "{degrees}");
        }
        let straight = [0., 90., 180., 270.].map(|quarter| beam.cells(quarter));
        assert!(straight.iter().all(|cells| cells.len() == 4));
        assert_eq!(straight.iter().collect::<BTreeSet<_>>().len(), 4);
        // Four tenths wide and in the middle, it fills its own block only.
        let post = piece(json!([{"min": [-0.4, 0, -0.4], "max": [0.4, 1, 0.4]}]));
        for step in 0..24 {
            let cells = post.cells(f64::from(step) * 15.);
            assert_eq!(cells, BTreeSet::from([[0, 0, 0]]));
        }
    }

    #[test]
    fn a_slanted_box_reaches_every_cell_it_touches() {
        let beam = piece(json!([{"min": [-1.5, 0, -0.1], "max": [1.5, 0.4, 0.1]}]));
        assert_eq!(beam.reach(0.), beam.cells(0.));
        let slanted = beam.reach(45.);
        assert!(slanted.contains(&[0, 0, 0]) && slanted.contains(&[1, 0, -1]));
        assert!(!slanted.contains(&[1, 0, 1]) && !slanted.contains(&[-1, 0, -1]));
        // The largest piece is still measured as a whole.
        let wide = piece(json!([{"min": [-4, 0, -4], "max": [4, 1, 4]}]));
        let slanted = wide.reach(45.);
        assert!(slanted.len() > MAX_FURNITURE_CELLS);
        assert!(slanted.contains(&[5, 0, 0]) && slanted.contains(&[-5, 0, 0]));
        assert!(slanted.contains(&[0, 0, 5]) && slanted.contains(&[0, 0, -5]));
    }

    #[test]
    fn height_counts_and_an_oversized_piece_stops_early() {
        let tall = piece(json!([{"min": [-0.4, 0, -0.4], "max": [0.4, 2.2, 0.4]}]));
        assert_eq!(tall.cells(0.).len(), 3);
        assert_eq!(tall.most_cells(), 3);
        assert!(piece(json!([])).cells(0.).is_empty());
        let huge = piece(json!([{"min": [-900, 0, -900], "max": [900, 900, 900]}]));
        assert_eq!(huge.most_cells(), MAX_FURNITURE_CELLS + 1);
    }

    #[test]
    fn turns_snap_to_the_definition_and_stay_below_a_full_turn() {
        assert_eq!(Rotation::Fixed.snap(123.), 0.);
        assert_eq!(Rotation::Cardinal.snap(-91.), 270.);
        assert_eq!(Rotation::Cardinal.snap(359.), 0.);
        assert_eq!(Rotation::SixteenWay.snap(30.), 22.5);
        assert_eq!(Rotation::Free.snap(-30.), 330.);
        assert_eq!(Rotation::Free.snap(-1e-20), 0.);
        assert_eq!(Rotation::Free.snap(44.999_99), 45.);
        assert_eq!(Rotation::Free.snap(359.999_99), 0.);
        assert_eq!(Rotation::Free.snap(12.3456), 12.346);
        assert_eq!(turned([1., 2., 0.], 90.), [0., 2., -1.]);
    }
}
