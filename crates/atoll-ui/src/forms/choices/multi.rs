use super::*;

fn matches(options: &[Choice], query: &str) -> Vec<Choice> {
    let query = query.trim().to_lowercase();
    options
        .iter()
        .filter(|item| item.label.to_lowercase().contains(&query))
        .cloned()
        .collect()
}

fn tab_stop<'a>(
    enabled: &'a [Choice],
    focused: Option<&str>,
    selected: &[String],
) -> Option<&'a str> {
    enabled
        .iter()
        .find(|item| Some(item.id.as_str()) == focused)
        .or_else(|| enabled.iter().find(|item| selected.contains(&item.id)))
        .or_else(|| enabled.first())
        .map(|item| item.id.as_str())
}

#[derive(Default)]
struct Typeahead {
    prefix: String,
    last_ms: f64,
}

impl Typeahead {
    fn find(&mut self, items: &[Choice], active: usize, letter: &str, now: f64) -> Option<usize> {
        let letter = letter.to_lowercase();
        if now - self.last_ms > 600.0 || self.prefix == letter {
            self.prefix.clear();
        }
        let start = active + usize::from(self.prefix.is_empty());
        self.prefix.push_str(&letter);
        self.last_ms = now;
        (start..start + items.len())
            .map(|index| index % items.len())
            .find(|&index| items[index].label.to_lowercase().starts_with(&self.prefix))
    }
}

fn event_ms(_event: &KeyboardEvent) -> f64 {
    #[cfg(target_arch = "wasm32")]
    {
        use dioxus::web::WebEventExt;
        _event
            .try_as_web_event()
            .map(|event| event.time_stamp())
            .unwrap_or_default()
    }
    #[cfg(not(target_arch = "wasm32"))]
    0.0
}

/// A controlled, searchable listbox. Pass stable [Choice] IDs as the value.
/// Disabled options stay visible and cannot be toggled or removed. Filtering
/// never clears a selection. The owner checks required selections on submit.
#[component]
pub fn MultiSelect(
    id: String,
    label: String,
    options: Vec<Choice>,
    value: Vec<String>,
    on_change: EventHandler<Vec<String>>,
    #[props(default)] size: ControlSize,
    #[props(default)] required: bool,
    #[props(default)] disabled: bool,
    #[props(default)] loading: bool,
    hint: Option<String>,
    error: Option<String>,
) -> Element {
    let mut query = use_signal(String::new);
    let mut focused = use_signal(|| None::<String>);
    let mut search = use_signal(Typeahead::default);
    let blocked = disabled || loading;
    let invalid = error.is_some();
    let description = described_by(&id, hint.is_some(), invalid, true);
    let chips = value
        .iter()
        .map(|key| {
            options
                .iter()
                .find(|item| item.id == *key)
                .cloned()
                .unwrap_or_else(|| Choice::new(key, key))
        })
        .collect();
    let visible = matches(&options, &query());
    let count = visible.len();
    let selected_count = value.len();
    let enabled: Vec<_> = visible
        .iter()
        .filter(|item| !item.disabled)
        .cloned()
        .collect();
    let active = tab_stop(&enabled, focused().as_deref(), &value).map(str::to_owned);
    let entry = active.as_ref().map(|key| format!("{id}-option-{key}"));
    let last = enabled
        .last()
        .map(|item| format!("{id}-option-{}", item.id));
    let current = value.clone();
    let toggle = use_callback(move |key: String| {
        if blocked || options.iter().any(|item| item.id == key && item.disabled) {
            return;
        }
        let mut next = current.clone();
        if let Some(position) = next.iter().position(|other| other == &key) {
            next.remove(position);
        } else {
            next.push(key);
        }
        on_change.call(next);
    });
    let field = id.clone();
    let keyboard = use_callback(move |(event, key): (KeyboardEvent, String)| {
        if blocked
            || !event.default_action_enabled()
            || event.is_composing()
            || !(event.modifiers() - Modifiers::SHIFT).is_empty()
        {
            return;
        }
        let Some(index) = enabled.iter().position(|item| item.id == key) else {
            return;
        };
        let next = match event.key() {
            Key::Home => Some(0),
            Key::End => Some(enabled.len() - 1),
            Key::ArrowUp => Some(index.saturating_sub(1)),
            Key::ArrowDown => Some((index + 1).min(enabled.len() - 1)),
            Key::Escape => {
                focus_id(&field);
                None
            }
            Key::Character(c) if c != " " => {
                search.write().find(&enabled, index, &c, event_ms(&event))
            }
            Key::Enter | Key::Character(_) => {
                if !event.is_auto_repeating() {
                    toggle.call(key);
                }
                None
            }
            _ => return,
        };
        event.prevent_default();
        event.stop_propagation();
        if let Some(next) = next {
            focus_id(&format!("{field}-option-{}", enabled[next].id));
        }
    });
    rsx! {
        Field { id: id.clone(), label, size, required, hint, error, label_id: true,
            Chips { id: id.clone(), items: chips, size, disabled: blocked, on_remove: toggle }
            div { class: "ui-field-box", "data-leading": "true",
                Icon { glyph: Glyph::Search }
                input {
                    id: "{id}", r#type: "search", placeholder: "Filter options", autocomplete: "off",
                    value: query(), disabled: blocked, aria_controls: "{id}-options",
                    aria_invalid: invalid.then_some("true"), aria_describedby: description.clone(),
                    oninput: move |event| query.set(event.value()),
                    onkeydown: move |event| {
                        if blocked || !owns_key(&event) { return; }
                        let destination = match event.key() {
                            Key::ArrowDown | Key::Enter => entry.as_deref(),
                            Key::ArrowUp => last.as_deref(),
                            Key::Escape if !query().is_empty() => {
                                query.set(String::new());
                                None
                            }
                            _ => return,
                        };
                        event.prevent_default();
                        event.stop_propagation();
                        if let Some(target) = destination { focus_id(target); }
                    },
                }
            }
            ul {
                class: "ui-form-listbox", id: "{id}-options", role: "listbox",
                aria_labelledby: "{id}-label", aria_describedby: description,
                aria_multiselectable: "true", aria_required: required.then_some("true"),
                aria_invalid: invalid.then_some("true"), aria_disabled: blocked.then_some("true"),
                aria_busy: loading.then_some("true"),
                for item in visible {
                    {
                        let locked = blocked || item.disabled;
                        let selected = value.contains(&item.id);
                        let tab = (active.as_ref() == Some(&item.id)) && !locked;
                        let focus_key = item.id.clone();
                        let keyboard_key = item.id.clone();
                        let click_key = item.id.clone();
                        rsx! {
                            li {
                                key: "{item.id}", id: "{id}-option-{item.id}", role: "option",
                                aria_selected: "{selected}", aria_disabled: locked.then_some("true"),
                                tabindex: (!locked).then_some(if tab { "0" } else { "-1" }),
                                onfocus: move |_| focused.set(Some(focus_key.clone())),
                                onblur: move |_| focused.set(None),
                                onkeydown: move |event| keyboard.call((event, keyboard_key.clone())),
                                onclick: move |_| { if !locked { toggle.call(click_key.clone()); } },
                                span { class: "ui-form-tick", aria_hidden: "true",
                                    if selected { Icon { glyph: Glyph::Check } }
                                }
                                span { "{item.label}" }
                                if item.disabled { Icon { glyph: Glyph::Lock } }
                            }
                        }
                    }
                }
            }
            span { id: "{id}-unit", class: "ui-caption", role: "status",
                if loading { "Loading options" }
                else if count == 0 && query().is_empty() { "No options available" }
                else if count == 0 { "No matches" }
                else { "{selected_count} selected · {count} shown" }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_keeps_selection_independent_of_keyboard_focus() {
        let list = [
            Choice::new("sun", "Sunrise"),
            Choice::new("sea", "Sea"),
            Choice::new("set", "Sunset"),
        ];
        let filtered = matches(&list, "  SUN");
        assert_eq!(filtered.len(), 2);
        let selected = ["set".to_owned()];
        assert_eq!(tab_stop(&filtered, None, &selected), Some("set"));
        assert_eq!(tab_stop(&filtered, Some("sun"), &selected), Some("sun"));
        assert_eq!(tab_stop(&filtered, Some("sea"), &selected), Some("set"));
        assert_eq!(tab_stop(&[], None, &selected), None);
        let mut state = Typeahead::default();
        assert_eq!(state.find(&list, 0, "S", 0.0), Some(1));
        assert_eq!(state.find(&list, 1, "u", 150.0), Some(2));
        assert_eq!(state.find(&list, 2, "s", 1200.0), Some(0));
    }
}
