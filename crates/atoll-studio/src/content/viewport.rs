//! Canvas viewport: drag or arrow keys orbit, the wheel or +/- zooms and 0
//! resets. The frame comes from the Rust rasterizer, so no GPU is needed.

use atoll_ui::{Button, ButtonVariant, Glyph};
use dioxus::prelude::*;

use super::{
    Shared,
    model::{Image, Triangle},
    raster::{Camera, Line},
};

/// Canvas size in device-independent pixels.
pub(crate) const WIDTH: usize = 480;
pub(crate) const HEIGHT: usize = 360;

/// Shown before a model is chosen.
#[component]
pub(crate) fn Placeholder() -> Element {
    rsx! {
        div { class: "ce-stage ce-empty", role: "note",
            p { "No model loaded" }
        }
    }
}

#[cfg(target_arch = "wasm32")]
fn draw(
    id: &str,
    triangles: &[Triangle],
    images: &[Image],
    lines: &[Line],
    camera: &Camera,
) -> bool {
    let mut frame = super::raster::render(triangles, images, camera, WIDTH, HEIGHT);
    super::raster::overlay(&mut frame, lines, camera);
    paint(id, &frame)
}

/// One canvas path for thumbnails and interactive model previews.
#[cfg(target_arch = "wasm32")]
pub(crate) fn paint(id: &str, frame: &super::raster::Frame) -> bool {
    use web_sys::wasm_bindgen::{Clamped, JsCast};
    let Some(canvas) = web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| d.get_element_by_id(id))
        .and_then(|e| e.dyn_into::<web_sys::HtmlCanvasElement>().ok())
    else {
        return false;
    };
    let Some(ctx) = canvas
        .get_context("2d")
        .ok()
        .flatten()
        .and_then(|c| c.dyn_into::<web_sys::CanvasRenderingContext2d>().ok())
    else {
        return false;
    };
    match web_sys::ImageData::new_with_u8_clamped_array_and_sh(
        Clamped(&frame.rgba),
        frame.width as u32,
        frame.height as u32,
    ) {
        Ok(data) => ctx.put_image_data(&data, 0., 0.).is_ok(),
        Err(_) => false,
    }
}

/// An orbiting view of posed triangles. Key it by model so the framing resets.
#[component]
pub(crate) fn Viewport(
    id: String,
    label: String,
    framing: Camera,
    triangles: Shared<Vec<Triangle>>,
    images: Shared<Vec<Image>>,
    /// Guides drawn over the model, such as furniture boxes.
    lines: Option<Shared<Vec<Line>>>,
    /// Text legend for the guides, since color alone carries no meaning.
    #[props(default)]
    legend: Vec<String>,
    /// Item previews put the readout in their picture menu.
    view_details: Option<bool>,
) -> Element {
    let mut camera = use_signal(|| framing);
    let mut drag = use_signal(|| None::<(f64, f64)>);
    // None until the first draw, then whether the browser drew the frame.
    let drawn = use_signal(|| None::<bool>);
    #[cfg(target_arch = "wasm32")]
    {
        let id = id.clone();
        let mut drawn = drawn;
        use_effect(use_reactive(
            (&triangles, &images, &lines),
            move |(triangles, images, lines)| {
                let view = camera();
                drawn.set(Some(draw(
                    &id,
                    &triangles.0,
                    &images.0,
                    lines.as_ref().map_or(&[][..], |l| &l.0[..]),
                    &view,
                )));
            },
        ));
    }
    let view = camera();
    let count = super::summary(&triangles.0);
    let status = format!(
        "Yaw {:.0}°, pitch {:.0}°, distance {:.1} blocks",
        view.yaw, view.pitch, view.distance
    );
    let unsupported = drawn() == Some(false);
    let readout = rsx! {
        p { class:"ui-caption", "{count}" }
        p { class:"ui-caption", role:"status", "{status}" }
    };
    rsx! {
        div { class: "ce-stage",
            if unsupported {
                p { class: "ce-empty", role: "alert",
                    "This browser cannot draw the 3D preview because it has no 2D canvas. The form and checks keep working."
                }
            }
            canvas { id: id.clone(), class: "ce-canvas ui-pixelated", width: "{WIDTH}", height: "{HEIGHT}",
                tabindex: "0", role: "img", hidden: unsupported,
                aria_label: "{label}. {status}. Drag or use the arrow keys to orbit, plus and minus to zoom, 0 to reset.",
                onmousedown: move |e| {
                    let p = e.client_coordinates();
                    drag.set(Some((p.x, p.y)));
                },
                onmouseup: move |_| drag.set(None),
                onmouseleave: move |_| drag.set(None),
                onmousemove: move |e| {
                    if let Some((x, y)) = drag() {
                        let p = e.client_coordinates();
                        camera.write().orbit(p.x - x, p.y - y);
                        drag.set(Some((p.x, p.y)));
                    }
                },
                onwheel: move |e| {
                    e.prevent_default();
                    let dy = e.delta().strip_units().y;
                    camera.write().zoom(if dy > 0. { 1.1 } else { 1. / 1.1 });
                },
                onkeydown: move |e| {
                    let handled = match e.key() {
                        Key::ArrowLeft => { camera.write().orbit(-15., 0.); true }
                        Key::ArrowRight => { camera.write().orbit(15., 0.); true }
                        Key::ArrowUp => { camera.write().orbit(0., 15.); true }
                        Key::ArrowDown => { camera.write().orbit(0., -15.); true }
                        Key::Character(c) if c == "+" || c == "=" => { camera.write().zoom(1. / 1.2); true }
                        Key::Character(c) if c == "-" => { camera.write().zoom(1.2); true }
                        Key::Character(c) if c == "0" => { camera.set(framing); true }
                        _ => false,
                    };
                    if handled { e.prevent_default(); }
                },
            }
            if view_details != Some(false) || view != framing {
                div { class: "ui-row ce-stage-bar",
                    if view_details != Some(false) {
                        for entry in legend.iter() { span { key: "{entry}", class: "ui-caption", "{entry}" } }
                    }
                    if view != framing {
                        Button { label: "Reset view", icon: Glyph::Retry, variant: ButtonVariant::Ghost,
                            on_press: move |_| camera.set(framing) }
                    }
                }
            }
            if view_details == Some(true) {
                {readout}
            } else if view_details.is_none() {
                atoll_ui::page::Details { label:"View details", {readout} }
            }
        }
    }
}
