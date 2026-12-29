//! One command, a whole network. The five lifts are functions of scroll
//! position alone. The local clock only changes the surface and small details.

mod island;
mod layout;
mod light;
mod plans;
mod water;

use atoll_tide::{
    Frame, GLOW, Mood, Rect,
    ease::{smooth, span, wave},
    ink::*,
};

use crate::{
    Input, Out, Scene, Side, Sound,
    folk::{Act, Person, boat, person, person_small},
    world::{
        sea::{self, Sea},
        sky,
    },
};
use layout::{BACK_TO_FRONT, Layout, risen, stage};

/// Begin with an empty blue-hour sea.
pub fn new() -> Box<dyn Scene> {
    Box::new(Raise::default())
}

#[derive(Default)]
struct Raise {
    sea: Sea,
    last: Option<f32>,
    dimensions: (i32, i32),
}

impl Scene for Raise {
    fn resize(&mut self, w: i32, h: i32, _side: Side) {
        self.dimensions = (w, h);
        self.sea = Sea::default();
    }

    fn step(&mut self, input: &Input<'_>, out: &mut Out) {
        let at = progress(input);
        let count = risen(at);
        if self.last.map(risen) != Some(count) {
            out.tell("risen", count.to_string());
        }
        if !input.calm {
            self.sea.step(input.dt);
            if let Some((x, y)) = input.pointer
                && input.tap
            {
                let (w, h) = self.dimensions;
                let view = Layout::new(w, h, at);
                if (view.horizon..view.cut).contains(&y) {
                    self.sea.touch(x, y, 0.7);
                    out.sound(Sound::Plop);
                }
            }
            if let Some(prev) = self.last {
                if (0..5).any(|i| stage(prev, i) < 0.26 && stage(at, i) >= 0.26) {
                    out.sound(Sound::Splash);
                } else if risen(prev) < count {
                    out.sound(Sound::Lamp);
                } else if prev < 0.93 && at >= 0.93 {
                    out.sound(Sound::Chime);
                }
            }
        }
        self.last = Some(at);
    }

    fn draw(&self, frame: &mut Frame, input: &Input<'_>) {
        let at = progress(input);
        let t = if input.calm { 2.8 } else { input.time };
        let view = Layout::new(frame.w(), frame.h(), at);
        backdrop(frame, &view, at, t);
        light::beacon(frame, view.islands[1], t);
        self.sea.band(frame, view.horizon, view.cut, sky::BLUE, t);
        if at < 0.39 {
            let r = (frame.w() / 22).clamp(6, 16) as f32;
            let half = (r * (1. - smooth(span(at, 0.30, 0.39)))) as i32;
            if half > 0 {
                sea::shine(
                    frame,
                    frame.w() / 6,
                    view.horizon,
                    half,
                    view.cut - view.horizon,
                    GOLD_2,
                    t,
                );
            }
        }
        for i in BACK_TO_FRONT {
            let item = view.islands[i];
            if item.phase <= 0. {
                continue;
            }
            island::paint(frame, item, t);
            let area = Rect::new(
                item.x - item.width() / 2,
                item.top(),
                item.width(),
                item.water - item.top(),
            );
            self.sea.reflect(frame, area, sky::BLUE, t);
            light::reflection(frame, item, view.cut, t);
            water::surface(frame, item, view.cut, t);
        }
        if !input.calm {
            self.sea.rings(frame);
        }
        network(frame, &view, at, t, &self.sea);
        // The near face of the sea cuts off all surface reflections.
        water::depths(frame, view.cut, t);
        for i in BACK_TO_FRONT {
            island::root(frame, view.islands[i], view.cut, t);
        }
        frame.rect(0, view.cut, frame.w(), 1, BLUE_16);
    }

    fn mood(&self, _: &Input<'_>) -> Mood {
        Mood {
            shade: [0.83, 0.89, 1.0],
            lamp: [1.32, 1.18, 1.04],
            fog: 0.015,
            ..Mood::BLUE_HOUR
        }
    }
}

fn progress(input: &Input<'_>) -> f32 {
    if input.calm {
        1.
    } else {
        input.at.clamp(0., 1.)
    }
}

fn backdrop(f: &mut Frame, view: &Layout, at: f32, t: f32) {
    let w = f.w();
    let y = view.horizon;
    sky::gradient(f, y, sky::BLUE);
    sky::stars(f, f.h() * 56 / 100, sky::BLUE, t);
    let drift = (wave(t, 103.) * 14.) as i32;
    let size = if w >= 350 && f.h() >= 160 {
        2
    } else if w >= 180 {
        1
    } else {
        0
    };
    // Let the rim lead the eye up from the swell to the lit gate. Keep the
    // highest step clear of the crop while the sea opens up behind the lifts.
    let (bank, base) = match size {
        2 => (w * 52 / 100, (y - 6).max(96)),
        1 => (w * 67 / 100, (y - 6).max(56)),
        _ => (w * 63 / 100, (y - 4).max(28)),
    };
    sky::cloud(f, bank + drift, base, size, sky::BLUE, false);
    if w >= 240 {
        sky::cloud(f, w / 6 - drift / 2, y * 2 / 5, 0, sky::BLUE, true);
    }
    let light = 1. - smooth(span(at, 0.275, 0.438));
    if light > 0. {
        let x = w / 6;
        let r = (w / 22).clamp(6, 16);
        let center = y - 2 * r / 3 + ((1. - light) * (r * 3) as f32) as i32;
        sky::sun(f, x, center, r);
    }
}

fn network(f: &mut Frame, layout: &Layout, at: f32, t: f32, water: &Sea) {
    if at <= 0.8 {
        return;
    }
    for (i, [a, b]) in [[0, 4], [4, 1], [1, 3], [3, 2]].into_iter().enumerate() {
        let start = 0.8 + i as f32 * 0.028;
        let progress = smooth(span(at, start, start + 0.056));
        if progress <= 0. {
            continue;
        }
        let from = layout.islands[a];
        let to = layout.islands[b];
        let (x0, x1) = (from.x - from.width() / 7, to.x + to.width() / 7);
        let distance = (x0 - x1).max(1);
        let y0 = from.water - 5;
        let y1 = to.water - 5;
        let pulse = (t * 0.6 - i as f32 * 0.33).rem_euclid(1.);
        let mut prev = (x0, y0);
        for d in 0..=(progress * distance as f32).round() as i32 {
            let p = d as f32 / distance as f32;
            let x = x0 - d;
            let y = y0 + ((y1 - y0) as f32 * p + 26. * p * (1. - p)).round() as i32;
            let hot = (p - pulse).abs() < 0.08 || (progress < 1. && p > progress - 0.08);
            f.line(prev.0, prev.1 + 1, x, y + 1, BLUE_18);
            f.line(
                prev.0,
                prev.1,
                x,
                y,
                if hot { WHITE_3 } else { SKY_9 } | GLOW,
            );
            if hot {
                f.lamp(x, y, 6, 70);
            }
            prev = (x, y);
        }
        for (x, y) in [(x0, y0), prev] {
            f.disc(x, y, 2, BLUE_18);
            f.disc(x, y, 1, SKY_9 | GLOW);
            f.set(x, y, WHITE_3 | GLOW);
            f.lamp(x, y, 9, 180);
        }
    }
    for (i, island) in layout.islands.iter().take(3).enumerate() {
        let p = smooth(span(at, 0.83 + i as f32 * 0.024, 0.93 + i as f32 * 0.022));
        if p > 0. {
            let from = [0.12, 0., -0.02][i];
            let to = [-0.32, 0.31, -0.36][i];
            let x = island.x + (island.width() as f32 * (from + (to - from) * p)).round() as i32;
            let y = island.grass() + 1;
            let action = if p < 0.98 { Act::Walk } else { Act::Wave };
            let draw = if island.width() >= 56 {
                person
            } else {
                person_small
            };
            draw(
                f,
                &Person::nth([0, 1, 3][i]),
                action,
                t + i as f32 * 0.5,
                x,
                y,
                i != 1,
            );
            f.lamp(x, y - 5, 10, 110);
        }
    }
    if at > 0.89 {
        let gate = layout.islands[0];
        let start = f.w() + 16;
        let end = gate.x - (gate.x - layout.islands[2].x) * 7 / 10;
        let x = start - (smooth(span(at, 0.89, 1.)) * (start - end) as f32) as i32;
        let y = layout.cut - 6;
        sea::wake(f, x + 10, y, -1, t);
        boat(f, 1, t, x, y, true);
        water.reflect(f, Rect::new(x - 12, y - 26, 24, 26), sky::BLUE, t);
        sea::foam(f, x, y, 10, t);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_lights_in_both_scroll_directions() {
        let mut scene = new();
        let mut out = Out::default();
        for n in [0, 1, 2, 3, 4, 5, 4, 3, 2, 1, 0] {
            let at = if n == 0 {
                0.
            } else {
                [0.31, 0.61, 0.652, 0.72, 0.80][n - 1]
            };
            let input = Input {
                at,
                ..Input::default()
            };
            scene.step(&input, &mut out);
            assert_eq!(out.messages, [("risen", n.to_string())]);
            out.clear();
            scene.step(&input, &mut out);
            assert!(out.messages.is_empty());
            assert!(out.sounds.is_empty());
        }
    }

    #[test]
    fn framed_views_cover_every_pixel_and_scrub_back() {
        let mut scene = new();
        let mut out = Out::default();
        for (w, h) in [(110, 80), (130, 110), (200, 150), (400, 190), (480, 270)] {
            let side = Side::Middle;
            scene.resize(w, h, side);
            for calm in [false, true] {
                let mut frame = Frame::new(w, h);
                let mut first = None::<Frame>;
                for at in [0., 0.5, 1., 0.5, 0.] {
                    let input = Input {
                        at,
                        time: 2.5,
                        side,
                        calm,
                        ..Input::default()
                    };
                    out.clear();
                    scene.step(&input, &mut out);
                    frame.clear(0);
                    scene.draw(&mut frame, &input);
                    for y in 0..h {
                        assert!(!frame.row(y).contains(&0));
                        if let Some(ref mut previous) = first
                            && (calm || at == 0.)
                        {
                            assert_eq!(frame.row(y), previous.row(y));
                        }
                    }
                    if first.is_none() {
                        first = Some(frame.clone());
                    }
                }
            }
        }
    }
}
