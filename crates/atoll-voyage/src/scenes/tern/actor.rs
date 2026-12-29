//! Close-up acting and a dive drawn at seven distances.
use std::f32::consts::{PI, TAU};

use atoll_tide::{
    Frame, GLOW, How, Rect,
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
    // The beak and the paper follow the same turn toward the visitor.
    turn: usize,
    flip: bool,
    blink: bool,
    lift: i32,
    lean: i32,
    duck: i32,
    tap: i32,
    tail: i32,
    ruffle: usize,
    hop: i32,
    wing: Option<usize>,
    drift: i32,
}

fn glance(t: f32, start: f32, end: f32) -> usize {
    let edge = (t - start).min(end - t);
    mix(0, 3, span(edge, 0., 0.21)) as usize
}

impl Pose {
    fn perched(v: &View) -> Self {
        let t = v.time;
        let p = v.story;
        let gust = wave(t, 4.7).max(0.).powi(3);
        let mut pose = Self {
            lift: wave(t, 2.38).round() as i32,
            ruffle: mix(0, 2, gust * (0.67 + 0.33 * wave(t, 0.42))) as usize,
            tail: (wave(t + 0.2, 2.9) + 1.8 * gust * wave(t, 0.42)).round() as i32,
            blink: (t + 0.43) % 4.13 < 0.115 || (t + 1.6) % 7.01 < 0.10,
            ..Self::default()
        };
        match p {
            ..0.1 => {
                if t % 12.7 > 10.9 {
                    pose.tilt = 1;
                }
                pose.turn = glance(t % 12.7, 11.84, 12.7);
            }
            0.1..0.22 => {
                pose.tilt = if wave(t, 3.8) > 0.68 { 2 } else { 1 };
                pose.lean = -3;
                pose.duck = 1;
                pose.turn = glance(t % 5.3, 4.35, 5.3);
            }
            0.22..0.34 => {
                pose.tilt = if wave(t, 2.7) > 0.28 { 7 } else { 6 };
                pose.tap = (3.8 * wave(t, 0.48).max(0.)).round() as i32;
                pose.lift += 1;
            }
            0.34..0.46 => {
                // Turn to the bag, dip, pull out a scroll and bring it around.
                pose.turn = match p {
                    0.343..0.346 | 0.380..0.383 => 1,
                    0.346..0.349 | 0.377..0.380 => 2,
                    0.349..0.352 | 0.374..0.377 => 3,
                    _ => 0,
                };
                pose.tilt = match p {
                    ..0.346 => 1,
                    0.352..0.357 | 0.37..0.374 => 3,
                    0.357..0.37 => 4,
                    0.38..0.385 => 2,
                    0.385..0.39 => 1,
                    _ => 0,
                };
                pose.flip = (0.352..0.374).contains(&p);
                pose.lean = mix(0, -4, ramp(p, 0.34, 0.358) - ramp(p, 0.369, 0.385));
                pose.duck = mix(0, 3, ramp(p, 0.353, 0.361) - ramp(p, 0.365, 0.372));
                pose.blink |= (0.36..0.365).contains(&p);
                // Offer the finished plan straight to the viewer, then wait.
                if (0.423..0.46).contains(&p) {
                    let pause = t.rem_euclid(7.6);
                    pose.turn = glance(pause, 5.26, 6.62);
                    pose.duck = if pose.turn >= 2 { 2 } else { 0 };
                    pose.tilt = usize::from((6.52..7.0).contains(&pause));
                }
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
                pose.hop = mix((v.perch.1 - 64).clamp(0, 42), 0, arrest);
                pose.drift = mix(v.return_offset(), 0, arrest);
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
                pose.ruffle = pose.ruffle.max(pose.lean.unsigned_abs().min(2) as usize);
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
                self.turn = glance(age, 0., 0.9);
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
        let x = px - 33 + self.drift;
        let y = py - 56 - self.lift - self.hop;
        let beam = v.beam_strength();
        if self.hop < 9 {
            let from = px - 14 - mix(0, 9, beam);
            f.rect(from, py, px + 6 - from, 2, INDIGO_6);
            f.rect(from + 4, py, px - from, 1, BLUE_2);
        }
        for (i, offset) in [26, 39].into_iter().enumerate() {
            let foot = py - self.hop - if i == 0 { self.tap } else { 0 };
            let xx = x + offset;
            f.rect(xx, y + 43, 3, foot - y - 43, RED_5);
            f.rect(xx + 2, y + 43, 1, foot - y - 43, ORANGE_2);
            f.rect(xx - 5, foot - 2, 10, 3, RED_2);
            f.rect(xx - 5, foot - 2, 9, 2, RED_7);
            f.rect(xx - 5, foot - 2, 6, 1, ORANGE_3);
        }
        // Tern spreads outward on short cards so the tips of the primaries
        // clear the upper frame even at the crest of the landing beat.
        let wing = self.wing.map(|i| {
            i.max(match y {
                ..19 => 2,
                19..35 => 1,
                _ => 0,
            })
        });
        if let Some(i @ 0..=2) = wing {
            f.draw(art::BRACE.at(i), x + 48, y + 28);
        }
        let tuck = (x + 83 - f.w()).clamp(0, 9);
        f.draw(&art::STREAMERS, x + 67 - tuck, y + 45 + self.tail);
        let open = (0.351..0.378).contains(&v.story);
        let mantle = if open {
            1
        } else if self.ruffle > 0 && wing.is_none() {
            1 + self.ruffle
        } else {
            0
        };
        f.draw(art::MANTLE.at(mantle), x + 40, y + 50);
        if !open && beam > 0.88 {
            let highlight = mix(0, 4, span(beam, 0.88, 1.));
            f.set(x + 37 + highlight, y + 39, WHITE_2 | GLOW);
        }
        if let Some(i) = wing {
            f.draw(art::BRAKE.at(i), x + 64, y + 40);
        }
        let hx = x + 28 + self.lean;
        let hy = y + 14 + self.duck;
        if self.turn == 3 {
            f.draw(&art::PEER, hx, hy + 11);
            if self.blink {
                for xx in [hx - 9, hx + 5] {
                    f.rect(xx, hy - 5, 5, 5, WHITE_2);
                    f.rect(xx, hy - 2, 5, 1, BLUE_1);
                }
            }
        } else if self.turn != 0 {
            let i = self.turn - 1 + 2 * usize::from(self.blink);
            f.draw(art::TURN.at(i), hx - 6, hy + 11);
        } else {
            let i = self.tilt + 8 * usize::from(self.blink);
            f.draw_with(
                art::TILT.at(i),
                hx + if self.flip { 5 } else { -5 },
                hy + 30,
                &How {
                    flip: self.flip,
                    ..How::default()
                },
            );
        }
        // The rim grows along the crown as the lens sweeps behind it.
        let rim = mix(0, 15, span(beam, 0.53, 1.));
        if rim > 0 {
            f.rect(hx + 14 - rim, hy - 12, rim, 1, GOLD_2 | GLOW);
            f.rect(hx + 13, hy - 12, 1, 1 + rim / 2, GOLD_2 | GLOW);
            f.set(hx + 13, hy - 12, WHITE_2 | GLOW);
        }
        if (0.36..0.473).contains(&v.story) {
            let (dx, dy) = [
                (-27, 2),
                (-27, 5),
                (-26, 9),
                (-24, 15),
                (-22, 19),
                (-27, -4),
                (-26, -6),
                (-24, -8),
            ][self.tilt];
            let beak = match self.turn {
                1 => (hx - 16, hy + 5),
                2 => (hx - 2, hy + 6),
                3 => (hx + 10, hy + 6),
                _ => (hx + if self.flip { -dx } else { dx }, hy + dy),
            };
            plan(f, beak, v);
        }
        f.lamp(x + 42, y + 20, 50, mix(28, 92, beam) as u8);
    }
}

// The chart on the paper predicts the island which will light up below.
fn plan(f: &mut Frame, (x, y): (i32, i32), v: &View) {
    let opening = out_back(span(v.story, 0.39, 0.425)) * (1. - ramp(v.story, 0.46, 0.473));
    let h = mix(0, 24, opening);
    let half = mix(4, 13, ramp(v.story, 0.364, 0.39));
    let right = x + 2;
    let left = right - 2 * half;
    if h > 0 {
        // Reveal only the part between the rollers. A small overshoot pulls
        // the paper taut without stretching the little drawing on it.
        f.rect(left, y, 26, h, WOOD_6);
        f.draw_with(
            &art::CHART,
            left + 13,
            y + 23,
            &How {
                clip: Some(Rect::new(left, y, 26, h)),
                ..How::default()
            },
        );
    }
    for yy in [y + h, y] {
        f.rect(left - 2, yy - 1, 2 * half + 4, 4, WOOD_3);
        f.rect(left - 1, yy - 1, 2 * half + 2, 3, WOOD_8);
        f.line(left, yy - 1, right, yy - 1, WHITE_2);
        f.rect(left - 2, yy - 1, 3, 3, ORANGE_2);
        f.set(left - 1, yy, GOLD_2);
    }
    if h > 19 {
        f.rect(right - 7, y + h - 5, 6, 6, RED_2);
        f.rect(right - 7, y + h - 5, 5, 5, RED_7);
        f.rect(right - 6, y + h - 4, 2, 1, GOLD_2 | GLOW);
    }
}
fn flight(f: &mut Frame, v: &View) {
    let t = span(v.story, TAKEOFF, FLARE);
    let (px, py) = (v.home, v.perch.1);
    let (ix, iy) = v.ring.target();
    let rx = (v.ring.rx / 3).clamp(13, 44).min((f.w() - ix - 13).max(8));
    let ry = (v.ring.ry / 2).clamp(9, 18);
    let wave_y = py - 36;
    let high = (wave_y - (py - 64).clamp(0, 42)).max(35);
    let end = (ix + rx, iy - 15);
    let (x, y, s, flip) = if t < 0.31 {
        let u = span(t, 0., 0.31);
        let x = mix(px, end.0, u) - mix(0, (v.width / 7).min(36), (PI * u).sin());
        let y = mix(wave_y, end.1, u * u) - mix(0, (py - 74).clamp(0, 45), (PI * u).sin());
        if t >= 0.105 {
            let i = (span(t, 0.105, 0.31) * 10.) as usize;
            f.draw(art::DIVE.at(i.min(9)), x, y + 21);
            f.lamp(x, y, 15, 113);
            return;
        }
        (x, y, if t < 0.057 { &art::FLY } else { &art::NEAR }, false)
    } else if t < 0.7 {
        let a = TAU * span(t, 0.31, 0.7);
        (
            ix + mix(0, rx, a.cos()),
            end.1 + mix(0, ry, a.sin()),
            if v.width >= 160 {
                &art::DISTANT
            } else {
                &art::FAR
            },
            a > PI,
        )
    } else {
        let u = span(t, 0.7, 1.);
        let x = mix(end.0, px + v.return_offset() + 6, ramp(u, 0., 0.82))
            - mix(0, 6, ramp(u, 0.82, 1.));
        let y = mix(end.1, high, ramp(u, 0., 0.77));
        if (0.54..0.94).contains(&u) {
            let bank = span(u, 0.54, 0.94);
            let frame = art::BANK.at((bank * 5.) as usize);
            f.draw(frame, x, y + 28 - mix(0, 3, (bank * PI).sin()));
            f.lamp(x, y, 37, 106);
            return;
        }
        let tiers = [
            if v.width >= 160 {
                &art::DISTANT
            } else {
                &art::FAR
            },
            &art::DISTANT,
            &art::SWOOP,
            &art::REACH,
            &art::CROSS,
            &art::NEAR,
            &art::FLY,
        ];
        (x, y, tiers[(u * 8.).min(6.) as usize], u < 0.54)
    };
    if (IGNITION - 0.007..IGNITION).contains(&v.story) {
        // A little light falls from the satchel into the empty gate.
        let drop = span(v.story, IGNITION - 0.007, IGNITION);
        let dx = mix(x, ix + 2, drop);
        let dy = mix(y + 3, iy - 12, drop * drop);
        f.rect(dx, dy - 3, 1, 3, ORANGE_3 | GLOW);
        f.rect(dx - 1, dy - 1, 3, 3, GOLD_2 | GLOW);
        f.set(dx, dy, WHITE_3 | GLOW);
        f.lamp(dx, dy, 11, 190);
    }
    let sprite = if t < 0.057 {
        s.at(mix(if y < 46 { 2 } else { 0 }, 4, t / 0.057) as usize)
    } else if t > 0.98 {
        s.at(if y < 46 { 2 } else { 1 })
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
