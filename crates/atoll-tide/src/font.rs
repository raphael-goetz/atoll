//! Hand-lettered bitmap type for small signs, counters and labels.

mod big;
mod small;

use crate::{Frame, Ink};

/// Two sizes of pixel lettering.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Font {
    /// Five pixels high.
    Small,
    /// Ten pixels high.
    Big,
}
impl Font {
    /// Height in pixels.
    pub const fn height(self) -> i32 {
        match self {
            Self::Small => 5,
            Self::Big => 10,
        }
    }

    /// Width of one character without tracking.
    pub fn char_width(self, ch: char) -> i32 {
        match self {
            Self::Small => small::glyph(ch).0,
            Self::Big => big::glyph(ch).0,
        }
    }

    /// Painted width including spaces, without a final tracking pixel.
    pub fn width(self, text: &str) -> i32 {
        text.chars()
            .fold(-1i32, |w, ch| w.saturating_add(1 + self.char_width(ch)))
            .max(0)
    }
}
impl Frame {
    /// Letter a line from its upper-left corner and return its unclipped width.
    pub fn text(&mut self, font: Font, x: i32, y: i32, text: &str, ink: Ink) -> i32 {
        let mut advance = 0i32;
        for ch in text.chars() {
            let (w, rows) = match font {
                Font::Small => {
                    let (w, small) = small::glyph(ch);
                    let mut rows = [0; 10];
                    rows[..5].copy_from_slice(&small.map(u16::from));
                    (w, rows)
                }
                Font::Big => big::glyph(ch),
            };
            let pen = x.saturating_add(advance);
            for (v, &bits) in rows[..font.height() as usize].iter().enumerate() {
                let row = y.saturating_add(v as i32);
                for u in 0..w {
                    if bits & (1 << (w - 1 - u)) != 0 {
                        self.set(pen.saturating_add(u), row, ink);
                    }
                }
            }
            advance = advance.saturating_add(w + 1);
        }
        (advance - 1).max(0)
    }
}
