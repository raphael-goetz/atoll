//! Only these public display choices can be stored in this browser.
use atoll_ui::{Choice, SegmentedControl};
use dioxus::prelude::*;

#[derive(Clone, Copy)]
enum Preference {
    Size,
    Motion,
}

impl Preference {
    const fn options(self) -> &'static [(&'static str, &'static str)] {
        match self {
            Self::Size => &[
                ("standard", "Standard"),
                ("large", "Large"),
                ("largest", "Largest"),
            ],
            Self::Motion => &[
                ("system", "Use system setting"),
                ("reduce", "Reduce motion"),
            ],
        }
    }

    fn checked(self, value: &str) -> &'static str {
        self.options()
            .iter()
            .find(|(key, _)| *key == value)
            .unwrap_or(&self.options()[0])
            .0
    }

    #[cfg(target_arch = "wasm32")]
    fn attribute(self) -> &'static str {
        match self {
            Self::Size => "data-text-size",
            Self::Motion => "data-motion",
        }
    }

    #[cfg(target_arch = "wasm32")]
    fn key(self) -> &'static str {
        match self {
            Self::Size => "text-size",
            Self::Motion => "motion",
        }
    }

    #[cfg(target_arch = "wasm32")]
    fn apply(self, value: &str) {
        if let Some(root) = web_sys::window()
            .and_then(|w| w.document())
            .and_then(|d| d.document_element())
        {
            let _ = root.set_attribute(self.attribute(), self.checked(value));
        }
    }

    fn load(self) -> String {
        #[cfg(target_arch = "wasm32")]
        {
            let value = atoll_ui::preferences::read("studio", self.key())
                .and_then(|index| self.options().get(index))
                .unwrap_or(&self.options()[0])
                .0;
            self.apply(value);
            value.to_owned()
        }
        #[cfg(not(target_arch = "wasm32"))]
        self.checked("").into()
    }

    fn save(self, value: &str) -> bool {
        #[cfg(target_arch = "wasm32")]
        {
            let Some(index) = self.options().iter().position(|(key, _)| *key == value) else {
                return false;
            };
            self.apply(value);
            atoll_ui::preferences::write("studio", self.key(), index);
            atoll_ui::preferences::read("studio", self.key()) == Some(index)
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let _ = value;
            true
        }
    }
}

/// Restore even if a bookmark opens a different page first.
#[component]
pub(crate) fn Preferences() -> Element {
    use_hook(|| {
        Preference::Size.load();
        Preference::Motion.load();
    });
    rsx! {}
}

#[component]
pub(super) fn Appearance() -> Element {
    let mut size = use_signal(|| Preference::Size.load());
    let mut motion = use_signal(|| Preference::Motion.load());
    let mut saved = use_signal(|| None::<bool>);
    let choices = |pref: Preference| {
        pref.options()
            .iter()
            .map(|(key, label)| Choice::new(*key, *label))
            .collect::<Vec<_>>()
    };
    rsx! {
        p { class: "ui-caption", "Changes save automatically in this browser and apply to every network." }
        div { class: "ui-stack settings-preference", h3 { "Theme" } crate::theme::Palette {} }
        div { class: "ui-stack settings-preference", h3 { "Text size" }
            SegmentedControl { id: "settings-size", label: "Text size", options: choices(Preference::Size),
                selected: size(), on_select: move |v: String| { saved.set(Some(Preference::Size.save(&v))); size.set(v); } }
        }
        div { class: "ui-stack settings-preference", h3 { "Motion" }
            SegmentedControl { id: "settings-motion", label: "Motion", options: choices(Preference::Motion),
                selected: motion(), on_select: move |v: String| { saved.set(Some(Preference::Motion.save(&v))); motion.set(v); } }
        }
        if let Some(ok) = saved() {
            p { role: "status",
                if ok { "Saved in this browser." } else { "Changed for this tab. The browser blocked saving." }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_known_preferences_can_reach_the_document() {
        assert_eq!(Preference::Size.checked("largest"), "largest");
        assert_eq!(Preference::Size.checked("reduce"), "standard");
        assert_eq!(Preference::Motion.checked("unknown"), "system");
        assert_eq!(Preference::Motion.checked("reduce"), "reduce");
    }
}
