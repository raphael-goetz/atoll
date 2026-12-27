//! Resolve the actual map entry in the game's draft or publication. Different
//! games can have the same title, and the head of a map can move independently.
use atoll_client::Client;
use atoll_types::{ApiError, ErrorCode, NetworkId};
use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{allowed, model::Game};
use crate::{Route, instances::read, maps::Segment, workspace::Session};

#[derive(Clone, PartialEq)]
pub(super) struct Pin {
    map: Segment,
    branch: Segment,
    revision: Segment,
}

impl Pin {
    pub(super) fn route(&self, network: Option<NetworkId>) -> Route {
        Route::MapViewer {
            map: self.map.clone(),
            branch: self.branch.clone(),
            revision: self.revision.clone(),
            network: network.map(|id| id.to_string()),
            camera: None,
        }
    }
}

#[derive(Deserialize)]
struct Binding {
    payload: Map,
}

#[derive(Deserialize)]
struct Map {
    world: String,
    manifest: String,
}

fn invalid_map() -> ApiError {
    ApiError::new(
        ErrorCode::Conflict,
        "The map no longer matches this game. Check its map in Content.",
    )
}

async fn resolve(client: &Client, game: &Game) -> Result<Pin, ApiError> {
    let entry = game.entry("map").ok_or_else(invalid_map)?;
    let binding: Binding = if let Some(draft) = &game.draft_id {
        read(
            client,
            "kraken.draft.entry",
            &json!({"draft_id":draft, "id":entry.id}),
        )
        .await?
    } else {
        let mut input = json!({"id":entry.id});
        if let Some(release) = &game.release_id {
            let manifest: Value =
                read(client, "kraken.release.get", &json!({"release_id":release})).await?;
            let revision = manifest["content"][&entry.id]["revision"]
                .as_u64()
                .ok_or_else(invalid_map)?;
            input["revision"] = json!(revision);
        }
        read(client, "kraken.entry.get", &input).await?
    };
    let map = binding.payload;
    if game
        .candidate
        .as_ref()
        .and_then(|c| c["world"].as_str())
        .is_some_and(|world| world != map.manifest)
    {
        return Err(invalid_map());
    }
    Ok(Pin {
        map: map.world.parse().map_err(|_| invalid_map())?,
        branch: "main".parse().map_err(|_| invalid_map())?,
        revision: map.manifest.parse().map_err(|_| invalid_map())?,
    })
}

pub(super) fn use_map(game: &Game) -> Resource<Result<Option<Pin>, ApiError>> {
    let session = use_context::<Session>();
    use_resource(use_reactive((game,), move |(game,)| async move {
        if !allowed(session, "map.list") || !allowed(session, "kraken.entry.get") {
            return Ok(None);
        }
        resolve(&(session.client)(), &game).await.map(Some)
    }))
}

/// The thumbnail endpoint needs the network scope header. A plain img URL
/// would lose that scope, and the Studio policy disallows data URLs.
#[cfg(target_arch = "wasm32")]
async fn draw(pin: Pin, id: &str, iso: bool, session: Session) -> Option<()> {
    use wasm_bindgen_futures::JsFuture;
    use web_sys::{
        AbortController, Blob, CanvasRenderingContext2d, HtmlCanvasElement, ImageBitmap, Request,
        RequestInit, Response, wasm_bindgen::JsCast,
    };
    struct Fetch(AbortController);
    impl Drop for Fetch {
        fn drop(&mut self) {
            self.0.abort();
        }
    }
    let win = web_sys::window()?;
    let canvas: HtmlCanvasElement = win.document()?.get_element_by_id(id)?.dyn_into().ok()?;
    let context: CanvasRenderingContext2d = canvas.get_context("2d").ok()??.dyn_into().ok()?;
    let abort = Fetch(AbortController::new().ok()?);
    let init = RequestInit::new();
    init.set_signal(Some(&abort.0.signal()));
    let preset = if iso { "isometric" } else { "overhead" };
    let url = format!(
        "/v1/maps/{}/{}/thumbnail?preset={preset}",
        pin.map, pin.revision
    );
    let request = Request::new_with_str_and_init(&url, &init).ok()?;
    let scope = serde_json::to_string(&atoll_types::Scope::Network(session.network?)).ok()?;
    request.headers().set("x-atoll-scope", &scope).ok()?;
    let response: Response = JsFuture::from(win.fetch_with_request(&request))
        .await
        .ok()?
        .dyn_into()
        .ok()?;
    if response.status() == 401 {
        session.expired.call(());
    }
    if !response.ok() {
        return None;
    }
    let blob: Blob = JsFuture::from(response.blob().ok()?)
        .await
        .ok()?
        .dyn_into()
        .ok()?;
    let bitmap: ImageBitmap = JsFuture::from(win.create_image_bitmap_with_blob(&blob).ok()?)
        .await
        .ok()?
        .dyn_into()
        .ok()?;
    let drawn = context.draw_image_with_image_bitmap(&bitmap, 0., 0.);
    bitmap.close();
    drawn.ok()
}

#[component]
pub(super) fn Picture(
    template: String,
    pin: Option<Pin>,
    #[props(default)] alternate: bool,
) -> Element {
    rsx! {
        span { class:"games-picture", aria_hidden:"true",
            Art { template, alternate }
            if let Some(pin) = pin {
                Photo { key:"{pin.map}/{pin.revision}/{alternate}", pin, alternate }
            }
        }
    }
}

#[component]
fn Photo(pin: Pin, alternate: bool) -> Element {
    let loaded = use_signal(|| false);
    let id = format!(
        "game-picture-{}-{alternate}-{}",
        pin.map,
        dioxus::core::current_scope_id().0
    );
    #[cfg(target_arch = "wasm32")]
    let session = use_context::<Session>();
    rsx! {
        canvas { id:id.clone(), class:"ui-pixelated", width:"256", height:"256", hidden:!loaded(),
            onmounted:move |_| {
                #[cfg(target_arch = "wasm32")]
                {
                    let mut loaded = loaded;
                    let (pin, id) = (pin.clone(), id.clone());
                    spawn(async move {
                        let found = draw(pin.clone(), &id, alternate, session).await.is_some()
                            || draw(pin, &id, !alternate, session).await.is_some();
                        loaded.set(found);
                    });
                }
            }
        }
    }
}

/// Small, original pixel scenes. The second game of a kind gets a dusk sky
/// and a different camera if both presets have been rendered.
#[component]
fn Art(template: String, alternate: bool) -> Element {
    let sky = if alternate {
        "var(--art-dusk)"
    } else {
        "var(--art-basalt)"
    };
    rsx! {
        svg { view_box:"0 0 64 34", preserve_aspect_ratio:"xMidYMid slice", shape_rendering:"crispEdges",
            rect { width:64, height:34, fill:sky }
            path { fill:"var(--art-cloud)", d:"M8 6h1v1H8zM21 3h1v1h-1zM42 8h1v1h-1zM58 4h1v1h-1zM35 2h1v1h-1z" }
            match template.as_str() {
                "ghost-house" => rsx! {
                    path { fill:"var(--art-foam)", d:"M47 4h6v2h2v6h-2v2h-6v-2h-2V6h2z" }
                    path { fill:"var(--art-rock)", d:"M0 25h5v-6h5V9h10v9h5v-5h14v5h6v-2h10v8h9v10H0z" }
                    path { fill:"var(--art-depth)", d:"M0 30h7V19h6v-9h5v9h7v-4h14v4h15v11h10v4H0z" }
                    path { fill:"var(--art-pine)", d:"M6 17h3v-4h3V9h2V5h2v4h2v4h3v4h3v3H6zM20 20h4v-3h3v-3h3v-3h4v3h3v3h3v3h18v2H20z" }
                    path { fill:"var(--art-leaf)", d:"M6 18h16v2H6zM23 18h4v-3h3v-3h4v3h3v3h4v2h-5v-3h-8v3h-5zM41 20h17v2H41z" }
                    path { fill:"var(--art-glow)", d:"M12 22h2v5h-2zM16 22h2v5h-2zM23 23h2v5h-2zM39 23h2v5h-2zM46 23h2v4h-2zM50 23h2v4h-2zM30 24h4v7h-4z" }
                    path { fill:"var(--art-sun)", d:"M13 13h4v4h-4zM31 18h2v1h1v2h-4v-2h1zM29 30h6v1h-6zM27 32h10v2H27z" }
                },
                "capture" => rsx! {
                    path { fill:"var(--art-pine)", d:"M0 23h64v11H0z" }
                    path { fill:"var(--art-glow)", d:"M26 20h12v5H26z" }
                    path { fill:"var(--tag-red)", d:"M8 10h10v5h-9v10H8z" }
                    path { fill:"var(--tag-blue)", d:"M56 10H46v5h9v10h1z" }
                },
                "ring" => rsx! {
                    path { fill:"var(--art-rock)", d:"M0 26h64v8H0z" }
                    path { fill:"var(--art-sea)", d:"M8 21h48v6H8z" }
                    path { fill:"var(--art-water)", d:"M8 21h4v-2h5v-2h30v2h5v2h4v3H8z" }
                    path { fill:"var(--art-foam)", d:"M18 20h28v2H18zM12 12h40v1H12z" }
                    path { fill:"var(--art-sun)", d:"M11 9h3v13h-3zM50 9h3v13h-3z" }
                    path { fill:"var(--art-glow)", d:"M23 10h4v5h-4zM22 16h6v4h-6z" }
                    path { fill:"var(--art-mint)", d:"M37 10h4v5h-4zM36 16h6v4h-6z" }
                },
                _ => rsx! {
                    path { fill:"var(--art-pine)", d:"M0 27h13v7H0zM18 21h10v7H18zM33 16h9v7h-9zM48 12h16v22H48z" }
                    path { fill:"var(--art-mint)", d:"M0 26h13v3H0zM18 20h10v3H18zM33 15h9v3h-9zM48 11h16v3H48z" }
                    path { fill:"var(--art-sun)", d:"M52 3h7v4h-6v4h-1zM37 9h2v3h-2zM22 14h2v3h-2z" }
                },
            }
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn different_templates_and_two_houses_have_distinct_fallback_pictures() {
        let draw = |template: &str, alternate| {
            dioxus::ssr::render_element(rsx! {
                Picture {template:template.to_string(), alternate}
            })
        };
        let drawings = ["capture", "ring", "parkour", "ghost-house"].map(|t| draw(t, false));
        for (i, picture) in drawings.iter().enumerate() {
            assert!(picture.contains("svg"));
            assert!(!drawings[..i].contains(picture));
        }
        assert_ne!(drawings[3], draw("ghost-house", true));
    }
}
