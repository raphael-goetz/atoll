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

/// How a link was pressed and what the link itself asks for.
#[derive(Clone, Copy, Default)]
pub(super) struct Press {
    /// The left button is 0. So is a press with the keyboard.
    pub(super) button: i16,
    /// Somebody held Control, Command, Shift or Alt.
    pub(super) modified: bool,
    /// Another control on the page has dealt with the press.
    pub(super) handled: bool,
    /// The link saves a file or opens in another tab.
    pub(super) apart: bool,
}

/// Everything up to the last slash. All docs pages lie side by side here.
pub(super) fn folder(address: &str) -> &str {
    let path = address.split(['#', '?']).next().unwrap_or_default();
    path.rfind('/').map_or("", |end| &path[..=end])
}

/// The number of a docs page in the list of all pages. Some hosts leave out
/// the file ending. The start page and any other address have no number.
pub(super) fn page<'a>(
    address: &str,
    folder: &str,
    mut names: impl Iterator<Item = &'a str>,
) -> Option<usize> {
    let file = address.strip_prefix(folder)?.split('#').next()?;
    let name = file.strip_suffix(".html").unwrap_or(file);
    names.position(|known| known == name)
}

/// Do both addresses name the same page, wherever they point on it?
pub(super) fn same_page(one: &str, other: &str) -> bool {
    one.split('#').next() == other.split('#').next()
}

/// Which docs page takes the place of the open one after this press? The
/// browser follows all other links, also one to a heading of the open page.
pub(super) fn follow<'a>(
    press: Press,
    open: &str,
    link: &str,
    folder: &str,
    names: impl Iterator<Item = &'a str>,
) -> Option<usize> {
    let plain = press.button == 0 && !press.modified && !press.handled && !press.apart;
    let heading = link.contains('#') && same_page(open, link);
    (plain && !heading)
        .then(|| page(link, folder, names))
        .flatten()
}

/// How far a list has to scroll until an entry is in its middle. An entry in
/// sight stays where it is. Both are given by their upper and lower edge.
pub(super) fn middle(entry: (f64, f64), list: (f64, f64)) -> f64 {
    if entry.0 >= list.0 && entry.1 <= list.1 {
        0.
    } else {
        (entry.0 + entry.1 - list.0 - list.1) / 2.
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NAMES: [&str; 3] = ["quickstart", "restart", "backups"];
    const OPEN: &str = "https://example.test/atoll/docs/quickstart.html";

    fn follows(press: Press, open: &str, link: &str) -> Option<usize> {
        follow(press, open, link, folder(open), NAMES.into_iter())
    }

    #[test]
    fn a_plain_press_takes_over_links_to_other_docs_pages_only() {
        let docs = "https://example.test/atoll/docs/";
        let place = format!("{OPEN}#start");
        for open in [OPEN, &place, "https://example.test/atoll/docs/quickstart"] {
            assert_eq!(folder(open), docs);
            for (link, page) in [
                ("restart.html", Some(1)),
                ("restart.html#all", Some(1)),
                ("backups", Some(2)),
                ("quickstart.html", Some(0)),
                ("index.html", None),
                ("", None),
                ("missing.html", None),
                ("search.json", None),
                ("restart.html?old", None),
                ("deeper/restart.html", None),
            ] {
                let link = format!("{docs}{link}");
                assert_eq!(follows(Press::default(), open, &link), page, "{link}");
            }
            for link in [
                "https://example.test/atoll/index.html#studio",
                "https://example.test/docs/restart.html",
                "https://elsewhere.test/atoll/docs/restart.html",
                "mailto:somebody@example.test",
            ] {
                assert_eq!(follows(Press::default(), open, link), None, "{link}");
            }
        }
    }

    #[test]
    fn links_to_a_heading_of_the_open_page_stay_with_the_browser() {
        let place = format!("{OPEN}#start");
        for open in [OPEN, &place] {
            assert_eq!(follows(Press::default(), open, &place), None);
            // Without a heading the same page starts again at its top.
            assert_eq!(follows(Press::default(), open, OPEN), Some(0));
        }
    }

    #[test]
    fn a_new_tab_a_download_or_a_handled_press_stays_with_the_browser() {
        let link = "https://example.test/atoll/docs/restart.html";
        let plain = Press::default();
        assert_eq!(follows(plain, OPEN, link), Some(1));
        for press in [
            Press { button: 1, ..plain },
            Press {
                modified: true,
                ..plain
            },
            Press {
                handled: true,
                ..plain
            },
            Press {
                apart: true,
                ..plain
            },
        ] {
            assert_eq!(follows(press, OPEN, link), None);
        }
    }

    #[test]
    fn the_list_moves_only_for_an_entry_out_of_sight() {
        let list = (100., 500.);
        for entry in [(100., 136.), (300., 336.), (464., 500.)] {
            assert_eq!(middle(entry, list), 0.);
        }
        // The entry ends up between 282 and 318.
        assert_eq!(middle((482., 518.), list), 200.);
        assert_eq!(middle((82., 118.), list), -200.);
    }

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
