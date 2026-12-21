use super::*;
use dioxus::html::input_data::MouseButton;

const MIN: u8 = 25;
const MAX: u8 = 75;
const STEP: u8 = 5;

fn key_position(key: Key, stacked: bool, rtl: bool, value: u8, restore: u8) -> Option<u8> {
    let increase = match key {
        Key::Home => return Some(MIN),
        Key::End => return Some(MAX),
        Key::Enter => return Some(if value == MIN { restore } else { MIN }),
        Key::ArrowUp if stacked => false,
        Key::ArrowDown if stacked => true,
        Key::ArrowLeft if !stacked => rtl,
        Key::ArrowRight if !stacked => !rtl,
        _ => return None,
    };
    Some(if increase {
        (value + STEP).min(MAX)
    } else {
        (value - STEP).max(MIN)
    })
}

#[derive(Clone, Copy)]
struct Drag {
    pointer: i32,
    original: u8,
    start: f64,
    extent: f64,
}

impl Drag {
    fn position(self, coordinate: f64) -> u8 {
        let delta = 100.0 * (coordinate - self.start) / self.extent;
        ((f64::from(self.original) + delta).round() as u8).clamp(MIN, MAX)
    }
}

fn rtl(_id: &str) -> bool {
    #[cfg(target_arch = "wasm32")]
    if let Some(handle) = element(_id) {
        return handle.matches(":dir(rtl)").unwrap_or_default();
    }
    false
}

// Measure the space shared by the panes, excluding the fixed-width control rail.
// Capture keeps movement relative to the original grab point outside the rail.
fn capture(_id: &str, _pointer: i32, _stacked: bool) -> Option<f64> {
    #[cfg(target_arch = "wasm32")]
    {
        let handle = element(_id)?;
        let rail = handle.parent_element()?;
        let pair = rail.parent_element()?;
        let extent = if _stacked {
            pair.client_height() - rail.client_height()
        } else {
            pair.client_width() - rail.client_width()
        };
        if extent > 0 && handle.set_pointer_capture(_pointer).is_ok() {
            return Some(if !_stacked && rtl(_id) {
                -f64::from(extent)
            } else {
                f64::from(extent)
            });
        }
    }
    None
}

fn release(_id: &str, _pointer: i32) {
    #[cfg(target_arch = "wasm32")]
    if let Some(handle) = element(_id)
        && handle.has_pointer_capture(_pointer)
    {
        let _ = handle.release_pointer_capture(_pointer);
    }
}

/// Two work areas with an adjustable separator. Give the split a unique `id`
/// and name its primary pane with `label`. Its initial share defaults to 50%
/// and stays within 25–75%. Narrow containers automatically stack the panes.
///
/// Drag the grip, use the adjacent buttons, or focus the separator and press
/// arrows, Home or End. Enter minimizes and restores the primary pane.
#[component]
pub fn PaneSplit(
    id: String,
    label: String,
    primary: Element,
    secondary: Element,
    #[props(default = 50)] initial_percent: u8,
    #[props(default)] stacked: bool,
) -> Element {
    let mut percent = use_signal(|| initial_percent.clamp(MIN, MAX));
    let mut restore = use_signal(|| 50);
    let mut narrow = use_signal(|| false);
    let mut drag = use_signal(|| None::<Drag>);
    let horizontal = stacked || narrow();
    let value = percent();
    let grip = format!("{id}-grip");
    let coordinate = move |event: &PointerEvent| {
        let p = event.client_coordinates();
        if horizontal { p.y } else { p.x }
    };
    let mut cancel = {
        let grip = grip.clone();
        move || {
            let current = drag.write().take();
            if let Some(action) = current {
                percent.set(action.original);
                release(&grip, action.pointer);
            }
        }
    };
    let cancel_pointer = {
        let mut cancel = cancel.clone();
        move |event: PointerEvent| {
            if drag().is_some_and(|action| action.pointer == event.pointer_id()) {
                cancel();
            }
        }
    };
    rsx! {
        div {
            id: "{id}", class: "ui-pane-split",
            onresize: move |event| {
                if let Ok(size) = event.get_content_box_size() {
                    let next = size.width < 768.0;
                    if next != narrow() {
                        narrow.set(next);
                    }
                }
            },
            div { class: "ui-pane-pair", "data-stacked": "{horizontal}",
                div { id: "{id}-primary", class: "ui-pane-slot", flex_grow: "{value}", {primary} }
                div { class: "ui-pane-rail",
                    Button {
                        label: "Shrink {label}", icon: Glyph::ChevronUp, icon_only: true, size: ControlSize::Small,
                        disabled: value == MIN, controls: "{id}-primary",
                        on_press: move |_| percent.set((value - STEP).max(MIN)),
                    }
                    div {
                        id: "{grip}", class: "ui-pane-grip", role: "separator", tabindex: "0",
                        aria_label: "{label}", aria_controls: "{id}-primary",
                        aria_orientation: if horizontal { "horizontal" } else { "vertical" },
                        aria_valuemin: "{MIN}", aria_valuemax: "{MAX}", aria_valuenow: "{value}",
                        aria_valuetext: "{value}%", "data-dragging": "{drag().is_some()}",
                        onkeydown: {
                            let mut cancel = cancel.clone();
                            let grip = grip.clone();
                            move |event| {
                                if event.is_composing() || !event.default_action_enabled()
                                    || !event.modifiers().is_empty() {
                                    return;
                                }
                                let key = event.key();
                                if key == Key::Escape && drag().is_some() {
                                    cancel();
                                } else if let Some(next) = key_position(key, horizontal, rtl(&grip), value, restore()) {
                                    if next == MIN && value != MIN { restore.set(value); }
                                    percent.set(next);
                                } else {
                                    return;
                                }
                                event.prevent_default();
                                event.stop_propagation();
                            }
                        },
                        onpointerdown: {
                            let grip = grip.clone();
                            move |event| {
                                if event.is_primary() && event.trigger_button() == Some(MouseButton::Primary)
                                    && let Some(extent) = capture(&grip, event.pointer_id(), horizontal) {
                                    event.prevent_default();
                                    crate::focus_id(&grip);
                                    drag.set(Some(Drag {
                                        pointer: event.pointer_id(), original: value,
                                        start: coordinate(&event), extent,
                                    }));
                                }
                            }
                        },
                        onpointermove: move |event| {
                            if let Some(action) = drag()
                                && action.pointer == event.pointer_id() {
                                let next = action.position(coordinate(&event));
                                if next != value { percent.set(next); }
                            }
                        },
                        onpointerup: move |event| {
                            if drag().is_some_and(|action| action.pointer == event.pointer_id()) {
                                drag.set(None);
                            }
                        },
                        onpointercancel: cancel_pointer.clone(),
                        onlostpointercapture: cancel_pointer,
                        onblur: move |_| cancel(),
                    }
                    Button {
                        label: "Grow {label}", icon: Glyph::ChevronDown, icon_only: true, size: ControlSize::Small,
                        disabled: value == MAX, controls: "{id}-primary",
                        on_press: move |_| percent.set((value + STEP).min(MAX)),
                    }
                }
                div { class: "ui-pane-slot", flex_grow: "{100 - value}", {secondary} }
            }
        }
    }
}

pub(crate) const SPLIT_CSS: &str = r#"
.ui-pane-split { min-inline-size:0; container:ui-pane-split / inline-size }
.ui-pane-pair { display:flex }
.ui-pane-slot { flex-basis:0; min-inline-size:0; min-block-size:0 }
.ui-pane-rail { display:flex; flex-direction:column; flex:none; gap:var(--space-1); background:var(--canvas) }
.ui-pane-grip {
  flex:1; display:grid; place-items:center; min-inline-size:var(--ui-target); min-block-size:var(--ui-target);
  cursor:col-resize; touch-action:none; user-select:none; color:var(--edge);
}
.ui-pane-grip::before { content:""; inline-size:6px; block-size:var(--space-8); border-inline:var(--stroke-strong) solid }
.ui-pane-grip:is(:hover,:focus-visible) { color:var(--text); background:var(--raised) }
.ui-pane-grip[data-dragging=true] { color:var(--focus); background:var(--selected) }
.ui-pane-pair[data-stacked=false] > .ui-pane-rail svg { rotate:-90deg }
.ui-pane-pair[data-stacked=false]:dir(rtl) > .ui-pane-rail svg { rotate:90deg }
.ui-pane-pair[data-stacked=true] { flex-direction:column; block-size:clamp(44rem,92dvh,68rem) }
.ui-pane-pair[data-stacked=true] > .ui-pane-slot { overflow:auto; position:relative; padding:var(--space-1) }
.ui-pane-pair[data-stacked=true] > .ui-pane-rail { flex-direction:row }
.ui-pane-pair[data-stacked=true] > .ui-pane-rail > .ui-pane-grip { cursor:row-resize }
.ui-pane-pair[data-stacked=true] > .ui-pane-rail > .ui-pane-grip::before {
  inline-size:var(--space-8); block-size:6px; border-inline:0; border-block:var(--stroke-strong) solid;
}
/* Stack static previews before a resize observer can set the interactive axis. */
@container ui-pane-split (width < 768px) {
  .ui-pane-pair[data-stacked=false] { flex-direction:column; gap:var(--space-3) }
  .ui-pane-pair[data-stacked=false] > .ui-pane-rail { display:none }
  .ui-pane-pair[data-stacked=false] > .ui-pane-slot { flex-basis:auto }
}
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_respect_axis_direction_and_bounds() {
        assert_eq!(key_position(Key::ArrowUp, false, false, 50, 50), None);
        assert_eq!(
            key_position(Key::ArrowRight, false, false, 72, 50),
            Some(MAX)
        );
        assert_eq!(key_position(Key::ArrowRight, false, true, 50, 50), Some(45));
        assert_eq!(key_position(Key::ArrowUp, true, false, 27, 50), Some(MIN));
        assert_eq!(key_position(Key::Enter, true, false, MIN, 63), Some(63));
        assert_eq!(key_position(Key::Home, false, false, 50, 50), Some(MIN));
        assert_eq!(key_position(Key::End, true, false, 50, 50), Some(MAX));
    }

    #[test]
    fn drag_is_relative_to_the_initial_grab() {
        let action = Drag {
            pointer: 1,
            original: 35,
            start: 200.0,
            extent: 500.0,
        };
        assert_eq!(action.position(250.0), 45);
        assert_eq!(action.position(0.0), MIN);
        assert_eq!(action.position(900.0), MAX);
        assert_eq!(
            Drag {
                extent: -500.0,
                ..action
            }
            .position(250.0),
            MIN
        );
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn separators_name_the_primary_pane_and_report_its_clamped_share() {
        let mut dom = VirtualDom::new(|| {
            rsx! {
                PaneSplit { id: "pair", label: "Console", initial_percent: 55,
                    primary: rsx! { "Console" }, secondary: rsx! { "Log" } }
                PaneSplit { id: "stack", label: "Code", stacked: true, initial_percent: 98,
                    primary: rsx! { "Code" }, secondary: rsx! { "Preview" } }
            }
        });
        dom.rebuild_in_place();
        let html = dioxus::ssr::render(&dom);
        let grips: Vec<_> = html
            .split('<')
            .filter(|tag| tag.contains("role=\"separator\""))
            .collect();
        assert_eq!(grips.len(), 2);
        for grip in &grips {
            assert!(grip.contains("tabindex=\"0\""));
            assert!(grip.contains("aria-valuemin=\"25\"") && grip.contains("aria-valuemax=\"75\""));
        }
        assert!(
            grips[0].contains("aria-controls=\"pair-primary\"")
                && html.contains("id=\"pair-primary\"")
        );
        assert!(
            grips[0].contains("aria-label=\"Console\"")
                && grips[0].contains("aria-valuenow=\"55\"")
        );
        assert!(grips[0].contains("aria-orientation=\"vertical\""));
        assert!(
            grips[1].contains("aria-orientation=\"horizontal\"")
                && grips[1].contains("aria-valuenow=\"75\"")
        );
        assert!(
            html.contains("aria-label=\"Shrink Code\"")
                && html.contains("aria-label=\"Grow Console\"")
        );
    }
}
