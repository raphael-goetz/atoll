use super::{HZ, Resonator, noise, ramp, room, sine, window};

// Slightly inharmonic modes of a struck object. Higher modes die first.
fn strike(samples: &mut [f64], at: f64, hz: f64, strength: f64, decay: f64, modes: &[(f64, f64)]) {
    let start = (at * HZ) as usize;
    for (i, s) in samples[start..].iter_mut().enumerate() {
        let t = i as f64 / HZ;
        if t > 9. * decay {
            break;
        }
        let mut ring = 0.;
        for &(ratio, gain) in modes {
            ring += gain * sine(hz * ratio * t) * (-t * ratio.sqrt() / decay).exp();
        }
        *s += strength * ring * ramp(t / 0.0016);
    }
}

const IRON: &[(f64, f64)] = &[(1., 1.), (1.43, 0.72), (2.65, 0.42), (3.82, 0.29)];
const TINE: &[(f64, f64)] = &[(1., 1.), (1.004, 0.32), (2.72, 0.24), (5.37, 0.17)];

pub(super) fn clock(samples: &mut [f64]) {
    strike(samples, 0.03, 413., 0.68, 0.038, IRON);
    strike(
        samples,
        0.044,
        109.2,
        0.8,
        1.35,
        &[
            (1., 0.7),
            (1.997, 1.),
            (2.011, 0.52),
            (2.39, 0.68),
            (3.08, 0.4),
            (4.15, 0.26),
            (5.66, 0.14),
        ],
    );
    room(samples, 0.26);
}

pub(super) fn key(samples: &mut [f64]) {
    for (t, f, g) in [
        (0.01, 1380., 0.49),
        (0.062, 2110., 0.88),
        (0.14, 1748., 0.33),
        (0.18, 2750., 0.25),
    ] {
        strike(samples, t, f, g, 0.12, IRON);
    }
    room(samples, 0.084);
}

pub(super) fn lock(samples: &mut [f64]) {
    let mut grit = noise(0x71c52);
    let mut bolt = Resonator::default();
    for (i, s) in samples.iter_mut().enumerate() {
        let t = i as f64 / HZ;
        *s = 0.36 * window(t, 0.19, 0.54) * bolt.ring(grit(), 470. + 540. * t, 260.);
    }
    for (t, f, g) in [
        (0.01, 1280., 0.31),
        (0.12, 915., 0.27),
        (0.184, 1706., 0.35),
        (0.34, 494., 0.62),
        (0.51, 179., 1.),
        (0.549, 207., 0.57),
    ] {
        strike(samples, t, f, g, 0.056, IRON);
    }
    room(samples, 0.16);
}

pub(super) fn hinge(samples: &mut [f64]) {
    let mut wood = Resonator::default();
    let mut pin = Resonator::default();
    let mut strain = 0.;
    let mut grit = noise(0x7f469a);
    for (i, s) in samples.iter_mut().enumerate() {
        let t = i as f64 / HZ;
        let push = window(t, 0., 1.24).sqrt() + 0.67 * window(t, 1.11, 1.94).sqrt();
        // Repeated sticking and slipping excites the pin, then the wood.
        strain += (26. + 158. * push + 14. * sine(6. * t) + grit() * 29.) / HZ;
        let slip = (strain.fract() * -23.).exp();
        let body = wood.ring(slip, 283., 81.);
        let squeal = pin.ring(slip, 721. + 432. * push + 67. * sine(4. * t), 49.);
        *s = push * (body + 1.6 * squeal + grit() * 0.03);
    }
    strike(samples, 1.91, 138., 0.17, 0.054, IRON);
    room(samples, 0.21);
}

pub(super) fn box_song(samples: &mut [f64]) {
    // Uneven pins on a slowing cylinder. The same bent tine returns at the end.
    let pins = [
        (0.04, 1051.3, 0.72),
        (0.52, 1400.1, 0.58),
        (0.84, 1312.6, 0.65),
        (1.66, 878.9, 0.75),
        (2.31, 987.6, 0.52),
        (2.56, 1051.3, 0.61),
        (3.69, 1563.2, 0.53),
        (4.33, 1312.6, 0.59),
        (4.71, 1104.7, 0.54),
        (5.66, 829.8, 0.41),
        (5.73, 1051.3, 0.52),
    ];
    for (t, f, g) in pins {
        strike(samples, t - 0.017, 417., g * 0.15, 0.018, IRON);
        strike(samples, t, f, g, 0.51, TINE);
    }
    room(samples, 0.21);
}
