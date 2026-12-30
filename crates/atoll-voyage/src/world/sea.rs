//! Draw water after the sky and far shore. Each broken horizontal facet
//! mirrors a compressed strip of the picture above its own waterline.
//! Add a nearer island, reflect its bounds, then add foam and local light.
//!
//! ```
//! use atoll_voyage::world::{sea, sky};
//! use atoll_tide::{Frame, ink::GOLD_2};
//! let mut f = Frame::new(480, 270);
//! let mut water = sea::Sea::default();
//! water.touch(160, 210, 1.0);
//! water.step(0.05);
//! sky::draw(&mut f, 144, sky::DUSK, 4.);
//! water.draw(&mut f, 144, sky::DUSK, 4.);
//! sea::glitter(&mut f, 35, 144, 16, GOLD_2, 4.);
//! water.rings(&mut f);
//! ```

use atoll_tide::{Frame, GLOW, Ink, Rect, Rng, ink::*};

use super::{fx, sky};

// Facing the horizon, then progressively steeper and darker facets.
const SURFACE: [[Ink; 9]; 5] = [
    [
        PINK_7, PINK_6, PINK_4, VIOLET_7, VIOLET_5, INDIGO_8, INDIGO_6, INDIGO_5, INDIGO_4,
    ],
    [
        INDIGO_13, BLUE_13, BLUE_12, BLUE_10, BLUE_8, BLUE_8, BLUE_5, BLUE_5, BLUE_4,
    ],
    [
        INDIGO_13, INDIGO_12, BLUE_12, BLUE_9, BLUE_7, BLUE_4, BLUE_4, BLUE_3, BLUE_3,
    ],
    [
        PINK_8, PINK_6, VIOLET_8, INDIGO_8, INDIGO_9, BLUE_9, BLUE_7, INDIGO_5, BLUE_4,
    ],
    [
        WOOD_7, PINK_11, PINK_10, VIOLET_18, VIOLET_17, VIOLET_14, INDIGO_14, BLUE_17, INDIGO_11,
    ],
];

#[derive(Default, Clone, Copy)]
struct Ripple {
    x: i32,
    y: i32,
    age: f32,
    size: i32,
}

impl Ripple {
    fn radius(self) -> f32 {
        self.size as f32 * self.age * (1.55 - 0.55 * self.age)
    }

    // Only the two short arcs where this row cuts the wave bend the image.
    fn displace(self, y: i32, shifts: &mut [i8]) {
        let r = self.radius();
        let dy = (y - self.y) as f32 / 0.18;
        if dy.abs() > r {
            return;
        }
        let dx = (r * r - dy * dy).sqrt() as i32;
        let amplitude = (1.0 - self.age) * self.size as f32 / 7.0;
        for sign in [-1, 1] {
            let at = self.x + dx * sign;
            for x in (at - 8).max(0)..(at + 9).min(shifts.len() as i32) {
                let d = (x - at) as f32 * 0.4;
                shifts[x as usize] += (amplitude * d.sin() * (1.0 - d.abs() / 3.6)) as i8;
            }
        }
    }
}

/// Keep one per scene. All wave clocks except touch impulses are stateless.
#[derive(Default, Clone)]
pub struct Sea {
    waves: [Ripple; 8],
    next: usize,
}

impl Sea {
    /// Start a ripple at a point on the water. A normal tap has strength 1.
    pub fn touch(&mut self, x: i32, y: i32, strength: f32) {
        if strength > 0.0 {
            self.waves[self.next] = Ripple {
                x,
                y,
                age: 0.,
                size: (strength.clamp(0.15, 2.) * 44.) as i32,
            };
            self.next = (self.next + 1) % self.waves.len();
        }
    }

    /// Advance touch impulses by elapsed seconds.
    pub fn step(&mut self, dt: f32) {
        for wave in &mut self.waves {
            if wave.size > 0 {
                wave.age += dt.max(0.) / 1.65;
                if wave.age >= 1. {
                    wave.size = 0;
                }
            }
        }
    }

    /// Paint from the first water row to the bottom of the frame.
    pub fn draw(&self, frame: &mut Frame, horizon: i32, day: f32, time: f32) {
        self.band(frame, horizon, frame.h(), day, time);
    }

    /// Paint a limited strip, for a camera half above the waves.
    pub fn band(&self, frame: &mut Frame, horizon: i32, end: i32, day: f32, time: f32) {
        let line = horizon.clamp(0, frame.h());
        let source = Rect::new(0, 0, frame.w(), line);
        self.paint(frame, source, end.min(frame.h()), day, time, true);
    }

    /// Mirror only a foreground subject. The bottom of its half-open rectangle
    /// is the first water row. Draw back to front to get natural occlusion.
    pub fn reflect(&self, frame: &mut Frame, rect: Rect, day: f32, time: f32) {
        let source = rect.intersect(frame.bounds());
        if source.w > 0 && source.h > 0 {
            let end = (source.bottom() + (source.h * 3 + 3) / 4).min(frame.h());
            self.paint(frame, source, end, day, time, false);
        }
    }

    /// Draw bright broken crests above the disturbed reflections.
    pub fn rings(&self, frame: &mut Frame) {
        for w in self.waves.iter().filter(|w| w.size > 0) {
            fx::ring(frame, w.x, w.y, w.size, w.age, SKY_10 | GLOW);
            fx::ring(frame, w.x, w.y, w.size, w.age - 0.14, BLUE_19);
        }
    }

    fn paint(&self, f: &mut Frame, source: Rect, end: i32, day: f32, time: f32, fill: bool) {
        let line = source.bottom();
        let depth = end - line;
        if depth <= 0 {
            return;
        }
        let palette = sky::colors(&SURFACE, day);
        let swap = reflection(day, &palette, fill);
        let wet = self.waves.iter().any(|w| w.size > 0);
        let mut shifts = [0i8; 640];
        let mut y = line;
        while y < end {
            let d = y - line;
            let near = d as f32 / depth as f32;
            let mut rng = Rng::new(y as u32 + 8127);
            let height = 1 + (near * near * 2.8 * rng.unit()) as i32;
            let across = if fill { 0 } else { (near * 6.) as i32 + 1 };
            let left = (source.x - across).max(0);
            let right = (source.right() + across).min(f.w());
            let phase = rng.unit() * std::f32::consts::TAU;
            let row_wave =
                (phase + time * 1.45).sin() + 0.55 * (time * 0.74 - d as f32 * 0.58).sin();
            let scale = if fill { near } else { (d as f32 / 55.).min(1.) };
            let amplitude = 0.55 + scale * 5.2;
            let row_ink = 1.4 + near.sqrt() * 5.8 + row_wave * 0.52;
            let mut x = left;
            if wet {
                shifts.fill(0);
                for wave in self.waves.iter().filter(|w| w.size > 0) {
                    wave.displace(y, &mut shifts);
                }
            }
            // Each facet has a fixed phase. Its source drifts continuously,
            // so changing a row's position never re-rolls the whole ocean.
            while x < right {
                let len = rng.range(4, 17) + (scale * rng.unit() * 21.) as i32;
                let wave = (time * 1.22 + x as f32 * 0.052 + phase).sin();
                let offset = ((row_wave * 0.66 + wave * 0.52) * amplitude).round() as i32;
                let source_y =
                    line - 1 - d * 4 / 3 - (scale * (wave + row_wave) * 2.).round() as i32;
                let tint =
                    (row_ink + (rng.unit() - 0.5) * 1.4 + wave * 0.28).clamp(0., 8.) as usize;
                let keep = source_y >= source.y
                    && (d < 2 || rng.unit() > 0.12 + near * 0.76 + wave * 0.11);
                let stop = (x + len).min(right);
                if keep {
                    for u in x..stop {
                        let shift = if wet {
                            shifts.get(u as usize).copied().unwrap_or(0)
                        } else {
                            0
                        };
                        let sx = u + offset + i32::from(shift);
                        let reflected = if source.contains(sx, source_y) {
                            swap[f.get(sx, source_y) as usize]
                        } else {
                            0
                        };
                        if reflected != 0 {
                            f.set(u, y, reflected);
                        } else if fill {
                            f.set(u, y, palette[tint]);
                        }
                    }
                } else if fill {
                    f.row(y)[x as usize..stop as usize].fill(palette[tint]);
                }
                x = stop;
            }
            if height > 1 {
                for yy in y + 1..(y + height).min(end) {
                    for u in left..right {
                        f.set(u, yy, f.get(u, y));
                    }
                }
            }
            y += height;
        }
    }
}

// Zero means open water. The unlit colors of air pass through to the
// perspective bands. Lit windows and strongly colored objects survive.
fn reflection(day: f32, surface: &[Ink; 9], fill: bool) -> [Ink; 256] {
    let mut swap = [0; 256];
    let warm = !(0.6..=2.7).contains(&day);
    let dawn = day >= 3.6;
    let dark = if dawn {
        INDIGO_11
    } else if warm {
        INDIGO_3
    } else {
        BLUE_3
    };
    let mid = if dawn {
        VIOLET_14
    } else if warm {
        INDIGO_8
    } else {
        BLUE_9
    };
    let light = if dawn {
        VIOLET_18
    } else if warm {
        VIOLET_8
    } else {
        BLUE_13
    };
    for (i, dst) in swap.iter_mut().enumerate() {
        let c = i as Ink & !GLOW;
        *dst = match c {
            0 => 0,
            WHITE_1..=WHITE_3 | GOLD_2..=GOLD_3 | WOOD_8 => WOOD_5 | GLOW,
            ORANGE_3 | GOLD_1 | WOOD_5..=WOOD_7 => RED_8,
            SKY_9..=SKY_10 | TEAL_3 => SKY_8 | GLOW,
            SKY_4..=SKY_8 | BLUE_18..=BLUE_19 => BLUE_15,
            RED_4..=RED_10 | PINK_6..=PINK_11 | ORANGE_2 => {
                if warm {
                    PINK_6
                } else {
                    VIOLET_7
                }
            }
            WOOD_1..=WOOD_4 | RED_1..=RED_3 | PINK_1..=PINK_5 => {
                if warm {
                    VIOLET_2
                } else {
                    INDIGO_3
                }
            }
            VIOLET_14..=VIOLET_19
            | INDIGO_14
            | MAGENTA_5..=MAGENTA_6
            | LEAF_6..=LEAF_8
            | SAND_2 => light,
            INDIGO_6..=INDIGO_13 | VIOLET_5..=VIOLET_13 | BLUE_10..=BLUE_17 | LEAF_3..=LEAF_5 => {
                mid
            }
            _ => dark,
        };
    }
    // Let the water carry the color of the cloud bank without sending
    // its bright rim across the surface like a second row of lamps.
    if fill {
        for c in sky::cloud_inks(day).into_iter().skip(3) {
            swap[(c | GLOW) as usize] = surface[3];
        }
    }
    for c in sky::air(day) {
        swap[c as usize] = 0;
    }
    if !fill {
        for &c in surface {
            swap[c as usize] = 0;
        }
    }
    swap
}

/// Long path of sunlight, moonlight or portal light, down to the near edge.
pub fn glitter(frame: &mut Frame, x: i32, y: i32, half_width: i32, ink: Ink, time: f32) {
    shine(frame, x, y, half_width, frame.h() - y, ink, time);
}

/// A broken path of a given length. The center ink selects gold, lunar,
/// magenta or cyan reflections. Width is a radius at the waterline.
pub fn shine(frame: &mut Frame, x: i32, y: i32, half_width: i32, length: i32, ink: Ink, time: f32) {
    let ramp = match ink & !GLOW {
        SKY_1..=SKY_10 | TEAL_3 | BLUE_11..=BLUE_19 => [BLUE_13, BLUE_18, SKY_9, SKY_10],
        WHITE_1..=WHITE_3 => [VIOLET_14, PINK_10, WOOD_8, WHITE_2],
        PINK_4..=PINK_11 | MAGENTA_3..=MAGENTA_6 => [INDIGO_13, VIOLET_15, PINK_7, PINK_11],
        _ => [PINK_6, RED_8, WOOD_5, GOLD_3],
    };
    if half_width <= 0 || length <= 0 {
        return;
    }
    let mut rng = Rng::new(3547 + x.unsigned_abs());
    let r = half_width.max(1) as f32;
    let mut dy = 0;
    while dy < length.min(frame.h() - y) {
        let p = dy as f32 / length as f32;
        let phase = rng.unit() * std::f32::consts::TAU;
        let swell = (dy as f32 * 0.46 - time * 1.8).sin();
        let twinkle = (phase + time * 2.1).sin();
        let center = x + ((0.31 * swell + 0.32 * twinkle) * r * (0.55 + p)).round() as i32;
        let h = 1 + (p * rng.unit() * 1.8) as i32;
        let lamp = r < 8.;
        let width =
            r * (if lamp {
                0.8 - p * 0.24
            } else {
                0.65 + p * 0.65
            }) * (1.0 + 0.30 * swell + 0.36 * twinkle);
        let cut = rng.unit() + 0.22 * twinkle - p * if lamp { 0.85 } else { 0.52 };
        let y0 = y + dy;
        let drift = (rng.unit() - 0.5) * 0.9;
        if cut > -0.22 {
            for (i, &color) in ramp.iter().enumerate() {
                if cut < (i as f32 * 0.13 - 0.23) && dy > 1 {
                    break;
                }
                let span = (width * [1.65, 1.04, 0.68, 0.33][i]).round() as i32;
                let cx = center + (drift * span as f32) as i32;
                frame.rect(
                    cx - span,
                    y0,
                    span * 2 + 1,
                    h.min(length - dy),
                    color | GLOW,
                );
            }
            if twinkle > 0.72 {
                let edge = (width * 2.1).round() as i32;
                frame.rect(center + edge, y0, 1 + half_width / 3, 1, ramp[1] | GLOW);
                frame.rect(center - edge - 2, y0, 2, 1, ramp[2] | GLOW);
            }
        }
        dy += h;
    }
}

/// Short, interrupted foam lines around the contact edge of a boat or rock.
pub fn foam(frame: &mut Frame, x: i32, y: i32, half_width: i32, time: f32) {
    let mut rng = Rng::new(x.unsigned_abs() + 157);
    for side in [-1, 1] {
        for i in 0..5 {
            let wave = (time * 1.8 + rng.unit() * 6.).sin();
            let r = (half_width as f32 * rng.unit() * 0.5) as i32;
            let cx = x + side * (half_width - r + (wave * 3.) as i32);
            let width = (rng.range(2, 6) + (wave * 2.) as i32).max(1);
            let color = if wave > 0.44 { SKY_10 | GLOW } else { SKY_8 };
            frame.rect(cx - width / 2, y + i % 3, width, 1, color);
        }
    }
}

/// A receding V behind a stern at (x, y). Direction +1 travels right.
pub fn wake(frame: &mut Frame, x: i32, y: i32, dir: i32, time: f32) {
    let sign = if dir < 0 { -1 } else { 1 };
    for i in 0..16 {
        let p = (i as f32 / 16. + time * 0.46).rem_euclid(1.);
        let dx = (p * 45.) as i32;
        let dy = (p * (5. + p * 5.)).round() as i32;
        let width = (6. - 4. * p) as i32;
        let c = if p < 0.22 {
            WHITE_3 | GLOW
        } else if p < 0.64 {
            SKY_10
        } else {
            BLUE_17
        };
        let xx = x - sign * dx;
        frame.rect(xx - width / 2, y + dy, width, 1, c);
        frame.rect(xx - width / 2, y - dy / 3, width, 1, c);
        if i % 3 == 0 {
            frame.rect(xx, y + dy / 2 + 1, width / 2, 1, SKY_8);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_band_reflects_the_shore_without_painting_the_depths() {
        let mut frame = Frame::new(80, 72);
        frame.clear(BLUE_2);
        sky::gradient(&mut frame, 36, sky::BLUE);
        frame.rect(25, 16, 20, 20, SKY_9 | GLOW);
        Sea::default().band(&mut frame, 36, 53, sky::BLUE, 1.5);
        assert_eq!(frame.get(35, 35), SKY_9 | GLOW);
        assert_eq!(frame.get(35, 36), SKY_8 | GLOW);
        assert!(frame.row(52).iter().all(|&ink| ink != 0));
        assert!(frame.row(53).iter().all(|&ink| ink == BLUE_2));
    }

    #[test]
    fn taps_displace_reflected_pixels_and_then_expire() {
        let sample = |water: &Sea| {
            let mut f = Frame::new(96, 90);
            for x in 0..96 {
                f.rect(x, 0, 1, 50, [GOLD_2, SKY_9, WHITE_1, RED_1][x as usize % 4]);
            }
            water.draw(&mut f, 50, sky::BLUE, 1.5);
            // This row always contains a reflection. Farther down the image
            // the two wave crests can both fall entirely between mirror strips.
            f.row(51).to_vec()
        };
        let mut water = Sea::default();
        let still = sample(&water);
        water.touch(48, 51, 1.);
        water.step(0.35);
        assert_ne!(sample(&water), still);
        water.step(2.);
        assert_eq!(sample(&water), still);
    }
}
