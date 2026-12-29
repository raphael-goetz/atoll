//! Numeric drafts may be incomplete while typing. Only a whole, in-range
//! value changes the game. On commit restore the last rule or clamp to a bound.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Edit {
    Draft,
    Valid(i32),
    Corrected(i32),
}

pub(super) fn edit(number: f64, current: i32, min: i32, max: i32, commit: bool) -> Edit {
    let whole = number.is_finite() && number.fract() == 0.;
    let value = if whole { number as i32 } else { current };
    if whole && (min..=max).contains(&value) {
        Edit::Valid(value)
    } else if commit {
        Edit::Corrected(value.clamp(min, max))
    } else {
        Edit::Draft
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_template_shows_its_actual_rule_when_editing_ends() {
        for max in [100, 9, 10] {
            for (typed, shown) in [(f64::NAN, 4), (3.4, 4), (0., 1), (-2., 1), (999., max)] {
                assert_eq!(edit(typed, 4, 1, max, false), Edit::Draft);
                assert_eq!(edit(typed, 4, 1, max, true), Edit::Corrected(shown));
            }
            for n in [1, 4, max] {
                assert_eq!(edit(f64::from(n), 3, 1, max, false), Edit::Valid(n));
            }
        }
    }
}
