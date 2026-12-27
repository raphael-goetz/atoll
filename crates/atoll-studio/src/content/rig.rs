//! Rig inspector and animation timeline. Poses come from the same sampler
//! and rig graph as the server, so a scrubbed frame matches the game.

use atoll_model::rig::{Affine, Easing, Motion, Sampler};
use atoll_ui::{
    Button, ButtonVariant, Choice, Glyph, Select, Slider, SliderValue, Switch, page::Details,
};
use dioxus::prelude::*;

use crate::maps::reduced_motion;

use super::{
    Shared,
    model::{Loaded, Playhead, Triangle},
};

/// Timeline controls. Times are in milliseconds to suit an integer slider.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Timeline {
    /// Clip name, empty for the bind pose.
    pub clip: String,
    pub time_ms: i32,
    pub playing: bool,
    pub looping: bool,
    /// Optional second clip and its weight in percent.
    pub blend: String,
    pub weight: i32,
}

impl Default for Timeline {
    fn default() -> Self {
        Self {
            clip: String::new(),
            time_ms: 0,
            playing: false,
            looping: true,
            blend: String::new(),
            weight: 50,
        }
    }
}

/// Clock step of a playing clip, in milliseconds.
const TICK_MS: i32 = 50;
/// How far one press moves the clip when the person asked for less motion.
const PRESS_MS: i32 = 100;

impl Timeline {
    /// The primary button. With reduced motion the clip never runs: every
    /// press shows the next pose.
    pub(crate) fn press(&mut self, reduced: bool) {
        if reduced {
            self.playing = false;
            self.time_ms = self.time_ms.saturating_add(PRESS_MS);
        } else {
            self.playing = !self.playing;
        }
    }

    /// The clock. Returns whether the pose changed. The preference can change
    /// while a clip plays, so it counts here too.
    #[cfg_attr(
        not(any(test, target_arch = "wasm32")),
        allow(dead_code, reason = "the native binary only serves the WASM app")
    )]
    pub(crate) fn tick(&mut self, reduced: bool) -> bool {
        let runs = self.playing && !reduced;
        if runs {
            self.time_ms = self.time_ms.saturating_add(TICK_MS);
        }
        runs
    }
}

/// One evaluated frame: node world transforms and triangles.
pub(crate) struct Frame {
    pub worlds: Vec<Affine>,
    pub triangles: Vec<Triangle>,
}

/// Evaluate the timeline. A single clip goes through `Motion::Clip`, the
/// server's path. A blend lerps two server samples per node.
pub(crate) fn evaluate(loaded: &Loaded, timeline: &Timeline) -> Result<Frame, String> {
    let clips = &loaded.model().animations;
    let find = |name: &str| clips.iter().find(|c| c.name == name);
    let playhead = |length: f64| {
        Playhead {
            time: f64::from(timeline.time_ms) / 1000.,
            looping: timeline.looping,
        }
        .local(length)
    };
    let worlds = |motion: Motion<'_>| -> Result<Vec<Affine>, String> {
        Ok(loaded
            .rig
            .pose(Affine::IDENTITY, motion)
            .map_err(|e| e.to_string())?
            .worlds()
            .collect())
    };
    let Some(a) = find(&timeline.clip) else {
        return Ok(Frame {
            worlds: worlds(Motion::Rest)?,
            triangles: loaded.triangles(Motion::Rest)?,
        });
    };
    let sa = Sampler::new(a, Easing::Linear).map_err(|e| e.to_string())?;
    match find(&timeline.blend).filter(|b| b.name != a.name) {
        Some(b) => {
            let sb = Sampler::new(b, Easing::Linear).map_err(|e| e.to_string())?;
            let locals = loaded.blended(
                &sa,
                &sb,
                (playhead(a.length), playhead(b.length)),
                f64::from(timeline.weight.clamp(0, 100)) / 100.,
            )?;
            Ok(Frame {
                worlds: worlds(Motion::Local(&locals))?,
                triangles: loaded.triangles(Motion::Local(&locals))?,
            })
        }
        None => {
            let t = playhead(a.length);
            Ok(Frame {
                worlds: worlds(Motion::Clip(&sa, t))?,
                triangles: loaded.triangles(Motion::Clip(&sa, t))?,
            })
        }
    }
}

fn depth(loaded: &Loaded, mut index: usize) -> usize {
    let mut depth = 0;
    while let Some(parent) = loaded.model().bones.get(index).and_then(|b| b.parent) {
        depth += 1;
        index = parent;
    }
    depth
}

fn vec3(v: [f64; 3]) -> String {
    format!("{:.2}, {:.2}, {:.2}", v[0], v[1], v[2])
}

/// Bone tree with pivots, rest rotations and the current world position.
#[component]
pub(crate) fn RigInspector(
    loaded: Shared<Loaded>,
    worlds: Shared<Vec<Affine>>,
    selected: Signal<usize>,
) -> Element {
    let mut selected = selected;
    let model = loaded.0.model();
    let current = selected().min(model.bones.len().saturating_sub(1));
    let bone = model.bones.get(current);
    let node = bone
        .and_then(|b| b.uuid.as_deref())
        .and_then(|uuid| loaded.0.rig.bone_index(uuid))
        .or((current < loaded.0.rig.node_count()).then_some(current));
    let world = node.and_then(|n| worlds.0.get(n).copied());
    rsx! {
        section { class: "ce-rig", aria_label: "Rig inspector",
            h3 { "Bones" }
            ul { class: "ce-bones", role: "listbox", aria_label: "Bone tree",
                for (i, b) in model.bones.iter().enumerate() {
                    li { key: "{i}", role: "option", aria_selected: i == current,
                        ..vec![Attribute::new("padding-inline-start", format!("calc({} * var(--space-4))", depth(&loaded.0, i)), Some("style"), false)],
                        button { class: "ce-bone", r#type: "button", onclick: move |_| selected.set(i),
                            if b.name.is_empty() { "Loose elements" } else { "{b.name}" }
                            span { class: "ui-caption", " {b.cubes.len()} cubes" }
                        }
                    }
                }
            }
            if let Some(b) = bone {
                Details { label:"Bone position", remember:"content.bone-position",
                    dl { class: "ce-transform",
                        dt { "Pivot (sixteenths, parent-relative)" } dd { "{vec3(b.pivot)}" }
                        dt { "Rest rotation (degrees)" } dd { "{vec3(b.rotation)}" }
                        dt { "Locators" } dd { "{b.locators.len()}" }
                        if let Some(w) = world {
                            dt { "World position at playhead (blocks)" } dd { "{vec3(w.translation)}" }
                        }
                    }
                }
            }
        }
    }
}

/// Play, scrub, loop and blend controls.
#[component]
pub(crate) fn TimelineControls(loaded: Shared<Loaded>, timeline: Signal<Timeline>) -> Element {
    let mut timeline = timeline;
    let clips = &loaded.0.model().animations;
    let state = timeline();
    let length = clips
        .iter()
        .find(|c| c.name == state.clip)
        .map_or(0, |c| (c.length * 1000.).round() as i32);
    let mut options = vec![Choice::new("", "Bind pose")];
    options.extend(clips.iter().map(|c| Choice::new(&c.name, &c.name)));
    let mut blends = vec![Choice::new("", "No blend")];
    blends.extend(
        clips
            .iter()
            .filter(|c| c.name != state.clip)
            .map(|c| Choice::new(&c.name, &c.name)),
    );
    let reduced = use_signal(reduced_motion);
    #[cfg(target_arch = "wasm32")]
    use_future(move || async move {
        let mut reduced = reduced;
        loop {
            gloo_timers::future::TimeoutFuture::new(TICK_MS as u32).await;
            // The setting can change while the page is open.
            let now = reduced_motion();
            if *reduced.peek() != now {
                reduced.set(now);
            }
            let mut next = timeline.peek().clone();
            if next.tick(now) {
                timeline.set(next);
            }
        }
    });
    let reduced = reduced();
    let (label, icon) = match (reduced, state.playing) {
        (true, _) => ("Next step", Glyph::ArrowRight),
        (false, true) => ("Pause", Glyph::Pause),
        (false, false) => ("Play", Glyph::Play),
    };
    rsx! {
        section { class: "ce-timeline", aria_label: "Animation timeline",
            h3 { "Timeline" }
            div { class: "ui-row",
                Select { id: "ce-clip", label: "Clip", value: state.clip.clone(), options,
                    on_select: move |name: String| { let mut t = timeline.write(); t.clip = name; t.time_ms = 0; } }
                Button { id: "ce-play", label, icon,
                    variant: ButtonVariant::Secondary, disabled: state.clip.is_empty(),
                    on_press: move |_| timeline.write().press(reduced_motion()) }
                Switch { id: "ce-loop", label: "Loop", checked: state.looping,
                    on_toggle: move |on: bool| timeline.write().looping = on }
            }
            if reduced {
                p { class: "ui-field-help", "Your system asks for less motion, so the clip moves only when you press Next step or drag the time." }
            }
            Slider { id: "ce-scrub", label: "Time (ms)", min: 0, max: length.max(1), step: 10,
                disabled: state.clip.is_empty(),
                value: SliderValue::Single(Playhead { time: f64::from(state.time_ms), looping: state.looping }.local(f64::from(length.max(1))) as i32),
                on_change: move |v: SliderValue| {
                    if let SliderValue::Single(ms) = v { let mut t = timeline.write(); t.time_ms = ms; t.playing = false; }
                } }
            if clips.len() > 1 {
                Details { label:"Blend clips", remember:"content.blend",
                    div { class: "ui-row",
                        Select { id: "ce-blend", label: "Blend with", value: state.blend.clone(), options: blends,
                            on_select: move |name: String| timeline.write().blend = name }
                        Slider { id: "ce-weight", label: "Blend weight (%)", min: 0, max: 100, step: 5,
                            disabled: state.blend.is_empty(), value: SliderValue::Single(state.weight),
                            on_change: move |v: SliderValue| if let SliderValue::Single(w) = v { timeline.write().weight = w } }
                    }
                }
            }
        }
    }
}
