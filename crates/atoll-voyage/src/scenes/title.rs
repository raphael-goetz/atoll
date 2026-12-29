//! The first and last views share their geography and differ in weather and life.
mod boat;
pub(super) mod camera;
mod lagoon;
mod landmarks;
mod ring;
mod sky;
mod surf;
mod yard;

use super::dawn;
use crate::{
    Input, Out, Scene, Side, Sound,
    art::folk,
    folk::Bird,
    world::{fx, sea::Sea},
};
use atoll_tide::{
    Frame, How, Mood,
    ease::{smooth, span, wave},
    ink::*,
};
use camera::{Point, View, mix};

/// Sail towards the lights of the lobby.
pub fn new() -> Box<dyn Scene> {
    harbour(false)
}

pub(super) fn harbour(dawn: bool) -> Box<dyn Scene> {
    Box::new(Harbour {
        dawn,
        ..Harbour::default()
    })
}

#[derive(Default)]
struct Harbour {
    dawn: bool,
    size: Point,
    sea: Sea,
    drift: (f32, f32),
    fish: Option<(Point, f32)>,
    reply: f32,
}

impl Harbour {
    fn view(&self, input: &Input) -> View {
        View::from_input(
            self.size.0,
            self.size.1,
            input,
            self.dawn,
            (self.drift.0.round() as i32, self.drift.1.round() as i32),
        )
    }
}

impl Scene for Harbour {
    fn resize(&mut self, w: i32, h: i32, _side: Side) {
        self.size = (w, h);
        self.fish = None;
        self.sea = Sea::default();
    }

    fn step(&mut self, input: &Input, out: &mut Out) {
        if input.calm {
            return;
        }
        let (w, h) = self.size;
        let target =
            |pos: i32, extent: i32| (6.0 - 12.0 * pos as f32 / extent.max(1) as f32).clamp(-6., 6.);
        let (x, y) = input
            .pointer
            .map_or((0., 0.), |(x, y)| (target(x, w), target(y, h)));
        self.drift.0 += (x - self.drift.0) * input.dt * 5.2;
        self.drift.1 += (y - self.drift.1) * input.dt * 5.2;
        self.reply = (self.reply - input.dt).max(0.0);
        self.sea.step(input.dt);
        if input.tap
            && let Some((x, y)) = input.pointer
        {
            let v = self.view(input);
            let (lx, ly) = v.beacon();
            let extent = 5 * v.block() / 2;
            if (x - lx).abs() <= extent && y >= ly - extent && y < v.gate.1 {
                self.reply = 1.23;
                out.sound(Sound::Lamp);
            } else if y >= v.horizon {
                self.sea.touch(x, y, 1.);
                self.fish = Some(((x, y), input.time));
                out.sound(Sound::Splash);
            }
        }
        if !self.dawn && input.side != Side::Middle {
            for (time, sound) in [
                (0.23, Sound::Splash),
                (1.2, Sound::Lamp),
                (1.92, Sound::Chime),
                (2.77, Sound::Bird),
            ] {
                if input.time >= time && input.time - input.dt < time {
                    out.sound(sound);
                }
            }
        }
    }

    fn draw(&self, f: &mut Frame, input: &Input) {
        let v = self.view(input);
        // The channel catches the sun, not the entire bright face of each cloud.
        // Lay its facets on an empty surface, then add the narrow paths of light.
        f.clear(0);
        let water = if input.side == Side::Middle {
            v.h + 30
        } else {
            surf::level(&v, input.at)
        };
        if !v.dawn && !input.calm && water <= -18 {
            surf::draw(f, &v, water);
            return;
        }
        self.sea.draw(
            f,
            v.horizon,
            if v.dawn {
                crate::world::sky::DAWN
            } else {
                crate::world::sky::DUSK
            },
            v.t,
        );
        sky::draw(f, &v);
        lagoon::shine(
            f,
            &v,
            (v.sun, v.horizon),
            if v.small {
                6
            } else if v.wide {
                16
            } else {
                10
            },
            v.h - v.horizon,
            lagoon::Light::Sun,
        );
        lagoon::glitter(f, &v);
        if v.dawn {
            dawn::distance(f, &v);
            dawn::fleet(f, &v, false);
        } else if !input.calm && v.wide {
            whale(f, &v);
        }
        ring::far(f, &v);
        landmarks::arena(f, &v);
        let answer = if input.calm || self.reply <= 0. {
            0.
        } else {
            // Two short answers. The first is visible on the tap itself.
            let elapsed = 1.23 - self.reply;
            wave(elapsed + 0.1525, 0.61).max(0.) * span(self.reply, 0.05, 0.38)
        };
        landmarks::lighthouse(f, &v, answer);
        landmarks::workshop(f, &v);
        ring::front(f, &v);
        if !input.calm {
            self.sea.rings(f);
            if let Some((point, start)) = self.fish {
                jump(f, point, input.time - start);
            }
            let cycle = (v.t + 2.6).rem_euclid(14.7);
            jump(f, (v.w * 4 / 10, v.h * 85 / 100), cycle);
        }
        if v.dawn {
            dawn::fleet(f, &v, true);
            dawn::foreground(f, &v, if input.calm { 0.5 } else { input.at });
        } else {
            let (bx, by) = v.boat();
            boat::draw(f, v.t, bx, by);
            tern(f, &v, input.calm);
            if !input.calm && input.side != Side::Middle {
                surf::draw(f, &v, water);
            }
        }
    }

    fn mood(&self, _input: &Input) -> Mood {
        if self.dawn {
            Mood {
                shade: [1.0, 0.98, 1.0],
                lamp: [1.22, 1.15, 1.07],
                haze: [255., 187., 190.],
                fog: 0.045,
            }
        } else {
            Mood {
                shade: [0.96, 0.91, 1.0],
                lamp: [1.30, 1.20, 1.08],
                ..Mood::PLAIN
            }
        }
    }
}

fn tern(f: &mut Frame, v: &View, calm: bool) {
    let flight = if calm { 4.0 } else { v.t.rem_euclid(23.0) };
    let returning = flight > 10.0;
    let p = if returning {
        span(flight, 11.0, 22.0)
    } else {
        span(flight, 0.0, 7.5)
    };
    let x = mix(-25, v.w + 25, if returning { p } else { 1.0 - p });
    let air = wave(v.t, 5.9) * 0.035 + wave(v.t, 12.4) * 0.046;
    let y = ((if v.wide { 0.20 } else { 0.29 } + air) * v.horizon as f32).round() as i32;
    let y = y.max(if v.wide { 16 } else { 8 });
    let act = if calm || v.t.rem_euclid(3.9) < 2.7 {
        Bird::Glide
    } else {
        Bird::Flap
    };
    if returning || v.w < 230 || v.small {
        crate::folk::tern_small(f, act, v.t, x, y, !returning);
    } else {
        crate::folk::tern(f, act, v.t, x, y, true);
    }
}

fn jump(f: &mut Frame, (x, y): Point, t: f32) {
    if !(0.0..1.55).contains(&t) {
        return;
    }
    fx::ring(f, x, y, 23, t * 0.76, SKY_10);
    let direction = if x + 30 >= f.w() { -1 } else { 1 };
    if t < 0.82 {
        let u = t / 0.82;
        let h = (u * (1. - u) * 63.) as i32;
        f.draw_with(
            folk::ANIMAL_FISH.at((4.0 * u) as usize),
            x + direction * (u * 23.) as i32,
            y - h,
            &How {
                flip: direction < 0,
                ..How::default()
            },
        );
    } else {
        fx::ring(f, x + direction * 23, y, 16, (t - 0.82) * 1.3, SKY_10);
    }
}

fn whale(f: &mut Frame, v: &View) {
    let phase = v.t.rem_euclid(63.0);
    if phase > 38. && phase < 45. {
        let p = (phase - 38.) / 7.;
        let x = v.w / 2 + mix(-34, 29, p);
        let y = v.horizon + 31;
        let depth = (smooth((p - 0.5).abs() * 2.) * 12.) as i32;
        let how = How {
            clip: Some(atoll_tide::Rect::new(x - 30, y - 19, 61, 19)),
            ..How::default()
        };
        f.draw_with(folk::ANIMAL_WHALE.at(0), x, y + 8 + depth, &how);
        fx::ring(f, x, y, 23, p, VIOLET_17);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use atoll_tide::GLOW;

    #[test]
    fn both_shores_cover_every_viewport_and_calm_freezes_the_camera() {
        for dawn in [false, true] {
            let mut scene = harbour(dawn);
            for (w, h) in [
                (110, 80),
                (130, 110),
                (200, 150),
                (400, 190),
                (170, 230),
                (195, 422),
                (480, 270),
                (640, 460),
            ] {
                let mut f = Frame::new(w, h);
                let mut out = Out::new();
                let side = if h <= 190 {
                    Side::Middle
                } else if dawn || h > w {
                    Side::Top
                } else {
                    Side::Left
                };
                scene.resize(w, h, side);
                let mut still = None;
                for calm in [false, true] {
                    for at in [0., 0.5, 1.] {
                        let input = Input {
                            time: 4.7 + at * 7.0,
                            dt: 0.03,
                            at,
                            calm,
                            side,
                            pointer: Some((w - 2, h - 5)),
                            tap: true,
                            ..Input::default()
                        };
                        f.clear(0);
                        scene.step(&input, &mut out);
                        scene.draw(&mut f, &input);
                        assert!((0..h).all(|y| f.row(y).iter().all(|ink| ink & !GLOW != 0)));
                        if calm {
                            let pixels = (0..h).flat_map(|y| f.row(y).to_vec()).collect::<Vec<_>>();
                            assert_eq!(still.get_or_insert_with(|| pixels.clone()), &pixels);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn cards_open_above_the_water_and_keep_the_beacon_in_frame() {
        for (w, h) in [
            (110, 80),
            (130, 110),
            (175, 124),
            (176, 125),
            (200, 150),
            (339, 153),
            (340, 154),
            (400, 190),
            (480, 80),
            (480, 270),
        ] {
            for dawn in [false, true] {
                for at in [0., 0.3, 0.5, 0.7, 1.] {
                    let input = Input {
                        side: Side::Middle,
                        at,
                        ..Input::default()
                    };
                    for drift in [(-6, -6), (6, 6)] {
                        let v = View::from_input(w, h, &input, dawn, drift);
                        let (x, y) = v.beacon();
                        let radius = v.block() * 5 / 2;
                        assert!(x >= radius && x + radius < w && y > radius);
                        assert!(v.gate.1 + 2 * v.block() < h);
                        let (x, y) = v.boat();
                        let half = if v.small { 21 } else { 33 };
                        assert!(x >= half && x + half < w && y + 2 < h);
                    }
                }
            }
        }
    }

    #[test]
    fn a_tap_at_either_edge_sends_the_fish_into_the_frame() {
        for x in [1, 128] {
            let mut f = Frame::new(130, 110);
            jump(&mut f, (x, 95), 0.41);
            let mut included = 0;
            for y in 55..90 {
                included += f.row(y).iter().filter(|&&c| c != 0).count();
            }
            assert!(included > 4);
        }
    }

    #[test]
    fn the_beacon_and_sea_answer_different_taps() {
        let mut scene = Harbour::default();
        scene.resize(480, 270, Side::Left);
        let mut input = Input {
            time: 4.0,
            tap: true,
            ..Input::default()
        };
        let mut out = Out::new();
        input.pointer = Some(scene.view(&input).beacon());
        scene.step(&input, &mut out);
        assert!(scene.reply > 0.0 && scene.fish.is_none());
        input.pointer = Some((220, 230));
        scene.step(&input, &mut out);
        assert_eq!(scene.fish, Some(((220, 230), 4.0)));
        assert_eq!(out.sounds, [Sound::Lamp, Sound::Splash]);
    }
}
