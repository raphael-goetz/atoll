//! Box regions of a match world, read from settings, and who stands in them.
//!
//! A zone setting is `x1 y1 z1 x2 y2 z2` in blocks; the box includes both
//! corners. Use [`crate::Ctx::position`] (capability `positions`) for player
//! positions.

use crate::Vec3;

/// An axis-aligned box.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Zone {
    min: [f64; 3],
    max: [f64; 3],
}

impl Zone {
    /// A box spanning two corners in any order.
    pub fn new(a: [f64; 3], b: [f64; 3]) -> Self {
        Self {
            min: std::array::from_fn(|i| a[i].min(b[i])),
            max: std::array::from_fn(|i| a[i].max(b[i])),
        }
    }

    /// Parse `x1 y1 z1 x2 y2 z2`.
    pub fn parse(spec: &str) -> Option<Self> {
        let values: Vec<f64> = spec
            .split_whitespace()
            .map(str::parse)
            .collect::<Result<_, _>>()
            .ok()?;
        match values.as_slice() {
            [x1, y1, z1, x2, y2, z2] if values.iter().all(|v| v.is_finite()) => {
                Some(Self::new([*x1, *y1, *z1], [*x2, *y2, *z2]))
            }
            _ => None,
        }
    }

    /// Whether a position lies inside the box.
    pub fn contains(&self, at: &Vec3) -> bool {
        let p = [at.x, at.y, at.z];
        (0..3).all(|i| self.min[i] <= p[i] && p[i] <= self.max[i])
    }

    /// The centre of the box.
    pub fn centre(&self) -> Vec3 {
        Vec3 {
            x: f64::midpoint(self.min[0], self.max[0]),
            y: f64::midpoint(self.min[1], self.max[1]),
            z: f64::midpoint(self.min[2], self.max[2]),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_zone_parses_and_contains_its_corners() {
        let Some(zone) = Zone::parse("4 0 4  0 3 0") else {
            panic!("zone did not parse");
        };
        assert!(zone.contains(&Vec3 {
            x: 0.0,
            y: 0.0,
            z: 4.0
        }));
        assert!(zone.contains(&Vec3 {
            x: 2.0,
            y: 1.5,
            z: 2.0
        }));
        assert!(!zone.contains(&Vec3 {
            x: 5.0,
            y: 1.0,
            z: 2.0
        }));
        assert_eq!(
            zone.centre(),
            Vec3 {
                x: 2.0,
                y: 1.5,
                z: 2.0
            }
        );
        assert_eq!(Zone::parse("1 2 3"), None);
    }
}
