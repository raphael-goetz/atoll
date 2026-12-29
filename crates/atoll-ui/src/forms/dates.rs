//! Date and time controls. Drafts are strings, selections are civil days.
//! Time zone conversion and the reference day belong to the form owner.

mod civil;
pub use civil::*;

use crate::{
    Button, ButtonVariant, ControlSize, Field, Glyph, Icon, described_by, focus_id, overlay::Panel,
};
use dioxus::prelude::*;

#[cfg(feature = "gallery")]
mod gallery;
#[cfg(feature = "gallery")]
pub(super) use gallery::DateExamples;

fn destination(day: CivilDate, start: WeekStart, key: Key, mods: Modifiers) -> Option<CivilDate> {
    let months = if mods == Modifiers::SHIFT { 12 } else { 1 };
    if !mods.is_empty() && (months != 12 || !matches!(key, Key::PageUp | Key::PageDown)) {
        return None;
    }
    let column = day.column(start) as i8;
    Some(match key {
        Key::ArrowUp => day.shift_weekday(-7),
        Key::ArrowDown => day.shift_weekday(7),
        Key::ArrowLeft => day.shift_weekday(-1),
        Key::ArrowRight => day.shift_weekday(1),
        Key::Home => day.shift_weekday(-column),
        Key::End => day.shift_weekday(6 - column),
        Key::PageUp => day.shift_month(-months),
        Key::PageDown => day.shift_month(months),
        _ => return None,
    })
}

/// A single month with one keyboard stop and a controlled selection. Supply
/// today's date in the same time zone as your schedule.
#[component]
pub fn Calendar(
    id: String,
    label: String,
    today: CivilDate,
    value: Option<CivilDate>,
    on_change: EventHandler<CivilDate>,
    #[props(default)] rules: DateRules,
    #[props(default)] size: ControlSize,
    #[props(default)] disabled: bool,
    hint: Option<String>,
    error: Option<String>,
) -> Element {
    rsx! {
        CalendarGrid { id, label, today, rules, size, disabled, hint, error,
            value: value.map(|d| DateRange::new(d,d)), paired: false, on_change }
    }
}

/// Inclusive two-click selection. A second click earlier than the first
/// reverses the endpoints. Escape discards the first click without committing.
#[component]
pub fn DateRangePicker(
    id: String,
    label: String,
    today: CivilDate,
    value: Option<DateRange>,
    on_change: EventHandler<Option<DateRange>>,
    #[props(default)] rules: DateRules,
    #[props(default)] size: ControlSize,
    #[props(default)] disabled: bool,
    hint: Option<String>,
    error: Option<String>,
) -> Element {
    let mut anchor = use_signal(|| None::<CivilDate>);
    use_effect(use_reactive((&value, &rules, &disabled), move |_| {
        anchor.set(None)
    }));
    let draft = anchor().filter(|_| !disabled);
    let status = match (draft, value) {
        (Some(day), _) => format!("From {day} · Choose the other day"),
        (_, Some(range)) => format!("{} to {}", range.start, range.end),
        _ => "Choose a start date".to_owned(),
    };
    let cancel = draft.is_some();
    let target = id.clone();
    rsx! {
        div { class: "ui-date-range",
            onkeydown: move |event| {
                if cancel && event.key() == Key::Escape && !event.is_composing() && event.default_action_enabled() {
                    event.prevent_default();
                    event.stop_propagation();
                    anchor.set(None);
                }
            },
            CalendarGrid { id: id.clone(), label, today, rules, size, disabled, hint, error, paired: true,
                value, anchor: draft,
                on_change: move |day| {
                    if let Some(first) = draft {
                        anchor.set(None);
                        on_change.call(Some(DateRange::new(first, day)));
                    } else {
                        anchor.set(Some(day));
                    }
                }
            }
            div { class: "ui-row ui-range-status",
                span { role: "status", "{status}" }
                Button { label: if cancel { "Cancel" } else { "Clear" }, size,
                    disabled: disabled || (!cancel && value.is_none()),
                    on_press: move |_| {
                        if cancel { anchor.set(None); } else { on_change.call(None); }
                        focus_id(&target);
                    }
                }
            }
        }
    }
}

// One roving tab stop spans both months. Keep it in view when a narrow
// container hides the other month or navigation crosses a month boundary.
#[component]
fn CalendarGrid(
    id: String,
    label: String,
    today: CivilDate,
    rules: DateRules,
    size: ControlSize,
    disabled: bool,
    paired: bool,
    value: Option<DateRange>,
    anchor: Option<CivilDate>,
    hint: Option<String>,
    error: Option<String>,
    on_change: EventHandler<CivilDate>,
) -> Element {
    let seed = rules.clamp(value.map_or(today, DateRange::start));
    let mut cursor = use_signal(|| seed);
    let mut left = use_signal(|| seed.first());
    use_effect(use_reactive((&value,), move |(value,)| {
        if value.is_some_and(|v| !v.contains(*cursor.peek())) {
            cursor.set(seed);
            left.set(seed.first());
        }
    }));
    let day = rules.clamp(cursor());
    let first = if paired && left().shift_month(1) == day.first() {
        left()
    } else {
        day.first()
    };
    let second = first.shift_month(1);
    let show_pair = paired && second != first;
    let selected = anchor.map(|d| DateRange::new(d, d)).or(value);
    let invalid = error.is_some();
    let desc = described_by(&id, hint.is_some(), invalid, false);
    let mut move_focus = use_signal(|| false);
    let target = id.clone();
    use_effect(move || {
        if move_focus() {
            move_focus.set(false);
            focus_id(&target);
        }
    });
    let navigate = |delta| {
        let next = rules.clamp(day.shift_month(delta));
        let blocked = disabled || next.first() == day.first();
        let backward = delta < 0;
        rsx! {
            div { class: "ui-cal-nav", "data-back": "{backward}",
                Button { label: if backward { "Previous month" } else { "Next month" },
                    size, variant: ButtonVariant::Ghost, icon_only: true, icon: Glyph::ChevronRight,
                    disabled: blocked, on_press: move |_| {
                        cursor.set(next);
                        left.set(next.first());
                        move_focus.set(true);
                    }
                }
            }
        }
    };
    let week_start = rules.week_start;
    let month_view = |month: CivilDate| {
        let month_title = format!("{id}-month-{month}");
        let offset = month.column(week_start);
        let rows = (offset + month.length()).div_ceil(7);
        let current = day.first() == month;
        // Keep unavailable dates discoverable inside the bounds.
        let limits = DateRules {
            min: rules.min,
            max: rules.max,
            ..Default::default()
        };
        rsx! {
            div { class: "ui-cal-month", "data-current": "{current}",
                h4 { id: "{month_title}", aria_live: "polite", aria_atomic: "true",
                    "{month.month_name()} {month.year}"
                }
                div { role: "grid", aria_labelledby: "{id}-label {month_title}",
                    aria_multiselectable: paired.then_some("true"),
                    onkeydown: move |event| {
                        if !disabled && !event.is_composing() && event.default_action_enabled()
                            && let Some(next) = destination(day, week_start, event.key(), event.modifiers()) {
                            event.prevent_default();
                            event.stop_propagation();
                            let next = limits.clamp(next);
                            if next.first() != first && next.first() != second {
                                left.set(next.first());
                            }
                            cursor.set(next);
                            move_focus.set(true);
                        }
                    },
                    div { role: "row",
                        for col in 0..7 {
                            {
                                let weekday = WEEKDAYS[(week_start as usize + col) % 7];
                                rsx! { span { role: "columnheader", aria_label: weekday, "{&weekday[..2]}" } }
                            }
                        }
                    }
                    for row in 0..rows {
                        div { role: "row",
                            for index in row * 7..row * 7 + 7 {
                                if (offset..offset + month.length()).contains(&index) {
                                    {
                                        let date = CivilDate { day: index + 1 - offset, ..month };
                                        let active = date == day;
                                        let blocked = disabled || !rules.allows(DateRange::new(anchor.unwrap_or(date), date));
                                        let out_of_bounds = date != rules.clamp(date);
                                        let picked = selected.is_some_and(|range| range.contains(date));
                                        let endpoint = selected.is_some_and(|range| date == range.start || date == range.end);
                                        rsx! {
                                            div { role: "gridcell", aria_selected: "{picked}", aria_disabled: blocked.then_some("true"),
                                                "data-endpoint": endpoint.then_some("true"),
                                                button { r#type: "button", class: "ui-cal-day", disabled: disabled || out_of_bounds,
                                                    id: active.then(|| id.clone()),
                                                    tabindex: if active && !disabled { "0" } else { "-1" },
                                                    aria_label: "{date.month_name()} {date.day}, {date.year}",
                                                    aria_disabled: blocked.then_some("true"),
                                                    aria_current: (date == today).then_some("date"),
                                                    onfocus: move |_| cursor.set(date),
                                                    onclick: move |_| {
                                                        cursor.set(date);
                                                        if !blocked { on_change.call(date); }
                                                    },
                                                    "{date.day}"
                                                }
                                            }
                                        }
                                    }
                                } else {
                                    div { role: "gridcell", aria_disabled: "true" }
                                }
                            }
                        }
                    }
                }
            }
        }
    };
    rsx! {
        Field { id: id.clone(), label, group: true, size, hint, error,
            div { role: "group", class: "ui-calendar", aria_labelledby: "{id}-label",
                aria_describedby: desc, aria_invalid: invalid.then_some("true"),
                div { class: "ui-cal-pages",
                    {navigate(-1)}
                    {month_view(first)}
                    if show_pair { {month_view(second)} }
                    {navigate(1)}
                }
            }
        }
    }
}

// Native patterns cannot reject a nonexistent leap day or a valid clock
// reading between ticks. Keep those drafts from submitting in native forms.
#[cfg(target_arch = "wasm32")]
fn use_validity(id: &str, message: Option<&'static str>) {
    use wasm_bindgen::JsCast;
    let id = id.to_owned();
    use_effect(use_reactive((&id, &message), move |(id, message)| {
        if let Some(input) = web_sys::window()
            .and_then(|window| window.document())
            .and_then(|document| document.get_element_by_id(&id))
            .and_then(|node| node.dyn_into::<web_sys::HtmlInputElement>().ok())
        {
            input.set_custom_validity(message.unwrap_or_default());
        }
    }));
}

/// Controlled ISO date draft with a clear action and a calendar dialog.
/// Validate nonempty drafts with [`DateRules::validate`] before saving.
#[component]
pub fn DatePicker(
    id: String,
    label: String,
    today: CivilDate,
    value: String,
    on_edit: EventHandler<String>,
    #[props(default)] rules: DateRules,
    #[props(default)] size: ControlSize,
    #[props(default)] required: bool,
    #[props(default)] read_only: bool,
    #[props(default)] disabled: bool,
    #[props(default)] initial_open: bool,
    hint: Option<String>,
    error: Option<String>,
) -> Element {
    let mut expanded = use_signal(|| initial_open);
    let mut touched = use_signal(|| false);
    let editable = !disabled && !read_only;
    let open = editable && expanded();
    use_effect(use_reactive((&editable,), move |(enabled,)| {
        if !enabled {
            expanded.set(false);
        }
    }));
    let date = rules.validate(&value);
    #[cfg(target_arch = "wasm32")]
    use_validity(&id, date.err().filter(|_| !value.is_empty()));
    let error = error.or_else(|| {
        if value.is_empty() {
            (required && touched()).then(|| "Enter a date.".to_owned())
        } else if touched() || value.len() >= 10 {
            date.err().map(str::to_owned)
        } else {
            None
        }
    });
    let hint = hint.map_or_else(
        || "Use YYYY-MM-DD.".into(),
        |text| format!("{text} Use YYYY-MM-DD."),
    );
    let invalid = error.is_some();
    let desc = described_by(&id, true, invalid, false);
    let target = id.clone();
    let trigger = format!("{id}-trigger");
    let name = match date {
        Ok(date) => format!("Change {label}, {date}"),
        Err(_) => format!("Choose {label}"),
    };
    rsx! {
        Field { id: id.clone(), label: label.clone(), size, required, read_only, hint, error,
            div { class: "ui-input-row ui-date-entry",
                div { class: "ui-field-box",
                    input {
                        id: "{id}", name: "{id}", r#type: "text", value: "{value}",
                        placeholder: "YYYY-MM-DD", required, disabled, readonly: read_only,
                        pattern: "[0-9]{{4}}-[0-9]{{2}}-[0-9]{{2}}",
                        aria_invalid: invalid.then_some("true"), aria_describedby: desc,
                        oninput: move |event| if editable { on_edit.call(event.value()); },
                        onblur: move |_| if editable { touched.set(true); },
                        oninvalid: move |_| touched.set(true),
                    }
                }
                if !read_only {
                    button { id: "{trigger}", r#type: "button", class: "ui-btn ui-date-trigger", "data-square": "true",
                        "data-variant": "neutral", aria_label: "{name}", aria_haspopup: "dialog",
                        aria_expanded: "{open}", aria_controls: open.then(|| format!("{id}-dialog")),
                        disabled, onclick: move |_| if editable {
                            // Safari may leave pointer focus on the text box.
                            // Give the panel a stable invoker for focus return.
                            focus_id(&trigger);
                            expanded.set(true);
                        },
                        Icon { glyph: Glyph::ChevronDown }
                    }
                    if !value.is_empty() {
                        Button { label: "Clear {label}", icon_only: true, icon: Glyph::Close,
                            size, disabled, variant: ButtonVariant::Quiet,
                            on_press: move |_| {
                                on_edit.call(String::new());
                                touched.set(true);
                                focus_id(&target);
                            }
                        }
                    }
                }
                if open {
                    Panel { id: "{id}-dialog", class: "ui-modal ui-date-dialog",
                        initial: ".ui-cal-day[tabindex='0']", on_dismiss: move |_| expanded.set(false),
                        h2 { class: "ui-sr-only", id: "{id}-dialog-title", "Choose {label}" }
                        Calendar { id: "{id}-calendar", label: label.clone(), today, size, rules,
                            value: date.ok(),
                            hint: "Use arrows for days, Home and End for week edges, Page Up and Page Down for months. Hold Shift to change years.",
                            on_change: move |day: CivilDate| {
                                on_edit.call(day.to_string());
                                expanded.set(false);
                            }
                        }
                        div { class: "ui-panel-actions",
                            Button { label: "Cancel", size, on_press: move |_| expanded.set(false) }
                        }
                    }
                }
            }
        }
    }
}

fn minutes(value: &str) -> Option<u16> {
    let [a, b, b':', c, d] = *value.as_bytes() else {
        return None;
    };
    if ![a, b, c, d].iter().all(u8::is_ascii_digit) {
        return None;
    }
    let hour = u16::from((a - b'0') * 10 + b - b'0');
    let minute = u16::from((c - b'0') * 10 + d - b'0');
    (hour < 24 && minute < 60).then_some(hour * 60 + minute)
}

/// Validate a nonempty 24-hour HH:MM draft. Returns minutes since midnight.
/// The step in minutes is clamped to 1 through 1440.
pub fn validate_time(value: &str, step: u16) -> Result<u16, &'static str> {
    let minutes = minutes(value).ok_or("Enter a time from 00:00 to 23:59.")?;
    if !minutes.is_multiple_of(step.clamp(1, 1440)) {
        return Err("Choose a time on the indicated minute interval.");
    }
    Ok(minutes)
}

fn step_time(current: Option<u16>, step: u16, key: Key) -> Option<String> {
    let last = 1439 / step * step;
    let next = match key {
        Key::ArrowUp => current.map_or(0, |v| ((v / step + 1) * step).min(last)),
        Key::ArrowDown => current.map_or(last, |v| v.saturating_sub(1) / step * step),
        Key::Home => 0,
        Key::End => last,
        _ => return None,
    };
    Some(format!("{:02}:{:02}", next / 60, next % 60))
}

/// Controlled 24-hour time draft. Up and Down step between minute intervals
/// measured from midnight. Home and End reach the first and last valid times.
#[component]
pub fn TimeField(
    id: String,
    label: String,
    value: String,
    on_edit: EventHandler<String>,
    #[props(default = 1)] step: u16,
    #[props(default)] size: ControlSize,
    #[props(default)] required: bool,
    #[props(default)] read_only: bool,
    #[props(default)] disabled: bool,
    hint: Option<String>,
    error: Option<String>,
) -> Element {
    let mut touched = use_signal(|| false);
    let step = step.clamp(1, 1440);
    let editable = !read_only && !disabled;
    let current = minutes(&value);
    let interval = format!("HH:MM · {step}-minute intervals.");
    let hint = hint
        .map(|text| format!("{text} {interval}"))
        .unwrap_or(interval);
    #[cfg(target_arch = "wasm32")]
    use_validity(
        &id,
        validate_time(&value, step)
            .err()
            .filter(|_| !value.is_empty()),
    );
    let error = error.or_else(|| {
        if value.is_empty() {
            (required && touched()).then(|| "Enter a time.".to_owned())
        } else if touched() || value.len() >= 5 {
            validate_time(&value, step).err().map(str::to_owned)
        } else {
            None
        }
    });
    let invalid = error.is_some();
    let desc = described_by(&id, true, invalid, false);
    let last = 1439 / step * step;
    rsx! {
        Field { id: id.clone(), label, size, required, read_only, hint, error,
            div { class: "ui-field-box", "data-leading": "true",
                Icon { glyph: if read_only { Glyph::Lock } else { Glyph::Clock } }
                input {
                    id: "{id}", name: "{id}", r#type: "text", role: "spinbutton", value: "{value}",
                    placeholder: "HH:MM", required, disabled, readonly: read_only,
                    pattern: "([01][0-9]|2[0-3]):[0-5][0-9]",
                    aria_invalid: invalid.then_some("true"), aria_describedby: desc,
                    aria_valuemin: "0", aria_valuemax: "{last}",
                    aria_valuenow: current.filter(|&v| v <= last).map(|v| v.to_string()),
                    aria_valuetext: "{value}",
                    oninput: move |event| if editable { on_edit.call(event.value()); },
                    onblur: move |_| if editable { touched.set(true); },
                    oninvalid: move |_| touched.set(true),
                    onkeydown: move |event| {
                        if editable && !event.is_composing() && event.default_action_enabled()
                            && event.modifiers().is_empty()
                            && let Some(next) = step_time(current, step, event.key()) {
                            event.prevent_default();
                            event.stop_propagation();
                            on_edit.call(next);
                        }
                    }
                }
            }
        }
    }
}

pub(super) const CSS: &str = r#"
.ui-calendar { container-type:inline-size; min-inline-size:0; max-inline-size:100% }
.ui-cal-pages { position:relative; display:grid; grid-auto-flow:column; grid-auto-columns:minmax(0,1fr);
    gap:var(--space-4); background:var(--card); padding:var(--space-3);
    border:var(--stroke-hairline) solid var(--card-edge) }
.ui-cal-month { min-inline-size:0 }
.ui-cal-month[data-current=false] { display:none }
@container (min-width:42rem) {
    .ui-cal-month[data-current=false] { display:block }
}
.ui-cal-month h4 { display:grid; place-items:center; text-align:center; min-block-size:var(--control-height);
    padding-inline:calc(var(--control-height) + var(--space-1)); margin:0 0 var(--space-2) }
.ui-cal-nav { position:absolute; inset-block-start:var(--space-3); inset-inline-end:var(--space-3); z-index:1 }
.ui-cal-nav[data-back=true] { inset-inline:auto; inset-inline-start:var(--space-3) }
.ui-cal-nav[data-back=true] .ui-icon { rotate:180deg }
.ui-cal-month [role=grid] { overflow:auto; position:relative; padding:var(--space-1); margin:calc(-1 * var(--space-1)) }
/* At enlarged text sizes, keep both digits within the day button. Any
   extra width scrolls inside this grid, including in an inline dialog. */
.ui-cal-month [role=row] { display:grid;
    grid-template-columns:repeat(7,minmax(max(var(--ui-target),2ch + 2 * var(--stroke-strong)),1fr)) }
.ui-cal-month [role=columnheader] { text-align:center; text-transform:none; color:var(--muted);
    padding-block:var(--space-1); font:var(--type-label); letter-spacing:var(--tracking-label) }
.ui .ui-cal-day { display:block; inline-size:100%; min-block-size:var(--control-height);
    font:var(--type-body); letter-spacing:var(--tracking-body); font-variant-numeric:tabular-nums;
    background:transparent; color:var(--text); border:var(--stroke-strong) solid transparent;
    padding:0; cursor:pointer; transition:border-color var(--motion-base) var(--ease-standard) }
.ui-cal-day[aria-current=date] { text-decoration:underline; text-underline-offset:0.2em; text-decoration-thickness:2px }
.ui-cal-month [aria-selected=true] .ui-cal-day { background:var(--selected); color:var(--accent); border-block-color:currentColor }
.ui-cal-month [data-endpoint] .ui-cal-day { background:var(--action); color:var(--on-action); font-weight:bold; border-color:var(--action) }
.ui .ui-cal-day[aria-disabled=true] { color:var(--muted); background:var(--card); text-decoration:line-through; cursor:not-allowed }
.ui .ui-cal-day:not([aria-disabled]):hover, .ui-preview-hover .ui-cal-day[tabindex="0"] { border-color:currentColor }
.ui .ui-cal-day:not([aria-disabled]):active, .ui-preview-press .ui-cal-day[tabindex="0"] { background:var(--action-pressed); color:var(--on-action) }
.ui .ui-cal-day:focus-visible, .ui-preview-focus .ui-cal-day[tabindex="0"] {
    position:relative; z-index:1; outline:var(--stroke-focus) solid var(--focus); outline-offset:var(--stroke-offset) }
.ui-date-range { min-inline-size:0 }
.ui-range-status { margin-block-start:var(--space-2); justify-content:space-between }
.ui-date-entry { flex-wrap:wrap }
.ui-date-entry .ui-field-box { flex:1 1 8.5rem }
.ui-date-entry > .ui-date-trigger { --control-height:inherit }
.ui dialog.ui-date-dialog { padding:var(--space-4); inline-size:min(25rem,100% - var(--space-3)); gap:var(--space-3) }
.ui dialog.ui-date-dialog[open]:not(:modal) { position:relative; flex:1 0 100%; max-block-size:none; max-inline-size:100%; margin:0 }
@supports (position-area: bottom) {
    .ui-date-trigger[aria-expanded=true] { anchor-name:--ui-date-open }
    .ui dialog.ui-date-dialog:modal { position-anchor:--ui-date-open; inset:auto; margin:var(--space-2);
        inline-size:min(25rem,100dvw - var(--space-4));
        position-area:bottom span-left; position-try-fallbacks:flip-block,flip-inline,flip-block flip-inline }
}
@container (max-width:20rem) {
    .ui-cal-pages { padding-inline:var(--space-1) }
}
@media (forced-colors:active) {
    .ui-cal-month [aria-selected=true] .ui-cal-day { border-color:Highlight }
    .ui-cal-month [data-endpoint] .ui-cal-day { border-style:double; border-width:4px }
}
"#;

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use crate::forms::render;

    #[test]
    fn grid_keys_respect_week_start_and_clamp_short_months() {
        let day = CivilDate::parse("2024-02-29").unwrap();
        let go = |key| {
            destination(day, WeekStart::Sunday, key, Modifiers::empty())
                .unwrap()
                .to_string()
        };
        assert_eq!(go(Key::ArrowLeft), "2024-02-28");
        assert_eq!(go(Key::ArrowRight), "2024-03-01");
        assert_eq!(go(Key::ArrowUp), "2024-02-22");
        assert_eq!(go(Key::ArrowDown), "2024-03-07");
        assert_eq!(go(Key::Home), "2024-02-25");
        assert_eq!(go(Key::End), "2024-03-02");
        assert_eq!(go(Key::PageUp), "2024-01-29");
        assert_eq!(go(Key::PageDown), "2024-03-29");
        for (key, expected) in [(Key::PageDown, "2025-02-28"), (Key::PageUp, "2023-02-28")] {
            assert_eq!(
                destination(day, WeekStart::Monday, key, Modifiers::SHIFT)
                    .unwrap()
                    .to_string(),
                expected
            );
        }
        assert_eq!(
            destination(day, WeekStart::Monday, Key::Home, Modifiers::CONTROL),
            None
        );
    }

    #[test]
    fn time_drafts_and_steps_use_a_24_hour_clock() {
        for text in ["24:00", "10:60", "7:15", "09:1x", "10-45", "🌊!"] {
            assert!(validate_time(text, 1).is_err());
        }
        assert!(validate_time("15:44", 15).is_err());
        assert_eq!(validate_time("15:45", 15), Ok(945));
        assert_eq!(validate_time("23:59", 0), Ok(1439));
        assert_eq!(
            step_time(Some(944), 15, Key::ArrowUp).as_deref(),
            Some("15:45")
        );
        assert_eq!(
            step_time(Some(944), 15, Key::ArrowDown).as_deref(),
            Some("15:30")
        );
        assert_eq!(
            step_time(Some(1439), 15, Key::ArrowUp).as_deref(),
            Some("23:45")
        );
        assert_eq!(
            step_time(Some(0), 15, Key::ArrowDown).as_deref(),
            Some("00:00")
        );
    }

    #[test]
    fn day_and_range_grids_have_named_headers_and_one_stop_per_control() {
        let html = render(|| {
            let today = CivilDate::parse("2024-02-28").unwrap();
            let rules = DateRules {
                disabled_dates: vec![today.shift_weekday(-1)],
                ..DateRules::default()
            };
            rsx! {
                Calendar { id: "date", label: "Date", hint: "Pick a day", today, value: today,
                    rules, on_change: |_| {} }
                DateRangePicker { id: "range", label: "Open days", today,
                    value: DateRange::new(today,today.shift_weekday(2)), on_change: |_| {} }
            }
        });
        for part in [
            "role=\"row\"",
            "role=\"gridcell\"",
            "role=\"columnheader\"",
            "aria-label=\"Monday\"",
            "aria-labelledby=\"date-label date-month-2024-02-01\"",
            "aria-describedby=\"date-hint\"",
            "aria-disabled=\"true\"",
            "aria-current=\"date\"",
            "aria-multiselectable=\"true\"",
            "aria-label=\"February 29, 2024\"",
            "2024-02-28 to 2024-03-01",
        ] {
            assert!(html.contains(part), "missing {part}");
        }
        assert_eq!(html.matches("role=\"grid\"").count(), 3);
        assert_eq!(html.matches("tabindex=\"0\"").count(), 2);
        assert_eq!(html.matches("aria-selected=\"true\"").count(), 4);
        assert_eq!(html.matches("data-endpoint=\"true\"").count(), 3);
        assert!(html.contains("class=\"ui-cal-month\""));
        assert!(CSS.contains(".ui-cal-month [role=grid] { overflow:auto"));
        assert!(CSS.contains("repeat(7,minmax(max(var(--ui-target),2ch"));
    }

    #[test]
    fn late_time_draft_does_not_exceed_the_spoken_maximum() {
        let html = render(|| {
            rsx! {
                TimeField { id: "time", label: "Start", value: "23:59", step: 15, on_edit: |_| {} }
            }
        });
        assert!(html.contains(r#"aria-invalid="true""#));
        assert!(html.contains(r#"aria-valuemax="1425""#));
        assert!(html.contains(r#"aria-valuetext="23:59""#));
        assert!(!html.contains("aria-valuenow="));
    }

    #[test]
    fn date_dialog_and_time_field_keep_labels_descriptions_and_corrections() {
        let html = render(|| {
            rsx! {
                DatePicker { id: "open", label: "Open day", value: "2024-02-30",
                    today: CivilDate::parse("2024-02-28").unwrap(), initial_open: true, on_edit: |_| {} }
                TimeField { id: "time", label: "Open time", value: "25:00", step: 15,
                    required: true, size: ControlSize::Large, on_edit: |_| {} }
            }
        });
        for part in [
            "for=\"open\"",
            "aria-describedby=\"open-hint open-error\"",
            "aria-invalid=\"true\"",
            "aria-haspopup=\"dialog\"",
            "aria-controls=\"open-dialog\"",
            "role=\"dialog\"",
            "aria-modal=\"true\"",
            "aria-labelledby=\"open-dialog-title\"",
            "aria-label=\"Clear Open day\"",
            "for=\"time\"",
            "role=\"spinbutton\"",
            "aria-describedby=\"time-hint time-error\"",
            "data-size=\"lg\"",
        ] {
            assert!(html.contains(part), "missing {part}");
        }
    }
}
