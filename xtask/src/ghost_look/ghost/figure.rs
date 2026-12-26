//! Positions are centre X, hem Y, centre Z in player pixels.
use super::super::model::{
    Axis::{X, Z},
    Cuboid,
};
use super::*;

impl Model {
    fn cloth(
        &mut self,
        name: &'static str,
        tile: usize,
        [x, y, z]: [f64; 3],
        [w, h, d]: [f64; 3],
    ) -> &mut Cuboid {
        let p = [8. + x - w / 2., y - 15., 8. + z - d / 2.];
        self.add(name, p, [p[0] + w, p[1] + h, p[2] + d], tile)
    }
}

pub(super) fn sculpt() -> Model {
    let mut m = Model::default();
    cloak(&mut m);
    hood(&mut m);
    arm(&mut m, -1., 0.);
    arm(&mut m, 1., 3.);
    for part in &mut m.cubes {
        part.light = match part.tile {
            EYE => 11,
            VOID | LINING | NAIL => 0,
            EDGE | THREAD => 5,
            _ => 3,
        };
    }
    m
}

fn cloak(m: &mut Model) {
    m.cloth("gown", FOLD, [0., 6., 0.8], [8., 13., 6.]);
    m.cloth("mantle", LINEN, [0., 15., 0.], [10., 6., 7.]);
    m.cloth("cowl", FOLD, [0., 19., 0.], [10.18, 3., 7.6]);
    m.cloth("throat", LINING, [0., 20., -3.85], [5., 2., 0.5]);
    for (i, bottom) in [2., 0., 3.2, 1.3, 4., 2.8, 0.7, 3.6, 1.5]
        .into_iter()
        .enumerate()
    {
        let x = i as f64 - 4.;
        let top = 13. + (i * 3 % 5) as f64;
        let z = -2.35 - (i % 2) as f64 * 0.52;
        m.cloth(
            "rent",
            [HEM, PLEAT, VEIL][i % 3],
            [x, bottom, z],
            [1.08, top - bottom, 1.49],
        );
        // Shorter torn ends turn back towards the train. Leave air between them.
        if i % 2 == 0 {
            m.cloth(
                "snag",
                THREAD,
                [x + 0.23, bottom - 0.65, z - 0.77],
                [0.44, 2.4, 0.22],
            )
            .hang(X, -22.5);
        }
        let edge = (x.abs() - 2.).max(0.);
        let height = 16.9 - bottom - edge;
        m.cloth(
            "train",
            [PLEAT, FOLD, LINEN][i % 3],
            [x, 19. - height, 3.36 + (i % 3) as f64 * 0.35],
            [1.06, height, 1.4],
        )
        .hang(X, -22.5);
    }
    // A pointed capelet overlaps the train and hides the neck from behind.
    for i in -4_i32..=4 {
        let len = 8.7 - f64::from(i.abs()) * 1.13;
        m.cloth(
            "capelet",
            if i == 0 { SEAM } else { LINEN },
            [f64::from(i), 21.3 - len, 4.35],
            [1., len, 1.17],
        )
        .hang(X, -22.5);
    }
    for s in [-1., 1.] {
        m.cloth("side pleat", PLEAT, [4.43 * s, 3.8, 1.4], [1.22, 11., 6.])
            .hang(X, -22.5);
        m.cloth("outer fold", HEM, [4.67 * s, 5.6, -1.2], [1.05, 10., 2.5]);
        m.cloth("torn edge", THREAD, [4.98 * s, 2.9, -1.7], [0.45, 8.5, 1.4])
            .hang(X, -22.5);
        m.cloth("stole", STOLE, [2.5 * s, 11., -3.66], [1.6, 9., 0.55]);
        m.cloth("knot", BRASS, [2.5 * s, 10.5, -3.65], [1.7, 0.6, 0.7]);
        for i in 0..3 {
            m.cloth(
                "tassel",
                THREAD,
                [2.5 * s + (i as f64 - 1.) * 0.53, 7.8 + i as f64 * 0.6, -3.7],
                [0.24, 2.9 - i as f64 * 0.6, 0.28],
            );
        }
        m.cloth(
            "folded collar",
            LINEN,
            [2.52 * s, 18.56, -4.24],
            [5.87, 1.62, 1.02],
        )
        .tilt(Z, 22.5 * s);
        m.cloth("piping", EDGE, [2.72 * s, 18.28, -4.58], [5.91, 0.39, 0.48])
            .tilt(Z, 22.5 * s);
    }
    m.cloth(
        "mourning pin",
        BRASS,
        [0., 17.29, -4.98],
        [2.12, 2.12, 0.72],
    )
    .tilt(Z, 45.);
    m.cloth("seal", WAX, [0., 17.62, -5.43], [1.43, 1.43, 0.34])
        .tilt(Z, 45.);
    m.cloth("drop", BRASS, [0., 15.76, -4.97], [0.42, 1.48, 0.44]);
}

fn hood(m: &mut Model) {
    m.cloth("hood", LINEN, [0., 21.7, 1.6], [8., 7., 6.6]);
    m.cloth("absence", VOID, [0., 21.2, -2.55], [7.55, 7.96, 2.16]);
    // Keep the black lining inside the crown, even in profile.
    m.cloth("crown", LINEN, [0., 28.4, 0.], [7.88, 1.38, 8.22]);
    m.cloth("crest", EDGE, [0., 29.67, 0.2], [4.4, 0.92, 7.45]);
    m.cloth("hood seam", SEAM, [0., 22.05, 4.92], [0.95, 6.45, 0.21]);
    for s in [-1., 1.] {
        m.cloth("veil", FOLD, [4.4 * s, 19.5, 0.], [1.5, 9., 8.5]);
        m.cloth("hood rim", EDGE, [4.1 * s, 21.5, -4.55], [1.16, 7.4, 1.35]);
        m.cloth("inner rim", LINING, [3.42 * s, 22., -4.1], [0.65, 6., 0.9]);
        m.cloth("brow", LINEN, [2.26 * s, 28.27, -4.77], [5.2, 1.56, 1.64])
            .tilt(Z, -22.5 * s);
        m.cloth(
            "hood lip",
            EDGE,
            [2.19 * s, 28.19, -5.63],
            [5.11, 0.38, 0.42],
        )
        .tilt(Z, -22.5 * s);
        m.cloth(
            "drawn corner",
            LINEN,
            [3.78 * s, 19.65, -4.55],
            [1.14, 3.34, 1.18],
        )
        .hang(Z, -22.5 * s);
        m.cloth(
            "hood drape",
            PLEAT,
            [3.29 * s, 21., 4.51],
            [1.54, 7.62, 0.84],
        )
        .hang(Z, 22.5 * s);
        m.cloth("glimmer", EYE, [1.58 * s, 25.12, -3.76], [0.74, 0.87, 0.32])
            .tilt(Z, 22.5 * s);
    }
}

fn arm(m: &mut Model, s: f64, lift: f64) {
    let reach = lift * 1.25;
    m.cloth("shoulder", LINEN, [5.75 * s, 15.7, 0.], [3.57, 5., 6.6])
        .tilt(Z, 22.5 * s);
    m.cloth(
        "sleeve",
        FOLD,
        [7.23 * s, 12. + lift, -1.2],
        [3.65, 7. - lift, 6.6],
    );
    m.cloth(
        "elbow",
        LINEN,
        [7.63 * s, 11. + lift, -2.5 - reach * 0.5],
        [4.1, 5., 5. + reach],
    );
    m.cloth(
        "bell cuff",
        HEM,
        [7.76 * s, 10.5 + lift, -4.7 - reach],
        [4.65, 5.36, 2.23],
    );
    m.cloth(
        "dark inside",
        LINING,
        [7.76 * s, 10.7 + lift, -5.9 - reach],
        [4., 4.6, 0.25],
    );
    for i in 0..3 {
        m.cloth(
            "frayed sleeve",
            [FOLD, EDGE, VEIL][i],
            [
                s * (8.4 + i as f64 * 0.66),
                6.2 + lift + i as f64 * 1.1,
                -4.55 - reach,
            ],
            [0.47, 5.1 - i as f64 * 1.1, 1.5],
        )
        .hang(X, -22.5);
    }
    m.cloth(
        "wrist",
        HAND,
        [7.76 * s, 11.4 + lift, -6.2 - reach],
        [2.55, 2.35, 1.3],
    );
    m.cloth(
        "palm",
        HAND,
        [7.76 * s, 10.8 + lift, -7. - reach],
        [3.4, 2.5, 1.35],
    )
    .tilt(X, 22.5);
    m.cloth(
        "thumb",
        HAND,
        [6.27 * s, 10.1 + lift, -7.35 - reach],
        [0.76, 2.45, 0.95],
    )
    .hang(Z, -22.5 * s);
    for (i, len) in [4.1, 5.35, 4.7, 3.6].into_iter().enumerate() {
        let x = s * (6.47 + i as f64 * 0.88);
        let y = 11.38 + lift;
        let z = -7.45 - reach - (i % 2) as f64 * 0.28;
        let (axis, bend) = match i {
            0 => (Z, -22.5 * s),
            3 => (Z, 22.5 * s),
            _ => (X, 22.5),
        };
        let [a, b, c] = m
            .cloth("knuckle", HAND, [x, y - 1.6, z], [0.61, 1.6, 0.76])
            .hang(axis, bend);
        let [a, b, c] = m
            .cloth(
                "finger",
                HAND,
                [a - 8., b + 15. - len + 1.6, c - 8.],
                [0.54, len - 1.41, 0.7],
            )
            .hang(X, -22.5);
        m.cloth(
            "hook",
            NAIL,
            [a - 8., b + 14.17, c - 8.],
            [0.46, 0.99, 0.56],
        )
        .hang(X, -45.);
    }
}
