//! Close-up acting and a dive drawn at seven distances.
use std::f32::consts::{PI, TAU};

use atoll_tide::{
    Frame, GLOW, How,
    ease::{out_back, span, wave},
    ink::*,
};

use super::{View, mix, ramp};
use crate::art::tern as art;

pub(super) const TAKEOFF: f32 = 0.49;
pub(super) const IGNITION: f32 = 0.543;
const FLARE: f32 = 0.579;
const LAND: f32 = 0.586;

pub(super) fn airborne(story: f32) -> bool {
    (TAKEOFF..LAND).contains(&story)
}

pub(super) fn draw(f: &mut Frame, v: &View, reaction: Option<(u8, f32)>) {
    if (TAKEOFF..FLARE).contains(&v.story) {
        flight(f, v);
        return;
    }
    let mut pose = Pose::perched(v);
    if let Some((kind, start)) = reaction {
        pose.react(kind, v.time - start);
    }
    pose.paint(f, v);
}

#[derive(Default)]
struct Pose {
    tilt: usize,
    front: bool,
    flip: bool,
    blink: bool,
    lift: i32,
    lean: i32,
    duck: i32,
    tap: i32,
    tail: i32,
    hop: i32,
    wing: Option<usize>,
    drift: i32,
}

impl Pose {
    fn perched(v: &View) -> Self {
        let t = v.time;
        let p = v.story;
        let gust = wave(t, 4.7).max(0.).powi(3);
        let mut pose = Self {
            lift: wave(t, 2.38).round() as i32,
            tail: (wave(t + 0.2, 2.9) + 1.8 * gust * wave(t, 0.42)).round() as i32,
            blink: (t + 0.43) % 4.13 < 0.115 || (t + 1.6) % 7.01 < 0.10,
            ..Self::default()
        };
        match p {
            ..0.1 => {
                if t % 12.7 > 10.9 {
                    pose.tilt = 1;
                }
                if t % 12.7 > 12. {
                    pose.front = true;
                }
            }
            0.1..0.22 => {
                pose.tilt = if wave(t, 3.8) > 0.68 { 2 } else { 1 };
                pose.lean = -3;
                pose.duck = 1;
                pose.front = t % 5.3 > 4.5;
            }
            0.22..0.34 => {
                pose.tilt = if wave(t, 2.7) > 0.28 { 7 } else { 6 };
                pose.tap = (3.8 * wave(t, 0.48).max(0.)).round() as i32;
                pose.lift += 1;
            }
            0.34..0.46 => {
                // Turn to the bag, dip, pull out a scroll and bring it around.
                pose.front = (0.346..0.352).contains(&p) || (0.374..0.38).contains(&p);
                pose.tilt = match p {
                    ..0.346 => 1,
                    0.352..0.357 | 0.37..0.374 => 3,
                    0.357..0.37 => 4,
                    0.38..0.385 => 2,
                    0.385..0.39 => 1,
                    _ => 0,
                };
                pose.flip = (0.352..0.374).contains(&p);
                pose.lean = mix(0, 6, ramp(p, 0.34, 0.358) - ramp(p, 0.369, 0.385));
                pose.duck = mix(0, 3, ramp(p, 0.353, 0.361) - ramp(p, 0.365, 0.372));
                pose.blink |= (0.36..0.365).contains(&p);
            }
            0.46..TAKEOFF => {
                let nod = (PI * span(p, 0.461, 0.476)).sin();
                pose.duck = mix(0, 5, nod);
                pose.tilt = mix(0, 2, nod) as usize;
                pose.blink |= nod > 0.82;
                let crouch = ramp(p, 0.476, 0.488);
                pose.lift -= mix(0, 5, crouch);
                pose.lean -= mix(0, 5, crouch);
                pose.tail -= mix(0, 3, crouch);
                if p > 0.481 {
                    pose.wing = Some(mix(5, 0, span(p, 0.481, 0.488)) as usize);
                    pose.hop = mix(0, 9, ramp(p, 0.487, TAKEOFF));
                }
            }
            _ => {
                // The feet reach for the rail before the chest takes the weight.
                let arrest = ramp(p, FLARE, LAND);
                pose.hop = mix(42, 0, arrest);
                pose.drift = mix(17, 0, arrest);
                pose.lift += mix(3, 0, arrest);
                let compression =
                    ramp(p, LAND - 0.001, LAND + 0.002) - ramp(p, LAND + 0.002, LAND + 0.006);
                pose.lift -= mix(0, 6, compression);
                pose.duck = mix(0, 3, compression);
                if p < LAND + 0.007 {
                    pose.wing = Some(match p {
                        ..0.581 => 2,
                        0.581..0.583 => 1,
                        0.583..0.587 => 0,
                        _ => mix(1, 5, span(p, 0.587, 0.593)) as usize,
                    });
                }
                let settle = span(p, LAND + 0.005, 0.6);
                pose.lean = mix(0, 3, wave(settle, 0.33) * (1. - settle));
                pose.tail += pose.lean;
                pose.blink |= compression > 0.6 || (0.18..0.68).contains(&settle);
                pose.tilt = if p >= 0.595 { 5 } else { 0 };
            }
        }
        pose
    }

    fn react(&mut self, kind: u8, age: f32) {
        if !(0.0..0.91).contains(&age) {
            return;
        }
        let bounce = (PI * span(age, 0.08, 0.65)).sin();
        match kind {
            0 => {
                self.front = true;
                self.duck = mix(0, 4, bounce);
                self.blink = false;
            }
            1 => {
                self.hop = mix(0, 11, bounce);
                self.tilt = 5;
                self.tail += 3;
                if bounce > 0.1 {
                    self.wing = Some(mix(5, 1, bounce) as usize);
                }
            }
            2 => {
                self.blink = true;
                self.lean = mix(0, 4, wave(age, 0.24) * (1. - age));
                self.tail += self.lean;
            }
            _ => {
                self.tilt = 7;
                self.lift += 3;
                self.tap = 4;
                self.blink = age > 0.28;
            }
        }
    }

    fn paint(&self, f: &mut Frame, v: &View) {
        let (px, py) = v.perch;
        let x = px - 34 + self.drift;
        let y = py - 55 - self.lift - self.hop;
        // The leg bends above a fixed grip, even while the body breathes.
        for (i, offset) in [30, 37].into_iter().enumerate() {
            let foot_y = py - self.hop - if i == 0 { self.tap } else { 0 };
            let foot_x = x + offset;
            f.line(foot_x + 2, y + 42, foot_x, foot_y, RED_2);
            f.line(foot_x + 1, y + 43, foot_x - 1, foot_y, RED_7);
            f.line(foot_x - 5, foot_y, foot_x + 2, foot_y, RED_5);
            f.line(foot_x - 3, foot_y, foot_x - 5, foot_y + 1, RED_4);
            f.set(foot_x + 1, foot_y - 1, ORANGE_3);
        }
        if let Some(i @ 0..=2) = self.wing {
            f.draw(art::BRACE.at(i), x + 42, y + 22);
        }
        f.draw(&art::STREAMERS, x + 70, y + 48 + self.tail);
        f.draw(&art::MANTLE, x + 42, y + 45);
        if let Some(i) = self.wing {
            f.draw(art::BRAKE.at(i), x + 61, y + 34);
        }
        let hx = x + 27 + self.lean;
        let hy = y + 7 + self.duck;
        f.disc(hx, y + 12, 7, WHITE_2);
        f.disc(x + 28, y + 14, 7, WHITE_2);
        if self.front {
            f.draw(&art::PEER, hx, hy + 9);
        } else {
            let frame = self.tilt + 8 * usize::from(self.blink);
            f.draw_with(
                art::TILT.at(frame),
                hx + if self.flip { 8 } else { -8 },
                hy + 25,
                &How {
                    flip: self.flip,
                    ..How::default()
                },
            );
        }
        if (0.36..0.473).contains(&v.story) {
            let (dx, dy) = [
                (-27, 2),
                (-26, 9),
                (-23, 15),
                (-16, 21),
                (-10, 25),
                (-27, -3),
                (-26, -9),
                (-23, -15),
            ][self.tilt];
            let beak = if self.front {
                (hx, hy + 8)
            } else {
                (hx + if self.flip { -dx } else { dx }, hy + dy)
            };
            plan(f, beak, v);
        }
        f.lamp(x + 40, y + 20, 56, 89);
    }
}

fn plan(f: &mut Frame, (x, y): (i32, i32), v: &View) {
    let opening = out_back(span(v.story, 0.39, 0.425)) * (1. - ramp(v.story, 0.46, 0.473));
    let h = mix(0, 24, opening);
    let left = x - 23;
    let right = x + 3;
    for j in 0..h {
        let bend = mix(0, 2, wave(v.time + j as f32 * 0.06, 2.4));
        let xx = left + bend;
        f.rect(xx, y + j, 25, 1, WOOD_6);
        f.rect(xx + 2, y + j, 23, 1, GOLD_3);
        f.set(xx + 24, y + j, WHITE_2);
        if j == 4 {
            f.rect(xx + 4, y + j, 13, 1, ORANGE_1);
        }
        if j > 6 && j < 20 {
            let width = if j % 5 == 2 { 15 } else { 11 };
            if j % 5 == 2 {
                f.rect(xx + 8, y + j, width, 1, WOOD_4);
            }
            if j % 5 == 2 || j % 5 == 3 {
                f.rect(xx + 4, y + j, 2, 1, SKY_5);
            }
        }
    }
    for (yy, dx) in [(y + h, 0), (y, 1)] {
        f.rect(left - 2, yy - 1, 30, 4, WOOD_3);
        f.rect(left - 1, yy - 1, 29, 3, WOOD_8);
        f.line(left, yy - 1, right, yy - 1, WHITE_2);
        f.disc(left - 1, yy, 2, ORANGE_2);
        f.disc(left - 1, yy, 1, GOLD_2);
        f.set(left - 1, yy, RED_1);
        f.set(right + dx, yy, WHITE_2);
    }
    if h > 19 {
        f.disc(right - 5, y + h - 5, 3, RED_3);
        f.disc(right - 5, y + h - 6, 2, RED_7);
        f.set(right - 4, y + h - 7, GOLD_2 | GLOW);
    }
}

fn flight(f: &mut Frame, v: &View) {
    let t = span(v.story, TAKEOFF, FLARE);
    let (px, py) = v.perch;
    let (ix, iy) = v.ring.target();
    let rx = (v.ring.rx / 3).clamp(16, 44);
    let ry = (v.ring.ry / 3).clamp(7, 18);
    let wave_y = py - 36;
    let high = wave_y - 43;
    let end = (ix + rx, iy - 17);
    let (x, y, s, flip) = if t < 0.31 {
        let u = span(t, 0., 0.31);
        let x = mix(px, end.0, u) - mix(0, 23, (PI * u).sin());
        let y = mix(wave_y, end.1, u * u) - mix(0, 45, (PI * u).sin());
        if t >= 0.105 {
            let i = (span(t, 0.105, 0.31) * 10.) as usize;
            f.draw(art::DIVE.at(i.min(9)), x + 2, y + 9);
            f.lamp(x, y, 15, 113);
            return;
        }
        (x, y, if t < 0.057 { &art::FLY } else { &art::NEAR }, false)
    } else if t < 0.7 {
        let a = TAU * span(t, 0.31, 0.7);
        (
            ix + mix(0, rx, a.cos()),
            iy - 17 - mix(0, ry, a.sin()),
            &art::FAR,
            a > PI,
        )
    } else {
        let u = span(t, 0.7, 1.);
        let x = mix(end.0, px + 23, ramp(u, 0., 0.82)) - mix(0, 6, ramp(u, 0.82, 1.));
        let y = mix(end.1, high, ramp(u, 0., 0.77));
        if (0.54..0.94).contains(&u) {
            let bank = span(u, 0.54, 0.94);
            let frame = art::BANK.at((bank * 5.) as usize);
            f.draw(frame, x, y + 19 - mix(0, 3, (bank * PI).sin()));
            f.lamp(x, y, 37, 106);
            return;
        }
        let tiers = [
            &art::FAR,
            &art::DISTANT,
            &art::SWOOP,
            &art::REACH,
            &art::CROSS,
            &art::NEAR,
            &art::FLY,
        ];
        (x, y, tiers[(u * 8.).min(6.) as usize], u < 0.54)
    };
    let sprite = if t < 0.057 {
        s.at(mix(0, 4, t / 0.057) as usize)
    } else if t > 0.98 {
        s.at(1)
    } else {
        s.looped(v.time + 2.7 * t, 18.)
    };
    let dx = mix(0, sprite.w(), 0.08);
    f.draw_with(
        sprite,
        x + if flip { -dx } else { dx },
        y + sprite.h() * 47 / 100,
        &How {
            flip,
            ..How::default()
        },
    );
    f.lamp(x, y, 18, 125);
}
