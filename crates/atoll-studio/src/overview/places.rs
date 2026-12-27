//! Each destination has a single link, with a scene while its map loads.

use std::collections::BTreeSet;

use atoll_ui::{Button, ButtonVariant, page::ThingCard};
use dioxus::prelude::*;

use super::model::Place;

#[component]
pub(super) fn OpenPlaces(items: Vec<Place>) -> Element {
    let mut seen = BTreeSet::new();
    let places = items.into_iter().map(|place| {
        let alternate = !place.lobby && !seen.insert(place.template.clone());
        (place, alternate)
    });
    rsx! {
        section {
            h2 { "Open right now" }
            div { class: "home-places",
                for (place, alternate) in places {
                    PlaceCard { key: "{place.href}", place, alternate }
                }
            }
        }
    }
}

#[component]
fn PlaceCard(place: Place, alternate: bool) -> Element {
    rsx! {
        div { class: "home-place", title: place.round.clone(),
            ThingCard { title: place.name, href: place.href,
                picture: rsx! {
                    div { class: "home-picture", aria_hidden: "true",
                        if place.lobby {
                            LobbyPicture {}
                        } else {
                            GameScene { template: place.template, alternate }
                        }
                        if let Some((map, revision)) = place.picture {
                            Thumbnail { key: "{map}/{revision}", map, revision }
                        }
                    }
                },
                state: rsx! {
                    if !place.detail.is_empty() {
                        span { class: "ui-page-detail", "{place.detail}" }
                    }
                    if let Some(round) = &place.round {
                        span { class: "ui-sr-only", "{round}" }
                    }
                },
            }
        }
    }
}

/// Keep a scene on the card even when the map cannot be read. Games with
/// the same template use a different sky so they are easy to tell apart.
#[component]
fn GameScene(template: String, alternate: bool) -> Element {
    let sky = if alternate {
        "var(--art-dusk)"
    } else {
        "var(--art-basalt)"
    };
    rsx! {
        svg { class: "home-game", view_box: "0 0 64 34", preserve_aspect_ratio: "xMidYMid slice", shape_rendering: "crispEdges",
            rect { width: 64, height: 34, fill: sky }
            path { fill:"var(--art-cloud)", d:"M8 8h1v1H8zM21 5h1v1h-1zM40 3h1v1h-1zM57 15h1v1h-1zM12 14h1v1h-1zM3 16h1v1H3z" }
            path { fill:"var(--art-foam)", d:"M48 4h6v1h1v1h1v6h-1v1h-1v1h-6v-1h-1v-1h-1V6h1V5h1z" }
            path { fill:"var(--art-rock)", d:"M0 25h5v-3h4v-3h4v3h5v2h30v-3h4v-2h5v3h4v2h3v10H0z" }
            if template == "ghost-house" {
                path { fill:"var(--art-depth)", d:"M12 30V19h3v-4h3v-4h2v4h3v4h4V9h2V6h2V3h2v3h2v3h2v10h4v-4h3v-4h2v4h3v4h3v11z" }
                path { fill:"var(--art-pine)", d:"M25 14h2v-4h2V7h2V4h2v3h2v3h2v4h2v1H25zM11 21h2v-3h2v-3h3v-3h2v3h3v3h2v3zM39 21v-3h2v-3h3v-3h2v3h3v3h2v3z" }
                path { fill:"var(--art-mint)", d:"M26 14h12v1H26zM12 20h13v1H12zM39 20h13v1H39z" }
                path { fill:"var(--art-glow)", d:"M16 23h2v4h-2zM20 23h2v4h-2zM42 23h2v4h-2zM46 23h2v4h-2zM29 17h6v5h-6zM30 25h4v5h-4z" }
                path { fill:"var(--art-depth)", d:"M31 17h1v3h2v1h-3z" }
            } else {
                path { fill:"var(--art-depth)", d:"M11 29V16h3v3h4v-3h3v3h4v-3h3v7h8v-7h3v3h4v-3h3v3h4v-3h3v13z" }
                path { fill:"var(--art-foam)", d:"M18 7h1v12h-1zM45 7h1v12h-1z" }
                path { fill:"var(--art-mint)", d:"M19 7h8v4h-8zM17 22h3v4h-3z" }
                path { fill:"var(--art-sun)", d:"M46 7h8v4h-8zM44 22h3v4h-3z" }
            }
            path { fill:"var(--art-pine)", d:"M0 27h5v-4h2v-4h2v4h2v4h4v2h34v-2h4v-4h2v-3h2v3h2v4h5v7H0z" }
            path { fill:"var(--art-rock)", d:"M30 29h4v1h2v1h2v1h2v2H24v-2h2v-1h2v-1h2z" }
        }
    }
}

/// A lit gate at the end of a wooden jetty, on the same pixel grid as the
/// game illustrations. The actual lobby map takes its place when available.
#[component]
fn LobbyPicture() -> Element {
    rsx! {
        svg { class: "home-lobby", view_box: "0 0 64 34",
            preserve_aspect_ratio: "xMidYMid slice", shape_rendering: "crispEdges",
            rect { width: 64, height: 34, fill: "var(--art-dusk)" }
            path { fill:"var(--art-cloud)", d:"M3 9h4V7h5v2h5v1H3zM43 5h1v1h-1zM24 7h1v1h-1zM57 9h2v1h-2zM8 3h1v1H8z" }
            path { fill:"var(--art-sun)", d:"M48 6h5v1h1v5h-1v1h-5v-1h-1V7h1z" }
            path { fill:"var(--art-rock)", d:"M0 16h6v-2h5v2h4v2h6v3H0zM40 20h8v-2h7v-2h5v-2h4v7H40z" }
            path { fill:"var(--art-sea)", d:"M0 20h64v14H0z" }
            path { fill:"var(--art-water)", d:"M0 20h64v1H0zM2 25h10v1H2zM9 29h8v1H9zM2 32h6v1H2zM53 28h8v1h-8zM47 31h5v1h-5z" }
            path { fill:"var(--art-glow)", d:"M48 22h6v1h-6zM46 24h7v1h-7zM49 27h3v1h-3z" }
            path { fill:"var(--art-depth)", d:"M8 22h5v-3h6v-3h26v3h4v3h4v2H8z" }
            path { fill:"var(--art-pine)", d:"M12 20v-3h2v-3h2v-3h2V8h2v3h2v4h2v5zM38 20v-4h3v-4h2V9h2v3h2v4h2v4z" }
            path { fill:"var(--art-leaf)", d:"M13 17h3v-3h2v-3h2v3h-1v2h-2v2h-4zM43 13h2v2h-2v2h-2v-2h2zM11 20h40v2H11z" }
            path { fill:"var(--art-mint)", d:"M12 20h8v1h-8zM39 20h7v1h-7z" }
            path { fill:"var(--art-basalt)", d:"M24 21V10h3V8h3V6h4v2h3v2h3v11z" }
            path { fill:"var(--art-rock)", d:"M23 10h4V8h3V6h4v2h3v2h4v2H23zM25 13h2v7h-2zM37 13h2v7h-2z" }
            path { fill:"var(--art-sun)", d:"M29 21v-7h1v-1h4v1h1v7zM22 15h2v3h-2zM40 15h2v3h-2z" }
            path { fill:"var(--art-foam)", d:"M31 15h2v6h-2zM30 9h4v1h-4z" }
            path { fill:"var(--art-depth)", d:"M27 21h10v2h2v2h2v3h2v3h3v3H18v-3h3v-3h2v-3h2v-2h2z" }
            path { fill:"var(--art-rock)", d:"M28 21h8v1h-8zM26 23h12v1H26zM24 25h16v2H24zM22 28h20v2H22zM20 31h24v3H20z" }
            path { fill:"var(--art-glow)", d:"M30 21h4v1h-4zM29 23h6v1h-6zM28 25h8v1h-8zM26 28h12v1H26zM25 31h14v1H25z" }
        }
    }
}

#[component]
pub(super) fn CopyAddress(address: String) -> Element {
    let (copy, feedback) = atoll_ui::use_copy(address.clone());
    rsx! {
        span { role: "status", class: "home-copy",
            if feedback() == "Copied" {
                span { class: "ui-sr-only", "Address copied" }
            } else if !feedback().is_empty() {
                "{feedback()} " code { "{address}" }
            }
        }
        Button {
            label: if feedback() == "Copied" { "Copied" } else { "Copy address" },
            variant: ButtonVariant::Quiet, on_press: copy,
        }
    }
}

#[component]
fn Thumbnail(map: String, revision: String) -> Element {
    #[cfg(target_arch = "wasm32")]
    {
        let session = use_context::<crate::workspace::Session>();
        let id = format!("home-map-{}", dioxus::core::current_scope_id().0);
        let mut visible = use_signal(|| false);
        rsx! {
            canvas {
                id: id.clone(), width: 384, height: 192, hidden: !visible(),
                onmounted: move |_| {
                    let (id, map, revision) = (id.clone(), map.clone(), revision.clone());
                    async move { visible.set(draw(session, &id, &map, &revision).await.is_ok()); }
                },
            }
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = (map, revision);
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
    crate::live::wait_until_visible().await;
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
    let scale = (384.0 / width).max(192.0 / height);
    context.set_image_smoothing_enabled(false);
    let result = context.draw_image_with_image_bitmap_and_dw_and_dh(
        &bitmap,
        (384.0 - width * scale) / 2.0,
        (192.0 - height * scale) / 2.0,
        width * scale,
        height * scale,
    );
    bitmap.close();
    result
}
