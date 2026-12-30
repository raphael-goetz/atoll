//! The dive and return use seven authored distances and a head-on bank.
use std::f32::consts::{PI, TAU};

use atoll_tide::{Frame, GLOW, How, ease::span, ink::*};

use super::{View, mix, ramp};
use crate::art::tern as art;

pub(super) const TAKEOFF: f32 = 0.49;
pub(super) const IGNITION: f32 = 0.543;
pub(super) const FLARE: f32 = 0.579;
pub(super) const LAND: f32 = 0.586;

pub(super) fn airborne(story: f32) -> bool {
    (TAKEOFF..LAND).contains(&story)
}

pub(super) fn draw(f: &mut Frame, v: &View) {
    let t = span(v.story, TAKEOFF, FLARE);
    let (px, py) = (v.home, v.perch.1);
    let (ix, iy) = v.ring.target();
    let rx = (v.ring.rx / 3).clamp(13, 44).min((f.w() - ix - 13).max(8));
    let ry = (v.ring.ry / 2).clamp(9, 18);
    let wave_y = py - 36;
    let high = (wave_y - (py - 64).clamp(0, 42)).max(35);
    let end = (ix + rx, iy - 15);
    let distant = if v.width >= 160 {
        &art::DISTANT
    } else {
        &art::FAR
    };
    let (x, y, strip, flip) = if t < 0.31 {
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
            distant,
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
            distant,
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
        strip.at(mix(if y < 46 { 2 } else { 0 }, 4, t / 0.057) as usize)
    } else if t > 0.98 {
        strip.at(if y < 46 { 2 } else { 1 })
    } else {
        strip.looped(v.time + 2.7 * t, 18.)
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
