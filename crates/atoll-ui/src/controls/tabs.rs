use super::*;

fn destination<'a>(keys: &[&'a str], from: Option<&str>, key: Key) -> Option<&'a str> {
    match key {
        Key::ArrowRight => step(keys, from, true),
        Key::ArrowLeft => step(keys, from, false),
        Key::Home => keys.first().copied(),
        Key::End => keys.last().copied(),
        _ => None,
    }
}

fn replacement<'a>(previous: &'a [String], remaining: &[String], old: &str) -> Option<&'a str> {
    let index = previous.iter().position(|id| id == old)?;
    previous[index + 1..]
        .iter()
        .chain(previous[..index].iter().rev())
        .find(|candidate| remaining.contains(candidate))
        .map(String::as_str)
}

/// A manually activated tablist. Arrow keys move focus. Native button activation
/// emits a stable key. The caller supplies only the selected panel's content as
/// `children`, so moving the highlight never fetches a new panel.
#[component]
pub fn Tabs(
    id: String,
    label: String,
    tabs: Vec<Choice>,
    selected: String,
    on_select: EventHandler<String>,
    #[props(default)] size: ControlSize,
    children: Element,
) -> Element {
    let mut focused = use_signal(|| None::<String>);
    let enabled = tabs
        .iter()
        .filter(|tab| !tab.disabled)
        .map(|tab| tab.id.clone())
        .collect::<Vec<_>>();
    let mut previous = use_signal(|| enabled.clone());
    let focus_id = id.clone();
    use_effect(use_reactive((&enabled,), move |(now,)| {
        if let Some(key) = focused.peek().clone()
            && !now.contains(&key)
        {
            if let Some(next) = replacement(&previous.peek(), &now, &key)
                .or_else(|| now.first().map(String::as_str))
            {
                focus(&format!("{focus_id}-tab-{next}"));
            } else {
                focus(&format!("{focus_id}-heading"));
            }
        }
        previous.set(now);
    }));
    let stop = focused()
        .filter(|key| enabled.contains(key))
        .or_else(|| enabled.contains(&selected).then(|| selected.clone()))
        .or_else(|| enabled.first().cloned());
    let group_id = id.clone();
    let empty = enabled.is_empty();
    rsx! {
        div { class: "ui-tabs", "data-size": (size != ControlSize::Medium).then_some(size.token()),
            h3 { id: "{id}-heading", class: if empty { "" } else { "ui-sr-only" }, tabindex: "-1", "{label}" }
            div {
                class: "ui-tablist", role: "tablist", aria_labelledby: "{id}-heading",
                onkeydown: move |event| {
                    if !owns_key(&event) { return; }
                    let keys = enabled.iter().map(String::as_str).collect::<Vec<_>>();
                    if let Some(next) = destination(&keys, focused().as_deref(), event.key()) {
                        event.prevent_default();
                        event.stop_propagation();
                        focus(&format!("{group_id}-tab-{next}"));
                    }
                },
                for tab in &tabs {
                    button {
                        key: "{tab.id}", id: "{id}-tab-{tab.id}", class: "ui-tab",
                        r#type: "button", role: "tab", disabled: tab.disabled,
                        aria_selected: "{tab.id == selected}", aria_controls: "{id}-panel-{tab.id}",
                        tabindex: if stop.as_ref() == Some(&tab.id) { "0" } else { "-1" },
                        onfocus: {
                            let tab_id = tab.id.clone();
                            move |_| focused.set(Some(tab_id.clone()))
                        },
                        onblur: move |_| focused.set(None),
                        onclick: {
                            let clicked = tab.id.clone();
                            let disabled = tab.disabled;
                            move |_| { if !disabled { on_select.call(clicked.clone()); } }
                        },
                        "{tab.label}"
                    }
                }
            }
            for tab in &tabs {
                div {
                    key: "{tab.id}", id: "{id}-panel-{tab.id}", role: "tabpanel",
                    aria_labelledby: "{id}-tab-{tab.id}", hidden: tab.id != selected,
                    tabindex: if tab.id == selected { "0" } else { "-1" },
                    if tab.id == selected { {children.clone()} }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn navigation_wraps_enabled_keys_and_handles_an_empty_list() {
        let keys = ["first", "last"];
        assert_eq!(
            destination(&keys, Some("last"), Key::ArrowRight),
            Some("first")
        );
        assert_eq!(
            destination(&keys, Some("first"), Key::ArrowLeft),
            Some("last")
        );
        assert_eq!(
            destination(&keys, Some("missing"), Key::ArrowLeft),
            Some("last")
        );
        assert_eq!(destination(&keys, None, Key::Home), Some("first"));
        assert_eq!(destination(&keys, None, Key::End), Some("last"));
        assert_eq!(destination(&keys, None, Key::Enter), None);
        assert_eq!(destination(&[], None, Key::ArrowRight), None);
    }

    #[test]
    fn removal_favors_the_next_surviving_tab_even_after_reordering() {
        let before = ["a", "b", "c", "d"].map(String::from);
        let after = ["d", "a"].map(String::from);
        assert_eq!(replacement(&before, &after, "b"), Some("d"));
        assert_eq!(replacement(&before, &after[1..], "b"), Some("a"));
        assert_eq!(replacement(&before, &[], "b"), None);
    }
}
