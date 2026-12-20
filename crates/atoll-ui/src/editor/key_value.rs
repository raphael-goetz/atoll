use std::collections::BTreeMap;

use dioxus::prelude::*;

use crate::{Button, ButtonVariant, Glyph, TextField, focus_id};

/// A draft entry. Keep its ID unique within the editor and stable across edits
/// and reordering. The ID is independent of the editable configuration key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyValueRow {
    /// Local row identity.
    pub id: u64,
    /// Unmodified key draft, including any surrounding whitespace.
    pub key: String,
    /// Unmodified value draft. An empty value is allowed by default.
    pub value: String,
}

impl KeyValueRow {
    /// Create a draft entry with a stable numeric ID.
    pub fn new(id: u64, key: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            id,
            key: key.into(),
            value: value.into(),
        }
    }
}

/// Corrections from a schema or server for one configuration entry.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KeyValueErrors {
    /// Correction beside the key.
    pub key: Option<String>,
    /// Correction beside the value.
    pub value: Option<String>,
}

/// Find missing keys and every occurrence of a repeated key, indexed by row ID.
/// Comparison ignores surrounding whitespace and preserves case.
pub fn validate_key_values(rows: &[KeyValueRow]) -> BTreeMap<u64, KeyValueErrors> {
    let mut counts = BTreeMap::new();
    for row in rows {
        *counts.entry(row.key.trim()).or_insert(0_usize) += 1;
    }
    let mut errors = BTreeMap::new();
    for row in rows {
        let key = row.key.trim();
        let message = if key.is_empty() {
            "Enter a key."
        } else if counts[key] > 1 {
            "This key is repeated. Choose a unique key."
        } else {
            continue;
        };
        errors.insert(
            row.id,
            KeyValueErrors {
                key: Some(message.into()),
                value: None,
            },
        );
    }
    errors
}

enum Edit {
    Add,
    Remove(usize),
    Key(usize, String),
    Value(usize, String),
    Move(usize, Direction, &'static str),
}

#[derive(Clone, Copy)]
enum Direction {
    Up,
    Down,
}

enum Update {
    Text,
    Structure { focus: String, announcement: String },
}

// Keep focus on the same field or action as the row moves. At a boundary
// the move button becomes disabled, so the key is the next usable target.
fn apply(rows: &mut Vec<KeyValueRow>, edit: Edit, next_id: &mut u64) -> Option<Update> {
    match edit {
        Edit::Key(index, key) => {
            rows.get_mut(index)?.key = key;
            Some(Update::Text)
        }
        Edit::Value(index, value) => {
            rows.get_mut(index)?.value = value;
            Some(Update::Text)
        }
        Edit::Add => {
            let mut id = *next_id;
            while rows.iter().any(|row| row.id == id) {
                id = id.wrapping_add(1);
            }
            *next_id = id.wrapping_add(1);
            rows.push(KeyValueRow::new(id, "", ""));
            Some(Update::Structure {
                focus: format!("{id}-key"),
                announcement: format!("Added row {}.", rows.len()),
            })
        }
        Edit::Remove(index) => {
            rows.get(index)?;
            rows.remove(index);
            let sibling = rows.get(index).or_else(|| rows.last());
            Some(Update::Structure {
                focus: sibling.map_or_else(|| "add".into(), |row| format!("{}-key", row.id)),
                announcement: format!("Removed row {}. {} left.", index + 1, rows.len()),
            })
        }
        Edit::Move(index, direction, control) => {
            let id = rows.get(index)?.id;
            let target = match direction {
                Direction::Up => index.checked_sub(1)?,
                Direction::Down if index + 1 < rows.len() => index + 1,
                Direction::Down => return None,
            };
            rows.swap(index, target);
            let control = match control {
                "up" if target == 0 => "key",
                "down" if target + 1 == rows.len() => "key",
                _ => control,
            };
            Some(Update::Structure {
                focus: format!("{id}-{control}"),
                announcement: format!("Moved row {} to position {}.", index + 1, target + 1),
            })
        }
    }
}

/// Controlled ordered configuration entries. Return the complete `on_change`
/// draft in `rows`. Keep invalid drafts editable and gate submission with
/// [`validate_key_values`] and any schema errors, keyed by [`KeyValueRow::id`].
/// Use the move buttons or Alt + Up/Down in a row to change its position.
#[component]
pub fn KeyValueEditor(
    id: String,
    label: String,
    rows: Vec<KeyValueRow>,
    on_change: EventHandler<Vec<KeyValueRow>>,
    #[props(default)] errors: BTreeMap<u64, KeyValueErrors>,
    #[props(default)] disabled: bool,
) -> Element {
    let mut corrections = validate_key_values(&rows);
    for (row, error) in errors {
        let current = corrections.entry(row).or_default();
        current.key = error.key.or(current.key.take());
        current.value = error.value;
    }

    let mut next_id = use_signal(|| {
        rows.iter()
            .map(|row| row.id)
            .max()
            .unwrap_or(0)
            .wrapping_add(1)
    });
    let mut pending = use_signal(|| None::<String>);
    let mut announcement = use_signal(String::new);
    use_effect(move || {
        if let Some(target) = pending() {
            pending.set(None);
            focus_id(&target);
        }
    });

    let change = use_callback({
        let draft = rows.clone();
        let id = id.clone();
        move |edit| {
            if disabled {
                return;
            }
            let mut updated = draft.clone();
            let Some(result) = apply(&mut updated, edit, &mut next_id.write()) else {
                return;
            };
            on_change.call(updated);
            if let Update::Structure {
                focus,
                announcement: message,
            } = result
            {
                pending.set(Some(format!("{id}-{focus}")));
                announcement.set(message);
            }
        }
    });
    let count = rows.len();
    let shortcut = move |event: KeyboardEvent, index, control| {
        if disabled
            || !event.default_action_enabled()
            || event.is_composing()
            || event.modifiers() != Modifiers::ALT
        {
            return;
        }
        let direction = match event.key() {
            Key::ArrowUp if index > 0 => Direction::Up,
            Key::ArrowDown if index + 1 < count => Direction::Down,
            _ => return,
        };
        event.prevent_default();
        event.stop_propagation();
        change.call(Edit::Move(index, direction, control));
    };
    rsx! {
        div {
            class: "ui-key-value-editor ui-stack", id: "{id}", role: "group", aria_labelledby: "{id}-label",
            aria_describedby: (!disabled && count > 1).then(|| format!("{id}-hint")),
            span { id: "{id}-label", class: "ui-field-label", "{label}" }
            if rows.is_empty() {
                p { class: "ui-field-help", "No entries yet." }
            } else {
                ol { role: "list",
                    for (index, row) in rows.iter().enumerate() {
                        li {
                            key: "{row.id}", class: "ui-kv-row",
                            aria_keyshortcuts: (!disabled && count > 1).then_some("Alt+ArrowUp Alt+ArrowDown"),
                            div { onkeydown: move |event| shortcut(event, index, "key"),
                                TextField {
                                    id: "{id}-{row.id}-key", label: "Key {index+1}",
                                    value: row.key.clone(), required: true, disabled, autocomplete: "off",
                                    error: corrections.get(&row.id).and_then(|e| e.key.clone()),
                                    on_edit: move |text| change.call(Edit::Key(index, text)),
                                }
                            }
                            div { onkeydown: move |event| shortcut(event, index, "value"),
                                TextField {
                                    id: "{id}-{row.id}-value", label: "Value {index+1}",
                                    value: row.value.clone(), disabled, autocomplete: "off",
                                    error: corrections.get(&row.id).and_then(|e| e.value.clone()),
                                    on_edit: move |text| change.call(Edit::Value(index, text)),
                                }
                            }
                            div { class: "ui-row ui-kv-actions", onkeydown: move |event| shortcut(event, index, "key"),
                                Button {
                                    id: "{id}-{row.id}-up", label: "Move row {index+1} up",
                                    icon: Glyph::ArrowUp, icon_only: true, disabled: disabled || index == 0,
                                    on_press: move |_| change.call(Edit::Move(index, Direction::Up, "up")),
                                }
                                Button {
                                    id: "{id}-{row.id}-down", label: "Move row {index+1} down",
                                    icon: Glyph::ArrowDown, icon_only: true, disabled: disabled || index + 1 == count,
                                    on_press: move |_| change.call(Edit::Move(index, Direction::Down, "down")),
                                }
                                Button {
                                    label: "Remove row {index+1}", icon: Glyph::Trash, icon_only: true,
                                    variant: ButtonVariant::Ghost, disabled,
                                    on_press: move |_| change.call(Edit::Remove(index)),
                                }
                            }
                        }
                    }
                }
            }
            div { class: "ui-row ui-kv-footer",
                Button { id: "{id}-add", label: "Add row", icon: Glyph::Plus, disabled,
                    on_press: move |_| change.call(Edit::Add),
                }
                if !disabled && count > 1 {
                    span { class: "ui-field-help", id: "{id}-hint",
                        "Move a row with " kbd { "Alt" } " + " kbd { "↑" } " or " kbd { "↓" } "."
                    }
                }
            }
            span { class: "ui-sr-only", role: "status", "{announcement}" }
        }
    }
}

pub(super) const CSS: &str = r#"
.ui-key-value-editor {
    container-type:inline-size; inline-size:100%; padding:var(--space-6);
    border:var(--stroke-hairline) solid var(--card-edge); background:var(--card);
}
.ui-key-value-editor > ol { list-style:none; margin:0; padding:0 }
.ui-kv-row { display:grid; grid-template-columns:minmax(0,1fr) minmax(0,1.3fr) auto; gap:var(--space-3); align-items:start }
.ui-kv-row + .ui-kv-row { margin-block-start:var(--space-4); padding-block-start:var(--space-4); border-block-start:var(--stroke-hairline) solid var(--border) }
.ui-kv-row input { font:var(--type-code); letter-spacing:var(--tracking-code) }
.ui-kv-actions { font:var(--type-label); letter-spacing:var(--tracking-label); margin-block-start:calc(1lh + var(--space-1h)) }
.ui-kv-footer { justify-content:space-between; gap:var(--space-3) }
@container (width < 38rem) {
    .ui-kv-row { grid-template-columns:minmax(0,1fr) }
    .ui-kv-actions { margin-block-start:0 }
}
@media (width < 768px) { .ui-key-value-editor { padding:var(--space-4) } }
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn required_and_duplicate_keys_follow_row_identity_without_changing_the_draft() {
        let rows = [
            KeyValueRow::new(1, " ", "9"),
            KeyValueRow::new(2, "hints", ""),
            KeyValueRow::new(3, "Hints", "true"),
            KeyValueRow::new(4, " hints ", "false"),
        ];
        let errors = validate_key_values(&rows);
        assert_eq!(errors[&1].key.as_deref(), Some("Enter a key."));
        assert_eq!(errors[&2], errors[&4]);
        assert!(!errors.contains_key(&3));
        assert_eq!(rows[3].key, " hints ");
        assert!(validate_key_values(&rows[1..3]).is_empty());
    }

    #[test]
    fn changes_preserve_ids_and_focus_follows_the_moved_row() {
        let mut rows = vec![KeyValueRow::new(1, "rounds", "3")];
        let mut next = 1;
        assert!(matches!(
            apply(&mut rows, Edit::Add, &mut next),
            Some(Update::Structure { focus, .. }) if focus == "2-key"
        ));
        assert!(apply(&mut rows, Edit::Key(1, "teams".into()), &mut next).is_some());
        assert!(apply(&mut rows, Edit::Value(1, "4".into()), &mut next).is_some());
        assert!(matches!(
            apply(&mut rows, Edit::Move(1, Direction::Up, "value"), &mut next),
            Some(Update::Structure { focus, .. }) if focus == "2-value"
        ));
        assert_eq!(rows[0], KeyValueRow::new(2, "teams", "4"));
        assert!(apply(&mut rows, Edit::Move(0, Direction::Up, "key"), &mut next).is_none());
        assert!(apply(&mut rows, Edit::Move(1, Direction::Down, "down"), &mut next).is_none());
        assert!(matches!(
            apply(&mut rows, Edit::Move(0, Direction::Down, "down"), &mut next),
            Some(Update::Structure { focus, .. }) if focus == "2-key"
        ));
        assert!(matches!(
            apply(&mut rows, Edit::Remove(1), &mut next),
            Some(Update::Structure { focus, .. }) if focus == "1-key"
        ));
        assert_eq!(rows, [KeyValueRow::new(1, "rounds", "3")]);
        assert!(matches!(
            apply(&mut rows, Edit::Remove(0), &mut next),
            Some(Update::Structure { focus, .. }) if focus == "add"
        ));
        assert!(rows.is_empty());
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn server_markup_connects_visible_errors_and_names_the_row_controls() {
        let mut dom = VirtualDom::new(|| {
            rsx! {
                KeyValueEditor {
                    id: "flags", label: "Feature flags", on_change: |_| {},
                    rows: vec![KeyValueRow::new(41, "", "maybe"), KeyValueRow::new(8, "hints", "true")],
                    errors: BTreeMap::from([(41, KeyValueErrors { key: None, value: Some("Enter true or false.".into()) })]),
                }
            }
        });
        dom.rebuild_in_place();
        let html = dioxus::ssr::render(&dom);
        for cue in [
            "class=\"ui-key-value-editor ui-stack\"",
            "aria-labelledby=\"flags-label\"",
            "aria-describedby=\"flags-hint\"",
            "aria-keyshortcuts=\"Alt+ArrowUp Alt+ArrowDown\"",
            "for=\"flags-41-key\"",
            "aria-describedby=\"flags-41-key-error\"",
            "aria-describedby=\"flags-41-value-error\"",
            "Enter a key.",
            "Enter true or false.",
            "aria-label=\"Move row 2 up\"",
            "aria-label=\"Move row 1 down\"",
            "aria-label=\"Remove row 1\"",
            "role=\"status\"",
        ] {
            assert!(html.contains(cue), "{cue}");
        }
        assert_eq!(html.matches("aria-invalid=\"true\"").count(), 2);
        assert_eq!(html.matches("disabled=true").count(), 2);
    }
}
