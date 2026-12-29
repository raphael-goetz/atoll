//! Integer rasterization into separate ink and light planes.

use crate::{GLOW, How, Ink, Rect, Sprite, bayer};

/// A reusable drawing surface. Rows start at the top and increase downwards.
#[derive(Clone, Debug)]
pub struct Frame {
    w: i32,
    h: i32,
    pub(crate) ink: Vec<Ink>,
    pub(crate) light: Vec<u8>,
    // Conservative set of light levels used since clear. A stale level costs
    // one extra lookup row when the mood changes, never a scan of the frame.
    pub(crate) levels: [bool; 256],
}
impl Frame {
    /// Create an unlit transparent canvas.
    pub fn new(w: i32, h: i32) -> Self {
        let (w, h) = (w.max(0), h.max(0));
        let size = w as usize * h as usize;
        let mut levels = [false; 256];
        levels[0] = true;
        Self {
            w,
            h,
            ink: vec![0; size],
            light: vec![0; size],
            levels,
        }
    }
    /// Number of columns.
    pub const fn w(&self) -> i32 {
        self.w
    }
    /// Number of rows.
    pub const fn h(&self) -> i32 {
        self.h
    }
    /// All drawable pixels.
    pub const fn bounds(&self) -> Rect {
        Rect::new(0, 0, self.w, self.h)
    }
    /// Paint the background and turn off all lights.
    pub fn clear(&mut self, ink: Ink) {
        self.ink.fill(ink);
        self.light.fill(0);
        self.levels.fill(false);
        self.levels[0] = true;
    }
    #[inline]
    fn index(&self, x: i32, y: i32) -> Option<usize> {
        if (x as u32) < self.w as u32 && (y as u32) < self.h as u32 {
            Some(y as usize * self.w as usize + x as usize)
        } else {
            None
        }
    }
    /// Read ink, with zero outside the frame.
    #[inline]
    pub fn get(&self, x: i32, y: i32) -> Ink {
        self.index(x, y).map_or(0, |i| self.ink[i])
    }
    /// Replace one pixel, including its glow flag.
    #[inline]
    pub fn set(&mut self, x: i32, y: i32, ink: Ink) {
        if let Some(i) = self.index(x, y) {
            self.ink[i] = ink;
        }
    }
    /// Borrow a row of ink. Offscreen rows are empty.
    #[inline]
    pub fn row(&mut self, y: i32) -> &mut [Ink] {
        if !(0..self.h).contains(&y) {
            return &mut [];
        }
        let start = y as usize * self.w as usize;
        &mut self.ink[start..start + self.w as usize]
    }
    /// Fill a rectangle measured from its top left.
    pub fn rect(&mut self, x: i32, y: i32, w: i32, h: i32, ink: Ink) {
        let area = Rect::new(x, y, w, h).intersect(self.bounds());
        if area.w == 0 {
            return;
        }
        for y in area.y..area.bottom() {
            self.row(y)[area.x as usize..area.right() as usize].fill(ink);
        }
    }
    /// Draw a line including both endpoints. Walk only visible major-axis pixels.
    pub fn line(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, ink: Ink) {
        let steep = y1.abs_diff(y0) > x1.abs_diff(x0);
        let (mut a, mut b, mut c, mut d, limit) = if steep {
            (y0, x0, y1, x1, self.h)
        } else {
            (x0, y0, x1, y1, self.w)
        };
        if a > c {
            std::mem::swap(&mut a, &mut c);
            std::mem::swap(&mut b, &mut d);
        }
        let length = u64::from(a.abs_diff(c)).max(1);
        let rise = u64::from(d.abs_diff(b));
        let sign = if b <= d { 1 } else { -1 };
        for p in a.max(0)..=c.min(limit - 1) {
            let offset = (u64::from(p.abs_diff(a)) * rise + length / 2) / length;
            let q = (i64::from(b) + sign * offset as i64) as i32;
            if steep {
                self.set(q, p, ink);
            } else {
                self.set(p, q, ink);
            }
        }
    }
    /// Solid circle including the centre and cardinal endpoints.
    pub fn disc(&mut self, x: i32, y: i32, r: i32, ink: Ink) {
        if r < 0 {
            return;
        }
        for row in y.saturating_sub(r).max(0)..=y.saturating_add(r).min(self.h - 1) {
            let dy = i64::from(row) - i64::from(y);
            let half = (i64::from(r) * i64::from(r) - dy * dy).isqrt() as i32;
            let left = x.saturating_sub(half).max(0);
            let right = x.saturating_add(half).min(self.w - 1);
            if left <= right {
                self.row(row)[left as usize..=right as usize].fill(ink);
            }
        }
    }
    /// Draw painted pixels at their original colours, placing the anchor at x,y.
    pub fn draw(&mut self, s: &Sprite, x: i32, y: i32) {
        self.draw_with(s, x, y, &How::default());
    }
    /// Draw with optional reflection, colour replacement, coverage and clipping.
    pub fn draw_with(&mut self, s: &Sprite, x: i32, y: i32, how: &How<'_>) {
        if how.seen == 0 || s.w() <= 0 || s.h() <= 0 {
            return;
        }
        let (ax, ay) = s.anchor();
        let left = x.saturating_sub(if how.flip {
            s.w().saturating_sub(1).saturating_sub(ax)
        } else {
            ax
        });
        let top = y.saturating_sub(ay);
        let mut area = Rect::new(left, top, s.w(), s.h()).intersect(self.bounds());
        if let Some(clip) = how.clip {
            area = area.intersect(clip);
        }
        if area.w == 0 || area.h == 0 {
            return;
        }
        let pixels = s.pixels();
        let plain = !how.flip && how.seen >= 16 && how.solid.is_none() && how.swap.is_none();
        let skip = (area.x - left) as usize;
        for row in area.y..area.bottom() {
            let start = (row - top) as usize * s.w() as usize;
            let src = &pixels[start..start + s.w() as usize];
            let dst = &mut self.row(row)[area.x as usize..area.right() as usize];
            // Most pixels come from unmodified background layers. Give the
            // compiler a contiguous loop without a per-pixel transform.
            if plain {
                for (pixel, &ink) in dst.iter_mut().zip(&src[skip..]) {
                    if ink & !GLOW != 0 {
                        *pixel = ink;
                    }
                }
                continue;
            }
            for (i, pixel) in dst.iter_mut().enumerate() {
                let u = area.x - left + i as i32;
                let sx = if how.flip { s.w() - 1 - u } else { u };
                let ink = src[sx as usize];
                if ink & !GLOW == 0 || (how.seen < 16 && bayer(sx, row - top) >= how.seen) {
                    continue;
                }
                let color = how
                    .solid
                    .unwrap_or_else(|| how.swap.map_or(ink, |map| map[ink as usize]));
                if color & !GLOW != 0 {
                    *pixel = color;
                }
            }
        }
    }
    /// Add to the light plane, saturating at full illumination.
    #[inline]
    pub fn light(&mut self, x: i32, y: i32, add: u8) {
        if let Some(i) = self.index(x, y) {
            let level = self.light[i].saturating_add(add);
            self.light[i] = level;
            self.levels[usize::from(level)] = true;
        }
    }
    /// Read illumination. Outside the canvas is dark.
    pub fn light_at(&self, x: i32, y: i32) -> u8 {
        self.index(x, y).map_or(0, |i| self.light[i])
    }
    /// Cast a round pool of light.
    pub fn lamp(&mut self, x: i32, y: i32, r: i32, strength: u8) {
        if r == 0 {
            self.light(x, y, strength);
            return;
        }
        self.cast(x, y, r, strength, |_, _| 1.0);
    }
    /// Cast a cone, clockwise from the right, with a half-angle in radians.
    #[allow(clippy::too_many_arguments)]
    pub fn beam(&mut self, x: i32, y: i32, angle: f32, spread: f32, length: i32, strength: u8) {
        let (sin, cos) = angle.sin_cos();
        let slope = spread.abs().min(1.569).tan();
        self.cast(x, y, length, strength, |dx, dy| {
            let forward = dx * cos + dy * sin;
            if forward < 0.0 {
                return 0.0;
            }
            let edge = (dx * sin - dy * cos).abs();
            let width = forward * slope + 0.5;
            let feather = (width * 0.25).max(0.5);
            ((width - edge) / feather).clamp(0.0, 1.0)
        });
    }
    fn cast(&mut self, x: i32, y: i32, r: i32, strength: u8, shape: impl Fn(f32, f32) -> f32) {
        if r <= 0 || strength == 0 {
            return;
        }
        let radius_sq = r as f32 * r as f32;
        let inv = 1.0 / radius_sq;
        for row in y.saturating_sub(r).max(0)..=y.saturating_add(r).min(self.h - 1) {
            let dy = (row - y) as f32;
            let extent = (radius_sq - dy * dy).max(0.).sqrt() as i32;
            for col in x.saturating_sub(extent).max(0)..=x.saturating_add(extent).min(self.w - 1) {
                let dx = (col - x) as f32;
                let fall = 1.0 - (dx * dx + dy * dy) * inv;
                let amount = fall * fall * shape(dx, dy);
                if amount <= 0.0 {
                    continue;
                }
                // Dither relative to the source, so a moving lantern carries
                // its halo. Quantize before scaling to retain dim lights.
                let threshold = (15.5 - f32::from(bayer(col - x, row - y))) / 16.;
                let step = (amount * 16. + threshold) as u16;
                let add = ((step * u16::from(strength) + 8) / 16) as u8;
                if add != 0 {
                    self.light(col, row, add);
                }
            }
        }
    }
}

impl Frame {
    /// Fill the canvas with an evenly spaced ramp, dithered between stops.
    pub fn gradient(&mut self, ramp: &[Ink]) {
        if ramp.is_empty() {
            return;
        }
        for y in 0..self.h {
            let at = y as usize * (ramp.len() - 1) * 16 / (self.h - 1).max(1) as usize;
            let index = at / 16;
            let first = ramp[index];
            let next = ramp[(index + 1).min(ramp.len() - 1)];
            for (x, pixel) in self.row(y).iter_mut().enumerate() {
                *pixel = if usize::from(bayer(x as i32, y)) < at % 16 {
                    next
                } else {
                    first
                };
            }
        }
    }
}
