//! Geometry budgets apply per viewer. A dense floor of custom blocks cannot
//! crowd out an actor or a protected boundary.

use pumpkin_util::math::{boundingbox::BoundingBox, vector3::Vector3};

type Point = Vector3<f64>;
const NEAREST: usize = 3;
const RANGE: f64 = 12.;
const MAX_OBJECT_LINES: usize = 180;
const MAX_REGION_LINES: usize = 36;
const REGION_RANGE: f64 = 24.;

/// A protected region in a verified map. Block bounds include both endpoints.
pub enum DebugRegion<'a> {
    /// An axis-aligned block volume.
    Cuboid {
        /// Namespaced dimension key.
        dimension: &'a str,
        /// Lowest block.
        min: [i32; 3],
        /// Highest block.
        max: [i32; 3],
    },
    /// A vertical extrusion of a polygon in the XZ plane.
    Polygon {
        /// Namespaced dimension key.
        dimension: &'a str,
        /// Ordered vertices, with an implicit closing edge.
        vertices: &'a [[i32; 2]],
        /// Lowest block Y.
        min_y: i32,
        /// Highest block Y.
        max_y: i32,
    },
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Layer {
    Interaction,
    Collision,
    Region,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) struct Line {
    pub(super) from: Point,
    pub(super) to: Point,
    pub(super) layer: Layer,
}

pub(super) struct Nearby {
    eye: Point,
    nearest: Vec<(f64, BoundingBox)>,
}

impl Nearby {
    pub(super) fn new(eye: Point) -> Self {
        Self {
            eye,
            nearest: Vec::new(),
        }
    }

    pub(super) fn add(&mut self, bounds: BoundingBox) {
        let d = bounds.squared_magnitude(self.eye);
        if d <= RANGE * RANGE {
            let at = self.nearest.partition_point(|(other, _)| *other <= d);
            if at < NEAREST {
                self.nearest.insert(at, (d, bounds));
                self.nearest.truncate(NEAREST);
            }
        }
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = &BoundingBox> {
        self.nearest.iter().map(|(_, bounds)| bounds)
    }
}

pub(super) struct Frame {
    eye: Point,
    pub(super) lines: Vec<Line>,
}

impl Frame {
    pub(super) fn new(eye: Point) -> Self {
        Self {
            eye,
            lines: Vec::new(),
        }
    }

    pub(super) fn boxes(&mut self, nearby: Nearby, layer: Layer) {
        for &bounds in nearby.iter() {
            self.outline(bounds, layer);
        }
    }

    pub(super) fn outline(&mut self, bounds: BoundingBox, layer: Layer) {
        if self.lines.len() + 12 > MAX_OBJECT_LINES {
            return;
        }
        // Separate coincident outlines, e.g. both surfaces of a full block.
        let bounds = match layer {
            Layer::Interaction => bounds.expand_all(0.045),
            _ => bounds,
        };
        let (lo, hi) = (bounds.min, bounds.max);
        for x in [lo.x, hi.x] {
            for z in [lo.z, hi.z] {
                self.lines.push(Line {
                    from: Point::new(x, lo.y, z),
                    to: Point::new(x, hi.y, z),
                    layer,
                });
            }
        }
        for y in [lo.y, hi.y] {
            for z in [lo.z, hi.z] {
                self.lines.push(Line {
                    from: Point::new(lo.x, y, z),
                    to: Point::new(hi.x, y, z),
                    layer,
                });
            }
            for x in [lo.x, hi.x] {
                self.lines.push(Line {
                    from: Point::new(x, y, lo.z),
                    to: Point::new(x, y, hi.z),
                    layer,
                });
            }
        }
    }

    pub(super) fn regions(&mut self, dimension: &str, regions: &[DebugRegion<'_>]) {
        let limit = self.lines.len() + MAX_REGION_LINES;
        for region in regions {
            let (ring, bottom, top);
            let vertices = match *region {
                DebugRegion::Cuboid {
                    dimension: name,
                    min,
                    max,
                } if name == dimension => {
                    let [x, y, z] = min;
                    let [u, v, w] = max.map(|v| v.saturating_add(1));
                    ring = [[x, z], [u, z], [u, w], [x, w]];
                    bottom = f64::from(y);
                    top = f64::from(v);
                    &ring[..]
                }
                DebugRegion::Polygon {
                    dimension: name,
                    vertices,
                    min_y,
                    max_y,
                } if name == dimension => {
                    bottom = f64::from(min_y);
                    top = f64::from(max_y) + 1.;
                    vertices
                }
                _ => continue,
            };
            for (&[x, z], &[u, w]) in vertices.iter().zip(vertices.iter().cycle().skip(1)) {
                let start = |y| Point::new(f64::from(x), y, f64::from(z));
                let end = |y| Point::new(f64::from(u), y, f64::from(w));
                // A region may span the whole build height. Mark a nearby
                // wall even if neither its floor nor ceiling is in range.
                let y = self.eye.y.floor();
                let slice = (bottom < y - REGION_RANGE && top > y + REGION_RANGE)
                    .then(|| (start(y), end(y)));
                for (a, b) in [
                    (start(bottom), start(top)),
                    (start(bottom), end(bottom)),
                    (start(top), end(top)),
                ]
                .into_iter()
                .chain(slice)
                {
                    if let Some(line) = clip(self.eye, a, b) {
                        self.lines.push(line);
                        if self.lines.len() == limit {
                            return;
                        }
                    }
                }
            }
        }
    }
}

// Clip a long boundary to a local cube. This keeps both the anchor and scale
// renderable even if a polygon stretches across the whole map.
fn clip(eye: Point, from: Point, to: Point) -> Option<Line> {
    let (mut low, mut high) = (0_f64, 1_f64);
    let delta = to - from;
    let offset = eye - from;
    for (center, step) in [
        (offset.x, delta.x),
        (offset.y, delta.y),
        (offset.z, delta.z),
    ] {
        if step == 0. {
            if center.abs() > REGION_RANGE {
                return None;
            }
        } else {
            let a = (center - REGION_RANGE) / step;
            let b = (center + REGION_RANGE) / step;
            low = low.max(a.min(b));
            high = high.min(a.max(b));
        }
    }
    (low < high && from != to).then(|| Line {
        from: from + delta * low,
        to: from + delta * high,
        layer: Layer::Region,
    })
}

#[cfg(test)]
mod tests {
    use pumpkin_util::math::position::BlockPos;

    use super::*;

    #[test]
    fn closest_three_boxes_win_and_other_layers_keep_their_budget() {
        let mut frame = Frame::new(Point::default());
        let mut candidates = Nearby::new(frame.eye);
        for x in (0..100).rev() {
            candidates.add(BoundingBox::from_block(&BlockPos::new(x, 0, 0)));
        }
        frame.boxes(candidates, Layer::Collision);
        assert_eq!(frame.lines.len(), NEAREST * 12);
        assert!(frame.lines.iter().all(|line| line.to.x <= 3.));
        for _ in 0..100 {
            frame.outline(BoundingBox::full_block(), Layer::Interaction);
        }
        assert_eq!(frame.lines.len(), MAX_OBJECT_LINES);
        frame.regions(
            "overworld",
            &[DebugRegion::Cuboid {
                dimension: "overworld",
                min: [2, 1, 0],
                max: [2, 1, 0],
            }],
        );
        let region = &frame.lines[MAX_OBJECT_LINES..];
        assert_eq!(region.len(), 12);
        assert!(region.iter().all(|edge| edge.layer == Layer::Region));
        assert!(region.iter().any(|edge| edge.to == Point::new(3., 2., 1.)));
    }

    #[test]
    fn a_tall_region_has_a_visible_boundary_between_distant_corners() {
        let mut frame = Frame::new(Point::new(0., 64., 0.));
        frame.regions(
            "overworld",
            &[DebugRegion::Cuboid {
                dimension: "overworld",
                min: [-100, -64, 1],
                max: [100, 319, 200],
            }],
        );
        assert_eq!(frame.lines.len(), 1);
        assert_eq!(frame.lines[0].from, Point::new(-24., 64., 1.));
        assert_eq!(frame.lines[0].to, Point::new(24., 64., 1.));
    }

    #[test]
    fn polygon_closes_in_its_own_dimension_and_clips_long_edges() {
        let mut frame = Frame::new(Point::default());
        let regions = [DebugRegion::Polygon {
            dimension: "overworld",
            vertices: &[[-400, -400], [-400, 400], [400, 400]],
            min_y: 1,
            max_y: 2,
        }];
        frame.regions("nether", &regions);
        assert!(frame.lines.is_empty());
        frame.regions("overworld", &regions);
        assert_eq!(frame.lines.len(), 2);
        assert_eq!(frame.lines[0].from, Point::new(24., 1., 24.));
        assert_eq!(frame.lines[1].to, Point::new(-24., 3., -24.));
    }
}
