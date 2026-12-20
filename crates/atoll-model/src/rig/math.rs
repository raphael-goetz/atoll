//! Keep the complete linear map until the display boundary. A rotated child
//! of a non-uniformly scaled parent can have shear, even with only TRS keys.

use crate::bake::sin_cos_degrees;

type Matrix = [[f64; 3]; 3];
const IDENTITY: Matrix = [[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]];

/// Affine map on column vectors, in double precision for hierarchy evaluation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Affine {
    /// Row-major linear part, including rotation, scale and any shear.
    pub linear: [[f64; 3]; 3],
    /// Offset added after applying the linear part.
    pub translation: [f64; 3],
}

impl Affine {
    /// The map that leaves every point unchanged.
    pub const IDENTITY: Self = Self {
        linear: IDENTITY,
        translation: [0.; 3],
    };

    /// Build T × Rz × Ry × Rx × S. Angles are XYZ degrees.
    pub fn trs(translation: [f64; 3], rotation: [f64; 3], scale: [f64; 3]) -> Self {
        let linear = if rotation == [0.; 3] {
            IDENTITY
        } else {
            let [(sx, cx), (sy, cy), (sz, cz)] = rotation.map(sin_cos_degrees);
            [
                [cz * cy, cz * sy * sx - sz * cx, cz * sy * cx + sz * sx],
                [sz * cy, sz * sy * sx + cz * cx, sz * sy * cx - cz * sx],
                [-sy, cy * sx, cy * cx],
            ]
        };
        Self {
            linear: scale_columns(linear, scale),
            translation,
        }
    }

    /// Compose parent × local, applying the local map first.
    pub fn compose(self, local: Self) -> Self {
        Self {
            linear: multiply(self.linear, local.linear),
            translation: self.transform_point(local.translation),
        }
    }

    /// Transform a point, including translation.
    pub fn transform_point(self, point: [f64; 3]) -> [f64; 3] {
        std::array::from_fn(|i| dot(self.linear[i], point) + self.translation[i])
    }

    /// Whether all coordinates and matrix entries are finite.
    pub fn is_finite(self) -> bool {
        self.translation
            .into_iter()
            .chain(self.linear.into_iter().flatten())
            .all(f64::is_finite)
    }

    // A rotating actor can carry the whole rig through a turn even when
    // every channel is at rest. Ignore translation and the length of each
    // axis. For two orthonormal frames the squared Frobenius distance is
    // 8 sin²(angle / 2), so 180 / sqrt(8) times the distance bounds the
    // shortest rotation in degrees. Sample collapsed or sheared axes now.
    pub(super) fn turn_bound(self, previous: Self) -> f64 {
        if self.linear == previous.linear {
            return 0.;
        }
        let basis = |m| {
            let axes = transpose(m).map(|v| {
                let length = dot(v, v).sqrt();
                v.map(|x| x / length)
            });
            let volume = dot(cross(axes[0], axes[1]), axes[2]);
            ((volume.abs() - 1.).abs() < 1e-12).then_some(axes)
        };
        let (Some(a), Some(b)) = (basis(self.linear), basis(previous.linear)) else {
            return 180.;
        };
        let distance_squared = a
            .into_iter()
            .flatten()
            .zip(b.into_iter().flatten())
            .map(|(x, y)| (x - y) * (x - y))
            .sum::<f64>();
        180. * (distance_squared / 8.).sqrt()
    }

    /// Factor this map as T × L × S × R for item display metadata. Reflections
    /// use signed scale so both rotations remain proper. Returns `None` if
    /// the transform is non-finite or exceeds the client float range.
    pub fn decompose(self) -> Option<DisplayTransform> {
        if !self.is_finite()
            || self
                .linear
                .iter()
                .flatten()
                .any(|v| v.abs() > f64::from(f32::MAX))
        {
            return None;
        }
        let translation = self.translation.map(|v| v as f32);
        let (left, scale, right) = factor(self.linear);
        let scale = scale.map(|v| v as f32);
        if !translation.into_iter().chain(scale).all(f32::is_finite) {
            return None;
        }
        Some(DisplayTransform {
            translation,
            left_rotation: quaternion(left),
            scale,
            right_rotation: quaternion(right),
        })
    }
}

/// Item display transformation in client precision. Quaternion order is XYZW.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DisplayTransform {
    /// Offset in blocks from the display origin.
    pub translation: [f32; 3],
    /// Rotation after scale.
    pub left_rotation: [f32; 4],
    /// Signed per-axis factors.
    pub scale: [f32; 3],
    /// Rotation before scale.
    pub right_rotation: [f32; 4],
}

impl DisplayTransform {
    /// Reconstruct the represented map for preview or comparison. Both
    /// quaternion inputs must be nonzero.
    pub fn affine(self) -> Affine {
        let left = rotation_matrix(self.left_rotation);
        let right = rotation_matrix(self.right_rotation);
        Affine {
            linear: multiply(scale_columns(left, self.scale.map(f64::from)), right),
            translation: self.translation.map(f64::from),
        }
    }
}

pub(crate) fn transpose(m: Matrix) -> Matrix {
    std::array::from_fn(|i| m.map(|row| row[i]))
}

pub(crate) fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

pub(crate) fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn multiply(a: Matrix, b: Matrix) -> Matrix {
    let columns = transpose(b);
    a.map(|row| columns.map(|column| dot(row, column)))
}

fn scale_columns(m: Matrix, scale: [f64; 3]) -> Matrix {
    m.map(|row| std::array::from_fn(|i| row[i] * scale[i]))
}

// One-sided Jacobi SVD. Rotate pairs of columns until A V = U S has
// orthogonal columns. Accumulate Vᵀ as the right rotation. Do not sort the
// axes: ordinary TRS keeps its original axis order and an identity right
// rotation even when two scale values cross.
fn factor(m: Matrix) -> (Matrix, [f64; 3], Matrix) {
    let mut columns = transpose(m);
    let mut right = IDENTITY;
    for _ in 0..12 {
        let mut rotated = false;
        for (i, j) in [(0, 1), (0, 2), (1, 2)] {
            let aa = dot(columns[i], columns[i]);
            let bb = dot(columns[j], columns[j]);
            let ab = dot(columns[i], columns[j]);
            // Ignore correlations below 1e-12, far below display precision.
            if ab * ab <= 1e-24 * aa * bb {
                continue;
            }
            let delta = bb - aa;
            let root = (delta * delta + 4. * ab * ab).sqrt();
            let tangent = (2. * ab) / (delta + root.copysign(delta));
            let c = (1. + tangent * tangent).sqrt().recip();
            let s = c * tangent;
            for matrix in [&mut columns, &mut right] {
                let (a, b) = (matrix[i], matrix[j]);
                matrix[i] = std::array::from_fn(|k| c * a[k] - s * b[k]);
                matrix[j] = std::array::from_fn(|k| s * a[k] + c * b[k]);
            }
            rotated = true;
        }
        if !rotated {
            break;
        }
    }
    let mut scale = columns.map(|v| dot(v, v).sqrt());
    let mut missing = 0;
    for (column, length) in columns.iter_mut().zip(scale) {
        if length as f32 == 0. {
            missing += 1;
        } else {
            *column = column.map(|x| x / length);
        }
    }

    // Complete an oriented orthonormal frame even when an animated scale
    // collapses one axis, a plane or the entire display to zero.
    match missing {
        0 => {
            if dot(cross(columns[0], columns[1]), columns[2]) < 0. {
                columns[2] = columns[2].map(|x| -x);
                scale[2] = -scale[2];
            }
        }
        1 => {
            if let Some(i) = scale.iter().position(|&s| s as f32 == 0.) {
                columns[i] = cross(columns[(i + 1) % 3], columns[(i + 2) % 3]);
            }
        }
        2 => {
            if let Some(i) = scale.iter().position(|&s| s as f32 != 0.) {
                let axis = columns[i];
                let reference = if axis[0].abs() < 0.8 {
                    IDENTITY[0]
                } else {
                    IDENTITY[1]
                };
                let normal = cross(axis, reference);
                let length = dot(normal, normal).sqrt();
                columns[(i + 1) % 3] = normal.map(|v| v / length);
                columns[(i + 2) % 3] = cross(axis, columns[(i + 1) % 3]);
            }
        }
        _ => columns = IDENTITY,
    }
    (transpose(columns), scale, right)
}

// Select a well-conditioned component instead of dividing by w near 180°.
fn quaternion(m: Matrix) -> [f32; 4] {
    let trace = m[0][0] + m[1][1] + m[2][2];
    let mut q = [0.; 4];
    if trace > 0. {
        let w = 0.5 * (1. + trace).sqrt();
        q = [
            (m[2][1] - m[1][2]) / (4. * w),
            (m[0][2] - m[2][0]) / (4. * w),
            (m[1][0] - m[0][1]) / (4. * w),
            w,
        ];
    } else {
        let mut i = 0;
        for j in 1..3 {
            if m[j][j] > m[i][i] {
                i = j;
            }
        }
        let (j, k) = ((i + 1) % 3, (i + 2) % 3);
        q[i] = 0.5 * (1. + m[i][i] - m[j][j] - m[k][k]).sqrt();
        q[j] = (m[j][i] + m[i][j]) / (4. * q[i]);
        q[k] = (m[k][i] + m[i][k]) / (4. * q[i]);
        q[3] = (m[k][j] - m[j][k]) / (4. * q[i]);
    }
    let sign = if q[3] < 0. { -1. } else { 1. };
    q.map(|v| (v * sign) as f32)
}

fn rotation_matrix(q: [f32; 4]) -> Matrix {
    let [x, y, z, w] = q.map(f64::from);
    let s = 2. / (x * x + y * y + z * z + w * w);
    [
        [
            1. - s * (y * y + z * z),
            s * (x * y - z * w),
            s * (x * z + y * w),
        ],
        [
            s * (x * y + z * w),
            1. - s * (x * x + z * z),
            s * (y * z - x * w),
        ],
        [
            s * (x * z - y * w),
            s * (y * z + x * w),
            1. - s * (x * x + y * y),
        ],
    ]
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn round_trip(map: Affine) {
        let display = map.decompose().unwrap();
        for q in [display.left_rotation, display.right_rotation] {
            let norm = q.into_iter().map(|x| x * x).sum::<f32>();
            assert!((norm - 1.).abs() < 3e-7, "{display:?}");
        }
        let restored = display.affine();
        let entries = |m: Affine| m.linear.into_iter().flatten().chain(m.translation);
        for (a, b) in entries(map).zip(entries(restored)) {
            assert!(
                (a - b).abs() < 5e-6,
                "{map:?} -> {display:?} -> {restored:?}"
            );
        }
    }

    #[test]
    fn parent_transforms_child_translation_and_basis() {
        let parent = Affine::trs([1., 2., -1.], [0., 0., 90.], [2., 3., 4.]);
        let child = Affine::trs([1., 2., 3.], [90., 0., 0.], [1., 2., 3.]);
        let world = parent.compose(child);
        assert_eq!(world.linear, [[0., 0., 9.], [2., 0., 0.], [0., 8., 0.]]);
        assert_eq!(world.translation, [-5., 4., 11.]);
        assert_eq!(world.transform_point([1., 2., -1.]), [-14., 6., 27.]);
        round_trip(world);
    }

    #[test]
    fn signed_turns_and_half_turns() {
        for axis in 0..3 {
            for sign in [1., -1.] {
                let pose = |degrees| {
                    let mut angles = [0.; 3];
                    angles[axis] = sign * degrees;
                    Affine::trs([0.; 3], angles, [1.; 3])
                };
                assert_eq!(pose(720.), Affine::IDENTITY);
                assert_eq!(pose(450.), pose(90.));
                assert_eq!(
                    pose(90.).transform_point(IDENTITY[(axis + 1) % 3]),
                    IDENTITY[(axis + 2) % 3].map(|x| sign * x)
                );
                round_trip(pose(180.));
            }
        }
    }

    #[test]
    fn ordinary_trs_keeps_scale_axis_order() {
        for scale in [[1., 2., 3.], [3., 2., 1.], [2.; 3]] {
            let map = Affine::trs([0.; 3], [87., -137., 13.], scale);
            let d = map.decompose().unwrap();
            assert_eq!(d.right_rotation, [0., 0., 0., 1.]);
            assert_eq!(d.scale, scale.map(|v| v as f32));
            round_trip(map);
        }
    }

    #[test]
    fn nested_scales_shear_reflect_and_collapse() {
        for scale in [
            [1., 2., 3.],
            [-1., 2., 3.],
            [-2., -4., -1.],
            [0., 1., 2.],
            [0., 0., -3.],
            [0.; 3],
        ] {
            let parent = Affine::trs([1., 2., 3.], [31., 73., -22.], scale);
            round_trip(parent);
            for i in -90..=90 {
                let angle = f64::from(i);
                let child = Affine::trs(
                    [0.2, 0.3, 0.4],
                    [angle, 2. * angle, -0.5 * angle],
                    [1.5, 0.5, -2.],
                );
                round_trip(parent.compose(child));
            }
        }
        round_trip(Affine {
            linear: [[1., 2., 3.], [2., 4., 6.], [-5., -10., -15.]],
            ..Affine::IDENTITY
        });
    }

    #[test]
    fn rejects_nonfinite_and_unrepresentable_transforms() {
        for invalid in [f64::NAN, f64::INFINITY, f64::MAX] {
            assert!(
                Affine {
                    translation: [invalid; 3],
                    ..Affine::IDENTITY
                }
                .decompose()
                .is_none()
            );
            assert!(
                Affine {
                    linear: [[invalid; 3]; 3],
                    ..Affine::IDENTITY
                }
                .decompose()
                .is_none()
            );
        }
        // Every entry fits individually, while the sole nonzero singular value overflows.
        assert!(
            Affine {
                linear: [[f64::from(f32::MAX); 3]; 3],
                ..Affine::IDENTITY
            }
            .decompose()
            .is_none()
        );
    }
}
