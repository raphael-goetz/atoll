//! Double-precision navigation, projection and revision-scoped view links.
//! All motion is a direct response to input. There is no easing or inertia.

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use glam::{DMat4, DVec3, DVec4};
use serde::{Deserialize, Serialize};

// tan(60° / 2). Orthographic mode preserves the scale at the orbit target.
const SLOPE: f64 = 0.577_350_269_189_625_8;
const MIN_DISTANCE: f64 = 0.25;
const MAX_DISTANCE: f64 = 134_217_728.;

/// Projection and pivot for rotation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Mode {
    /// Perspective view rotating about a fixed target.
    #[default]
    Orbit,
    /// Orthographic plan with north at the top.
    TopDown,
    /// Perspective view rotating about the eye.
    Fly,
}

/// A ray in absolute block coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ray {
    /// Camera-generated rays start on the near clipping plane.
    pub origin: [f64; 3],
    /// Unit vector toward the scene.
    pub direction: [f64; 3],
}

/// World-space camera. World axes are east, up and south.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Camera {
    /// Focus point, in blocks.
    pub target: [f64; 3],
    /// Degrees clockwise from north.
    pub yaw: f64,
    /// Degrees downward from horizontal.
    pub pitch: f64,
    /// Perspective orbit radius or equivalent orthographic scale.
    pub distance: f64,
    /// Hide fragments above this world Y coordinate.
    pub clip: Option<f64>,
    /// Current control and projection mode.
    pub mode: Mode,
}

impl Default for Camera {
    fn default() -> Self {
        Self {
            target: [0., 64., 0.],
            yaw: 0.,
            pitch: 45.,
            distance: 96.,
            clip: None,
            mode: Mode::Orbit,
        }
    }
}

impl Camera {
    // Construct an orthonormal frame explicitly, including at the vertical pole.
    fn basis(&self) -> [DVec3; 3] {
        if self.mode == Mode::TopDown {
            return [DVec3::X, DVec3::NEG_Z, DVec3::NEG_Y];
        }
        let (sy, cy) = self.yaw.to_radians().sin_cos();
        let (sp, cp) = self.pitch.to_radians().sin_cos();
        let right = DVec3::new(cy, 0., sy);
        let forward = DVec3::new(sy * cp, -sp, -cy * cp);
        [right, right.cross(forward), forward]
    }

    /// Absolute eye position. Plan views keep the eye above nearby relief.
    pub fn eye(&self) -> [f64; 3] {
        let distance = if self.mode == Mode::TopDown {
            self.distance.max(4096.)
        } else {
            self.distance
        };
        (DVec3::from(self.target) - self.basis()[2] * distance).to_array()
    }

    /// Unit vector through the center of the viewport.
    pub fn forward(&self) -> [f64; 3] {
        self.basis()[2].to_array()
    }

    fn near(&self) -> f64 {
        if self.mode == Mode::Orbit {
            (self.distance * 0.0002).clamp(0.05, 16.)
        } else {
            0.05
        }
    }

    fn projection(&self, aspect: f64) -> DMat4 {
        let [right, up, forward] = self.basis();
        let ortho = self.mode == Mode::TopDown;
        let scale = if ortho { self.distance } else { 1. } * SLOPE;
        let near = self.near();
        let far = (self.distance * 4.).max(65_536.);
        // Clip W is view depth in perspective and one in orthographic mode.
        // Both map the near and far planes to WebGPU's [0, 1] depth range.
        let depth = if ortho { 1. } else { far } / (far - near);
        DMat4::from_cols(
            (right / (scale * aspect.max(0.001))).extend(0.),
            (up / scale).extend(0.),
            (forward * depth).extend(-near * depth),
            if ortho { DVec4::W } else { forward.extend(0.) },
        )
        .transpose()
    }

    /// Column-major view-projection matrix for positions relative to [Self::eye].
    /// Subtract the eye in double precision before narrowing tile origins.
    pub fn matrix(&self, aspect: f64) -> [[f32; 4]; 4] {
        self.projection(aspect).as_mat4().to_cols_array_2d()
    }

    /// Project a visible point to normalized canvas coordinates, from top left.
    pub fn project(&self, point: [f64; 3], aspect: f64) -> Option<[f64; 2]> {
        if self.clip.is_some_and(|y| point[1] > y) {
            return None;
        }
        let relative = DVec3::from(point) - DVec3::from(self.eye());
        let p = self.projection(aspect) * relative.extend(1.);
        (p.w > 0. && p.x.abs() <= p.w && p.y.abs() <= p.w && (0. ..=p.w).contains(&p.z))
            .then(|| [0.5 + 0.5 * p.x / p.w, 0.5 - 0.5 * p.y / p.w])
    }

    fn offset(&self, [x, y]: [f64; 2], aspect: f64) -> DVec3 {
        let [right, up, _] = self.basis();
        (right * ((2. * x - 1.) * aspect.max(0.001)) + up * (1. - 2. * y)) * SLOPE
    }

    /// Unproject a normalized canvas point using exactly the drawing projection.
    pub fn ray(&self, cursor: [f64; 2], aspect: f64) -> Ray {
        let offset = self.offset(cursor, aspect);
        let eye = DVec3::from(self.eye());
        let forward = self.basis()[2];
        let (origin, direction) = if self.mode == Mode::TopDown {
            (eye + offset * self.distance, forward)
        } else {
            (eye, forward + offset)
        };
        // The unnormalized direction advances by one unit of view depth.
        // Starting here also excludes near-clipped blockers on off-axis rays.
        Ray {
            origin: (origin + direction * self.near()).to_array(),
            direction: direction.normalize().to_array(),
        }
    }

    /// Switch projection while retaining the current focus and scale.
    pub fn set_mode(&mut self, mode: Mode) {
        self.mode = mode;
    }

    /// Rotate about the target or, during flight, about the eye. Deltas are degrees.
    pub fn orbit(&mut self, yaw_delta: f64, pitch_delta: f64) {
        if self.mode == Mode::TopDown || !yaw_delta.is_finite() || !pitch_delta.is_finite() {
            return;
        }
        let eye = DVec3::from(self.eye());
        self.yaw = (self.yaw + yaw_delta).rem_euclid(360.);
        self.pitch = (self.pitch + pitch_delta).clamp(-90., 90.);
        if self.mode == Mode::Fly {
            self.target = (eye + self.basis()[2] * self.distance).to_array();
        }
    }

    /// Translate parallel to the screen in block units.
    pub fn pan(&mut self, right: f64, up: f64) {
        let [r, u, _] = self.basis();
        self.target = (DVec3::from(self.target) + r * right + u * up).to_array();
    }

    /// Strafe, rise along world Y and advance along the sight line, in blocks.
    pub fn fly(&mut self, right: f64, up: f64, forward: f64) {
        let [r, _, f] = self.basis();
        self.target =
            (DVec3::from(self.target) + r * right + DVec3::Y * up + f * forward).to_array();
    }

    /// Scale about the focus plane point under the cursor. Values below one zoom in.
    pub fn zoom(&mut self, factor: f64, cursor: [f64; 2], aspect: f64) {
        let anchor = DVec3::from(self.target) + self.offset(cursor, aspect) * self.distance;
        self.zoom_at(factor, anchor.to_array());
    }

    /// Keep a picked world point under the cursor as the orbit radius changes.
    pub fn zoom_at(&mut self, factor: f64, point: [f64; 3]) {
        if factor <= 0. || !factor.is_finite() {
            return;
        }
        let next = (self.distance * factor).clamp(MIN_DISTANCE, MAX_DISTANCE);
        let mut delta = DVec3::from(point) - DVec3::from(self.target);
        if self.mode == Mode::TopDown {
            delta.y = 0.;
        }
        self.target = (DVec3::from(self.target) + delta * (1. - next / self.distance)).to_array();
        self.distance = next;
    }

    /// URL-safe representation of a camera, pinned to a revision and dimension.
    /// No access credentials or content are included.
    pub fn bookmark(&self, revision: &str, dimension: &str) -> String {
        serde_json::to_vec(&(revision, dimension, self))
            .map(|bytes| URL_SAFE_NO_PAD.encode(bytes))
            .unwrap_or_default()
    }

    /// Read an untrusted camera link. The caller must additionally check the
    /// dimension against the authorized report for this revision.
    pub fn restore(bookmark: &str, revision: &str) -> Option<(Self, String)> {
        if bookmark.len() > 4096 {
            return None;
        }
        let bytes = URL_SAFE_NO_PAD.decode(bookmark).ok()?;
        let (saved, dimension, camera): (String, String, Self) =
            serde_json::from_slice(&bytes).ok()?;
        (saved == revision
            && !dimension.is_empty()
            && !dimension.chars().any(char::is_control)
            && camera.target.iter().all(|v| v.abs() <= 1e11)
            && camera.clip.is_none_or(|v| v.abs() <= 1e11)
            && (-360. ..=360.).contains(&camera.yaw)
            && (-90. ..=90.).contains(&camera.pitch)
            && (MIN_DISTANCE..=MAX_DISTANCE).contains(&camera.distance))
        .then_some((camera, dimension))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn every_pick_starts_on_the_rendered_near_plane() {
        for mode in [Mode::Orbit, Mode::Fly, Mode::TopDown] {
            let camera = Camera {
                mode,
                distance: 3000.,
                yaw: 35.,
                ..Camera::default()
            };
            for cursor in [[0.5, 0.5], [0.09, 0.73]] {
                let ray = camera.ray(cursor, 1.6);
                let from_eye = DVec3::from(ray.origin) - DVec3::from(camera.eye());
                let depth = from_eye.dot(camera.forward().into());
                assert!((depth - camera.near()).abs() < 1e-9);
                assert!((DVec3::from(ray.direction).length() - 1.).abs() < 1e-9);
            }
        }
    }

    #[test]
    fn projections_round_trip_far_from_origin() {
        for mode in [Mode::Orbit, Mode::Fly, Mode::TopDown] {
            let camera = Camera {
                target: [-29_999_999.5, 65., 22_345_678.],
                yaw: 119.,
                mode,
                ..Camera::default()
            };
            let cursor = [0.27, 0.61];
            let ray = camera.ray(cursor, 1.75);
            let world = DVec3::from(ray.origin) + DVec3::from(ray.direction) * 100.;
            let pixel = camera.project(world.to_array(), 1.75).unwrap();
            assert!((pixel[0] - cursor[0]).abs() < 1e-8);
            assert!((pixel[1] - cursor[1]).abs() < 1e-8);
            let relative = (world - DVec3::from(camera.eye())).as_vec3();
            let clip = glam::Mat4::from_cols_array_2d(&camera.matrix(1.75)) * relative.extend(1.);
            assert!((clip.x / clip.w - (2. * cursor[0] as f32 - 1.)).abs() < 1e-5);
            assert!((clip.y / clip.w - (1. - 2. * cursor[1] as f32)).abs() < 1e-5);
        }
    }

    #[test]
    fn cursor_anchor_and_flight_pivot_stay_fixed() {
        for mode in [Mode::Orbit, Mode::TopDown, Mode::Fly] {
            let mut camera = Camera {
                mode,
                ..Camera::default()
            };
            let cursor = [0.7, 0.2];
            let anchor = DVec3::from(camera.target) + camera.offset(cursor, 1.2) * camera.distance;
            camera.zoom(0.45, cursor, 1.2);
            let pixel = camera.project(anchor.to_array(), 1.2).unwrap();
            assert!((pixel[0] - cursor[0]).abs() < 1e-10);
            assert!((pixel[1] - cursor[1]).abs() < 1e-10);
            let eye = camera.eye();
            let target = camera.target;
            camera.orbit(15., 30.);
            if mode == Mode::Fly {
                assert!(DVec3::from(camera.eye()).distance(eye.into()) < 1e-10);
            } else {
                assert_eq!(camera.target, target);
            }
        }
    }

    #[test]
    fn plan_axes_clip_and_revision_binding() {
        let mut camera = Camera {
            clip: Some(64.),
            ..Camera::default()
        };
        camera.set_mode(Mode::TopDown);
        camera.pan(7., 8.);
        assert_eq!(camera.target, [7., 64., -8.]);
        assert_eq!(camera.project([7., 65., -8.], 1.), None);
        let token = camera.bookmark("revision", "minecraft:overworld");
        assert_eq!(
            Camera::restore(&token, "revision"),
            Some((camera, "minecraft:overworld".into()))
        );
        assert!(Camera::restore(&token, "later").is_none());
        camera.distance = -1.;
        assert!(Camera::restore(&camera.bookmark("revision", "test"), "revision").is_none());
    }
}
