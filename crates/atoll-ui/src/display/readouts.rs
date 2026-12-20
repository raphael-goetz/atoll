//! Task progress and bounded measurements with visible text equivalents.

use dioxus::prelude::*;

/// Visual treatment of a progress bar. Both variants accept the same values.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ProgressVariant {
    /// Continuous fill.
    #[default]
    Bar,
    /// Twenty segments in the style of a game experience bar.
    Pixel,
}

/// A task with a known or unknown completion fraction. Omit `value` while
/// waiting for an estimate. Non-finite values and invalid totals also show
/// indeterminate progress. Finite readings are clamped to the task's bounds.
#[component]
pub fn Progress(
    label: String,
    value: Option<f64>,
    #[props(default = 100.0)] max: f64,
    #[props(default)] variant: ProgressVariant,
) -> Element {
    let variant = match variant {
        ProgressVariant::Bar => "bar",
        ProgressVariant::Pixel => "pixel",
    };
    let max = (max.is_finite() && max > 0.0).then_some(max);
    let value = value
        .filter(|v| v.is_finite())
        .zip(max)
        .map(|(v, end)| v.clamp(0.0, end));
    let percent = value.zip(max).map(|(v, end)| v / end * 100.0);
    let detail = match percent {
        None => "In progress".to_owned(),
        Some(p) if p < 100.0 => format!("{}%", p.round().min(99.0)),
        Some(_) => "100%".to_owned(),
    };
    rsx! {
        div { class: "ui-progress", "data-variant": variant,
            div { class: "ui-readout-label", aria_hidden: "true",
                span { "{label}" }
                span { "{detail}" }
            }
            div {
                class: "ui-readout-track", role: "progressbar", aria_label: "{label}",
                aria_valuemin: "0", aria_valuemax: max.map(|v| v.to_string()),
                aria_valuenow: value.map(|v| v.to_string()),
                if let Some(percent) = percent {
                    span { width: "{percent}%" }
                } else {
                    span {}
                }
            }
        }
    }
}

/// A bounded measurement such as occupied player slots. A missing sample,
/// non-finite value or invalid range displays “No reading” without a numeric
/// role. Out-of-range samples are clamped to the nearest bound.
#[component]
pub fn Meter(
    label: String,
    value: Option<f64>,
    #[props(default)] min: f64,
    #[props(default = 100.0)] max: f64,
    unit: Option<String>,
) -> Element {
    let range = max - min;
    let Some(value) = value.filter(|v| v.is_finite() && range.is_finite() && range > 0.0) else {
        return rsx! {
            div { class: "ui-meter",
                div { class: "ui-readout-label", span { "{label}" } span { "No reading" } }
            }
        };
    };
    let value = value.clamp(min, max);
    let percent = (value - min) / range * 100.0;
    let mut reading = crate::format_number(value);
    if let Some(unit) = unit {
        reading.push(' ');
        reading.push_str(&unit);
    }
    rsx! {
        div { class: "ui-meter",
            div { class: "ui-readout-label", aria_hidden: "true",
                span { "{label}" }
                span { "{reading}" }
            }
            div {
                class: "ui-readout-track", role: "meter", aria_label: "{label}",
                aria_valuemin: "{min}", aria_valuemax: "{max}", aria_valuenow: "{value}",
                aria_valuetext: "{reading}",
                span { width: "{percent}%" }
            }
        }
    }
}

/// A compact, polite loading status. Use an activity label such as “Saving draft”.
#[component]
pub fn Spinner(#[props(default = "Loading".to_owned())] label: String) -> Element {
    rsx! {
        span { class: "ui-spinner", role: "status", aria_live: "polite", aria_atomic: "true",
            svg {
                "aria-hidden": "true", width: "20", height: "20", view_box: "0 0 20 20",
                fill: "currentColor", shape_rendering: "crispEdges",
                rect { x: "0", y: "0", width: "8", height: "8" }
                rect { x: "12", y: "0", width: "8", height: "8", opacity: "0.25" }
                rect { x: "12", y: "12", width: "8", height: "8", opacity: "0.5" }
                rect { x: "0", y: "12", width: "8", height: "8", opacity: "0.75" }
            }
            "{label}"
        }
    }
}

pub(super) const CSS: &str = r#"
.ui-progress,.ui-meter {
    display:grid; gap:var(--space-2); inline-size:100%; min-inline-size:0;
    grid-template-columns:minmax(0,1fr); overflow-wrap:anywhere
}
.ui-readout-label {
    display:flex; flex-wrap:wrap; justify-content:space-between; align-items:baseline;
    gap:var(--space-1) var(--space-3)
}
.ui-readout-label > :first-child {
    font:var(--type-caption); letter-spacing:var(--tracking-caption); text-transform:uppercase; color:var(--muted)
}
.ui-readout-label > :last-child {font:var(--type-code); letter-spacing:var(--tracking-code); color:var(--text)}
.ui-readout-track {
    block-size:var(--space-3); background:var(--raised); border:var(--stroke-hairline) solid var(--edge);
    overflow:hidden; color:var(--text)
}
.ui-readout-track > span {display:block; block-size:100%; background:currentColor}
.ui-meter .ui-readout-track {background:var(--info-soft); color:var(--info)}
.ui-progress [aria-valuenow] > span {transition:width var(--motion-base) var(--ease-standard)}
.ui-progress[data-variant=pixel] .ui-readout-track {
    position:relative; block-size:var(--space-4); color:var(--success); background:var(--success-soft);
    border:var(--stroke-strong) solid var(--edge-strong)
}
.ui-progress[data-variant=pixel] .ui-readout-track::after {
    content:""; position:absolute; inset:0;
    background:linear-gradient(to right,var(--canvas) var(--stroke-hairline),
        transparent var(--stroke-hairline) calc(100% - var(--stroke-hairline)),
        var(--canvas) calc(100% - var(--stroke-hairline))) 0 0 / 5% 100%
}
.ui-progress .ui-readout-track:not([aria-valuenow]) > span {
    width:25%; transform:translateX(150%); animation:ui-progress-travel calc(5 * var(--motion-base)) linear infinite alternate
}
.ui-progress .ui-readout-track:not([aria-valuenow]) {direction:ltr}
@keyframes ui-progress-travel {from {transform:translateX(0)} to {transform:translateX(300%)}}
.ui-spinner {display:inline-flex; align-items:center; gap:var(--space-2); vertical-align:middle}
.ui-spinner svg {flex:none; animation:ui-pixel-spin calc(4 * var(--motion-base)) steps(4) infinite}
@keyframes ui-pixel-spin {to {transform:rotate(1turn)}}
@media (prefers-reduced-motion: reduce) {
    .ui-spinner svg,.ui-progress .ui-readout-track:not([aria-valuenow]) > span {animation:none}
    .ui-progress [aria-valuenow] > span {transition:none}
}
@media (forced-colors:active) {
    .ui-readout-track {border-color:CanvasText}
    .ui-readout-track > span {forced-color-adjust:none; background:Highlight}
}
"#;

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use dioxus::ssr::render_element;

    #[test]
    fn progress_exposes_task_units_and_a_visible_percentage() {
        let html = render_element(rsx! {
            Progress { label: "Bake tiles", value: 3.0, max: 8.0, variant: ProgressVariant::Pixel }
        });
        for expected in [
            "data-variant=\"pixel\"",
            "role=\"progressbar\"",
            "aria-label=\"Bake tiles\"",
            "aria-valuemin=\"0\"",
            "aria-valuemax=\"8\"",
            "aria-valuenow=\"3\"",
            "38%",
            "37.5%",
        ] {
            assert!(html.contains(expected), "missing {expected} in {html}");
        }
        let capped = render_element(rsx! { Progress { label: "Save", value: 120.0 } });
        assert!(capped.contains("aria-valuenow=\"100\""));
    }

    #[test]
    fn indeterminate_tasks_do_not_promise_a_value() {
        let html = render_element(rsx! {
            Progress { label: "Preparing" }
            Progress { label: "Loading", value: f64::NAN }
            Progress { label: "Waiting", max: 0.0, value: 10.0 }
        });
        assert_eq!(html.matches("role=\"progressbar\"").count(), 3);
        assert_eq!(html.matches("In progress").count(), 3);
        assert!(!html.contains("aria-valuenow"));
        assert!(!html.contains("width:"));
        assert!(!html.contains("NaN"));
    }

    #[test]
    fn meter_preserves_the_scale_and_does_not_invent_missing_samples() {
        let html = render_element(rsx! {
            Meter { label: "Memory", value: 3.5, min: 1.0, max: 6.0, unit: "GiB" }
            Meter { label: "Slots" }
            Meter { label: "Workers", value: f64::INFINITY }
            Meter { label: "Nodes", value: 2.0, min: 4.0, max: 1.0 }
        });
        assert_eq!(html.matches("role=\"meter\"").count(), 1);
        assert!(html.contains("aria-label=\"Memory\""));
        assert!(html.contains("aria-valuemin=\"1\""));
        assert!(html.contains("aria-valuemax=\"6\""));
        assert!(html.contains("aria-valuenow=\"3.5\""));
        assert!(html.contains("aria-valuetext=\"3.5 GiB\""));
        assert!(html.contains("50%"));
        assert_eq!(html.matches("No reading").count(), 3);
    }

    #[test]
    fn spinner_keeps_a_polite_label_when_animation_stops() {
        let html = render_element(rsx! { Spinner { label: "Saving draft" } });
        assert!(html.contains("role=\"status\""));
        assert!(html.contains("aria-live=\"polite\""));
        assert!(html.contains("aria-hidden=\"true\""));
        assert!(html.contains("Saving draft"));
        assert!(
            CSS.split_once("@media (prefers-reduced-motion: reduce)")
                .is_some_and(|(_, rules)| rules.contains(".ui-spinner svg")
                    && rules.contains("animation:none"))
        );
    }
}
