//! A single still. Distort the planes of a death mask, score it like a
//! woodcut, then lay the eye sockets and the stretched jaw over the carving.
use super::art::*;

fn falloff(x: f64, y: f64) -> f64 {
    (1. - x * x - y * y).clamp(0., 1.)
}

fn mask(x: f64, y: f64, n: f64) -> Ink {
    let side = x.signum();
    let u = x.abs();
    let width = 94. - (y - 100.).max(0.) * 0.29 - 5. * falloff(0., (y - 154.) / 25.);
    let r = ((x / width).powi(2) + ((y - 107.) / 143.).powi(2)).sqrt();
    let rag = n * 0.028 + 0.013 * (y * 0.21 + side).sin();
    if r + rag > 1. {
        let fold = (r * 36. + side * 2. + n + (y / 20.).sin()).sin();
        return mix(
            rgb(0x03030a),
            rgb(0x445752),
            (0.17 + fold * 0.16 + n * 0.18) * falloff((r - 1.11) / 0.38, 0.),
        );
    }
    let brow = 73. + 0.007 * (u - 46.).powi(2) + side * 2.7;
    let eye_x = (u - 42. - side * 1.6) / 28.;
    let eye_y = (y - brow - 8. + (u - 42.) * 0.18) / (21. + side * 2.);
    let socket =
        (eye_x * eye_x + eye_y * eye_y).sqrt() + 0.08 * (u / 6. + y / 11.).sin() + n * 0.075;
    let jaw_y = (y - 181.) / 59.;
    let jaw_x = (x - 3.4 * jaw_y) / (31. + 6. * falloff(0., (y - 164.) / 32.));
    let jaw = (jaw_x * jaw_x + jaw_y * jaw_y).sqrt() + 0.024 * (y / 4. + x / 5.).cos() + n * 0.037;

    let mut value = 0.94 - r.powi(3) * 0.63 + n * 0.13 - x * 0.0016;
    value += 0.21 * falloff(eye_x, (y - brow + 17.) / 12.);
    value -= 0.74 * falloff((socket - 0.8) / 0.94, 0.);
    value += 0.25 * falloff((u - 55.) / 25., (y - 115.) / 10.);
    value -= 0.43 * falloff((u - 58.) / 16., (y - 150.) / 27.);
    // The bridge narrows abruptly into two cuts. The cheeks pull into the jaw.
    let nose = 5. + (y - 74.).clamp(0., 40.) * 0.22;
    value -= 0.42 * falloff((u - nose) / 7., (y - 99.) / 29.);
    value += 0.21 * falloff(x / 11., (y - 108.) / 12.);
    value -= 0.96 * falloff((u - 7. + (y - 114.) * 0.42) / 4.3, (y - 114.) / 5.5);
    value -= 0.32 * falloff((u - 21. - (y - 115.) * 0.62) / 3., (y - 134.) / 25.);
    value -= 0.45 * falloff((jaw - 1.) / 0.29, 0.);
    // Tear tracks with small forks, cut at different lengths on each side.
    for (i, start) in [24., 34., 38., 51., 58., 63.].into_iter().enumerate() {
        let end = 100. + ((29 * i as i32 + 17 * side as i32).rem_euclid(62)) as f64;
        let drift = (y - 90.) * 0.095 + 1.7 * (y * 0.15 + start).cos();
        if y > brow && y < end {
            value -=
                (0.66 + n * 0.2) * falloff((u - start - drift) / (1.1 + (end - y) * 0.035), 0.);
        }
    }
    let ash = rgb(0x79918a);
    let dark = rgb(0x10131c);
    // Flat steps of pigment keep the grain visible at the title's GUI scale.
    let grade = (value * 19.).round() / 19.;
    let skin = if grade < 0.45 {
        mix(dark, ash, grade / 0.45)
    } else {
        mix(ash, BONE, (grade - 0.45) / 0.5)
    };
    let pit = rgb(0x020108);
    if socket < 1. {
        let shine = ((u - 41.) / 2.).hypot((y - 81. - side * 2.) / 2.6);
        let glint = mix(pit, PATINA, 0.19 * falloff(shine / 5., 0.));
        return mix(glint, BONE, (1.15 - shine).clamp(0., 1.));
    }
    if jaw > 1.16 {
        return skin;
    }
    let lip = mix(skin, rgb(0x511f28), 0.79 * falloff((jaw - 1.) / 0.16, 0.));
    if jaw >= 0.97 {
        return lip;
    }
    let depth = 1. - jaw;
    let gum = mix(pit, rgb(0x45212a), 1. - depth * 4.);
    // Stagger the roots. Keep most of the opening absolutely black.
    let tooth = (x + if jaw_y < 0. { 3. } else { 6. } + 4. * jaw_y).rem_euclid(8.);
    let len = 0.12 + 0.087 * (x * 0.73).cos().abs();
    if jaw_y.abs() > 0.70 && depth < len && tooth > 0.6 && tooth < 7.4 {
        let ivory = mix(
            rgb(0x43333a),
            BONE,
            0.56 + n * 0.23 - (tooth - 4.).abs() * 0.06,
        );
        return mix(gum, ivory, (depth - 0.035) * 10.);
    }
    gum
}

pub(super) fn face() -> Image {
    Image::draw(256, 256, |i, j| {
        let n = grain(i, j) * 0.69 + grain(i / 3, j / 3) * 0.55 + grain(i / 9, j / 9) * 0.28;
        let x = i as f64 - 128.;
        let y = j as f64 + x * 0.038;
        let x = x - (y - 120.) * 0.035 + (y / 17.).sin() * 1.2;
        mask(x, y, n)
    })
}
