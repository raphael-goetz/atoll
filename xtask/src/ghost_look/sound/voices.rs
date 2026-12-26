use super::{HZ, Resonator, noise, ramp, room, sine, window};

pub(super) fn heart(samples: &mut [f64], near: bool) {
    let mut air = noise(0x129bd);
    let mut chest = Resonator::default();
    let spacing = if near { 0.138 } else { 0.224 };
    for (i, s) in samples.iter_mut().enumerate() {
        let t = i as f64 / HZ;
        let grit = chest.ring(air(), if near { 192. } else { 95. }, 54.);
        for (start, pitch, strength) in [(0.01, 48., 1.), (spacing, 63., 0.62)] {
            let age = (t - start).max(0.);
            let hit = ramp(age / 0.014) * (-age * if near { 24. } else { 16. }).exp();
            let phase = pitch * age + 1.65 * (1. - (-age * 25.).exp());
            let thud = sine(phase) + 0.32 * sine(phase * 1.94);
            *s += hit * strength * (thud + grit * if near { 0.40 } else { 0.14 });
        }
    }
    room(samples, if near { 0.068 } else { 0.18 });
}

pub(super) fn breath(samples: &mut [f64]) {
    let mut air = noise(0xd41b3);
    let [mut throat, mut mouth, mut teeth] = [Resonator::default(); 3];
    for (i, s) in samples.iter_mut().enumerate() {
        let t = i as f64 / HZ;
        let inhale = window(t, 0., 0.88);
        let release = window(t, 0.84, 2.38).sqrt();
        let n = air();
        let texture = throat.ring(n, 320. + 110. * inhale, 130.)
            + 0.59 * mouth.ring(n, 1040. - 240. * release, 360.)
            + (0.22 + inhale) * teeth.ring(n, 2780. + 390. * inhale, 1050.);
        *s = texture * (0.47 * inhale + release * (1. + 0.08 * sine(4.6 * t)));
    }
    room(samples, 0.044);
}

// Cross-fade neighbouring formants on unvoiced air. Leave the final
// syllable without a consonant so the listener keeps trying to hear it.
pub(super) fn whisper(samples: &mut [f64]) {
    let mut air = noise(0x8db952);
    let [mut low, mut mid, mut high, mut hiss] = [Resonator::default(); 4];
    for (i, s) in samples.iter_mut().enumerate() {
        let t = i as f64 / HZ;
        let close = window(t, 0.16, 0.63) + window(t, 1.14, 1.81);
        let open = window(t, 0.53, 0.89) + window(t, 0.88, 1.26);
        let sh = window(t, 0., 0.35) + 0.7 * window(t, 0.77, 1.02) + 0.36 * window(t, 1.48, 1.96);
        let n = air();
        let voice = 0.69 * low.ring(n, 337. + 502. * open, 87.)
            + mid.ring(n, 1230. + 952. * close, 133.)
            + 0.4 * high.ring(n, 2930. - 378. * open, 240.);
        *s = (close + open) * voice + 0.65 * sh * hiss.ring(n, 4630. - 1200. * sh, 1850.);
    }
    room(samples, 0.12);
}

pub(super) fn shriek(samples: &mut [f64]) {
    let mut air = noise(0x3ec39b);
    let [mut edge, mut vowel, mut rasp] = [Resonator::default(); 3];
    let mut phase = 0.;
    let mut shadow = 0.;
    for (i, s) in samples.iter_mut().enumerate() {
        let t = i as f64 / HZ;
        let pitch = 291. + 364. * ramp((t - 0.11) / 0.28) - 392. * ramp((t - 0.46) / 1.44)
            + 24. * sine(6.7 * t)
            + 11. * sine(17.2 * t);
        phase += pitch / HZ;
        shadow += (pitch * 0.493 + 15. * sine(1.7 * t)) / HZ;
        let n = air();
        let mouth = ramp((t - 0.16) / 0.12) * ramp((2.26 - t) / 1.09);
        let source = (sine(phase) * 2.7 + 1.34 * sine(shadow) + n * 0.4).tanh();
        let howl = vowel.ring(source, 820. + 230. * mouth, 196.)
            + 0.77 * edge.ring(source, 2090. - 360. * mouth, 355.);
        let hiss = rasp.ring(n, 3150. - 900. * mouth, 1360.);
        *s = (0.48 * window(t, 0., 0.22) + 0.42 * mouth) * hiss
            + mouth * (0.26 * howl + source) * (0.93 + 0.07 * sine(31. * t));
    }
    room(samples, 0.33);
}

// All carrier and modulation phases advance by whole cycles in 12 s.
// The partials meet at zero, with the same slope on both sides.
pub(super) fn hunt(samples: &mut [f64]) {
    let duration = samples.len() as f64;
    for (i, s) in samples.iter_mut().enumerate() {
        let t = i as f64 / duration;
        let swell = 0.64 - 0.24 * sine(2. * t) + 0.12 * sine(5. * t);
        *s = 0.57 * sine(495. * t)
            + swell * sine(988. * t + 0.14 * sine(t))
            + 0.38 * sine(1001. * t)
            + 0.19 * sine(1481. * t + 0.1 * sine(3. * t))
            + window(t, 0.05, 0.85) * (0.14 * sine(2966. * t) + 0.10 * sine(3120. * t))
            + 0.049 * sine(4961. * t + 0.6 * sine(4. * t));
    }
}
