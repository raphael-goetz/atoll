//! Anchored sprites and equally timed animation frames.

use crate::Ink;
use std::sync::OnceLock;

/// A half-open rectangle in pixels. Nonpositive sizes are empty.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    /// Left edge.
    pub x: i32,
    /// Top edge.
    pub y: i32,
    /// Width.
    pub w: i32,
    /// Height.
    pub h: i32,
}
impl Rect {
    /// From the top-left corner and dimensions.
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }
    /// First column beyond this rectangle.
    pub fn right(self) -> i32 {
        self.x.saturating_add(self.w.max(0))
    }
    /// First row below this rectangle.
    pub fn bottom(self) -> i32 {
        self.y.saturating_add(self.h.max(0))
    }
    /// Pixels shared by the two rectangles.
    pub fn intersect(self, other: Self) -> Self {
        let x = self.x.max(other.x);
        let y = self.y.max(other.y);
        Self::new(
            x,
            y,
            self.right().min(other.right()).saturating_sub(x).max(0),
            self.bottom().min(other.bottom()).saturating_sub(y).max(0),
        )
    }
    /// Test a pixel against both half-open edges.
    pub fn contains(self, x: i32, y: i32) -> bool {
        x >= self.x && x < self.right() && y >= self.y && y < self.bottom()
    }
}

/// Drawing options. Transparent source pixels always leave the destination alone.
#[derive(Clone, Copy, Debug)]
pub struct How<'a> {
    /// Mirror horizontally around the anchor.
    pub flip: bool,
    /// Replace painted pixels by their entry in this table (includes glow bit).
    pub swap: Option<&'a [Ink; 256]>,
    /// Paint the silhouette in a single ink. Takes precedence over swap.
    pub solid: Option<Ink>,
    /// Ordered coverage from zero (invisible) through sixteen (solid).
    pub seen: u8,
    /// Additional clip in destination coordinates.
    pub clip: Option<Rect>,
}
impl Default for How<'_> {
    fn default() -> Self {
        Self {
            flip: false,
            swap: None,
            solid: None,
            seen: 16,
            clip: None,
        }
    }
}

/// A rectangular piece of art. Packed ink is expanded once, on first use.
#[derive(Debug)]
pub struct Sprite {
    w: i32,
    h: i32,
    ax: i32,
    ay: i32,
    packed: &'static [u8],
    pixels: OnceLock<Box<[Ink]>>,
}
impl Sprite {
    /// Define a sprite in static storage using the voyage packer's byte stream.
    pub const fn packed(w: i32, h: i32, ax: i32, ay: i32, bytes: &'static [u8]) -> Self {
        Self {
            w,
            h,
            ax,
            ay,
            packed: bytes,
            pixels: OnceLock::new(),
        }
    }
    /// Make a sprite from row-major ink, anchored on the middle of its last row.
    pub fn new(w: i32, h: i32, mut pixels: Vec<Ink>) -> Self {
        let (w, h) = (w.max(0), h.max(0));
        pixels.resize((w as usize).saturating_mul(h as usize), 0);
        Self {
            w,
            h,
            ax: w / 2,
            ay: (h - 1).max(0),
            packed: &[],
            pixels: OnceLock::from(pixels.into_boxed_slice()),
        }
    }
    /// Change the origin relative to the top left.
    pub fn with_anchor(mut self, x: i32, y: i32) -> Self {
        self.ax = x;
        self.ay = y;
        self
    }
    /// Origin relative to the top left.
    pub const fn anchor(&self) -> (i32, i32) {
        (self.ax, self.ay)
    }
    /// Width of one image.
    pub const fn w(&self) -> i32 {
        self.w
    }
    /// Height of one image.
    pub const fn h(&self) -> i32 {
        self.h
    }
    /// Top-left based, row-major ink.
    pub fn pixels(&self) -> &[Ink] {
        self.pixels.get_or_init(|| {
            unpack(
                self.packed,
                (self.w.max(0) as usize).saturating_mul(self.h.max(0) as usize),
            )
        })
    }
    /// Sample relative to the top left. Outside reads as transparent.
    #[inline]
    pub fn get(&self, x: i32, y: i32) -> Ink {
        if (0..self.w).contains(&x) && (0..self.h).contains(&y) {
            self.pixels()[y as usize * self.w as usize + x as usize]
        } else {
            0
        }
    }
    /// Copy the intersecting part and give it a fresh bottom-centre anchor.
    pub fn part(&self, r: Rect) -> Self {
        let r = r.intersect(Rect::new(0, 0, self.w, self.h));
        let mut pixels = Vec::with_capacity(r.w as usize * r.h as usize);
        for y in r.y..r.bottom() {
            let at = y as usize * self.w as usize + r.x as usize;
            if r.w > 0 {
                pixels.extend_from_slice(&self.pixels()[at..at + r.w as usize]);
            }
        }
        Self::new(r.w, r.h, pixels)
    }
}

/// A row of pictures. Each picture is decoded separately on first use.
#[derive(Debug)]
pub struct Strip(&'static [Sprite]);
impl Strip {
    /// Bind an animation to static frames.
    pub const fn new(frames: &'static [Sprite]) -> Self {
        Self(frames)
    }
    /// Number of pictures in the strip.
    pub const fn len(&self) -> usize {
        self.0.len()
    }
    /// Whether this strip contains no frames.
    pub const fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    /// A frame by number, wrapping at the end.
    pub fn at(&self, i: usize) -> &'static Sprite {
        static EMPTY: Sprite = Sprite::packed(0, 0, 0, 0, &[]);
        if self.is_empty() {
            &EMPTY
        } else {
            &self.0[i % self.len()]
        }
    }
    /// A frame for elapsed seconds and a rate in frames per second.
    pub fn looped(&self, time: f32, per_second: f32) -> &'static Sprite {
        self.at((time * per_second)
            .floor()
            .rem_euclid(self.len().max(1) as f32) as usize)
    }
}

// 0xxxxxxx: literal block of 1..128 inks. 10xxxxxx: run of 3..66.
// 11xxxxxx: copy 3..66 earlier inks at the following little-endian distance.
fn unpack(mut bytes: &[u8], size: usize) -> Box<[Ink]> {
    let mut data = Vec::with_capacity(size);
    while let Some((&tag, rest)) = bytes.split_first() {
        bytes = rest;
        let n = if tag < 128 {
            tag as usize + 1
        } else {
            usize::from(tag & 63) + 3
        };
        if n > size - data.len() {
            break;
        }
        match tag {
            0..=127 => {
                let Some((inks, tail)) = bytes.split_at_checked(n) else {
                    break;
                };
                data.extend_from_slice(inks);
                bytes = tail;
            }
            128..=191 => {
                let Some((&ink, tail)) = bytes.split_first() else {
                    break;
                };
                data.resize(data.len() + n, ink);
                bytes = tail;
            }
            _ => {
                let [lo, hi, tail @ ..] = bytes else { break };
                let distance = usize::from(u16::from_le_bytes([*lo, *hi]));
                if distance == 0 || distance > data.len() {
                    break;
                }
                for _ in 0..n {
                    data.push(data[data.len() - distance]);
                }
                bytes = tail;
            }
        }
    }
    data.resize(size, 0);
    data.into_boxed_slice()
}
