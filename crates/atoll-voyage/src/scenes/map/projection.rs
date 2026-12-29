use std::f32::consts::TAU;

use atoll_tide::{
    Frame, GLOW,
    ease::{lerp, smooth, span, wave},
    ink::*,
    voxel::{Block, Camera, Model, Renderer, Reveal, Style},
};

use super::{
    Layout,
    island::{LANTERN, PORTAL},
    orbit::Orbit,
};

pub(super) fn island(
    f: &mut Frame,
    l: &Layout,
    model: &Model,
    renderer: &mut Renderer,
    orbit: &Orbit,
) {
    let (w, h) = (f.w() as f32, f.h() as f32);
    let at = l.at;
    let phase = smooth(span(at, 0.55, 0.85));
    let demo = smooth(span(at, 0.55, 0.67)) * smooth(span(at, 0.85, 0.73));
    let slice = orbit.cut.map_or(demo * 0.72, |cut| cut as f32 / 100.) * (1. - l.flight);
    let cut = (40. - 32. * slice).round() as u8;
    let build = span(at, 0.1, 0.4);
    let built = 40. * build;
    let tint = [BLUE_11, BLUE_16, SKY_4, SKY_6, SKY_9, SKY_10].map(|i| i | GLOW);
    let reveal = (l.colour < 1.).then_some(Reveal {
        origin: LANTERN,
        radius: -1. + l.colour * 54.,
        tint,
    });
    let style = Style {
        built,
        cut,
        section: (15..=19)
            .contains(&cut)
            .then_some(Block::solid([WOOD_2; 6])),
        reveal,
        time: l.time,
    };
    let top = if l.wide {
        h * 0.075
    } else if l.compact {
        h * 0.29
    } else {
        h * 0.24
    };
    let room = (l.table as f32 - top - 7. - 150. * l.flight * l.flight).max(60.);
    let inspect = smooth(span(slice, 0.28, 0.72));
    let scale = (room / 45. * (1. + 0.21 * inspect)).min(w / 49.) * (0.76 + 0.24 * smooth(build));
    let yaw = 0.47 + (build - 1.) * 0.57 + phase * TAU + orbit.angle;
    let yaw = (yaw * 128.).round() / 128.;
    let pitch = lerp(0.35 + smooth(slice / 0.75) * 0.52, 0.11, l.flight);
    let centre = [
        lerp(
            l.x as f32,
            w * if l.compact { 0.66 } else { 0.85 },
            l.flight,
        ),
        lerp(
            top + room * 0.52 + wave(l.time, 4.6) * 1.6,
            h * 0.34,
            l.flight,
        ),
    ];
    let focus = [24.5, 17. - 10. * slice, 24.5];
    let target = std::array::from_fn(|i| lerp(focus[i], LANTERN[i], l.flight));
    let camera = Camera {
        target,
        centre,
        scale: scale * (1. + l.flight.powi(2) * 5.8),
        yaw,
        pitch,
    };
    renderer.draw(f, model, camera, style);
    super::well::assemble(f, l, renderer, built);
    if built >= 33. && cut >= 33 {
        let [x, y] = renderer.project(LANTERN);
        let flash = wave(l.time, 6.3);
        if l.colour > 0. {
            f.lamp(x, y, (camera.scale * 6.) as i32, 225);
            f.beam(
                x,
                y,
                std::f32::consts::PI + 0.16 * flash,
                0.11,
                (camera.scale * 16.) as i32,
                (100. + 55. * flash) as u8,
            );
        }
    }
    if cut >= 18 && built >= 18. {
        let [x, y] = renderer.project(PORTAL);
        f.lamp(x, y, 16, (100. + 35. * wave(l.time, 2.1)) as u8);
    }
    if l.colour > 0.3 && cut >= 15 && l.flight < 0.6 {
        people(f, renderer, l.time);
    }
    if l.flight < 0.6 {
        let t = l.time;
        for i in 0..15 {
            let age = (t * 0.4 + i as f32 * 0.293).fract();
            let x = l.x + ((i as f32 * 1.95 + t * 0.37).sin() * (15. + age * 38.)) as i32;
            let y = l.table - 3 - (age * age * 42.) as i32;
            let ink = if l.colour < 0.5 { SKY_9 } else { GOLD_2 };
            if age < 0.8 {
                f.set(x, y, ink | GLOW);
            }
        }
    }
}

fn people(f: &mut Frame, r: &mut Renderer, time: f32) {
    for (n, (x, y, z, shirt)) in [
        (16.5, 14.35, 36., RED_7),
        (36., 14.35, 34., BLUE_15),
        (11., 14.35, 24.5, TEAL_1),
        (38., 14.35, 21., PINK_7),
        (25. + wave(time, 7.3) * 1.5, 16., 28.5, RED_7),
        (31.5, 14., 42., GOLD_1),
    ]
    .into_iter()
    .enumerate()
    {
        let hair = [RED_1, WHITE_2, ORANGE_2, INDIGO_2, RED_1, WOOD_2][n];
        let face = WOOD_6;
        let boot = STONE_2;
        let step = wave(time + n as f32 * 0.5, 2.4) > 0.85;
        r.billboard(
            f,
            [x, y, z],
            &[
                [0, hair, hair, hair, 0],
                [hair, hair, hair, hair, hair],
                [hair, face, face, face, hair],
                [face, boot, face, boot, face],
                [0, face, face, face, 0],
                [0, shirt, shirt, shirt, 0],
                [face, shirt, shirt, shirt, if step { 0 } else { face }],
                [0, shirt, GOLD_1, shirt, 0],
                [0, boot, 0, boot, 0],
            ],
        );
    }
}
