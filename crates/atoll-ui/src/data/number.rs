//! English numeric presentation. Keep the underlying measurements for sorting,
//! geometry and numeric ARIA attributes.

use std::fmt::Display;

/// Group a count or decimal in threes, preserving its sign and precision.
/// Pass `format_args!("{value:.1}")` to specify a number of decimal places.
/// Compound labels such as "2 / 4" and version strings pass through unchanged.
pub fn format_number(value: impl Display) -> String {
    with_separator(value, ",")
}

/// Label a count, using the singular form only for one.
pub fn format_quantity(count: usize, singular: &str, plural: &str) -> String {
    let noun = if count == 1 { singular } else { plural };
    format!("{} {noun}", format_number(count))
}

// AnimatedCounter also accepts an explicit separator for existing callers.
pub(super) fn with_separator(value: impl Display, separator: &str) -> String {
    let text = value.to_string();
    let unsigned = text.strip_prefix(['-', '+', '−']).unwrap_or(&text);
    let (whole, fraction) = unsigned.split_once('.').unwrap_or((unsigned, ""));
    if whole.len() < 4 || whole.starts_with('0') || !fraction.bytes().all(|b| b.is_ascii_digit()) {
        return text;
    }

    // Older display strings may already use spaces between groups. Require
    // complete triplets so dates, codes and other labels stay intact.
    let mut groups = whole.split([' ', '\u{a0}', '\u{202f}']);
    let first = groups.next().unwrap_or_default();
    if first.is_empty()
        || !first.bytes().all(|b| b.is_ascii_digit())
        || (first.len() != whole.len() && first.len() > 3)
    {
        return text;
    }
    let mut result = String::with_capacity(text.len() + whole.len() / 3);
    result.push_str(&text[..text.len() - unsigned.len()]);
    for (index, digit) in first.char_indices() {
        if index != 0 && (first.len() - index).is_multiple_of(3) {
            result.push_str(separator);
        }
        result.push(digit);
    }
    for group in groups {
        if group.len() != 3 || !group.bytes().all(|b| b.is_ascii_digit()) {
            return text;
        }
        result.push_str(separator);
        result.push_str(group);
    }
    result.push_str(&unsigned[whole.len()..]);
    result
}

/// Short form for tight spaces such as chart axes. Use [`format_number`] for
/// the matching sample table and accessible readout.
pub fn compact_number(value: f64) -> String {
    if !value.is_finite() {
        return "No sample".into();
    }
    if value.abs() < 1_000.0 {
        return format_number(value);
    }
    // Round before choosing a suffix so the label advances from 999.9k to 1M.
    for (scale, suffix) in [(1e3, "k"), (1e6, "M"), (1e9, "B"), (1e12, "T")] {
        let tenths = (value / (scale / 10.0)).round();
        if tenths.abs() < 10_000.0 {
            return format!("{}{suffix}", format_number(tenths / 10.0));
        }
    }
    format!("{value:.1e}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_exact_integers_and_signed_decimals_without_reinterpreting_labels() {
        assert_eq!(format_number(u64::MAX), "18,446,744,073,709,551,615");
        assert_eq!(format_number(i64::MIN), "-9,223,372,036,854,775,808");
        assert_eq!(format_number(-15_345.625), "-15,345.625");
        assert_eq!(format_number(format_args!("{:.2}", 1_234.5)), "1,234.50");
        assert_eq!(format_number("+1234.00"), "+1,234.00");
        assert_eq!(format_number("1 872"), "1,872");
        assert_eq!(
            format_number("−1\u{202f}872\u{202f}000.50"),
            "−1,872,000.50"
        );
        for label in [
            "", "3 / 4", "v2.1", "1.21.4", "1234 ms", "0004", "1,245", "1 22", "2 003a",
        ] {
            assert_eq!(format_number(label), label);
        }
    }

    #[test]
    fn quantity_groups_digits_and_uses_the_matching_noun() {
        for (count, label) in [
            (0, "0 entries"),
            (1, "1 entry"),
            (2, "2 entries"),
            (1_001, "1,001 entries"),
        ] {
            assert_eq!(format_quantity(count, "entry", "entries"), label);
        }
    }

    #[test]
    fn compact_labels_round_across_suffix_boundaries() {
        for (value, label) in [
            (0., "0"),
            (999., "999"),
            (1_000., "1k"),
            (-1_234., "-1.2k"),
            (999_949., "999.9k"),
            (999_950., "1M"),
            (1.25e9, "1.3B"),
            (3.4e12, "3.4T"),
            (1e20, "1.0e20"),
            (f64::INFINITY, "No sample"),
        ] {
            assert_eq!(compact_number(value), label);
        }
    }
}
