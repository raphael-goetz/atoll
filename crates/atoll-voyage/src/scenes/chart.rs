//! A sea chart where a lantern can find the islands still on the drawing board.

mod fog;
mod islands;
mod model;
mod morning;
mod ocean;
mod paper;
mod wildlife;

use crate::{Input, Out, Scene, Side, Sound};
use atoll_tide::{
    Frame, Mood, Rect,
    ease::{smooth, span},
};

type Point = (i32, i32);

/// The order here matches the nine HTML list entries, starting with the gate.
const WIDE: [Point; 9] = [
    (41, 202),
    (119, 159),
    (41, 88),
    (113, 62),
    (198, 93),
    (209, 199),
    (281, 49),
    (279, 132),
    (278, 215),
];
const TALL: [Point; 9] = [
    (38, 174),
    (107, 111),
    (36, 98),
    (39, 38),
    (111, 44),
    (116, 182),
    (193, 37),
    (191, 110),
    (189, 184),
];

/// Only the distance between landmarks changes with the viewport. The tiny
/// edition of each island is separately painted to keep the pixel grid intact.
#[derive(Clone, Copy)]
struct Map {
    area: Rect,
    tall: bool,
    small: bool,
    mini: bool,
    offset: Point,
    zoom: f32,
}

impl Map {
    fn new(w: i32, h: i32, side: Side) -> Self {
        let area = match side {
            Side::Middle => Rect::new(0, 0, w, h),
            Side::Top => Rect::new(0, h * 46 / 100, w, h - h * 46 / 100),
            Side::Right => Rect::new(0, 0, w * 64 / 100, h),
            _ => Rect::new(w * 36 / 100, 0, w - w * 36 / 100, h),
        };
        let tall = area.h * 10 > area.w * 11;
        Self {
            area,
            tall,
            small: if tall {
                area.w < 260 || area.h < 276
            } else {
                area.w < 300 || area.h < 177
            },
            mini: area.w < 176 || area.h < 134,
            offset: (0, 0),
            zoom: 1.0,
        }
    }

    fn project(&self, wide: Point, tall: Point) -> Point {
        let ((x, y), w, h) = if self.tall {
            (tall, 195, 228)
        } else {
            (wide, 308, 270)
        };
        self.camera(
            self.area.x + x * self.area.w / w,
            self.area.y + y * self.area.h / h,
        )
    }

    fn camera(&self, x: i32, y: i32) -> Point {
        let cx = self.area.x + self.area.w / 2;
        let cy = self.area.y + self.area.h / 2;
        let project = |p: i32, center: i32, shift: i32| {
            center + ((p - center + shift) as f32 * self.zoom).round() as i32
        };
        (project(x, cx, self.offset.0), project(y, cy, self.offset.1))
    }

    fn island(&self, i: usize) -> Point {
        let (x, y) = self.project(WIDE[i], TALL[i]);
        let inset = if self.mini && !self.tall && matches!(i, 0 | 2) {
            (2.0 * self.zoom).round() as i32
        } else {
            0
        };
        (x + inset, y)
    }

    fn pan_to(&self, look: usize) -> Point {
        if look == 0 {
            return (0, 0);
        }
        let (x, y) = self.island(look - 1);
        let dx = self.area.x + self.area.w / 2 - x;
        let dy = self.area.y + self.area.h / 2 - y;
        (dx, dy)
    }
}

struct Chart {
    map: Map,
    look: usize,
    from: Point,
    elapsed: f32,
    focus: [f32; 9],
    lantern: fog::Lantern,
}

/// Start at the coast of the known world.
pub fn new() -> Box<dyn Scene> {
    Box::new(Chart {
        map: Map::new(480, 270, Side::Left),
        look: 0,
        from: (0, 0),
        elapsed: 1.0,
        focus: [0.0; 9],
        lantern: fog::Lantern::default(),
    })
}

impl Chart {
    fn pan(&self) -> Point {
        let to = self.map.pan_to(self.look);
        // Move the marker clear of the picture edge before the full-width
        // foundation opens. The return to the overview can be more leisurely.
        let duration = if self.look == 0 { 0.62 } else { 0.42 };
        let k = smooth(self.elapsed / duration);
        let shift = |a: i32, b: i32| a + ((b - a) as f32 * k).round() as i32;
        (shift(self.from.0, to.0), shift(self.from.1, to.1))
    }

    fn progress(&self, input: &Input<'_>) -> f32 {
        if input.calm { 0.58 } else { input.at }
    }
}

impl Scene for Chart {
    fn resize(&mut self, w: i32, h: i32, side: Side) {
        self.map = Map::new(w, h, side);
        self.elapsed = 1.0;
        self.lantern = fog::Lantern::default();
    }

    fn step(&mut self, input: &Input<'_>, out: &mut Out) {
        if input.calm {
            self.look = 0;
            self.elapsed = 1.0;
            self.focus.fill(0.0);
            self.lantern = fog::Lantern::default();
            return;
        }
        let next =
            input.said.iter().rev().find_map(|&(key, n)| {
                (key == "look" && (0..=9).contains(&n)).then_some(n as usize)
            });
        if let Some(look) = next
            && look != self.look
        {
            self.from = self.pan();
            self.look = look;
            self.elapsed = 0.0;
            if look != 0 {
                out.sound(if look <= 6 { Sound::Lamp } else { Sound::Wind });
            }
        }
        self.elapsed += input.dt;
        for (i, focus) in self.focus.iter_mut().enumerate() {
            let speed = if self.look == i + 1 { 1.9 } else { -2.5 };
            *focus = (*focus + input.dt * speed).clamp(0.0, 1.0);
        }
        let over_chart = input
            .pointer
            .is_some_and(|(x, y)| self.map.area.contains(x, y));
        self.lantern.step(input, self.look == 0 && over_chart);
    }

    fn draw(&self, frame: &mut Frame, input: &Input<'_>) {
        let activity = self.focus.iter().copied().fold(0.0_f32, f32::max);
        let at = self.progress(input).max(0.26 * smooth(activity));
        let time = if input.calm { 4.0 } else { input.time };
        let mut map = self.map;
        map.offset = self.pan();
        // Ease the neighbouring paper symbols apart as the blocks grow.
        // Keeping their own pixels at 1:1 prevents shimmer during the glide.
        map.zoom += smooth(span(model::light(&self.focus), 0.42, 1.0))
            * if map.mini {
                1.4
            } else if map.small {
                0.78
            } else {
                0.33
            };
        let rise = smooth(span(at, 0.85, 1.0)) * (1.0 - smooth(activity));
        map.offset.1 += (rise * map.area.h as f32 * 0.88) as i32;
        ocean::water(frame, map, time);
        ocean::voyage(frame, map, time * smooth(span(at, 0.09, 0.19)));
        islands::draw(frame, map, time, &self.focus);
        if !map.small {
            ocean::gulls(frame, map, time);
        }
        fog::draw(frame, map, time, at, &self.lantern, &self.focus);
        model::shade_map(frame, &self.focus);
        model::draw(frame, map, time, &self.focus);
        if rise > 0.0 {
            morning::horizon(frame, map, time, rise);
        }
        if at < 0.23 {
            paper::unroll(frame, map, at, time);
        }
        if input.side != Side::Middle {
            paper::margin(frame, self.map.area, input.side, rise);
        } else {
            paper::border(frame);
        }
    }

    fn mood(&self, input: &Input<'_>) -> Mood {
        let at = self.progress(input);
        let morning = Mood {
            shade: [0.99, 0.98, 1.0],
            lamp: [1.32, 1.23, 1.04],
            ..Mood::PLAIN
        };
        let sky = Mood::mix(Mood::NIGHT, morning, smooth(span(at, 0.0, 0.61)));
        let close = Mood {
            shade: [0.22, 0.32, 0.47],
            lamp: [1.32, 1.17, 1.10],
            haze: [15., 38., 80.],
            fog: 0.04,
        };
        Mood::mix(sky, close, model::light(&self.focus))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_viewport_has_an_opaque_chart_and_a_still_mode() {
        for (w, h) in [(170, 230), (195, 422), (480, 270), (640, 460)] {
            let side = if h > w { Side::Top } else { Side::Left };
            let mut scene = new();
            scene.resize(w, h, side);
            let mut frame = Frame::new(w, h);
            let mut still = Vec::new();
            for calm in [false, true] {
                for at in [0.0, 0.5, 1.0] {
                    let input = Input {
                        at,
                        time: at * 4.0,
                        dt: 0.05,
                        side,
                        calm,
                        ..Input::default()
                    };
                    scene.step(&input, &mut Out::new());
                    scene.draw(&mut frame, &input);
                    let pixels = (0..h)
                        .flat_map(|y| frame.row(y).to_vec())
                        .collect::<Vec<_>>();
                    assert!(!pixels.contains(&0));
                    if calm {
                        if !still.is_empty() {
                            assert_eq!(pixels, still);
                        }
                        still = pixels;
                    }
                }
            }
        }
    }

    #[test]
    fn list_focus_persists_until_reset_and_accepts_all_nine_sites() {
        let mut scene = new();
        scene.resize(480, 270, Side::Left);
        let mut frame = Frame::new(480, 270);
        let mut out = Out::new();
        for n in 1..=9 {
            out.clear();
            let input = Input {
                at: 0.5,
                dt: 0.05,
                said: &[("look", n), ("look", 10)],
                ..Input::default()
            };
            scene.step(&input, &mut out);
            assert_eq!(out.sounds.len(), 1);
            let idle = Input { said: &[], ..input };
            for _ in 0..15 {
                scene.step(&idle, &mut out);
            }
            scene.draw(&mut frame, &idle);
            assert_eq!(out.sounds.len(), 1);
            if n > 6 {
                assert!(frame.light_at(340, 135) > 0);
            }
        }
        let reset = Input {
            said: &[("look", 0)],
            dt: 0.05,
            at: 0.5,
            ..Input::default()
        };
        for _ in 0..16 {
            scene.step(&reset, &mut out);
        }
        scene.draw(&mut frame, &reset);
        assert_eq!(frame.light_at(340, 135), 0);
    }
}
