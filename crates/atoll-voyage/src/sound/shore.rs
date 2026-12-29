//! Two independent surf beds, breeze, insects and the timber of the shop.

use super::{
    HZ,
    synth::{noise, sine, smooth, step},
};

#[derive(Default)]
struct Water {
    air: f32,
    spray: f32,
    swell: f32,
    rumble: f32,
}

impl Water {
    fn sample(&mut self, white: f32, foam: f32, wind: f32, deep: f32) -> f32 {
        self.spray += 0.25 * (white - self.spray);
        self.air += 0.052 * (white - self.air);
        self.swell += 0.014 * (white - self.swell);
        self.rumble += 0.006 * (white - self.rumble);
        (0.014 * (self.spray - self.air) + 0.058 * self.swell) * foam
            + (self.air - self.swell) * 0.036 * wind
            + 0.25 * self.rumble * deep
    }
}

#[derive(Default)]
pub(super) struct Shore {
    water: [Water; 2],
    seed: u32,
    cricket: f32,
    plank: f32,
}

impl Shore {
    pub(super) fn begin_bar(&mut self, bar: u32) {
        self.seed = 713_049 + 177_181 * bar;
    }

    pub(super) fn sample(
        &mut self,
        time: f32,
        [sea, breeze, night, shop, deep]: [f32; 5],
    ) -> [f32; 2] {
        // Integral cycle counts over 100 s keep the tide running across the seam.
        let swell = sine(time * 0.17) * 0.3 + sine(time * 0.31) * 0.18;
        let wind = breeze * (0.62 + 0.29 * sine(time * 0.07) + 0.09 * sine(time * 0.23));
        let mut left = self.water[0].sample(
            noise(&mut self.seed),
            sea * (0.67 + swell + 0.13 * sine(time * 0.43)),
            wind,
            deep,
        );
        let mut right = self.water[1].sample(
            noise(&mut self.seed),
            sea * (0.64 + swell + 0.17 * sine(time * 0.37)),
            wind,
            deep,
        );
        if night > 0.0 {
            let group = smooth(sine(time * 0.71) * 2.3) * smooth(sine(time * 0.13) * 3.0);
            let chirr = smooth(sine(time * 8.29) * 1.5);
            if group == 0.0 {
                self.cricket = 0.0;
            }
            let p = step(&mut self.cricket, (3375.0 + 26.0 * chirr) / HZ);
            let crickets = 0.006 * night * group * chirr * sine(p);
            left += crickets;
            right += crickets * 0.48;
        }
        if shop > 0.0 {
            let strain = smooth((sine(time * 0.19) - 0.74) * 4.0);
            if strain == 0.0 {
                self.plank = 0.0;
            }
            let p = step(
                &mut self.plank,
                (163.0 + 74.0 * strain + 4.0 * sine(time * 11.13)) / HZ,
            );
            let creak = shop
                * strain
                * (0.008 * sine(p) + 0.004 * sine(3.0 * p))
                * (0.62 + 0.38 * sine(17.31 * time));
            left += creak * 0.6;
            right += creak;
        }
        [left, right]
    }
}
