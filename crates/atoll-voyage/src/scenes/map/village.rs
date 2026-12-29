//! Moving details all use the same depth buffer as the masonry. The
//! inhabitants are visible through doors, under eaves and through cuts.

use super::island::{PORTAL, POSTS};
use atoll_tide::{
    Frame, GLOW,
    ease::wave,
    ink::*,
    voxel::{Renderer, Style},
};

pub(super) fn animate(f: &mut Frame, r: &mut Renderer, style: Style, scale: f32) {
    let time = style.time;
    let lit = |at| style.reveal.is_none_or(|wave| wave.contains(at));
    if style.cut >= 20 && lit(PORTAL) {
        let [x, y] = r.project(PORTAL);
        f.lamp(
            x,
            y,
            (scale * 5.) as i32,
            (100. + 35. * wave(time, 2.1)) as u8,
        );
        gate(f, r, time);
    }
    if style.cut >= 26 && lit([32.5, 26., 31.5]) {
        chimney(f, r, time);
    }
    if style.cut >= 14 && lit([26.5, 1., 47.]) {
        foam(f, r, time);
    }
    if style.cut >= 18 {
        lamps(f, r, style, scale);
    }
    people(f, r, style, scale);
}

// Test the exposed glass in front of each lamp so an intervening roof
// also masks its glow. The radius follows the lens on the smallest cards.
fn lamps(f: &mut Frame, r: &Renderer, style: Style, scale: f32) {
    let posts = POSTS.map(|(x, z)| [x as f32 + 0.5, 17.5, z as f32 + 0.5]);
    let windows = [
        [16.5, 18.5, 40.5],
        [35.5, 16., 37.5],
        [14.5, 16., 24.5],
        [34.5, 16., 20.5],
        [17.5, 28., 15.5],
    ];
    for [x, y, z] in posts.into_iter().chain(windows) {
        if y >= f32::from(style.cut) || style.reveal.is_some_and(|wave| !wave.contains([x, y, z])) {
            continue;
        }
        if [
            [x + 0.8, y, z],
            [x - 0.8, y, z],
            [x, y, z + 0.8],
            [x, y, z - 0.8],
        ]
        .into_iter()
        .any(|point| r.visible(point))
        {
            let [u, v] = r.project([x, y, z]);
            let glow = (165. + 24. * wave(style.time + x, 3.4)) as u8;
            f.lamp(u, v, (scale * 2.8) as i32, glow);
        }
    }
}

fn gate(f: &mut Frame, r: &mut Renderer, time: f32) {
    let a = WHITE_3 | GLOW;
    let b = SKY_9 | GLOW;
    let path = [
        (-2., -2.),
        (-2., -1.),
        (-2., 0.),
        (-2., 1.),
        (-1., 1.),
        (0., 1.),
        (1., 1.),
        (2., 1.),
        (2., 0.),
        (2., -1.),
        (1., -1.),
        (0., -1.),
    ];
    let [x, y, z] = PORTAL;
    let index = (time * 7.) as usize % path.len();
    let (u, v) = path[index];
    for side in [-0.75, 0.75] {
        r.billboard(
            f,
            [x + u, y + v, z + side],
            &[[0, b, 0], [b, a, b], [0, b, 0]],
        );
    }
}

fn chimney(f: &mut Frame, r: &mut Renderer, time: f32) {
    let light = VIOLET_17;
    let shade = INDIGO_11;
    for i in 0..3 {
        let rise = (time * 0.33 + i as f32 / 3.).fract();
        let x = 32.5 + rise * rise * 3. + wave(time + i as f32, 4.) * 0.3;
        let puff = [x, 26. + rise * 6., 31.5];
        if rise < 0.45 {
            r.billboard(f, puff, &[[light, light, shade], [light, shade, shade]]);
        } else if rise < 0.8 {
            r.billboard(f, puff, &[[shade, shade], [shade, INDIGO_7]]);
        } else {
            r.billboard(f, puff, &[[INDIGO_7]]);
        }
    }
}

fn foam(f: &mut Frame, r: &mut Renderer, time: f32) {
    for i in 0..14 {
        let age = (time * 1.4 + i as f32 * 0.317).fract();
        let (s, c) = (i as f32 * 2.4).sin_cos();
        let x = 26.5 + c * (1. + age * 3.);
        let y = 0.4 + 8. * age * (1. - age) - age;
        let z = 47. + s * (0.5 + age * 1.8);
        let ink = if age < 0.5 { WHITE_3 } else { SKY_9 };
        r.billboard(f, [x, y, z], &[[ink | GLOW]]);
    }
}

fn people(f: &mut Frame, r: &mut Renderer, style: Style, scale: f32) {
    let time = style.time;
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
        if y >= f32::from(style.cut) || style.reveal.is_some_and(|wave| !wave.contains([x, y, z])) {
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
