//! Navigation decisions shared by DOM listeners and native browser tests.

pub(super) fn active_section(
    tops: impl DoubleEndedIterator<Item = f64> + ExactSizeIterator,
    height: i32,
    bottom: bool,
) -> Option<usize> {
    let line = (f64::from(height) * 0.25).max(80.);
    let count = tops.len();
    if count == 0 {
        return None;
    }
    if bottom {
        return Some(count - 1);
    }
    Some(
        tops.enumerate()
            .rev()
            .find(|&(_, y)| y <= line)
            .map_or(0, |(i, _)| i),
    )
}

pub(super) fn activate_search(dismissed: bool, event: &str, failed: bool) -> bool {
    dismissed || (event == "focus" && failed)
}

pub(super) fn next_option(selected: Option<usize>, count: usize, down: bool) -> Option<usize> {
    match (count, selected, down) {
        (0, _, _) => None,
        (_, None, true) => Some(0),
        (_, None, false) => Some(count - 1),
        (_, Some(i), true) => Some((i + 1) % count),
        (_, Some(i), false) => Some((i + count - 1) % count),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headings_stay_current_until_the_next_crosses_the_line() {
        let section = |tops: &[f64], bottom| active_section(tops.iter().copied(), 800, bottom);
        assert_eq!(section(&[], true), None);
        assert_eq!(section(&[350., 650.], false), Some(0));
        assert_eq!(section(&[-500., 200., 700.], false), Some(1));
        assert_eq!(section(&[-500., 200., 700.], true), Some(2));
    }

    #[test]
    fn refocus_from_help_retries_a_failed_index_once() {
        assert!(activate_search(false, "focus", true));
        assert!(!activate_search(false, "click", true));
        assert!(!activate_search(false, "focus", false));
        assert!(activate_search(true, "click", false));
    }

    #[test]
    fn arrow_keys_wrap_from_either_end_and_never_select_a_missing_result() {
        assert_eq!(next_option(None, 0, true), None);
        assert_eq!(next_option(None, 3, true), Some(0));
        assert_eq!(next_option(None, 3, false), Some(2));
        assert_eq!(next_option(Some(2), 3, true), Some(0));
        assert_eq!(next_option(Some(0), 3, false), Some(2));
        assert_eq!(next_option(Some(1), 3, true), Some(2));
    }
}
