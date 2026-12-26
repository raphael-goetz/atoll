//! Hand-plotted 32-pixel silhouettes. A shared dark keyline keeps pale edges
//! visible over the inventory, even where an ability is on cooldown.
use super::art::*;

type Point = (i32, i32);
const PALE: Ink = rgb(0xbde5cc);
const BRONZE: Ink = rgb(0x9d6946);
const GLASS: Ink = rgb(0x26505b);
const BLOOD: Ink = rgb(0xe35341);
const FLASH: Ink = rgb(0xfff8d7);

impl Image {
    fn disc(&mut self, ink: Ink, (cx, cy): Point, r: i32) {
        for y in -r..=r {
            for x in -r..=r {
                if x * x + y * y <= r * r + r / 2 {
                    self.set(cx + x, cy + y, ink);
                }
            }
        }
    }

    fn stroke(&mut self, ink: Ink, points: &[Point]) {
        for edge in points.windows(2) {
            let ((x, y), (a, b)) = (edge[0], edge[1]);
            let steps = (a - x).abs().max((b - y).abs()).max(1);
            for i in 0..=steps {
                let t = f64::from(i) / f64::from(steps);
                self.set(
                    x + ((a - x) as f64 * t).round() as i32,
                    y + ((b - y) as f64 * t).round() as i32,
                    ink,
                );
            }
        }
    }

    fn shape(&mut self, ink: Ink, points: &[Point]) {
        for y in 0..32 {
            for x in 0..32 {
                let mut inside = false;
                let mut prev = points[points.len() - 1];
                for &(a, b) in points {
                    let (c, d) = prev;
                    if (b > y) != (d > y) && x < (c - a) * (y - b) / (d - b) + a {
                        inside = !inside;
                    }
                    prev = (a, b);
                }
                if inside {
                    self.set(x, y, ink);
                }
            }
        }
        self.stroke(ink, points);
        self.stroke(ink, &[points[points.len() - 1], points[0]]);
    }

    fn spark(&mut self, x: i32, y: i32) {
        self.stroke(CANDLE, &[(x - 2, y), (x + 2, y)]);
        self.stroke(BONE, &[(x, y - 3), (x, y + 3)]);
        self.set(x, y, FLASH);
    }
}

fn boot(p: &mut Image) {
    p.shape(
        BRONZE,
        &[
            (13, 11),
            (23, 11),
            (20, 19),
            (28, 22),
            (28, 25),
            (11, 25),
            (10, 22),
        ],
    );
    p.shape(CANDLE, &[(14, 12), (21, 12), (18, 20), (25, 22), (12, 22)]);
    p.stroke(BONE, &[(13, 12), (22, 12), (21, 14), (13, 14)]);
    p.stroke(SOOT, &[(12, 23), (27, 23)]);
    p.stroke(RUST, &[(16, 16), (19, 16), (16, 18), (19, 18)]);
}

pub(super) fn icon(which: &str) -> anyhow::Result<Image> {
    let mut p = Image::draw(32, 32, |_, _| [0; 4]);
    match which {
        "runner" => {
            boot(&mut p);
            p.shape(
                PATINA,
                &[
                    (3, 4),
                    (14, 9),
                    (16, 17),
                    (12, 20),
                    (4, 16),
                    (9, 16),
                    (3, 10),
                    (8, 12),
                ],
            );
            p.shape(BONE, &[(3, 4), (14, 9), (15, 15), (10, 10), (6, 9)]);
            p.stroke(PALE, &[(4, 11), (11, 14), (13, 17)]);
            p.stroke(PALE, &[(2, 21), (7, 21)]);
            p.stroke(CANDLE, &[(4, 24), (9, 24)]);
            p.spark(24, 7);
        }
        "shade" => {
            p.shape(
                GLASS,
                &[
                    (17, 3),
                    (24, 8),
                    (26, 19),
                    (29, 25),
                    (22, 23),
                    (18, 28),
                    (14, 24),
                    (5, 26),
                    (8, 15),
                    (10, 8),
                ],
            );
            p.shape(
                PATINA,
                &[
                    (17, 3),
                    (24, 8),
                    (25, 17),
                    (19, 10),
                    (14, 11),
                    (9, 20),
                    (7, 23),
                    (10, 8),
                ],
            );
            p.shape(
                SOOT,
                &[(17, 8), (22, 13), (22, 19), (17, 23), (11, 19), (12, 13)],
            );
            p.stroke(PALE, &[(7, 21), (11, 9), (17, 4), (20, 6)]);
            p.stroke(BONE, &[(12, 16), (14, 17), (15, 17)]);
            p.stroke(BONE, &[(18, 17), (20, 16)]);
            p.stroke(PATINA, &[(3, 26), (9, 25), (6, 28)]);
        }
        "medium" => {
            p.disc(BRONZE, (16, 16), 11);
            p.disc(CANDLE, (16, 16), 10);
            p.disc(GLASS, (16, 16), 9);
            p.disc(SOOT, (16, 16), 7);
            p.shape(PATINA, &[(9, 23), (14, 13), (19, 18)]);
            p.shape(BONE, &[(14, 13), (23, 7), (19, 18)]);
            p.disc(CANDLE, (16, 16), 2);
            p.spark(16, 4);
            p.stroke(BONE, &[(6, 11), (9, 8)]);
            p.stroke(CANDLE, &[(3, 15), (6, 15)]);
            p.stroke(CANDLE, &[(25, 15), (28, 15)]);
        }
        "locksmith" => {
            p.shape(
                BRONZE,
                &[
                    (5, 11),
                    (10, 6),
                    (20, 6),
                    (25, 11),
                    (25, 22),
                    (16, 28),
                    (5, 22),
                ],
            );
            p.shape(
                CANDLE,
                &[
                    (6, 11),
                    (11, 7),
                    (19, 7),
                    (23, 11),
                    (23, 21),
                    (15, 26),
                    (6, 21),
                ],
            );
            p.disc(SOOT, (15, 14), 5);
            p.shape(SOOT, &[(14, 14), (17, 14), (19, 22), (12, 22)]);
            p.stroke(PALE, &[(14, 21), (15, 17), (15, 14), (18, 12)]);
            p.spark(24, 6);
            p.spark(6, 23);
        }
        "medic" => {
            p.shape(
                RUST,
                &[
                    (3, 10),
                    (8, 5),
                    (12, 5),
                    (16, 9),
                    (20, 5),
                    (24, 5),
                    (28, 10),
                    (28, 16),
                    (16, 28),
                    (3, 16),
                ],
            );
            p.shape(
                BLOOD,
                &[
                    (4, 10),
                    (8, 6),
                    (12, 6),
                    (16, 10),
                    (20, 6),
                    (24, 6),
                    (26, 10),
                    (24, 16),
                    (15, 24),
                    (4, 15),
                ],
            );
            p.stroke(CANDLE, &[(6, 12), (8, 8), (11, 8)]);
            p.shape(BONE, &[(14, 11), (17, 11), (17, 21), (14, 21)]);
            p.shape(FLASH, &[(10, 15), (21, 15), (21, 17), (10, 17)]);
        }
        "trapper" => {
            for s in [-1, 1] {
                let x = |v| 16 + s * v;
                p.shape(
                    GLASS,
                    &[
                        (x(1), 26),
                        (x(12), 20),
                        (x(13), 8),
                        (x(10), 13),
                        (x(8), 19),
                        (x(0), 23),
                    ],
                );
                p.stroke(PALE, &[(x(12), 9), (x(11), 19), (x(3), 24)]);
                for j in 0..3 {
                    let (a, b) = (x(10 - j * 3), 17 + j * 2);
                    p.shape(BONE, &[(a, b), (a - s * 2, b + 2), (a - s * 3, b - 4)]);
                }
            }
            p.disc(BRONZE, (16, 24), 3);
            p.disc(CANDLE, (16, 24), 1);
            p.stroke(RUST, &[(3, 8), (27, 8)]);
            p.spark(16, 8);
        }
        "shriek" => {
            p.shape(
                PALE,
                &[
                    (9, 7),
                    (15, 4),
                    (21, 7),
                    (23, 14),
                    (19, 27),
                    (13, 27),
                    (8, 14),
                ],
            );
            p.disc(SOOT, (12, 12), 2);
            p.disc(SOOT, (19, 12), 2);
            p.shape(SOOT, &[(13, 17), (16, 15), (19, 17), (17, 25), (14, 24)]);
            p.stroke(RUST, &[(14, 22), (16, 18), (17, 22)]);
            for s in [-1, 1] {
                p.stroke(
                    CANDLE,
                    &[(16 + s * 9, 11), (16 + s * 11, 16), (16 + s * 9, 21)],
                );
                p.stroke(
                    BLOOD,
                    &[
                        (16 + s * 11, 7),
                        (16 + s * 13, 13),
                        (16 + s * 13, 20),
                        (16 + s * 11, 24),
                    ],
                );
            }
        }
        "soul_sight" => {
            p.shape(
                PALE,
                &[(2, 16), (10, 9), (21, 9), (29, 16), (21, 22), (11, 22)],
            );
            p.disc(GLASS, (16, 15), 7);
            p.disc(PATINA, (16, 15), 5);
            p.shape(SOOT, &[(16, 9), (18, 15), (16, 21), (14, 15)]);
            p.disc(FLASH, (13, 13), 1);
            p.spark(16, 5);
            p.stroke(PATINA, &[(9, 22), (10, 26), (11, 23)]);
            p.stroke(PATINA, &[(19, 22), (20, 28), (21, 23)]);
        }
        "frenzy" => {
            for (x, y) in [(3, 6), (10, 3), (18, 5)] {
                p.shape(
                    RUST,
                    &[(x, y), (x + 8, 11), (x + 10, 18), (x + 8, 27), (x + 6, 18)],
                );
                p.shape(
                    BLOOD,
                    &[(x, y), (x + 7, 11), (x + 9, 17), (x + 8, 22), (x + 5, 14)],
                );
                p.stroke(BONE, &[(x, y), (x + 6, 12)]);
            }
        }
        "phantom_step" => {
            p.shape(
                GLASS,
                &[(4, 27), (4, 10), (9, 4), (16, 3), (21, 9), (21, 26)],
            );
            p.shape(
                SOOT,
                &[(7, 25), (7, 11), (11, 7), (15, 7), (18, 11), (18, 25)],
            );
            p.stroke(PALE, &[(4, 26), (4, 10), (9, 4), (16, 3), (21, 9)]);
            boot(&mut p);
            for y in [13, 17, 21] {
                p.stroke(PATINA, &[(7, y), (14, y)]);
                p.stroke(PALE, &[(9, y), (11, y)]);
            }
            p.spark(24, 9);
        }
        _ => anyhow::bail!("unknown ability {which}"),
    }
    Ok(Image::draw(32, 32, |x, y| {
        let c = p.at(x, y);
        if c[3] != 0 {
            c
        } else if [(-1, 0), (1, 0), (0, 1), (0, -1)]
            .iter()
            .any(|(i, j)| p.at(x + i, y + j)[3] != 0)
        {
            SOOT
        } else {
            [0; 4]
        }
    }))
}
