//! Direct camera controls. Movement stops with the input, without interpolation,
//! momentum or a second animation loop.

mod bookmarks;

use atoll_mapview::camera::{Camera, Mode};
use atoll_ui::{
    Button, ButtonVariant, ControlSize, Glyph, TextField, TextKind, Toolbar, ToolbarAction,
    ToolbarPriority::{Primary, Secondary, Tertiary},
};
use dioxus::{
    html::{Modifiers, geometry::WheelDelta, input_data::MouseButton},
    prelude::*,
};

use super::{Selection, Session};
use bookmarks::Bookmarks;

const CENTER: [f64; 2] = [0.5; 2];
pub(super) type Zoom = ([f64; 2], f64);
pub(super) const MODES: [(Mode, &str); 3] = [
    (Mode::Orbit, "Orbit"),
    (Mode::TopDown, "Top-down"),
    (Mode::Fly, "Free flight"),
];

#[cfg(target_arch = "wasm32")]
fn element(id: &str) -> Option<web_sys::HtmlElement> {
    use web_sys::wasm_bindgen::JsCast;
    web_sys::window()?
        .document()?
        .get_element_by_id(id)?
        .dyn_into()
        .ok()
}

pub(crate) fn focus(_id: &str) {
    #[cfg(target_arch = "wasm32")]
    if let Some(target) = element(_id) {
        let _ = target.focus();
    }
}

/// Whether the person asked the system for less motion.
pub(crate) fn reduced_motion() -> bool {
    #[cfg(target_arch = "wasm32")]
    if let Some(query) = web_sys::window().and_then(|w| {
        w.match_media("(prefers-reduced-motion: reduce)")
            .ok()
            .flatten()
    }) {
        return query.matches();
    }
    false
}

fn canvas_size() -> [f64; 2] {
    #[cfg(target_arch = "wasm32")]
    if let Some(canvas) = element("map-canvas") {
        let bounds = canvas.get_bounding_client_rect();
        return [bounds.width().max(1.), bounds.height().max(1.)];
    }
    [1., 1.]
}

fn cursor(x: f64, y: f64) -> [f64; 2] {
    let [width, height] = canvas_size();
    [(x / width).clamp(0., 1.), (y / height).clamp(0., 1.)]
}

#[derive(Clone, Copy)]
struct Drag {
    pointer: i32,
    original: Camera,
    start: [f64; 2],
    last: [f64; 2],
    moved: bool,
    pan: bool,
    primary: bool,
}

impl Drag {
    fn update(&mut self, camera: &mut Camera, at: [f64; 2], height: f64) {
        self.moved |= (at[0] - self.start[0]).hypot(at[1] - self.start[1]) >= 3.;
        if !self.moved {
            return;
        }
        let dx = at[0] - self.last[0];
        let dy = at[1] - self.last[1];
        self.last = at;
        if self.pan || camera.mode == Mode::TopDown {
            // Difference of the two opposite screen edges at the focus plane.
            let scale = 2. * camera.distance / (3_f64.sqrt() * height);
            camera.pan(-dx * scale, dy * scale);
        } else {
            camera.orbit(dx * 0.25, dy * 0.25);
        }
    }
}

fn navigate(view: &mut Camera, key: Key, shift: bool, aspect: f64) -> bool {
    let step = 1.;
    let speed = if shift { 8. } else { 1. };
    let rotate = shift && view.mode != Mode::TopDown;
    match key {
        Key::ArrowUp if rotate => view.orbit(0., -15.),
        Key::ArrowDown if rotate => view.orbit(0., 15.),
        Key::ArrowLeft if rotate => view.orbit(-15., 0.),
        Key::ArrowRight if rotate => view.orbit(15., 0.),
        Key::ArrowUp => view.pan(0., step),
        Key::ArrowDown => view.pan(0., -step),
        Key::ArrowLeft => view.pan(-step, 0.),
        Key::ArrowRight => view.pan(step, 0.),
        Key::Character(c) => match c.to_ascii_lowercase().as_str() {
            "+" | "=" => view.zoom(0.8, CENTER, aspect),
            "-" | "_" => view.zoom(1.25, CENTER, aspect),
            "w" if view.mode == Mode::Fly => view.fly(0., 0., speed),
            "s" if view.mode == Mode::Fly => view.fly(0., 0., -speed),
            "a" if view.mode == Mode::Fly => view.fly(-speed, 0., 0.),
            "d" if view.mode == Mode::Fly => view.fly(speed, 0., 0.),
            "e" if view.mode == Mode::Fly => view.fly(0., speed, 0.),
            "q" if view.mode == Mode::Fly => view.fly(0., -speed, 0.),
            _ => return false,
        },
        _ => return false,
    }
    true
}

#[component]
fn Canvas(
    mut camera: Signal<Camera>,
    mut zoom: Signal<Option<Zoom>>,
    aspect: Signal<f64>,
    on_pick: EventHandler<[f64; 2]>,
    on_ready: EventHandler<()>,
    on_fit: EventHandler<()>,
    children: Element,
) -> Element {
    let mut drag = use_signal(|| None::<Drag>);
    let mut focused = use_signal(|| false);
    let mut cancel = move || {
        if let Some(action) = drag.write().take() {
            camera.set(action.original);
            #[cfg(target_arch = "wasm32")]
            if let Some(canvas) = element("map-canvas") {
                let _ = canvas.release_pointer_capture(action.pointer);
            }
        }
    };
    rsx! {
        div { class: "map-stage",
            canvas {
                id: "map-canvas", tabindex: "0", role: "application",
                aria_label: "3D map viewer", aria_describedby: "map-camera-help",
                onmounted: move |_| on_ready.call(()),
                onfocus: move |_| focused.set(true),
                oncontextmenu: move |event| event.prevent_default(),
                onpointerdown: move |event| {
                    if !event.is_primary() { return; }
                    event.prevent_default();
                    focus("map-canvas");
                    #[cfg(target_arch = "wasm32")]
                    if let Some(canvas) = element("map-canvas") {
                        let _ = canvas.set_pointer_capture(event.pointer_id());
                    }
                    let p = event.client_coordinates();
                    let primary = event.trigger_button() == Some(MouseButton::Primary);
                    drag.set(Some(Drag {
                        pointer: event.pointer_id(), original: camera(), start: [p.x, p.y], last: [p.x, p.y],
                        pan: !primary || event.modifiers().contains(Modifiers::SHIFT),
                        moved: false, primary,
                    }));
                },
                onpointermove: move |event| {
                    let Some(mut action) = *drag.peek() else { return };
                    if action.pointer != event.pointer_id() { return; }
                    let p = event.client_coordinates();
                    let mut view = camera();
                    action.update(&mut view, [p.x, p.y], canvas_size()[1]);
                    if action.moved { camera.set(view); }
                    drag.set(Some(action));
                },
                onpointerup: move |event| {
                    if !event.is_primary() { return; }
                    if let Some(action) = drag.write().take()
                        && action.pointer == event.pointer_id() && action.primary && !action.moved
                    {
                        let p = event.element_coordinates();
                        on_pick.call(cursor(p.x, p.y));
                    }
                },
                onpointercancel: move |_| cancel(),
                onblur: move |_| { focused.set(false); cancel(); },
                onwheel: move |event| {
                    // Preserve browser zoom and platform navigation shortcuts.
                    if !focused() || !event.modifiers().is_empty() { return; }
                    event.prevent_default();
                    let delta = match event.delta() {
                        WheelDelta::Pixels(v) => v.y,
                        WheelDelta::Lines(v) => v.y * 16.,
                        WheelDelta::Pages(v) => v.y * canvas_size()[1],
                    };
                    let p = event.element_coordinates();
                    let factor = (delta * 0.002).clamp(-0.5, 0.5).exp();
                    // Coalesce wheel events until the renderer can resolve the
                    // detailed world point under the cursor on its next frame.
                    let scale = zoom.peek().map_or(1., |(_, scale)| scale);
                    zoom.set(Some((cursor(p.x, p.y), (factor * scale).clamp(0.25, 4.))));
                },
                onkeydown: move |event| {
                    if event.is_composing() || !event.default_action_enabled()
                        || event.modifiers().intersects(Modifiers::CONTROL | Modifiers::META | Modifiers::ALT)
                    {
                        return;
                    }
                    let mut view = camera();
                    match event.key() {
                        Key::Escape => {
                            cancel();
                            focus("map-fit");
                        }
                        Key::Home => on_fit.call(()),
                        Key::Enter => {
                            if !event.is_auto_repeating() { on_pick.call(CENTER); }
                        }
                        key => {
                            if !navigate(&mut view, key, event.modifiers().contains(Modifiers::SHIFT), aspect()) {
                                return;
                            }
                            // Recheck the live preference on repeat, even mid-gesture.
                            if !event.is_auto_repeating() || !reduced_motion() { camera.set(view); }
                        }
                    }
                    event.prevent_default();
                    event.stop_propagation();
                },
                "Use the marker list and coordinate fields to inspect and edit this map."
            }
            {children}
            span { class: "map-reticle", aria_hidden: "true", "+" }
        }
        p { class: "ui-pane-meta", id: "map-camera-help",
            "Click a block or press Enter to pick at the crosshair. Drag to turn, Shift-drag to pan and scroll over the focused map to zoom. "
            "Arrows pan, Shift + arrows turn, + or − zoom and Home fits the map. In free flight, use WASD to move and Q or E to descend or rise. Hold Shift to fly faster. Escape returns to Fit map."
        }
    }
}

#[component]
fn CameraToolbar(
    mut camera: Signal<Camera>,
    aspect: Signal<f64>,
    on_fit: EventHandler<()>,
    on_pick: EventHandler<[f64; 2]>,
) -> Element {
    let active = camera().mode;
    let mut actions = MODES
        .into_iter()
        .map(|(mode, label)| {
            ToolbarAction::new(label, Secondary, move || camera.write().set_mode(mode))
                .pressed(mode == active)
        })
        .collect::<Vec<_>>();
    // Escape from the canvas always returns to an inline focus target.
    actions.push(
        ToolbarAction::new("Fit map", Primary, move || on_fit.call(()))
            .id("map-fit")
            .icon(Glyph::Map)
            .variant(ButtonVariant::Primary),
    );
    for (label, factor) in [("Zoom in", 0.8), ("Zoom out", 1.25)] {
        actions.push(ToolbarAction::new(label, Tertiary, move || {
            camera.write().zoom(factor, CENTER, aspect());
        }));
    }
    actions.push(ToolbarAction::new("Pick center", Tertiary, move || {
        on_pick.call(CENTER);
    }));
    rsx! { Toolbar { label: "Camera controls", actions } }
}

#[component]
fn Clip(mut camera: Signal<Camera>) -> Element {
    let view = camera();
    let mut height = use_signal(|| view.clip.unwrap_or(view.target[1].floor()).to_string());
    let limit = height()
        .parse::<f64>()
        .ok()
        .filter(|n| n.abs() <= f64::from(i32::MAX));
    let error = limit
        .is_none()
        .then(|| "Enter a finite block height.".to_owned());
    rsx! {
        div { class: "ui-row",
            TextField { id: "map-clip", label: "Hide terrain above Y", value: height(),
                kind: TextKind::Number, size: ControlSize::Small, error,
                on_edit: move |text| height.set(text) }
            Button { label: "Apply height clip", disabled: limit.is_none(), size: ControlSize::Small,
                on_press: move |_| camera.write().clip = limit }
            if view.clip.is_some() {
                Button { label: "Remove height clip", size: ControlSize::Small,
                    on_press: move |_| camera.write().clip = None }
            }
        }
    }
}

#[component]
pub(super) fn Stage(
    selection: Selection,
    mut camera: Signal<Camera>,
    zoom: Signal<Option<Zoom>>,
    dimension: Signal<String>,
    aspect: Signal<f64>,
    on_pick: EventHandler<[f64; 2]>,
    on_ready: EventHandler<()>,
    on_fit: EventHandler<()>,
    on_restore: EventHandler<(Camera, String)>,
    children: Element,
) -> Element {
    let network = use_context::<Session>().network;
    let view = camera();
    let [x, y, z] = if view.mode == Mode::Fly {
        view.eye()
    } else {
        view.target
    };
    let location = if view.mode == Mode::Fly {
        "Eye"
    } else {
        "Focus"
    };
    rsx! {
        CameraToolbar { camera, aspect, on_fit, on_pick }
        Canvas { camera, zoom, aspect, on_pick, on_ready, on_fit, {children} }
        div { class: "ui-row",
            code { "{location} · X {x:.1} · Y {y:.1} · Z {z:.1}" }
            if view.mode != Mode::TopDown {
                code { "Yaw {view.yaw:.1}° · Pitch {view.pitch:.1}°" }
            }
            if let Some(y) = view.clip {
                code { "Clipped above Y {y}" }
            }
        }
        details { class: "ui-disclosure map-camera-settings",
            summary { "Camera steps, height clipping, bookmarks and sharing" }
            div { class: "ui-stack",
                div { class: "ui-row", role: "group", aria_label: "Move camera one block or turn 15 degrees",
                    for (label, key) in [("Pan left", Key::ArrowLeft), ("Pan right", Key::ArrowRight), ("Pan up", Key::ArrowUp), ("Pan down", Key::ArrowDown)] {
                        Button { key: "{label}", label, size: ControlSize::Small,
                            on_press: move |_| { navigate(&mut camera.write(), key.clone(), false, aspect()); } }
                    }
                    if view.mode != Mode::TopDown {
                        for (label, key) in [("Turn left", Key::ArrowLeft), ("Turn right", Key::ArrowRight), ("Look up", Key::ArrowUp), ("Look down", Key::ArrowDown)] {
                            Button { key: "{label}", label, size: ControlSize::Small,
                                on_press: move |_| { navigate(&mut camera.write(), key.clone(), true, aspect()); } }
                        }
                    }
                }
                Clip { key: "{view.clip:?}", camera }
                Bookmarks { selection, network, camera, dimension, on_restore }
            }
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[component]
    fn CanvasFixture() -> Element {
        let camera = use_signal(Camera::default);
        let zoom = use_signal(|| None);
        let aspect = use_signal(|| 1.5);
        rsx! {
            CameraToolbar { camera, aspect, on_fit: |_| {}, on_pick: |_| {} }
            Canvas { camera, zoom, aspect, on_pick: |_| {}, on_ready: |_| {}, on_fit: |_| {},
                span { "Marker overlay" }
            }
            Clip { camera }
        }
    }

    #[test]
    fn canvas_has_keyboard_guidance_and_an_escape_target() {
        let html = dioxus::ssr::render_element(rsx! { CanvasFixture {} });
        for expected in [
            "role=\"toolbar\" aria-label=\"Camera controls\"",
            "More for Camera controls",
            "id=\"map-fit\"",
            "aria-pressed=\"true\"",
            "3D map viewer",
            "map-camera-help",
            "Escape returns to Fit map",
            "Hide terrain above Y",
            "Marker overlay",
        ] {
            assert!(html.contains(expected), "missing {expected}");
        }
        let primary = html.split_once("data-priority=\"primary\"").unwrap().1;
        assert!(
            primary
                .split_once("</button>")
                .unwrap()
                .0
                .contains("id=\"map-fit\"")
        );
    }

    #[test]
    fn keyboard_covers_drag_zoom_and_flight_without_trapping_tab() {
        let mut view = Camera::default();
        assert!(!navigate(&mut view, Key::Tab, false, 1.));
        assert!(navigate(&mut view, Key::ArrowRight, false, 1.));
        assert!(view.target[0] > 0.);
        assert!(navigate(&mut view, Key::ArrowLeft, true, 1.));
        assert_eq!(view.yaw, 345.);
        assert!(navigate(&mut view, Key::Character("+".into()), true, 1.));
        assert!(view.distance < Camera::default().distance);
        view.set_mode(Mode::Fly);
        let y = view.eye()[1];
        assert!(navigate(&mut view, Key::Character("q".into()), false, 1.));
        assert!((view.eye()[1] - y + 1.).abs() < 1e-8);
    }
}
