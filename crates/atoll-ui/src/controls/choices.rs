use super::*;
use crate::ReadState;

/// Text and highlight are provisional until an enabled option is committed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Search {
    open: bool,
    query: Option<String>,
    highlight: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
enum KeyAction {
    Highlight(Option<String>),
    Cancel,
    Commit(Option<String>),
}

fn key_action(key: Key, open: bool, enabled: &[String], active: Option<&str>) -> Option<KeyAction> {
    match key {
        // Opening with Down keeps a saved choice highlighted. Up starts at the end.
        Key::ArrowDown if !open => Some(KeyAction::Highlight(None)),
        Key::ArrowUp | Key::ArrowDown => {
            let items = enabled.iter().map(String::as_str).collect::<Vec<_>>();
            Some(KeyAction::Highlight(
                step(&items, active, key == Key::ArrowDown).map(str::to_owned),
            ))
        }
        Key::Escape if open => Some(KeyAction::Cancel),
        Key::Enter if open => Some(KeyAction::Commit(active.map(str::to_owned))),
        _ => None,
    }
}

impl Search {
    fn matches<'a>(&self, options: &'a [Choice]) -> Vec<&'a Choice> {
        let term = self
            .query
            .as_deref()
            .unwrap_or_default()
            .trim()
            .to_lowercase();
        options
            .iter()
            .filter(|item| item.label.to_lowercase().contains(&term))
            .collect()
    }

    fn active<'a>(&self, enabled: &[&'a str], saved: Option<&str>) -> Option<&'a str> {
        if !self.open {
            return None;
        }
        let preferred =
            self.highlight
                .as_deref()
                .or(if self.query.is_none() { saved } else { None });
        enabled
            .iter()
            .copied()
            .find(|id| Some(*id) == preferred)
            .or_else(|| enabled.first().copied())
    }
}

fn placement(_id: &str) -> (bool, f64) {
    #[cfg(target_arch = "wasm32")]
    if let Some(input) = element(_id)
        && let Some(viewport) = web_sys::window()
            .and_then(|window| window.inner_height().ok())
            .and_then(|height| height.as_f64())
    {
        let bounds = input.get_bounding_client_rect();
        let above = bounds.top() - 8.0;
        let below = viewport - bounds.bottom() - 8.0;
        if below < 320.0 && above > below {
            return (true, above.max(0.0));
        }
        return (false, below.max(0.0));
    }
    (false, 320.0)
}

fn reveal(_id: &str) {
    #[cfg(target_arch = "wasm32")]
    if let Some(option) = element(_id) {
        let options = web_sys::ScrollIntoViewOptions::new();
        options.set_block(web_sys::ScrollLogicalPosition::Nearest);
        options.set_inline(web_sys::ScrollLogicalPosition::Nearest);
        option.scroll_into_view_with_scroll_into_view_options(&options);
    }
}

fn leaving(_event: &FocusEvent, _root: &str) -> bool {
    #[cfg(target_arch = "wasm32")]
    {
        use dioxus::web::WebEventExt;
        use wasm_bindgen::JsCast;
        if let Some(root) = element(_root)
            && let Some(next) = _event
                .try_as_web_event()
                .and_then(|event| event.related_target())
            && let Some(node) = next.dyn_ref::<web_sys::Node>()
        {
            return !root.contains(Some(node));
        }
    }
    true
}

/// Local filtering of a supplied collection. Keep the saved label separate from the
/// collection so loading and refresh failures cannot erase the committed value.
/// Only a click or Enter emits an ID. Focus stays on the input while inspecting results.
#[component]
pub fn ComboBox(
    id: String,
    label: String,
    options: ReadState<Vec<Choice>>,
    selected: Option<Choice>,
    on_select: EventHandler<String>,
    on_retry: EventHandler<()>,
    #[props(default)] size: ControlSize,
    #[props(default)] disabled: bool,
    #[props(default)] required: bool,
    #[props(default)] initially_open: bool,
    hint: Option<String>,
    error: Option<String>,
) -> Element {
    let mut search = use_signal(|| Search {
        open: initially_open,
        ..Search::default()
    });
    let state = search();
    let pending = matches!(options, ReadState::Loading);
    let unavailable = pending || matches!(options, ReadState::Failed { .. });
    let open = state.open && !disabled && !unavailable;
    let saved = selected.as_ref().map(|item| item.id.as_str());
    let saved_label = selected
        .as_ref()
        .map(|item| item.label.as_str())
        .unwrap_or_default();
    let display = state
        .query
        .as_deref()
        .filter(|_| open)
        .unwrap_or(saved_label);
    let list = match &options {
        ReadState::Ready(list) | ReadState::Stale { data: list, .. } => list.as_slice(),
        _ => &[],
    };
    let matches = state.matches(list);
    let enabled = matches
        .iter()
        .filter(|item| !item.disabled)
        .map(|item| item.id.as_str())
        .collect::<Vec<_>>();
    let active = state.active(&enabled, saved).filter(|_| open);
    let active_descendant = active.map(|key| format!("{id}-option-{key}"));
    use_effect(use_reactive((&active_descendant,), |(active,)| {
        if let Some(id) = active {
            reveal(&id);
        }
    }));
    let (above, room) = if open { placement(&id) } else { (false, 320.0) };
    let root = format!("{id}-combo");
    let field_id = id.clone();
    let keyboard_active = active.map(str::to_owned);
    let keyboard_items = enabled.into_iter().map(str::to_owned).collect::<Vec<_>>();
    let selection_id = id.clone();
    let invalid = error.is_some();
    let description = fields::described_by(&id, hint.is_some(), invalid, false);
    let empty = matches.is_empty();
    let count = matches.len();
    let mut commit = move |key: String| {
        if !disabled {
            search.set(Search::default());
            on_select.call(key);
        }
    };
    rsx! {
        Field { id: id.clone(), label: label.clone(), size, required, hint, error,
            div { class: "ui-field-box", "data-trailing": "true", id: "{id}-combo",
                onfocusout: move |event| {
                    if leaving(&event, &root) { search.set(Search::default()); }
                },
                input {
                    id: "{id}", role: "combobox", r#type: "text", autocomplete: "off",
                    value: "{display}", disabled, required, readonly: unavailable,
                    aria_expanded: "{open}", aria_controls: "{id}-options", aria_autocomplete: "list",
                    aria_activedescendant: active_descendant, aria_busy: pending.then_some("true"),
                    aria_invalid: invalid.then_some("true"), aria_describedby: description,
                    onfocus: move |_| {
                        #[cfg(target_arch = "wasm32")]
                        {
                            use wasm_bindgen::JsCast;
                            if let Some(input) = element(&selection_id)
                                .and_then(|el| el.dyn_into::<web_sys::HtmlInputElement>().ok())
                            {
                                input.select();
                            }
                        }
                        #[cfg(not(target_arch = "wasm32"))]
                        let _ = &selection_id;
                    },
                    onclick: move |_| {
                        if !disabled && !unavailable { search.write().open = true; }
                    },
                    oninput: move |event| {
                        if !disabled && !unavailable {
                            search.set(Search { open: true, query: Some(event.value()), highlight: None });
                        }
                    },
                    onkeydown: move |event| {
                        if !owns_key(&event) || disabled || unavailable { return; }
                        match key_action(event.key(), open, &keyboard_items, keyboard_active.as_deref()) {
                            Some(KeyAction::Highlight(next)) => {
                                let mut state = search.write();
                                state.open = true;
                                state.highlight = next;
                            }
                            Some(KeyAction::Cancel) => search.set(Search::default()),
                            Some(KeyAction::Commit(Some(key))) => commit(key),
                            Some(KeyAction::Commit(None)) => {}
                            None => return,
                        }
                        event.prevent_default();
                        event.stop_propagation();
                    },
                }
                Icon { glyph: Glyph::ChevronDown }
                div {
                    class: "ui-combo-popup", hidden: !open, "data-above": "{above}",
                    ..vec![Attribute::new("--room", format!("{room}px"), Some("style"), false)],
                    ul { id: "{id}-options", role: "listbox", aria_label: "{label}",
                        if open {
                            for item in matches {
                                li {
                                    key: "{item.id}", id: "{id}-option-{item.id}", role: "option",
                                    aria_selected: "{saved == Some(item.id.as_str())}",
                                    aria_disabled: item.disabled.then_some("true"),
                                    "data-active": "{active == Some(item.id.as_str())}",
                                    onmousedown: move |event| event.prevent_default(),
                                    onclick: {
                                        let key = item.id.clone();
                                        let disabled = item.disabled;
                                        move |_| { if !disabled { commit(key.clone()); } }
                                    },
                                    if saved == Some(item.id.as_str()) { Icon { glyph: Glyph::Check } }
                                    "{item.label}"
                                }
                            }
                        }
                    }
                    if open && empty {
                        div { class: "ui-combo-message",
                            span { role: "status", "No matches" }
                            Button {
                                label: "Clear", size: ControlSize::Small,
                                on_press: move |_| {
                                    search.set(Search { open:true, query:Some(String::new()), highlight:None });
                                    focus(&field_id);
                                },
                            }
                        }
                    } else if open && count > 0 {
                        span { class: "ui-sr-only", role: "status", {crate::format_quantity(count, "result", "results")} }
                    }
                }
            }
            if pending {
                span { class: "ui-field-help", role: "status", "Loading options" }
            }
            if let ReadState::Failed { message } = &options {
                div { class: "ui-row",
                    span { class: "ui-field-error", role: "alert", "{message}" }
                    Button { label: "Retry", size: ControlSize::Small, disabled, on_press: on_retry }
                }
            }
            if let ReadState::Stale { last_updated, .. } = &options {
                div { class: "ui-row",
                    span { class: "ui-field-help", role: "status", "Last updated {last_updated}" }
                    Button { label: "Retry", size: ControlSize::Small, disabled, on_press: on_retry }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arrows_preview_and_only_enter_commits_an_open_choice() {
        let enabled = ["one".to_owned(), "three".to_owned()];
        let press = |key, open, current| key_action(key, open, &enabled, current);
        assert_eq!(
            press(Key::ArrowDown, false, None),
            Some(KeyAction::Highlight(None))
        );
        assert_eq!(
            press(Key::ArrowUp, false, None),
            Some(KeyAction::Highlight(Some("three".into())))
        );
        assert_eq!(
            press(Key::ArrowDown, true, Some("one")),
            Some(KeyAction::Highlight(Some("three".into())))
        );
        assert_eq!(
            press(Key::Enter, true, Some("three")),
            Some(KeyAction::Commit(Some("three".into())))
        );
        assert_eq!(press(Key::Enter, true, None), Some(KeyAction::Commit(None)));
        assert_eq!(press(Key::Enter, false, None), None);
        assert_eq!(
            press(Key::Escape, true, Some("one")),
            Some(KeyAction::Cancel)
        );
        assert_eq!(press(Key::Escape, false, None), None);
        assert_eq!(press(Key::Tab, true, Some("one")), None);
    }

    #[test]
    fn search_preserves_selection_and_skips_removed_keys() {
        let choices = [Choice::new("one", "Survival"), Choice::new("two", "Lobby")];
        let mut state = Search {
            open: true,
            ..Search::default()
        };
        assert_eq!(state.active(&["one", "two"], Some("two")), Some("two"));
        state.query = Some("  SUR  ".to_owned());
        assert_eq!(state.matches(&choices), vec![&choices[0]]);
        state.highlight = Some("two".to_owned());
        assert_eq!(state.active(&["one"], Some("two")), Some("one"));
        assert_eq!(state.active(&[], Some("two")), None);
        state.open = false;
        assert_eq!(state.active(&["one"], Some("two")), None);
    }
}
