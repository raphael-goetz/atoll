//! Island buildings made from small text maps. The map is written top down,
//! but built from the ground up. All coordinates refer to whole canvas pixels.

mod effects;
mod portal;
pub use effects::{break_block, place, shadow};

use crate::art::blocks::{CLOSE, FAR, MIDDLE};
use atoll_tide::{Frame, GLOW, How, Ink, Sprite, Strip, ink::*};

/// Tile codes in the order of the three hand-drawn strips.
pub const CODES: &str = "gdscmbwuvrRUpl_fhDEontLMV*CBkSGqPWyxaKi";

/// Appearance and construction progress of a block map.
#[derive(Clone, Copy, Debug)]
pub struct Look {
    /// Animation time in seconds.
    pub time: f32,
    /// Number of occupied cells to reveal, bottom row first, from the left.
    pub shown: usize,
    /// Turn on windows, lanterns and torches.
    pub lit: bool,
    /// Optional replacement colours for the whole map.
    pub swap: Option<&'static [Ink; 256]>,
}
impl Default for Look {
    fn default() -> Self {
        Self {
            time: 0.0,
            shown: usize::MAX,
            lit: true,
            swap: None,
        }
    }
}

fn strip(size: i32) -> Option<&'static Strip> {
    match size {
        16 => Some(&CLOSE),
        8 => Some(&MIDDLE),
        4 => Some(&FAR),
        _ => None,
    }
}

const INDEX: [u8; 256] = {
    let mut table = [u8::MAX; 256];
    let mut i = 0;
    while i < CODES.len() {
        table[CODES.as_bytes()[i] as usize] = i as u8;
        i += 1;
    }
    table
};

/// Get a single tile with its usual bottom-centre anchor. Air, unknown codes
/// and unsupported sizes return None. The three sizes are 16, 8 and 4.
pub fn tile(which: char, size: i32) -> Option<&'static Sprite> {
    let id = INDEX[usize::from(u8::try_from(which).ok()?)];
    if id == u8::MAX {
        return None;
    }
    Some(strip(size)?.at(usize::from(id)))
}

// Slots 39..47 hold two variations of each terrain material, 47..53 the
// remaining portal and waterfall phases, and 53..56 extinguished fixtures.
fn picture(code: u8, col: usize, row: usize, look: &Look) -> usize {
    let variant = match code {
        b'g' => Some(39),
        b's' => Some(41),
        b'p' => Some(43),
        b'L' => Some(45),
        _ => None,
    };
    if let Some(first) = variant {
        // Stagger the grain along both axes. Unequal cycles avoid regular
        // diagonals, and neighbouring cells never use the same drawing.
        // The indices travel with the map as an island moves.
        const ACROSS: [usize; 19] = [0, 1, 2, 1, 0, 2, 0, 1, 2, 0, 2, 1, 0, 1, 2, 1, 2, 0, 1];
        const UP: [usize; 13] = [0, 2, 1, 2, 0, 1, 2, 0, 2, 0, 1, 0, 2];
        let variant = (ACROSS[col % ACROSS.len()] + UP[row % UP.len()]) % 3;
        if variant != 0 {
            return first + variant - 1;
        }
    }
    if !look.lit {
        match code {
            b'o' => return 53,
            b'n' => return 54,
            b't' => return 55,
            _ => {}
        }
    }
    if matches!(code, b'W' | b'P') {
        let (start, rate, offset) = if code == b'P' {
            // The crest crosses a tile boundary on the same tick on both
            // sides. Independent phases break the continuous portal field.
            (47, 6., 0)
        } else {
            (50, 9., col)
        };
        let phase = ((look.time * rate).floor().rem_euclid(4.) as usize + offset) % 4;
        if phase > 0 {
            return start + phase - 1;
        }
    }
    usize::from(INDEX[code as usize])
}

fn solid(code: u8) -> bool {
    matches!(
        code,
        b'g' | b'd'
            | b's'
            | b'c'
            | b'm'
            | b'b'
            | b'w'
            | b'u'
            | b'v'
            | b'r'
            | b'p'
            | b'l'
            | b'D'
            | b'E'
            | b'o'
            | b'L'
            | b'M'
            | b'k'
            | b'S'
            | b'q'
            | b'y'
            | b'i'
    )
}
fn leaf(code: u8) -> bool {
    matches!(code, b'L' | b'M')
}
fn prefix(row: &[u8], count: usize) -> &[u8] {
    if count >= row.len() {
        return row;
    }
    let mut left = count;
    for (i, &c) in row.iter().enumerate() {
        if INDEX[c as usize] == u8::MAX {
            continue;
        }
        if left == 0 {
            return &row[..i];
        }
        left -= 1;
    }
    row
}

#[derive(Clone, Copy)]
struct Cell {
    code: u8,
    x: i32,
    y: i32,
    col: usize,
    row: usize,
    above: u8,
    below: u8,
    left: u8,
    right: u8,
}
fn visit(rows: &[&str], x: i32, y: i32, size: i32, shown: usize, mut paint: impl FnMut(Cell)) {
    let mut left = shown;
    for (row, line) in rows.iter().rev().enumerate() {
        if left == 0 {
            break;
        }
        let top = y.saturating_sub((row as i32 + 1).saturating_mul(size));
        let cells = prefix(line.as_bytes(), left);
        let above = rows
            .len()
            .checked_sub(row + 2)
            .map_or(&[][..], |index| rows[index].as_bytes());
        let above = if shown == usize::MAX {
            above
        } else {
            let used = cells
                .iter()
                .filter(|&&c| INDEX[c as usize] != u8::MAX)
                .count();
            prefix(above, left.saturating_sub(used))
        };
        // The entire lower row has already been placed.
        let below = rows
            .get(rows.len() - row)
            .map_or(&[][..], |line| line.as_bytes());
        for (col, &code) in cells.iter().enumerate() {
            if INDEX[code as usize] == u8::MAX {
                continue;
            }
            left -= 1;
            let x = x.saturating_add((col as i32).saturating_mul(size));
            paint(Cell {
                code,
                x,
                y: top,
                col,
                row,
                above: above.get(col).copied().unwrap_or_default(),
                below: below.get(col).copied().unwrap_or_default(),
                left: cells.get(col.wrapping_sub(1)).copied().unwrap_or_default(),
                right: cells.get(col + 1).copied().unwrap_or_default(),
            });
        }
    }
}

/// Build from the bottom up. The left edge is x, and y is the first pixel
/// below the last row. Spaces and unknown codes leave the picture untouched.
pub fn build(frame: &mut Frame, rows: &[&str], x: i32, y: i32, size: i32, look: &Look) {
    let Some(tiles) = strip(size) else {
        return;
    };
    let how = How {
        swap: look.swap,
        ..How::default()
    };
    visit(rows, x, y, size, look.shown, |mut cell| {
        let Cell { x, y, col, row, .. } = cell;
        if x > -size && x < frame.w() && y > -size && y < frame.h() {
            if cell.code == b'g' && solid(cell.above) {
                cell.code = b'd';
            }
            let sprite = tiles.at(picture(cell.code, col, row, look));
            frame.draw_with(sprite, x + size / 2, y + size - 1, &how);
            edges(frame, cell, size, look);
        }
        // The corner identifying a portal can lie outside the visible crop.
        if cell.code == b'P' {
            portal::current(frame, rows, cell, size, look);
        }
    });
}

fn edges(frame: &mut Frame, cell: Cell, size: i32, look: &Look) {
    let Cell {
        code,
        x,
        y,
        above,
        below,
        left,
        right,
        ..
    } = cell;
    let mut paint = |u, v, w, h, ink: Ink| {
        let ink = look.swap.map_or(ink, |map| map[ink as usize]);
        if ink & !GLOW != 0 {
            frame.rect(x + u, y + v, w, h, ink);
        }
    };
    match code {
        b'L' | b'M' => {
            paint(0, 0, size - 1, 1, if leaf(above) { LEAF_3 } else { LEAF_7 });
            if leaf(left) {
                paint(0, 1, 1, size - 2, LEAF_3);
            }
            if !leaf(right) {
                paint(size - 1, 1, 1, size - 1, LEAF_1);
            }
            if leaf(below) {
                paint(1, size - 1, size - 2, 1, LEAF_3);
            }
        }
        b'f' if right != b'f' && !solid(right) => {
            let post = (size / 4).max(1);
            paint(size - post, 1, post, size - 1, WOOD_2);
            paint(size - post, 1, post, (size / 8).max(1), WOOD_5);
            paint(size - 1, 2, 1, size - 2, WOOD_1);
        }
        b'P' => {
            if above != code {
                paint(0, 0, size, 1, SKY_10 | GLOW);
            }
            if left != code {
                paint(0, 0, 1, size, SKY_10 | GLOW);
            }
            if right != code {
                paint(size - 1, 0, 1, size, SKY_9 | GLOW);
            }
            if below != code {
                paint(0, size - 1, size, 1, SKY_9 | GLOW);
            }
        }
        b'W' => waterfall(cell, size, look.time, paint),
        b'd' | b's' | b'c' | b'b' | b'w' | b'p' | b'u' | b'v' | b'l' | b'S'
            if matches!(above, b'r' | b'_' | b'L' | b'M' | b'g') =>
        {
            let shade = match code {
                b'd' | b'p' | b'l' => WOOD_1,
                b'w' => VIOLET_11,
                b'S' => WOOD_3,
                _ => VIOLET_2,
            };
            paint(0, 0, size, (size / 8).max(1), shade);
        }
        _ => {}
    }
}

fn waterfall(cell: Cell, size: i32, time: f32, mut paint: impl FnMut(i32, i32, i32, i32, Ink)) {
    // Measure the two currents from the map's bottom. A highlight exiting
    // one tile continues into the next, even when the map is scrolled.
    let phase = (cell.col % 5) as f32 * 0.37;
    for (x, speed, offset, length) in [
        (size / 4, 2.25, 0., size / 2),
        (size * 3 / 4, 3.0, 0.75, size / 3),
    ] {
        let period = 3 * size;
        let tick = ((time * speed + phase + offset).rem_euclid(3.) * size as f32) as i32;
        let head = (tick + (1 + (cell.row % 3) as i32) * size) % period;
        let start = (head + 1 - length).max(0);
        let end = (head + 1).min(size);
        if start < end {
            paint(x, start, 1, end - start, SKY_10);
            if size == 16 && head < size {
                paint(x - 1, head, 1, 1, SKY_10);
            }
        }
    }
    if cell.above != b'W' {
        paint(0, 0, size, 1, SKY_10);
        if size >= 8 {
            paint(0, 1, size / 3, 1, SKY_9);
            paint(size / 2, 1, size / 4, 1, SKY_10);
        }
    }
    if cell.below != b'W' {
        let tick = ((time * 9. + phase).floor() as i32).rem_euclid(4);
        let step = (size / 4).max(1);
        paint(0, size - 1, size, 1, SKY_9);
        for i in 0..4 {
            let rise = [1, 2, 1, 0][((tick + i) % 4) as usize];
            paint(i * step, size - 1 - rise, step, 1, SKY_10);
        }
    }
}

/// Add the light of a completed, lit map. Call after painting the surroundings.
pub fn cast(frame: &mut Frame, rows: &[&str], x: i32, y: i32, size: i32) {
    cast_with(frame, rows, x, y, size, &Look::default());
}

/// Cast only the lights in the visible part of a building.
pub fn cast_with(frame: &mut Frame, rows: &[&str], x: i32, y: i32, size: i32, look: &Look) {
    if strip(size).is_none() {
        return;
    }
    visit(rows, x, y, size, look.shown, |cell| {
        let (radius, strength, dy) = match cell.code {
            b'n' if look.lit => (size * 2, 226, size * 9 / 16),
            b't' if look.lit => (size * 2, 210, size / 4),
            b'o' if look.lit => (size * 3 / 2, 147, size / 2),
            b'P' => (size * 3 / 2, 88, size / 2),
            b'x' => (size, 103, size / 2),
            _ => return,
        };
        frame.lamp(
            cell.x.saturating_add(size / 2),
            cell.y.saturating_add(dy),
            radius,
            strength,
        );
    });
}

#[cfg(test)]
mod tests;
