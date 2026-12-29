use crate::Input;

#[derive(Default)]
pub(super) struct Orbit {
    pub angle: f32,
    pub cut: Option<i32>,
    pub manual: bool,
    width: f32,
    velocity: f32,
    touch: Option<Drag>,
}

struct Drag {
    start: (i32, i32),
    previous: i32,
    horizontal: Option<bool>,
}

impl Orbit {
    pub(super) fn resize(&mut self, w: i32) {
        self.width = w.max(1) as f32;
        self.touch = None;
    }

    pub(super) fn step(&mut self, input: &Input<'_>) {
        for &(name, value) in input.said {
            match name {
                "cut" => {
                    self.manual = true;
                    self.cut = Some(value.clamp(0, 100));
                }
                "turn" => {
                    self.manual = true;
                    self.angle += ((value % 360) as f32).to_radians();
                    self.velocity = 0.;
                }
                _ => {}
            }
        }
        if input.calm {
            // A deliberate drag can still rotate a still illustration.
            // Never coast after release in reduced-motion mode.
            self.velocity = 0.;
        }
        let dt = input.dt.clamp(0., 0.05);
        if let Some((x, y)) = input.pointer.filter(|_| input.down) {
            if input.tap || self.touch.is_none() {
                self.touch = Some(Drag {
                    start: (x, y),
                    previous: x,
                    horizontal: None,
                });
                self.velocity = 0.;
            }
            if let Some(drag) = &mut self.touch {
                let dx = x.abs_diff(drag.start.0);
                let dy = y.abs_diff(drag.start.1);
                // Once the first few pixels establish a scroll, a wobble of
                // the finger must not throw the island sideways.
                if drag.horizontal.is_none() && dx.max(dy) >= 3 {
                    drag.horizontal = Some(dx > dy);
                }
                if drag.horizontal == Some(true) {
                    self.manual = true;
                    let movement = (x as f32 - drag.previous as f32) * 7. / self.width;
                    self.angle -= movement;
                    if !input.calm {
                        let speed = (-movement / dt.max(0.01)).clamp(-8., 8.);
                        self.velocity += (speed - self.velocity) * 0.4;
                    }
                    drag.previous = x;
                }
            }
        } else {
            self.touch = None;
            let drag = (-4.2 * dt).exp();
            self.angle += self.velocity * (1. - drag) / 4.2;
            self.velocity *= drag;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn swipe(end: (i32, i32)) -> Orbit {
        let mut orbit = Orbit::default();
        orbit.resize(195);
        for p in [(80, 100), end] {
            orbit.step(&Input {
                dt: 0.03,
                down: true,
                pointer: Some(p),
                ..Input::default()
            });
        }
        orbit
    }

    #[test]
    fn only_a_horizontal_throw_keeps_turning() {
        let scroll = swipe((84, 120));
        assert_eq!(scroll.angle, 0.);
        assert!(!scroll.manual);
        let mut orbit = swipe((101, 104));
        assert!(orbit.manual);
        let a = orbit.angle;
        let release = Input {
            dt: 0.05,
            ..Input::default()
        };
        orbit.step(&release);
        let b = orbit.angle;
        orbit.step(&release);
        assert!(a < 0. && b < a && orbit.angle < b);
        assert!(b - orbit.angle < a - b);
    }

    #[test]
    fn reduced_motion_allows_direct_manipulation_without_inertia() {
        let mut orbit = Orbit::default();
        orbit.resize(130);
        for x in [65, 81] {
            orbit.step(&Input {
                calm: true,
                pointer: Some((x, 50)),
                down: true,
                ..Input::default()
            });
        }
        let angle = orbit.angle;
        assert!(angle < 0.);
        orbit.step(&Input {
            calm: true,
            dt: 0.05,
            ..Input::default()
        });
        assert_eq!(orbit.angle, angle);
    }

    #[test]
    fn page_controls_persist_and_clamp() {
        let mut orbit = Orbit::default();
        orbit.step(&Input {
            said: &[("cut", -5), ("turn", 15)],
            ..Input::default()
        });
        assert_eq!(orbit.cut, Some(0));
        orbit.step(&Input {
            said: &[("cut", 120)],
            ..Input::default()
        });
        assert_eq!(orbit.cut, Some(100));
        assert_eq!(orbit.angle, 15_f32.to_radians());
    }
}
