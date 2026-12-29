//! Hand-lettered bitmap type for small signs, counters and labels.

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
    /// Painted width including spaces, without a final tracking pixel.
    pub fn width(self, text: &str) -> i32 {
        text.chars()
            .map(|ch| glyph(ch).0 + 1)
            .sum::<i32>()
            .saturating_sub(1)
            .max(0)
            * (self.height() / 5)
    }
}
impl Frame {
    /// Letter a line from its upper-left corner and return its unclipped width.
    pub fn text(&mut self, font: Font, x: i32, y: i32, text: &str, ink: Ink) -> i32 {
        let scale = font.height() / 5;
        let mut pen = x;
        for ch in text.chars() {
            let (width, rows) = glyph(ch);
            for (v, bits) in rows.iter().enumerate() {
                for u in 0..width {
                    if bits & (1 << (width - 1 - u)) != 0 {
                        self.rect(
                            pen.saturating_add(u * scale),
                            y.saturating_add(v as i32 * scale),
                            scale,
                            scale,
                            ink,
                        );
                    }
                }
            }
            pen = pen.saturating_add((width + 1) * scale);
        }
        font.width(text)
    }
}

// Rows read from top to bottom, most significant pixel on the left.
fn glyph(ch: char) -> (i32, [u8; 5]) {
    let rows = match ch {
        'A' => [2, 5, 7, 5, 5],
        'B' => [6, 5, 6, 5, 6],
        'C' => [3, 4, 4, 4, 3],
        'D' => [6, 5, 5, 5, 6],
        'E' => [7, 4, 6, 4, 7],
        'F' => [7, 4, 6, 4, 4],
        'G' => [3, 4, 5, 5, 3],
        'H' => [5, 5, 7, 5, 5],
        'I' => [7, 2, 2, 2, 7],
        'J' => [7, 1, 1, 5, 2],
        'K' => [5, 5, 6, 5, 5],
        'L' => [4, 4, 4, 4, 7],
        'M' => return (5, [17, 27, 21, 17, 17]),
        'N' => return (4, [9, 13, 11, 9, 9]),
        'O' => [2, 5, 5, 5, 2],
        'P' => [6, 5, 6, 4, 4],
        'Q' => return (4, [6, 9, 9, 10, 5]),
        'R' => [6, 5, 6, 5, 5],
        'S' => [3, 4, 2, 1, 6],
        'T' => [7, 2, 2, 2, 2],
        'U' => [5, 5, 5, 5, 7],
        'V' => [5, 5, 5, 5, 2],
        'W' => return (5, [17, 17, 21, 27, 17]),
        'X' => [5, 5, 2, 5, 5],
        'Y' => [5, 5, 2, 2, 2],
        'Z' => [7, 1, 2, 4, 7],
        'a' => [0, 6, 3, 5, 7],
        'b' => [4, 4, 6, 5, 6],
        'c' => [0, 3, 4, 4, 3],
        'd' => [1, 1, 3, 5, 3],
        'e' => [0, 2, 5, 6, 3],
        'f' => [1, 2, 7, 2, 2],
        'g' => [0, 3, 5, 3, 6],
        'h' => [4, 4, 6, 5, 5],
        'i' => return (1, [1, 0, 1, 1, 1]),
        'j' => return (2, [1, 0, 1, 1, 2]),
        'k' => [4, 5, 6, 5, 5],
        'l' => return (2, [2, 2, 2, 2, 1]),
        'm' => return (5, [0, 26, 21, 21, 21]),
        'n' => [0, 6, 5, 5, 5],
        'o' => [0, 2, 5, 5, 2],
        'p' => [0, 6, 5, 6, 4],
        'q' => [0, 3, 5, 3, 1],
        'r' => [0, 5, 6, 4, 4],
        's' => [0, 3, 6, 1, 6],
        't' => [2, 7, 2, 2, 1],
        'u' => [0, 5, 5, 5, 3],
        'v' => [0, 5, 5, 5, 2],
        'w' => return (5, [0, 17, 21, 21, 10]),
        'x' => [0, 5, 2, 2, 5],
        'y' => [0, 5, 5, 3, 6],
        'z' => [0, 7, 1, 2, 7],
        '0' => [7, 5, 5, 5, 7],
        '1' => [2, 6, 2, 2, 7],
        '2' => [6, 1, 2, 4, 7],
        '3' => [6, 1, 2, 1, 6],
        '4' => [5, 5, 7, 1, 1],
        '5' => [7, 4, 6, 1, 6],
        '6' => [3, 4, 7, 5, 7],
        '7' => [7, 1, 2, 2, 2],
        '8' => [7, 5, 7, 5, 7],
        '9' => [7, 5, 7, 1, 6],
        ' ' => return (2, [0; 5]),
        '.' => return (1, [0, 0, 0, 0, 1]),
        ',' => return (2, [0, 0, 0, 1, 2]),
        ':' => return (1, [0, 1, 0, 1, 0]),
        ';' => return (2, [0, 1, 0, 1, 2]),
        '!' => return (1, [1, 1, 1, 0, 1]),
        '?' => [6, 1, 2, 0, 2],
        '-' => [0, 0, 7, 0, 0],
        '_' => [0, 0, 0, 0, 7],
        '+' => [0, 2, 7, 2, 0],
        '=' => [0, 7, 0, 7, 0],
        '/' => [1, 1, 2, 4, 4],
        '\\' => [4, 4, 2, 1, 1],
        '|' => return (1, [1; 5]),
        '(' => return (2, [1, 2, 2, 2, 1]),
        ')' => return (2, [2, 1, 1, 1, 2]),
        '[' => return (2, [3, 2, 2, 2, 3]),
        ']' => return (2, [3, 1, 1, 1, 3]),
        '<' => [1, 2, 4, 2, 1],
        '>' => [4, 2, 1, 2, 4],
        '"' => [5, 5, 0, 0, 0],
        '\'' | '’' => return (1, [1, 1, 0, 0, 0]),
        '*' => [0, 5, 2, 5, 0],
        '#' => return (5, [10, 31, 10, 31, 10]),
        '%' => return (5, [17, 2, 4, 8, 17]),
        '&' => return (4, [4, 10, 4, 11, 5]),
        '@' => return (5, [14, 17, 23, 20, 15]),
        '$' => [2, 7, 6, 3, 2],
        '^' => [2, 5, 0, 0, 0],
        '~' => return (4, [0, 0, 5, 10, 0]),
        _ => [7, 5, 2, 0, 2],
    };
    (3, rows)
}
