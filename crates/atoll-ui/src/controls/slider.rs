use super::*;

/// One quantity or an inclusive lower and upper limit, in the caller's units.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SliderValue {
    /// One thumb.
    Single(i32),
    /// Two independently focusable thumbs, in increasing order.
    Range(i32, i32),
}

// Keep the scale, the native value and the accessible bounds on the same step
// grid. The difference between two i32 values can be larger than i32::MAX.
fn snap(value: i32, min: i32, max: i32, step: i32) -> i32 {
    let offset = i64::from(value.clamp(min, max)) - i64::from(min);
    let limit = i64::from(max) - i64::from(min);
    let step = i64::from(step);
    let ticks = ((offset + step / 2) / step).min(limit / step);
    (i64::from(min) + ticks * step) as i32
}

/// Controlled integer slider. The default scale is 0 through 100 in steps of 1.
/// Native range inputs handle arrows, Home, End and pointer gestures. The lower
/// and upper bounds follow each other, so the thumbs never swap identities.
/// Pass the result of `on_change` back as `value` to update the readout.
#[component]
pub fn Slider(
    id: String,
    label: String,
    value: SliderValue,
    on_change: EventHandler<SliderValue>,
    #[props(default)] min: i32,
    #[props(default = 100)] max: i32,
    #[props(default = 1)] step: i32,
    #[props(default)] size: ControlSize,
    #[props(default)] disabled: bool,
    #[props(default)] required: bool,
    hint: Option<String>,
    error: Option<String>,
) -> Element {
    let step = step.max(1);
    let max = snap(max, min, max.max(min), step);
    let disabled = disabled || min == max;
    let align = |v| snap(v, min, max, step);
    let (low, high, range) = match value {
        SliderValue::Single(v) => (min, align(v), false),
        SliderValue::Range(a, b) => (align(a.min(b)), align(a.max(b)), true),
    };
    let position = |v| (f64::from(v) - f64::from(min)) / (f64::from(max) - f64::from(min)).max(1.);
    let positions = [("--slider-low", low), ("--slider-high", high)]
        .map(|(key, v)| Attribute::new(key, position(v).to_string(), Some("style"), false));
    let invalid = error.is_some();
    let description = described_by(&id, hint.is_some(), invalid, false);
    let thumbs = if range {
        vec![
            ("lower", id.clone(), min, low, high),
            ("upper", format!("{id}-upper"), low, high, max),
        ]
    } else {
        vec![("upper", id.clone(), min, high, max)]
    };
    rsx! {
        Field { id: id.clone(), label, label_id: true, size, required, hint, error,
            div {
                class: "ui-slider", "data-range": range.then_some("true"),
                "data-disabled": disabled.then_some("true"), "data-invalid": invalid.then_some("true"),
                ..Vec::from(positions),
                span { class: "ui-slider-track", aria_hidden: "true" }
                span { class: "ui-slider-fill", aria_hidden: "true" }
                for (side, target, floor, current, ceiling) in thumbs {
                    div { key: "{target}", class: "ui-slider-handle", "data-side": side,
                        if range {
                            span { class: "ui-sr-only", id: "{id}-{side}-label", "{side} limit" }
                        }
                        input {
                            id: "{target}", name: "{target}", r#type: "range",
                            min: "{floor}", max: "{ceiling}", step: "{step}", value: "{current}", disabled,
                            aria_labelledby: range.then(|| format!("{id}-label {id}-{side}-label")),
                            aria_valuemin: "{floor}", aria_valuemax: "{ceiling}", aria_valuenow: "{current}",
                            aria_invalid: invalid.then_some("true"), aria_describedby: description.clone(),
                            oninput: move |event| {
                                if !disabled && let Ok(next) = event.value().parse::<i32>() {
                                    let next = snap(next, floor, ceiling, step);
                                    if current != next {
                                        on_change.call(match (range, side) {
                                            (false, _) => SliderValue::Single(next),
                                            (true, "lower") => SliderValue::Range(next, high),
                                            _ => SliderValue::Range(low, next),
                                        });
                                    }
                                }
                            },
                        }
                        span { class: "ui-slider-thumb", aria_hidden: "true", span {} }
                    }
                }
            }
            span { class: "ui-slider-reading", aria_hidden: "true",
                if range { "{low} – " }
                "{high}"
            }
        }
    }
}

pub(crate) const CSS: &str = r#"
/* Each handle gets a full target even at equal values. The rest of the
   width is the travel shared by both native inputs and the painted track. */
.ui-slider {
    --thumb-size:max(var(--ui-target),var(--control-height));
    --extra-thumb:0px;
    --travel:calc(100% - var(--thumb-size) - var(--extra-thumb));
    --low-edge:calc(var(--travel) * var(--slider-low));
    --high-edge:calc(var(--travel) * (1 - var(--slider-high)));
    --midpoint:calc(var(--thumb-size) + var(--travel) * (var(--slider-low) + var(--slider-high)) / 2);
    position:relative; block-size:var(--thumb-size); min-inline-size:calc(2 * var(--thumb-size));
}
.ui-slider[data-range] { --extra-thumb:var(--thumb-size) }
.ui-slider-reading { font:var(--type-code); text-align:center; font-variant-numeric:tabular-nums }
.ui-slider-track, .ui-slider-fill { position:absolute; inset-block-start:50%; transform:translateY(-50%) }
.ui-slider-track {
    inset-inline:calc(var(--thumb-size) / 2); block-size:var(--space-3);
    background:var(--raised); border:var(--stroke-strong,2px) solid var(--edge);
}
.ui-slider-track::before {
    content:""; position:absolute; inset:0;
    border:var(--stroke-strong,2px) solid var(--game-face-edge,rgb(255 255 255 / 0.4));
}
.ui-slider-fill {
    inset-inline:calc(var(--thumb-size) / 2 + var(--low-edge)) calc(var(--thumb-size) / 2 + var(--high-edge));
    block-size:var(--space-2); background:var(--accent);
}
.ui-slider-handle { position:absolute; inset:0; pointer-events:none }
/* Divide track clicks at the midpoint. The top input never steals a drag
   from the other thumb. Native pointer capture continues across the split. */
.ui-slider[data-range] [data-side=upper] { clip-path:inset(0 0 0 var(--midpoint)) }
.ui-slider[data-range]:dir(rtl) [data-side=upper] { clip-path:inset(0 var(--midpoint) 0 0) }
.ui-slider-handle input[type=range] {
    position:absolute; inset-block:0; inset-inline-start:0; margin:0; padding:0; border:0;
    block-size:100%; inline-size:calc(var(--thumb-size) + var(--travel) * var(--slider-high));
    appearance:none; opacity:0; pointer-events:auto; cursor:pointer; touch-action:pan-y;
}
.ui-slider-handle[data-side=upper] input[type=range] {
    inset-inline:auto 0; inline-size:calc(var(--thumb-size) + var(--travel) * (1 - var(--slider-low)));
}
.ui-slider-handle input::-webkit-slider-thumb {
    appearance:none; width:var(--thumb-size); height:var(--thumb-size);
}
.ui-slider-handle input::-moz-range-thumb { border:0; width:var(--thumb-size); height:var(--thumb-size) }
.ui-slider-thumb {
    position:absolute; inset-block-start:50%; inset-inline-start:calc(var(--thumb-size) / 2 + var(--low-edge) - 12px);
    transform:translateY(-50%); display:flex; inline-size:24px; block-size:24px;
    background:var(--card,var(--surface)); border:var(--stroke-strong,2px) solid var(--text);
    padding-block-end:var(--space-1);
}
.ui-slider-handle[data-side=upper] .ui-slider-thumb {
    inset-inline:auto calc(var(--thumb-size) / 2 + var(--high-edge) - 12px);
}
.ui-slider-thumb > span { flex:1; background:var(--raised); border:var(--stroke-strong,2px) solid var(--edge) }
.ui-slider-handle input:is(:hover,.ui-preview-hover *):enabled + .ui-slider-thumb > span { border-color:var(--text) }
.ui-slider-handle input:is(:active,.ui-preview-press *):enabled + .ui-slider-thumb { padding-block:var(--space-1) 0 }
.ui-slider-handle input:is(:focus-visible,.ui-preview-focus *):enabled + .ui-slider-thumb {
    outline:var(--stroke-focus) solid var(--focus); outline-offset:var(--stroke-offset);
}
.ui-slider[data-invalid] .ui-slider-track { border-color:var(--danger) }
.ui-slider[data-disabled] .ui-slider-thumb { border-color:var(--muted); background:var(--canvas) }
.ui-slider[data-disabled] .ui-slider-fill { background:var(--muted) }
.ui-slider-handle input[type=range]:disabled { cursor:default }
@media (forced-colors:active) {
    .ui-slider { forced-color-adjust:none; --canvas:Canvas; --card:Canvas; --raised:Canvas;
        --edge:ButtonText; --text:ButtonText; --accent:Highlight; --focus:Highlight; --muted:GrayText }
}
"#;

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn integer_ticks_round_toward_positive_on_ties_without_overflow() {
        assert_eq!(snap(-8, -10, 10, 4), -6);
        assert_eq!(snap(100, 0, 99, 5), 95);
        assert_eq!(snap(-4, 5, 5, 2), 5);
        assert_eq!(snap(i32::MAX, i32::MIN, i32::MAX, 1), i32::MAX);
    }

    #[test]
    fn native_range_exposes_the_step_grid_and_current_value() {
        let html = render(|| {
            rsx! {
                Slider { id: "weight", label: "Weight", value: SliderValue::Single(18), step: 5,
                    hint: "In multiples of five.", on_change: |_| {} }
            }
        });
        assert_eq!(html.matches("type=\"range\"").count(), 1);
        for expected in [
            "for=\"weight\"",
            "step=\"5\"",
            "aria-valuemin=\"0\"",
            "aria-valuemax=\"100\"",
            "aria-valuenow=\"20\"",
            "aria-describedby=\"weight-hint\"",
        ] {
            assert!(html.contains(expected), "{expected}: {html}");
        }
    }

    #[test]
    fn two_thumbs_have_distinct_names_and_depend_on_each_others_bounds() {
        let html = render(|| {
            rsx! {
                Slider { id: "seats", label: "Seats", value: SliderValue::Range(80, 20),
                    hint: "Players per instance.", error: "Choose a narrower range.", on_change: |_| {} }
            }
        });
        assert_eq!(html.matches("type=\"range\"").count(), 2);
        assert_eq!(html.matches("aria-invalid=\"true\"").count(), 2);
        assert_eq!(
            html.matches("aria-describedby=\"seats-hint seats-error\"")
                .count(),
            2
        );
        for (side, min, max, value) in [("lower", 0, 80, 20), ("upper", 20, 100, 80)] {
            let name = format!("seats-{side}-label");
            assert!(html.contains(&format!("id=\"{name}\"")));
            let Some(control) = html
                .split("<input")
                .skip(1)
                .filter_map(|s| s.split_once('>'))
                .map(|(tag, _)| tag)
                .find(|tag| tag.contains(&format!("aria-labelledby=\"seats-label {name}\"")))
            else {
                panic!("Missing named {side} thumb");
            };
            assert!(control.contains(&format!("aria-valuenow=\"{value}\"")));
            assert!(control.contains(&format!("min=\"{min}\"")));
            assert!(control.contains(&format!("max=\"{max}\"")));
        }
    }
}
