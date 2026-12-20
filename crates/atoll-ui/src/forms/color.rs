//! A controlled hex draft with native swatch choices and an HSV mixer.

use crate::{ControlSize, Field, Glyph, Icon, Slider, SliderValue, Spinner, described_by};
use dioxus::html::input_data::MouseButton;
use dioxus::prelude::*;

type Rgb = [u8; 3];

// The sixteen game colors are indexed by their chat code. Paint from tokens,
// keeping the numeric values for native input and conversion to other formats.
const CHAT: [(&str, Rgb); 16] = [
    ("black", [0, 0, 0]),
    ("dark-blue", [0, 0, 170]),
    ("dark-green", [0, 170, 0]),
    ("dark-aqua", [0, 170, 170]),
    ("dark-red", [170, 0, 0]),
    ("dark-purple", [170, 0, 170]),
    ("gold", [255, 170, 0]),
    ("gray", [170, 170, 170]),
    ("dark-gray", [85, 85, 85]),
    ("blue", [85, 85, 255]),
    ("green", [85, 255, 85]),
    ("aqua", [85, 255, 255]),
    ("red", [255, 85, 85]),
    ("light-purple", [255, 85, 255]),
    ("yellow", [255, 255, 85]),
    ("white", [255, 255, 255]),
];

/// Parse exactly three or six ASCII hex digits, optionally prefixed by `#`.
/// Short notation duplicates each digit. Alpha channels are unsupported.
pub fn parse_hex_color(value: &str) -> Option<[u8; 3]> {
    let digits = value.strip_prefix('#').unwrap_or(value);
    if !matches!(digits.len(), 3 | 6) || !digits.bytes().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let width = digits.len() / 3;
    let mut color = [0; 3];
    for (index, channel) in color.iter_mut().enumerate() {
        let start = index * width;
        let part = u8::from_str_radix(&digits[start..start + width], 16).ok()?;
        *channel = if width == 1 { part * 17 } else { part };
    }
    Some(color)
}

fn hex([r, g, b]: Rgb) -> String {
    format!("#{r:02X}{g:02X}{b:02X}")
}

fn remember(recent: &mut Vec<Rgb>, rgb: Rgb) {
    recent.retain(|&item| item != rgb);
    recent.insert(0, rgb);
    recent.truncate(8);
}

#[derive(Clone, Copy, PartialEq)]
struct Hsv {
    hue: f64,
    saturation: f64,
    value: f64,
}

impl Hsv {
    fn from_rgb(rgb: Rgb) -> Self {
        let [r, g, b] = rgb.map(f64::from);
        let max = r.max(g).max(b);
        let range = max - r.min(g).min(b);
        let sector = if range == 0. {
            0.
        } else if max == r {
            ((g - b) / range).rem_euclid(6.)
        } else if max == g {
            2. + (b - r) / range
        } else {
            4. + (r - g) / range
        };
        Self {
            hue: 60. * sector,
            saturation: if max == 0. { 0. } else { range / max },
            value: max / 255.,
        }
    }

    fn rgb(self) -> Rgb {
        let channel = |offset: f64| {
            let k = (offset + self.hue / 60.) % 6.;
            let scale = k.min(4. - k).clamp(0., 1.);
            (255. * self.value * (1. - self.saturation * scale)).round() as u8
        };
        [channel(5.), channel(3.), channel(1.)]
    }

    fn at(self, x: f64, y: f64) -> Self {
        Self {
            saturation: x.clamp(0., 1.),
            value: 1. - y.clamp(0., 1.),
            ..self
        }
    }
}

// Pointer capture keeps a drag active even when the pointer leaves the plane.
// Its origin and size are measured once, at the beginning of each gesture.
#[derive(Clone, Copy)]
struct Plane {
    pointer: i32,
    left: f64,
    top: f64,
    width: f64,
    height: f64,
}

impl Plane {
    fn capture(_event: &PointerEvent) -> Option<Self> {
        #[cfg(target_arch = "wasm32")]
        {
            use dioxus::web::WebEventExt;
            use wasm_bindgen::JsCast;
            let surface = _event
                .try_as_web_event()?
                .target()?
                .dyn_into::<web_sys::Element>()
                .ok()?;
            let rect = surface.get_bounding_client_rect();
            let pointer = _event.pointer_id();
            if rect.width() > 0. && rect.height() > 0. {
                surface.set_pointer_capture(pointer).ok()?;
                return Some(Self {
                    pointer,
                    left: rect.left(),
                    top: rect.top(),
                    width: rect.width(),
                    height: rect.height(),
                });
            }
        }
        None
    }

    fn pick(self, event: &PointerEvent, color: Hsv) -> Hsv {
        let point = event.client_coordinates();
        color.at(
            (point.x - self.left) / self.width,
            (point.y - self.top) / self.height,
        )
    }
}

/// A controlled color field. Return every `on_edit` draft as `value`, including
/// partial hex input. Use [`parse_hex_color`] at submission. The swatches and
/// mixer emit uppercase `#RRGGBB`. The eight most recent committed choices are
/// local to the mounted picker, seeded by `initial_recent` in newest-first order.
#[component]
pub fn ColorPicker(
    id: String,
    label: String,
    value: String,
    on_edit: EventHandler<String>,
    #[props(default)] initial_recent: Vec<String>,
    #[props(default)] size: ControlSize,
    #[props(default)] disabled: bool,
    #[props(default)] loading: bool,
    #[props(default)] required: bool,
    hint: Option<String>,
    error: Option<String>,
) -> Element {
    let disabled = disabled || loading;
    let mut recent = use_signal(|| {
        let mut list = Vec::new();
        for rgb in initial_recent
            .iter()
            .rev()
            .filter_map(|s| parse_hex_color(s))
        {
            remember(&mut list, rgb);
        }
        list
    });
    let rgb = parse_hex_color(&value);
    let mut touched = use_signal(|| false);
    let error = error.or_else(|| {
        if required && value.is_empty() && touched() {
            Some("Choose a color.".into())
        } else if !value.is_empty() && rgb.is_none() {
            Some("Use three or six hex digits, such as #55FFFF.".into())
        } else {
            None
        }
    });
    let invalid = error.is_some();
    let description = described_by(&id, hint.is_some(), invalid, false);
    let mut drag = use_signal(|| None::<Plane>);
    // Preserve the exact mixer position across RGB quantization, including
    // hue on gray and both hue and saturation at the bottom of the plane.
    let mut mixer = use_signal(|| Hsv::from_rgb(rgb.unwrap_or([255; 3])));
    let color = match rgb {
        Some(rgb) if rgb != mixer().rgb() => Hsv::from_rgb(rgb),
        _ => mixer(),
    };
    let mut adjust = move |next: Hsv| {
        if !disabled {
            mixer.set(next);
            on_edit.call(hex(next.rgb()));
        }
    };
    let properties = [
        ("--picker-hue", color.hue.to_string()),
        ("--picker-x", format!("{}%", 100. * color.saturation)),
        ("--picker-y", format!("{}%", 100. * (1. - color.value))),
    ]
    .map(|(key, value)| Attribute::new(key, value, Some("style"), false));
    let saturation_id = format!("{id}-saturation");
    let pattern = "#?([0-9A-Fa-f]{3}|[0-9A-Fa-f]{6})";
    rsx! {
        div { class: "ui-color-picker", role: "group", aria_labelledby: "{id}-label",
            aria_disabled: disabled.then_some("true"), aria_busy: loading.then_some("true"),
            Field { id: id.clone(), label, size, required, hint, error, label_id: true,
                div { class: "ui-input-row",
                    span { class: "ui-color-current", aria_hidden: "true", background_color: rgb.map(hex) }
                    div { class: "ui-field-box",
                        input { id: "{id}", name: "{id}", r#type: "text", value: "{value}",
                            placeholder: "#RRGGBB", autocomplete: "off", spellcheck: "false",
                            pattern, required, disabled,
                            aria_invalid: invalid.then_some("true"), aria_describedby: description,
                            oninput: move |event| if !disabled { on_edit.call(event.value()); },
                            onblur: move |_| if !disabled { touched.set(true); },
                            oninvalid: move |_| touched.set(true),
                            onchange: move |event| {
                                if !disabled && let Some(rgb) = parse_hex_color(&event.value()) {
                                    remember(&mut recent.write(), rgb);
                                }
                            },
                        }
                    }
                }
            }
            if loading { Spinner { label: "Loading colors" } }
            Swatches { id: "{id}-chat", label: "Chat colors", disabled, selected: rgb,
                colors: CHAT.map(|(token, rgb)| (Some(token), rgb)).to_vec(),
                on_select: move |chosen| {
                    remember(&mut recent.write(), chosen);
                    on_edit.call(hex(chosen));
                }
            }
            if !recent.read().is_empty() {
                Swatches { id: "{id}-recent", label: "Recent", disabled, selected: rgb,
                    colors: recent.read().iter().map(|&rgb| (None, rgb)).collect::<Vec<_>>(),
                    on_select: move |chosen| on_edit.call(hex(chosen)) }
            } else {
                div { class: "ui-color-group",
                    span { class: "ui-field-label", "Recent" }
                    span { class: "ui-color-empty", "No recent colors" }
                }
            }
            div { class: "ui-color-mixer",
                onchange: move |_| if !disabled { remember(&mut recent.write(), mixer.peek().rgb()); },
                div { class: "ui-color-plane", aria_hidden: "true",
                    onpointerdown: move |event| {
                        if !disabled && event.is_primary() && event.trigger_button() == Some(MouseButton::Primary)
                            && let Some(plane) = Plane::capture(&event) {
                            event.prevent_default();
                            crate::focus_id(&saturation_id);
                            drag.set(Some(plane));
                            adjust(plane.pick(&event, color));
                        }
                    },
                    onpointermove: move |event| {
                        if let Some(plane) = drag() && plane.pointer == event.pointer_id() {
                            adjust(plane.pick(&event, color));
                        }
                    },
                    onpointerup: move |event| {
                        if drag().is_some_and(|plane| plane.pointer == event.pointer_id()) {
                            drag.set(None);
                            if !disabled { remember(&mut recent.write(), mixer.peek().rgb()); }
                        }
                    },
                    onpointercancel: move |_| drag.set(None),
                    ..Vec::from(properties),
                }
                div { class: "ui-color-axes",
                    for (axis, caption, fraction) in [("saturation", "Saturation", color.saturation), ("value", "Value", color.value)] {
                        label { key: "{axis}", r#for: "{id}-{axis}",
                            span { class: "ui-field-label", "{caption}" }
                            span { aria_hidden: "true", "{(fraction * 100.).round()}%" }
                            input {
                                id: "{id}-{axis}", r#type: "range", min: "0", max: "100", step: "1",
                                value: "{(fraction * 100.).round()}", disabled,
                                aria_valuetext: "{(fraction * 100.).round()} percent",
                                oninput: move |event| {
                                    if let Ok(value) = event.value().parse::<u8>() {
                                        let position = f64::from(value.min(100)) / 100.;
                                        adjust(if axis == "saturation" {
                                            Hsv { saturation: position, ..color }
                                        } else {
                                            Hsv { value: position, ..color }
                                        });
                                    }
                                },
                            }
                        }
                    }
                }
                Slider { id: "{id}-hue", label: "Hue", size, disabled, max: 359,
                    value: SliderValue::Single(color.hue.round() as i32 % 360),
                    on_change: move |next| if let SliderValue::Single(hue) = next {
                        adjust(Hsv { hue: f64::from(hue), ..color });
                    },
                }
            }
        }
    }
}

#[component]
fn Swatches(
    id: String,
    label: String,
    selected: Option<Rgb>,
    colors: Vec<(Option<&'static str>, Rgb)>,
    disabled: bool,
    on_select: EventHandler<Rgb>,
) -> Element {
    rsx! {
        div { class: "ui-color-group", role: "radiogroup", aria_labelledby: "{id}-label",
            span { class: "ui-field-label", id: "{id}-label", "{label}" }
            div { class: "ui-color-swatches",
                for (token, rgb) in colors {
                    {
                        let code = hex(rgb);
                        let (name, paint) = if let Some(token) = token {
                            (format!("{} {code}", token.replace('-', " ")), format!("var(--chat-{token})"))
                        } else {
                            (code.clone(), code.clone())
                        };
                        rsx! {
                            label { key: "{code}", class: "ui-color-swatch", title: "{name}",
                                input { r#type: "radio", name: "{id}", value: "{code}", aria_label: "{name}",
                                    checked: Some(rgb) == selected, disabled,
                                    onchange: move |_| if !disabled { on_select.call(rgb); },
                                }
                                span { class: "ui-color-paint", background_color: paint, aria_hidden: "true" }
                                if Some(rgb) == selected {
                                    span { class: "ui-color-check", Icon { glyph: Glyph::Check } }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

pub(super) const CSS: &str = r#"
.ui-color-picker {
    display:grid; gap:var(--space-3); align-content:start;
    grid-template-columns:minmax(0,1fr); container-type:inline-size;
}
.ui-color-current {
    flex:none; inline-size:max(var(--control-height),var(--ui-target));
    block-size:max(var(--control-height),var(--ui-target)); border:var(--stroke-hairline) solid var(--edge);
}
.ui-color-group,.ui-color-mixer { display:grid; gap:var(--space-1h) }
.ui-color-empty { display:flex; align-items:center; min-block-size:var(--ui-target); color:var(--muted) }
.ui-color-swatches { display:grid; grid-template-columns:repeat(8,1fr); gap:var(--space-1h) }
@container (width < 298px) { .ui-color-swatches { grid-template-columns:repeat(4,1fr) } }
@media (pointer:coarse) {
    @container (width < 394px) { .ui-color-swatches { grid-template-columns:repeat(4,1fr) } }
}
@container (width < 194px) { .ui-color-swatches { grid-template-columns:repeat(2,1fr) } }
.ui-color-swatch {
    display:grid; place-items:center; position:relative; min-block-size:var(--ui-target);
    padding:var(--space-half); border:var(--stroke-hairline) solid var(--edge);
}
.ui-color-paint { position:absolute; inset:var(--space-half); pointer-events:none }
.ui-color-check {
    display:grid; place-items:center; background:var(--canvas); color:var(--text);
    position:relative; pointer-events:none;
}
.ui-color-swatch:has(:checked) { border-color:var(--text) }
.ui-color-swatch:has(input:enabled:hover),.ui-preview-hover .ui-color-swatch:first-child {
    border-color:var(--edge-strong);
}
.ui-color-swatch:has(input:enabled:active) .ui-color-paint,
.ui-preview-press .ui-color-swatch:first-child .ui-color-paint { inset:var(--space-1) }
.ui-color-swatch input,.ui-color-axes input {
    position:absolute; inset:0; inline-size:100%; block-size:100%; opacity:0;
    margin:0; padding:0; cursor:pointer;
}
.ui-color-plane {
    position:relative; block-size:8rem; touch-action:none; cursor:crosshair;
    border:var(--stroke-hairline) solid var(--edge);
    background:linear-gradient(to top,black,transparent),linear-gradient(to right,white,hsl(var(--picker-hue) 100% 50%));
}
.ui-color-plane::before {
    content:""; position:absolute; pointer-events:none; inline-size:10px; block-size:10px;
    left:clamp(7px,var(--picker-x),100% - 7px); top:clamp(7px,var(--picker-y),100% - 7px);
    transform:translate(-50%,-50%); border:var(--stroke-strong) solid white;
    outline:var(--stroke-strong) solid black;
}
.ui-color-axes { display:grid; grid-template-columns:repeat(auto-fit,minmax(min(100%,9.5rem),1fr)); gap:var(--space-2) }
.ui-color-axes label {
    display:flex; flex-wrap:wrap; gap:var(--space-1); justify-content:space-between; align-items:center;
    position:relative; min-block-size:var(--ui-target); padding:var(--space-1) var(--space-2);
    background:var(--raised); border:var(--stroke-hairline) solid var(--edge);
    font:var(--type-code); letter-spacing:var(--tracking-code);
}
.ui-color-axes input:enabled { cursor:ew-resize }
.ui-color-axes label:has(input:enabled:hover) { border-color:var(--edge-strong) }
.ui-color-axes label:has(input:enabled:active) { background:var(--selected) }
.ui-color-swatch:has(:focus-visible),.ui-color-axes label:has(:focus-visible),
.ui-color-plane:has(+ .ui-color-axes :focus-visible),.ui-preview-focus .ui-color-plane {
    outline:var(--stroke-focus) solid var(--focus); outline-offset:var(--stroke-offset);
}
.ui-color-mixer .ui-slider-track {
    background:linear-gradient(to right,#f00,#ff0,#0f0,#0ff,#00f,#f0f,#f00);
}
.ui-color-mixer .ui-slider-track:dir(rtl) { transform:translateY(-50%) scaleX(-1) }
.ui-color-mixer .ui-slider-fill { display:none }
.ui-color-picker[aria-disabled=true] :is(.ui-color-plane,.ui-color-swatch,.ui-color-axes label) {
    color:var(--muted); background-color:var(--canvas); border-color:var(--border); cursor:default;
}
.ui-color-picker[aria-disabled=true] .ui-color-paint { opacity:0.5 }
@media (forced-colors:active) {
    .ui-color-current,.ui-color-paint,.ui-color-plane { forced-color-adjust:none }
    .ui-color-swatch:has(:checked) { border-color:Highlight }
}
"#;

#[cfg(feature = "gallery")]
#[component]
pub(super) fn ColorExamples() -> Element {
    use crate::FormSection;
    use ControlSize::{Large, Medium, Small};
    rsx! {
        FormSection { id: "forms-colors", title: "Chat colors",
            description: "Choose a swatch, enter a hex code or adjust the mix. Tab to Saturation, Value and Hue to use the arrow keys.",
            for (key, title, size, value, state) in [
                ("small", "Team prefix · Small", Small, "#FFAA00", ""),
                ("normal", "Welcome message · Medium", Medium, "#55FFFF", ""),
                ("large", "Event title · Large", Large, "#BB80FC", ""),
                ("hover", "Hover", Medium, "#39B88D", "ui-preview-hover"),
                ("focus", "Focus", Medium, "#FF5555", "ui-preview-focus"),
                ("press", "Pressed", Medium, "#5555FF", "ui-preview-press"),
                ("empty", "Empty", Medium, "", ""),
                ("error", "Invalid hex", Medium, "#53GH", ""),
                ("disabled", "Disabled", Medium, "#AAAAAA", ""),
                ("loading", "Loading", Medium, "#B8D5FF", ""),
            ] {
                div { key: "{key}", class: "{state}",
                    ColorPicker { id: "forms-color-{key}", label: title, value, size,
                        initial_recent: if key == "empty" { Vec::new() } else {
                            ["#55D6A8", "#FFE88A", "#CB73FF", "#5087F5"].map(String::from).to_vec()
                        },
                        disabled: key == "disabled", loading: key == "loading", on_edit: |_| {},
                    }
                }
            }
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn hex_is_ascii_rgb_only_and_short_form_expands_each_channel() {
        for channel in ["#a0F", "a0f", "#AA00ff", "aa00FF"] {
            assert_eq!(parse_hex_color(channel), Some([170, 0, 255]));
        }
        for invalid in [
            "",
            "#",
            "#00",
            "##FFF",
            "abcd",
            "#AABBCCDD",
            "GG0000",
            "é0",
            " +1",
            "+0FF00",
        ] {
            assert_eq!(parse_hex_color(invalid), None);
        }
    }

    #[test]
    fn hsv_keeps_the_palette_and_clamps_out_of_bounds_drags() {
        let tokens = include_str!("../../../../design/tokens.css");
        for (name, rgb) in CHAT {
            assert!(tokens.contains(&format!("--chat-{name}: {};", hex(rgb))));
            assert_eq!(Hsv::from_rgb(rgb).rgb(), rgb);
        }
        let blue = Hsv::from_rgb([0, 0, 255]);
        assert_eq!(blue.at(-0.2, -0.5).rgb(), [255; 3]);
        assert_eq!(blue.at(2., 0.).rgb(), [0, 0, 255]);
        assert_eq!(blue.at(0.5, 1.5).rgb(), [0; 3]);
        assert_eq!(blue.at(0.5, 0.).rgb(), [128, 128, 255]);
    }

    #[test]
    fn recent_choices_are_bounded_and_unique() {
        let mut recent = Vec::new();
        for (_, rgb) in CHAT {
            remember(&mut recent, rgb);
        }
        remember(&mut recent, [85, 85, 85]);
        assert_eq!(recent.len(), 8);
        assert_eq!(recent[0], [85; 3]);
        assert_eq!(recent[1], [255; 3]);
        assert_eq!(recent[7], [85, 85, 255]);
    }

    #[test]
    fn color_field_links_its_correction_and_names_every_channel() {
        let html = crate::forms::render(|| {
            rsx! {
                ColorPicker { id: "ink", label: "Ink", value: "#5FF", on_edit: |_| {},
                    initial_recent: vec!["#123456".into(), "red".into()] }
                ColorPicker { id: "bad", label: "Banner", value: "#88", on_edit: |_| {},
                    disabled: true, hint: "Match the banner." }
            }
        });
        for expected in [
            "aria-labelledby=\"ink-label\"",
            "for=\"ink\"",
            "for=\"ink-saturation\"",
            "for=\"ink-value\"",
            "for=\"ink-hue\"",
            "aria-label=\"aqua #55FFFF\"",
            "aria-label=\"#123456\"",
            "var(--chat-aqua)",
            "ui-color-check",
            "aria-invalid=\"true\"",
            "aria-describedby=\"bad-hint bad-error\"",
            "aria-disabled=\"true\"",
            "role=\"alert\"",
            "ui-color-plane",
            "pattern=\"#?([0-9A-Fa-f]{3}|[0-9A-Fa-f]{6})\"",
        ] {
            assert!(html.contains(expected), "missing {expected}");
        }
        assert_eq!(html.matches("type=\"radio\"").count(), 33);
        assert_eq!(html.matches("type=\"range\"").count(), 6);
        assert_eq!(html.matches("class=\"ui-color-check\"").count(), 1);
        assert!(html.contains("class=\"ui-color-axes\""));
        assert!(CSS.contains("repeat(auto-fit,minmax(min(100%,9.5rem),1fr))"));
    }
}
