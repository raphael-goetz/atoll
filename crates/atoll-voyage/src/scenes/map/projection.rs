use std::f32::consts::TAU;

use atoll_tide::{
    Frame, GLOW,
    ease::{lerp, smooth, span, wave},
    ink::*,
    voxel::{Camera, Model, Renderer, Reveal, Style},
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
    let w = f.w() as f32;
    let at = l.at;
    let phase = smooth(span(at, 0.53, 0.89));
    let demo = smooth(span(at, 0.54, 0.65)) * smooth(span(at, 0.86, 0.75));
    let slice = orbit.cut.map_or(demo * 0.69, |cut| cut as f32 / 100.);
    let cut = (40. - 32. * slice).round() as u8;
    let built = super::course(at);
    let build = built / 40.;
    let tint = [BLUE_11, BLUE_16, SKY_4, SKY_6, SKY_9, SKY_10].map(|i| i | GLOW);
    let reveal = (l.colour < 1.).then_some(Reveal {
        origin: LANTERN,
        radius: -1. + l.colour * 54.,
        tint,
    });
    let style = Style {
        built,
        cut,
        section: None,
        reveal,
        time: l.time,
    };
    let inspect = smooth(span(slice, 0.28, 0.69));
    let room = (l.table - 7).max(1) as f32;
    let underground = smooth(span(slice, 0.80, 0.97));
    let scale = (room / 46.5 * (1. + 0.13 * inspect + 0.15 * underground))
        .min((w - 6.) / (48. - 6. * underground));
    let yaw = -0.34 + (build - 1.) * 0.57 + phase * TAU + orbit.angle;
    let mut camera = Camera {
        target: [24.5, lerp(18.5, 10., inspect) - 3. * underground, 24.5],
        centre: [l.x as f32, 4. + room * 0.535],
        scale,
        yaw: (yaw * 128.).round() / 128.,
        pitch: 0.37 + inspect * 0.60 - underground * 0.1,
    }
    .framed(model, cut, [4., 5., w - 4., l.table as f32 - 5.]);
    // Float by whole pixels. A subpixel translation would resample
    // every face on a stationary island while the visitor reads.
    camera.centre[1] += (wave(l.time, 4.6) * 1.35).round();
    if cut >= 34 && l.colour > 0. {
        beacon(f, camera, l);
    }
    renderer.draw(f, model, camera, style);
    super::well::assemble(f, l, renderer, built);
    if cut >= 18 && built >= 18. {
        let [x, y] = renderer.project(PORTAL);
        f.lamp(x, y, 16, (100. + 35. * wave(l.time, 2.1)) as u8);
    }
    if l.colour > 0.3 {
        people(f, renderer, l.time, cut, camera.scale);
    }
    if !l.compact {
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

// A rotating horizontal beam projects to an ellipse. Paint the bands of
// luminous mist first so the tower, rooftops and trees occlude the light.
fn beacon(f: &mut Frame, camera: Camera, l: &Layout) {
    let [x, y] = camera.project(LANTERN);
    let (near, across) = (l.time * 0.82 - camera.yaw).sin_cos();
    let power = smooth(span(l.colour, 0., 0.12));
    let reach = (camera.scale * 27.).min(f.w() as f32 * 0.35) * power;
    let length = (reach * across.abs()).round() as i32;
    let drop = reach * near * camera.pitch.sin();
    let colours = [
        GOLD_3, GOLD_2, ORANGE_3, RED_9, VIOLET_17, INDIGO_14, INDIGO_7, INDIGO_5, INDIGO_4, BLUE_3,
    ];
    for i in 0..length {
        let t = i as f32 / length as f32;
        let u = x + if across < 0. { -i } else { i };
        let v = y + (t * drop).round() as i32;
        let half = (camera.scale * 0.56 + i as f32 * 0.102).round() as i32;
        let band = (t.sqrt() * 4. + t * 5.) as usize;
        for offset in -half..=half {
            if matches!(f.get(u, v + offset), BLUE_2 | BLUE_3) {
                let edge = (offset.abs() * 3 / (half + 1)) as usize;
                let ink = colours[(band + edge).min(colours.len() - 1)];
                f.set(u, v + offset, ink);
            }
        }
    }
    let pulse = power * (185. + 65. * near);
    f.lamp(x, y, (camera.scale * 6.) as i32, pulse as u8);
}

fn people(f: &mut Frame, r: &mut Renderer, time: f32, cut: u8, scale: f32) {
    for (n, (x, y, z, shirt)) in [
        (16.5, 14.35, 35., RED_7),
        (36., 14.35, 34., BLUE_15),
        (11., 14.35, 24.5, TEAL_1),
        (38., 14.35, 21., PINK_7),
        (25. + wave(time, 7.3) * 1.5, 16., 28.5, RED_7),
        (31.5, 14., 42., GOLD_1),
        (17.5, 5., 27.5, ORANGE_2),
    ]
    .into_iter()
    .enumerate()
    {
        if y >= f32::from(cut) {
            continue;
        }
        let hair = [RED_1, WOOD_2, ORANGE_2, INDIGO_2, RED_1, WOOD_2, GOLD_1][n];
        let face = WOOD_6;
        let boot = STONE_2;
        let step = wave(time + n as f32 * 0.5, 2.4) > 0.85;
        if scale >= 2.8 {
            let eye = WHITE_2;
            let hand = if step { 0 } else { face };
            r.billboard(
                f,
                [x, y, z],
                &[
                    [hair; 7],
                    [hair, hair, hair, hair, hair, hair, hair],
                    [hair, hair, face, face, face, face, hair],
                    [hair, eye, boot, face, eye, boot, face],
                    [face, face, face, face, face, face, face],
                    [face, face, face, RED_2, face, face, face],
                    [0, shirt, shirt, shirt, shirt, shirt, 0],
                    [face, shirt, shirt, shirt, shirt, shirt, hand],
                    [0, boot, boot, GOLD_2, boot, boot, 0],
                    [0, 0, boot, 0, boot, 0, 0],
                    [0, boot, boot, 0, boot, boot, 0],
                ],
            );
            continue;
        }
        r.billboard(
            f,
            [x, y, z],
            &[
                [hair; 5],
                [hair, hair, hair, hair, hair],
                [hair, face, face, face, hair],
                [face, boot, face, boot, face],
                [face; 5],
                [0, shirt, shirt, shirt, 0],
                [face, shirt, shirt, shirt, if step { 0 } else { face }],
                [0, shirt, GOLD_1, shirt, 0],
                [0, boot, 0, boot, 0],
            ],
        );
    }
}
