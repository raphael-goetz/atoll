//! Public destinations. The address must come from the scoped Java listener.

use atoll_ui::{Button, ButtonVariant, Glyph, Icon, page::Row};
use dioxus::prelude::*;

use super::model::Place;

#[component]
pub(super) fn OpenPlaces(items: Vec<Place>) -> Element {
    rsx! {
        section {
            h2 { "Open right now" }
            for (index, place) in items.into_iter().enumerate() {
                Row {
                    key: "{place.href}", title: if place.lobby { format!("{} lobby", place.name) } else { place.name },
                    detail: (!place.detail.is_empty()).then_some(place.detail),
                    leading: rsx! {
                        div { class: "home-picture", aria_hidden: "true",
                            Icon { glyph: if place.lobby { Glyph::Map } else { Glyph::Play }, size: 24 }
                            if let Some((map, revision)) = place.picture {
                                Thumbnail { key: "{index}/{map}/{revision}", index, map, revision }
                            }
                        }
                    },
                    actions: rsx! {
                        if let Some(address) = place.address {
                            if place.local_only {
                                span { class: "ui-page-detail", "Only from this computer" }
                            }
                            CopyAddress { key: "{address}", address }
                        }
                        Button { label: "Open", shell_link: true, href: place.href }
                    },
                }
            }
        }
    }
}

async fn copy(_address: &str) -> bool {
    #[cfg(target_arch = "wasm32")]
    if let Some(window) = web_sys::window().filter(|w| w.is_secure_context()) {
        let clipboard = window.navigator().clipboard();
        if !web_sys::wasm_bindgen::JsValue::from(clipboard.clone()).is_undefined() {
            return wasm_bindgen_futures::JsFuture::from(clipboard.write_text(_address))
                .await
                .is_ok();
        }
    }
    false
}

#[component]
pub(super) fn CopyAddress(address: String) -> Element {
    let mut feedback = use_signal(|| None);
    let mut pending = use_signal(|| false);
    let value = address.clone();
    rsx! {
        span { role: "status", class: "home-copy",
            if feedback() == Some(false) {
                "Select to copy " code { "{address}" }
            }
        }
        Button {
            label: if feedback() == Some(true) { "Copied" } else { "Copy address" },
            variant: ButtonVariant::Quiet, disabled: pending(),
            on_press: move |_| {
                if pending() { return; }
                let address = value.clone();
                pending.set(true);
                spawn(async move {
                    let copied = copy(&address).await;
                    feedback.set(Some(copied));
                    pending.set(false);
                    if copied {
                        crate::live::wait(2_000).await;
                        feedback.set(None);
                    }
                });
            },
        }
    }
}

#[component]
fn Thumbnail(index: usize, map: String, revision: String) -> Element {
    #[cfg(target_arch = "wasm32")]
    {
        let session = use_context::<crate::workspace::Session>();
        let id = format!("home-map-{index}");
        let mut visible = use_signal(|| false);
        rsx! {
            canvas {
                id: id.clone(), width: 144, height: 92, hidden: !visible(),
                onmounted: move |_| {
                    let (id, map, revision) = (id.clone(), map.clone(), revision.clone());
                    async move { visible.set(draw(session, &id, &map, &revision).await.is_ok()); }
                },
            }
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = (index, map, revision);
        rsx! {}
    }
}

#[cfg(target_arch = "wasm32")]
async fn draw(
    session: crate::workspace::Session,
    id: &str,
    map: &str,
    revision: &str,
) -> Result<(), web_sys::wasm_bindgen::JsValue> {
    use atoll_types::Scope;
    use wasm_bindgen_futures::JsFuture;
    use web_sys::{
        AbortController, Blob, CanvasRenderingContext2d, HtmlCanvasElement, ImageBitmap, Request,
        RequestInit, Response,
        wasm_bindgen::{JsCast, JsValue},
    };

    struct Abort(AbortController);
    impl Drop for Abort {
        fn drop(&mut self) {
            self.0.abort();
        }
    }

    // Only the same path segments accepted by the map viewer may enter a URL.
    for segment in [map, revision] {
        segment
            .parse::<crate::maps::Segment>()
            .map_err(|_| JsValue::NULL)?;
    }
    let network = session.network.ok_or(JsValue::NULL)?;
    let window = web_sys::window().ok_or(JsValue::NULL)?;
    let canvas: HtmlCanvasElement = window
        .document()
        .and_then(|d| d.get_element_by_id(id))
        .ok_or(JsValue::NULL)?
        .dyn_into()?;
    let context: CanvasRenderingContext2d =
        canvas.get_context("2d")?.ok_or(JsValue::NULL)?.dyn_into()?;
    let abort = Abort(AbortController::new()?);
    let init = RequestInit::new();
    init.set_signal(Some(&abort.0.signal()));
    let url = format!("/v1/maps/{map}/{revision}/thumbnail?preset=overhead");
    let request = Request::new_with_str_and_init(&url, &init)?;
    let scope = serde_json::to_string(&Scope::Network(network)).map_err(|_| JsValue::NULL)?;
    request.headers().set("x-atoll-scope", &scope)?;
    let response: Response = JsFuture::from(window.fetch_with_request(&request))
        .await?
        .dyn_into()?;
    if response.status() == 401 {
        session.expired.call(());
    }
    if !response.ok() {
        return Err(JsValue::NULL);
    }
    let blob: Blob = JsFuture::from(response.blob()?).await?.dyn_into()?;
    let bitmap: ImageBitmap = JsFuture::from(window.create_image_bitmap_with_blob(&blob)?)
        .await?
        .dyn_into()?;
    let width = f64::from(bitmap.width());
    let height = f64::from(bitmap.height());
    let scale = (144.0 / width).max(92.0 / height);
    context.set_image_smoothing_enabled(false);
    let result = context.draw_image_with_image_bitmap_and_dw_and_dh(
        &bitmap,
        (144.0 - width * scale) / 2.0,
        (92.0 - height * scale) / 2.0,
        width * scale,
        height * scale,
    );
    bitmap.close();
    result
}
