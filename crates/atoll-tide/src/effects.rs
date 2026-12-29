//! Reusable effects for changing costumes, water lines and grounded sprites.

use crate::{Frame, GLOW, How, Ink, Rect, Sprite, bayer};

/// An identity swap except for the source ramp. Unequal ramps share endpoints.
/// A glowing source remains lit. A transparent destination hides both variants.
pub fn ramp_swap(from: &[Ink], to: &[Ink]) -> [Ink; 256] {
    let mut table = std::array::from_fn(|i| i as Ink);
    if to.is_empty() {
        return table;
    }
    let last = from.len().saturating_sub(1).max(1);
    for (i, &ink) in from.iter().enumerate() {
        let base = ink & !GLOW;
        if base == 0 {
            continue;
        }
        let dest = to[(i * (to.len() - 1) + last / 2) / last];
        table[base as usize] = dest;
        table[(base | GLOW) as usize] = if dest == 0 { 0 } else { dest | GLOW };
    }
    table
}

impl How<'_> {
    /// Further restrict this drawing to pixels above a waterline.
    pub fn above(mut self, line: i32) -> Self {
        let clip = self.clip.unwrap_or(Rect::new(0, 0, i32::MAX, i32::MAX));
        self.clip = Some(clip.intersect(Rect::new(0, 0, i32::MAX, line)));
        self
    }

    /// Further restrict this drawing to pixels at or below a waterline.
    pub fn below(mut self, line: i32) -> Self {
        let clip = self.clip.unwrap_or(Rect::new(0, 0, i32::MAX, i32::MAX));
        let line = line.max(0);
        self.clip = Some(clip.intersect(Rect::new(0, line, i32::MAX, i32::MAX - line)));
        self
    }
}

impl Frame {
    /// Draw only the portion strictly above the given row.
    pub fn draw_above(&mut self, s: &Sprite, x: i32, y: i32, line: i32) {
        self.draw_with(s, x, y, &How::default().above(line));
    }

    /// Draw only the portion on or below the given row.
    pub fn draw_below(&mut self, s: &Sprite, x: i32, y: i32, line: i32) {
        self.draw_with(s, x, y, &How::default().below(line));
    }

    /// Copy ink and light within this frame. The destination is the new top left.
    /// The callback takes the row relative to the original rectangle, and returns
    /// a horizontal shift in pixels. Overlaps work without allocating a temporary.
    pub fn copy_rows(&mut self, source: Rect, x: i32, y: i32, mut offset: impl FnMut(i32) -> i32) {
        let visible = source.intersect(self.bounds());
        if visible.w == 0 || visible.h == 0 {
            return;
        }
        let pitch = self.w() as usize;
        let dy = i64::from(y) - i64::from(source.y);
        for i in 0..visible.h {
            // Moving downwards must read the last row first.
            let sy = if dy > 0 {
                visible.bottom() - 1 - i
            } else {
                visible.y + i
            };
            let dest_y = i64::from(sy) + dy;
            if !(0..i64::from(self.h())).contains(&dest_y) {
                continue;
            }
            let dx = i64::from(x) + i64::from(offset(sy - source.y)) - i64::from(source.x);
            let start = i64::from(visible.x).max(-dx);
            let end = i64::from(visible.right()).min(i64::from(self.w()) - dx);
            if start >= end {
                continue;
            }
            let row = sy as usize * pitch;
            let src = row + start as usize..row + end as usize;
            let dest = dest_y as usize * pitch + (start + dx) as usize;
            self.ink.copy_within(src.clone(), dest);
            self.light.copy_within(src, dest);
        }
    }

    /// Ground a subject on a soft ellipse. Coverage is 0..=16 at its centre.
    /// The dither moves with the shadow, preserving the silhouette during a jump.
    pub fn shadow(&mut self, x: i32, y: i32, rx: i32, ry: i32, ink: Ink, seen: u8) {
        if rx < 0 || ry < 0 || seen == 0 {
            return;
        }
        let scale_x = 1.0 / (rx as f32 + 0.5);
        let scale_y = 1.0 / (ry as f32 + 0.5);
        for v in y.saturating_sub(ry).max(0)..=y.saturating_add(ry).min(self.h() - 1) {
            let dy = (v - y) as f32 * scale_y;
            for u in x.saturating_sub(rx).max(0)..=x.saturating_add(rx).min(self.w() - 1) {
                let dx = (u - x) as f32 * scale_x;
                let coverage =
                    ((1.0 - dx * dx - dy * dy) * 1.5).clamp(0.0, 1.0) * f32::from(seen.min(16));
                if f32::from(bayer(u - x, v - y)) + 0.5 < coverage {
                    self.set(u, v, ink);
                }
            }
        }
    }
}
