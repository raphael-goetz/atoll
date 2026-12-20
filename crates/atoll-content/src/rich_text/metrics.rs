//! Offline metrics for the pinned, unmodified Java default font.
//! See `crates/atoll-content/data/README.md` for the measurement procedure.

#[cfg(all(test, not(target_arch = "wasm32")))]
mod measure;

// The stock ASCII sheet uses unscaled cells. Its advance includes the gap
// after the rightmost occupied column. U+0020 comes from the space provider.
const ASCII: [u8; 94] = {
    let mut columns: [u8; 94] = include!("../../data/ascii_columns.json");
    let mut i = 0;
    while i < columns.len() {
        columns[i] += 1;
        i += 1;
    }
    columns
};

// Each range starts at a three-byte big-endian scalar. The last byte gives
// occupied columns, with the top bit distinguishing the half-scale provider.
const UNICODE_RANGES: &[[u8; 4]] = {
    let (ranges, rest) = include_bytes!("../../data/unicode_columns.bin").as_chunks::<4>();
    assert!(rest.is_empty() && matches!(ranges.first(), Some([0, 0, 0, _])));
    ranges
};
const UNIHEX: u8 = 0x80;

/// Default Java font advance in pixels before applying bold styling.
/// Local resource packs, Unicode font settings and shaping can alter the fit.
pub fn advance(c: char) -> usize {
    advance_half_pixels(c, false) / 2
}

/// Default Java font advance in half-pixels. Accumulate before rounding to
/// preserve the half-pixel bold offset on glyphs from the Unihex provider.
pub fn advance_half_pixels(c: char, bold: bool) -> usize {
    let (advance, extra) = match c {
        ' ' => (4, 2),
        '\u{200c}' => (0, 2),
        '!'..='~' => (ASCII[c as usize - usize::from(b'!')], 2),
        _ => {
            let point = (c as u32).to_be_bytes();
            // The first range starts at zero, even when U+0000 is requested.
            let index = UNICODE_RANGES.partition_point(|record| record[..3] <= point[1..]);
            let columns = UNICODE_RANGES[index - 1][3];
            if columns & UNIHEX == 0 {
                (columns + 1, 2)
            } else {
                ((columns & !UNIHEX) / 2 + 1, 1)
            }
        }
    };
    usize::from(2 * advance + if bold { extra } else { 0 })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::rich_text::{Template, Values};

    #[test]
    fn ranges_cover_every_scalar_without_overlaps() {
        assert!(
            UNICODE_RANGES
                .windows(2)
                .all(|pair| pair[0][..3] < pair[1][..3])
        );
        assert!(
            UNICODE_RANGES
                .iter()
                .all(|range| (range[3] & !UNIHEX) <= 33)
        );
    }

    #[test]
    fn default_providers_and_bold_fractional_advances() {
        assert_eq!([' ', 'i', 'W', '@'].map(advance), [4, 2, 6, 7]);
        assert_eq!(['\'', '*', 't', '{'].map(advance), [2, 4, 4, 4]);
        assert_eq!(['ש', 'י', 'س', '가', '界'].map(advance), [6, 2, 4, 8, 9]);
        assert_eq!(advance('\u{200c}'), 0);
        assert_eq!(advance('\u{10ffff}'), 6);
        // Hebrew comes from the default non-Latin bitmap, CJK from Unihex.
        assert_eq!(advance_half_pixels('ש', true), 2 * advance('ש') + 2);
        assert_eq!(advance_half_pixels('界', true), 19);
        for (markup, width, pixels) in [
            ("<bold>界</bold>", 19, 10),
            ("W\n<bold>界界</bold>", 38, 19),
            ("<bold>界</bold>i<bold>界</bold>", 42, 21),
        ] {
            let (rendered, actual) = Template::parse(markup)
                .unwrap()
                .render_with_width(&Values::new())
                .unwrap();
            assert_eq!((actual, rendered.pixels), (width, pixels));
        }
    }
}
