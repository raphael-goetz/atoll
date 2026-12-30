use super::*;

// Align off-grid drafts in the direction of travel. Widen before subtracting
// so a step from one end of the signed domain to the other cannot overflow.
fn adjacent(value: Option<i32>, min: i32, max: i32, step: i32, up: bool) -> Option<i32> {
    let (min, max, step) = (i64::from(min), i64::from(max), i64::from(step));
    let current = i64::from(value.unwrap_or_default());
    let last = min + (max - min) / step * step;
    let offset = current - min;
    let next = if up {
        (min + (offset.div_euclid(step) + 1) * step).max(min)
    } else {
        (min + (offset - 1).div_euclid(step) * step).min(last)
    };
    (min..=last).contains(&next).then_some(next as i32)
}

/// Integer spinbutton with native keyboard stepping and separate pointer targets.
/// Drafts stay strings so clearing the input or typing an out-of-range value is
/// possible. Set `min` (default 0), `max` and `step` to define the allowed grid.
#[component]
pub fn NumberField(
    id: String,
    label: String,
    value: String,
    on_edit: EventHandler<String>,
    #[props(default)] min: i32,
    #[props(default = i32::MAX)] max: i32,
    #[props(default = 1)] step: i32,
    #[props(default)] size: ControlSize,
    #[props(default)] required: bool,
    #[props(default)] read_only: bool,
    #[props(default)] disabled: bool,
    hint: Option<String>,
    error: Option<String>,
    unit: Option<String>,
    placeholder: Option<String>,
) -> Element {
    let invalid = error.is_some();
    let description = described_by(&id, hint.is_some(), invalid, unit.is_some());
    let editable = !disabled && !read_only;
    let max = max.max(min);
    let step = step.max(1);
    let current = value.parse::<i32>().ok();
    rsx! {
        Field { id: id.clone(), label: label.clone(), size, required, read_only, hint, error,
            div { class: "ui-input-row ui-number",
                div { class: "ui-field-box",
                    input {
                        id: "{id}", name: "{id}", r#type: "number", value: "{value}",
                        min: "{min}", max: "{max}", step: "{step}", required, disabled,
                        readonly: read_only, placeholder, aria_invalid: invalid.then_some("true"),
                        aria_describedby: description, aria_valuenow: current.map(|v| v.to_string()),
                        oninput: move |event| if editable { on_edit.call(event.value()); },
                    }
                }
                if let Some(unit) = unit {
                    span { class: "ui-field-unit", id: "{id}-unit", "{unit}" }
                }
                for (up, verb, glyph) in [(false, "Decrease", Glyph::ChevronDown), (true, "Increase", Glyph::ChevronUp)] {
                    {
                        let next = if current.is_none() && !value.is_empty() {
                            None
                        } else {
                            adjacent(current, min, max, step, up)
                        };
                        rsx! {
                            Button { label: "{verb} {label}", icon_only: true, icon: glyph, size,
                                controls: id.clone(), disabled: !editable || next.is_none(),
                                on_press: move |_| {
                                    if editable && let Some(n) = next { on_edit.call(n.to_string()); }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn step_buttons_are_available_to_hover_and_keyboard_but_absent_on_touch() {
        assert!(
            CSS.contains(".ui-number:not(:hover, :focus-within) > .ui-btn { visibility:hidden }")
        );
        assert!(CSS.contains(
            "@media (hover:none), (pointer:coarse) {\n  .ui-number > .ui-btn { display:none }"
        ));
    }

    #[test]
    fn step_in_the_requested_direction_and_stop_at_the_last_valid_tick() {
        assert_eq!(adjacent(Some(-2), -5, 6, 2, false), Some(-3));
        assert_eq!(adjacent(Some(-2), -5, 6, 2, true), Some(-1));
        assert_eq!(adjacent(Some(5), -5, 6, 2, true), None);
        assert_eq!(adjacent(Some(-5), -5, 6, 2, false), None);
        assert_eq!(adjacent(None, 3, 10, 2, true), Some(3));
        assert_eq!(adjacent(Some(i32::MAX), i32::MIN, i32::MAX, 1, true), None);
        assert_eq!(adjacent(Some(80), 1, 16, 5, false), Some(16));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn nonempty_unparsed_drafts_cannot_step_from_zero() {
        let html = render(|| {
            rsx! {
                for (id, value) in [("big", "2147483648"), ("exp", "1e2"), ("part", "0.5")] {
                    NumberField { key: "{id}", id: "{id}", label: "Copies", value: "{value}",
                        max: 4096, on_edit: |_| {} }
                }
            }
        });
        assert_eq!(html.matches("disabled=true").count(), 6);
    }
}
