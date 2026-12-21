//! Short labels, portraits, persistent feedback and numeric readouts.

mod avatar;
mod notice;
mod readouts;

#[cfg(feature = "gallery")]
mod gallery;

pub use avatar::*;
#[cfg(feature = "gallery")]
pub use gallery::*;
pub use notice::*;
pub use readouts::*;

use dioxus::prelude::*;

/// Category colors for a [`Tag`]. Always name the category in the label.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TagTone {
    /// Unclassified or low emphasis.
    #[default]
    Neutral,
    /// Red chip.
    Red,
    /// Blue chip.
    Blue,
    /// Yellow chip.
    Yellow,
    /// Green chip.
    Green,
    /// Pink chip.
    Pink,
    /// Amber chip.
    Amber,
}

/// Size of a [`Tag`] in a compact row or section heading.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TagSize {
    /// Compact inline label.
    Small,
    /// Section eyebrow.
    #[default]
    Medium,
}

/// A short, passive category label. Use [`crate::StatusPill`] for health.
#[component]
pub fn Tag(
    label: String,
    #[props(default)] tone: TagTone,
    #[props(default)] size: TagSize,
) -> Element {
    let tone = match tone {
        TagTone::Neutral => "neutral",
        TagTone::Red => "red",
        TagTone::Blue => "blue",
        TagTone::Yellow => "yellow",
        TagTone::Green => "green",
        TagTone::Pink => "pink",
        TagTone::Amber => "amber",
    };
    let size = match size {
        TagSize::Small => "sm",
        TagSize::Medium => "md",
    };
    rsx! { span { class: "ui-tag ui-tag-{tone} ui-tag-{size}", "{label}" } }
}

/// Keyboard input hint. Use one keycap per key in a chord.
#[component]
pub fn Kbd(label: String) -> Element {
    rsx! { kbd { class: "ui-kbd", "{label}" } }
}

/// A static separator. Hide purely decorative rules from assistive technology.
#[component]
pub fn Divider(#[props(default)] vertical: bool, #[props(default)] decorative: bool) -> Element {
    rsx! {
        hr { class: "ui-divider", aria_orientation: if vertical { "vertical" } else { "horizontal" },
            aria_hidden: decorative.then_some("true") }
    }
}

/// A description list in caller order. Supply already formatted values and units.
/// Set `compact_terms` for short terms paired with long values such as identifiers.
#[component]
pub fn KeyValue(items: Vec<(String, String)>, #[props(default)] compact_terms: bool) -> Element {
    rsx! {
        dl { class: if compact_terms { "ui-key-value ui-key-value-compact" } else { "ui-key-value" },
            for (term, value) in items {
                div { dt { "{term}" } dd { "{value}" } }
            }
        }
    }
}

pub(crate) fn stylesheet() -> String {
    [
        CSS,
        avatar::CSS,
        notice::CSS,
        readouts::CSS,
        #[cfg(feature = "gallery")]
        gallery::CSS,
    ]
    .join("\n")
}

const CSS: &str = r#"
.ui-tag {
    display:inline-block; max-inline-size:100%; vertical-align:middle; overflow-wrap:anywhere;
    padding:var(--space-half) var(--space-2); text-transform:uppercase;
    font:var(--type-label); letter-spacing:var(--tracking-label)
}
.ui-tag-sm {font:var(--type-eyebrow); letter-spacing:var(--tracking-eyebrow); padding-inline:var(--space-1h)}
.ui-tag-neutral {background:var(--tag-neutral); color:var(--on-tag-neutral)}
.ui-tag-red {background:var(--tag-red); color:var(--on-tag-red)}
.ui-tag-blue {background:var(--tag-blue); color:var(--on-tag-blue)}
.ui-tag-yellow {background:var(--tag-yellow); color:var(--on-tag-yellow)}
.ui-tag-green {background:var(--tag-green); color:var(--on-tag-green)}
.ui-tag-pink {background:var(--tag-pink); color:var(--on-tag-pink)}
.ui-tag-amber {background:var(--tag-amber); color:var(--on-tag-amber)}
.ui .ui-kbd {
    display:inline-block; max-inline-size:100%; min-inline-size:1.75em; text-align:center;
    border:var(--stroke-hairline) solid var(--edge); border-block-end-width:var(--stroke-strong); border-radius:var(--radius-sm);
    padding:var(--space-half) var(--space-1h); background:var(--raised); color:var(--text);
    font:var(--type-code); letter-spacing:var(--tracking-code)
}
.ui-divider {
    margin:0; border:0; background:var(--border); inline-size:100%; block-size:var(--stroke-hairline);
    flex:none; align-self:stretch
}
.ui-divider[aria-orientation=vertical] {inline-size:var(--stroke-hairline); block-size:auto; min-block-size:1em}
.ui-key-value {container:ui-key-value / inline-size; inline-size:100%; overflow-wrap:anywhere}
.ui-key-value > div {
    display:grid; grid-template-columns:minmax(0,2fr) minmax(0,3fr); gap:var(--space-3);
    padding-block:var(--space-2); align-items:baseline
}
.ui-key-value > div + div {border-block-start:var(--stroke-hairline) solid var(--border)}
.ui-key-value dt {color:var(--muted)}
.ui-key-value dd {margin:0; font:var(--type-code); letter-spacing:var(--tracking-code); text-align:end}
.ui-key-value-compact > div {grid-template-columns:fit-content(35%) minmax(0,1fr)}
@container ui-key-value (width < 24rem) {
    .ui-key-value-compact > div {grid-template-columns:minmax(0,1fr); gap:var(--space-1)}
    .ui-key-value-compact dd {text-align:start}
}
@container ui-key-value (width < 18rem) {
    .ui-key-value > div {grid-template-columns:minmax(0,1fr); gap:var(--space-1)}
    .ui-key-value dd {text-align:start}
}
@media (forced-colors:active) {
    .ui-divider {background:CanvasText; forced-color-adjust:none}
    .ui-tag {outline:var(--stroke-hairline) solid CanvasText}
}
"#;

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;
