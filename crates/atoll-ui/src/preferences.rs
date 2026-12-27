//! Browser preferences contain only static interface keys and integers.
//! The application lists eligible controls. Text, records and arbitrary
//! option values never become keys or stored values.
use crate::Choice;
use dioxus::prelude::*;

/// Opt in only stable tables and fixed-enumeration filters. Never include
/// search fields, identity selectors, form drafts or authoring controls.
#[derive(Clone, Copy, Default)]
pub struct Preferences {
    /// Stable table IDs that may store column index and direction.
    pub tables: &'static [&'static str],
    /// Stable selector IDs and their complete list of safe values.
    pub filters: &'static [(&'static str, &'static [&'static str])],
}

impl Preferences {
    pub(crate) fn table(self, id: &str) -> Option<&'static str> {
        self.tables.iter().copied().find(|&key| key == id)
    }

    fn filter(self, id: &str) -> Option<(&'static str, &'static [&'static str])> {
        self.filters.iter().copied().find(|(key, _)| *key == id)
    }
}

/// Read a numeric preference. Denied storage and damaged values act like a
/// first visit. The caller must also check that the choice still exists.
pub fn read(_area: &'static str, _key: &'static str) -> Option<usize> {
    #[cfg(target_arch = "wasm32")]
    {
        web_sys::window()?
            .local_storage()
            .ok()??
            .get_item(&format!("atoll.{_area}.{_key}"))
            .ok()??
            .parse()
            .ok()
    }
    #[cfg(not(target_arch = "wasm32"))]
    None
}

/// Persist a UI choice. Browsing with storage disabled keeps the local state.
pub fn write(_area: &'static str, _key: &'static str, _value: usize) {
    #[cfg(target_arch = "wasm32")]
    if let Some(storage) = web_sys::window().and_then(|w| w.local_storage().ok().flatten()) {
        let _ = storage.set_item(&format!("atoll.{_area}.{_key}"), &_value.to_string());
    }
}

fn available<'a>(values: &'a [&str], index: usize, choices: &[Choice]) -> Option<&'a str> {
    let desired = *values.get(index)?;
    choices
        .iter()
        .any(|option| option.id == desired && !option.disabled)
        .then_some(desired)
}

pub(crate) fn use_filter(id: &str, value: &str, choices: &[Choice], select: EventHandler<String>) {
    let preference = try_consume_context::<Preferences>().and_then(|prefs| prefs.filter(id));
    let mut first = use_signal(|| true);
    let restore = preference.and_then(|(key, values)| {
        if *first.peek() && Some(&value) == values.first() {
            available(values, read("filter", key).filter(|i| *i != 0)?, choices)
        } else {
            None
        }
    });
    let index = preference.and_then(|(_, values)| values.iter().position(|v| *v == value));
    use_effect(use_reactive((&index,), move |(index,)| {
        if let Some((key, _)) = preference {
            if first.replace(false) {
                if let Some(desired) = restore {
                    select.call(desired.into());
                }
            } else if let Some(index) = index {
                write("filter", key, index);
            }
        }
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_listed_controls_and_currently_available_filter_options_can_be_restored() {
        let prefs = Preferences {
            tables: &["games"],
            filters: &[("range", &["day", "week", "month"])],
        };
        assert_eq!(prefs.table("games"), Some("games"));
        assert!(prefs.table("games-record").is_none());
        assert!(prefs.filter("author").is_none());
        let (_, allowed) = prefs.filter("range").unwrap();
        let options = [Choice::new("week", "Week"), Choice::new("day", "Day")];
        assert_eq!(available(allowed, 1, &options), Some("week"));
        assert!(available(allowed, 2, &options).is_none());
        assert!(available(allowed, usize::MAX, &options).is_none());
    }
}
