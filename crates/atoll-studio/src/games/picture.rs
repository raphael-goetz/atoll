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

#[cfg(any(target_arch = "wasm32", test))]
#[derive(Deserialize)]
struct Previews {
    revision: String,
    isometric: Option<String>,
    thumbnail: Option<String>,
}

#[cfg(any(target_arch = "wasm32", test))]
impl Previews {
    fn presets(&self, revision: &str) -> impl Iterator<Item = &'static str> {
        [
            ("isometric", &self.isometric),
            ("overhead", &self.thumbnail),
        ]
        .into_iter()
        .filter_map(move |(preset, digest)| {
            (self.revision == revision && digest.as_ref().is_some_and(|id| !id.is_empty()))
                .then_some(preset)
        })
    }
}

#[cfg(any(target_arch = "wasm32", test))]
#[derive(Debug, PartialEq)]
struct Crop {
    left: usize,
    top: usize,
    width: usize,
    height: usize,
    ground: [u8; 3],
}

/// Both cameras leave transparent space around the occupied terrain. Sample
/// the two edges of each occupied row so a large building in the middle
/// doesn't determine the colour of the ground outside the overhead view.
#[cfg(any(target_arch = "wasm32", test))]
fn crop(rgba: &[u8], width: usize) -> Option<Crop> {
    let stride = width.checked_mul(4)?;
    if stride == 0 || !rgba.len().is_multiple_of(stride) {
        return None;
    }
    let (mut left, mut top) = (width, rgba.len() / stride);
    let (mut right, mut bottom) = (0, 0);
    let mut edges = std::collections::BTreeMap::new();
    for (y, row) in rgba.chunks_exact(stride).enumerate() {
        let mut occupied = row
            .as_chunks::<4>()
            .0
            .iter()
            .enumerate()
            .filter(|(_, p)| p[3] != 0);
        let Some((x, first)) = occupied.next() else {
            continue;
        };
        let (end, last) = occupied.next_back().unwrap_or((x, first));
        left = left.min(x);
        top = top.min(y);
        right = right.max(end + 1);
        bottom = y + 1;
        for &[r, g, b, _] in [first, last] {
            *edges.entry([r, g, b]).or_insert(0usize) += 1;
        }
    }
    let (ground, _) = edges.into_iter().max_by_key(|(_, n)| *n)?;
    Some(Crop {
        left,
        top,
        width: right - left,
        height: bottom - top,
        ground,
    })
}

/// The thumbnail endpoint needs the network scope header. A plain img URL
/// would lose that scope, and the Studio policy disallows data URLs.
#[cfg(target_arch = "wasm32")]
async fn draw(pin: &Pin, id: &str, preset: &str, session: Session) -> Option<String> {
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
    let url = format!(
        "/v1/maps/{}/{}/thumbnail?preset={preset}",
        pin.map, pin.revision
    );
    let request = Request::new_with_str_and_init(&url, &init).ok()?;
    let scope = serde_json::to_string(&atoll_types::Scope::Network(session.network?)).ok()?;
    request.headers().set("x-atoll-scope", &scope).ok()?;
    crate::live::wait_until_visible().await;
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
    let width = bitmap.width();
    let height = bitmap.height();
    if width == 0 || height == 0 || width > 1024 || height > 1024 {
        bitmap.close();
        return None;
    }
    canvas.set_width(width);
    canvas.set_height(height);
    let drawn = context.draw_image_with_image_bitmap(&bitmap, 0., 0.);
    bitmap.close();
    drawn.ok()?;
    let pixels = context
        .get_image_data(0., 0., width.into(), height.into())
        .ok()?;
    let bounds = crop(&pixels.data().0, width as usize)?;
    canvas.set_width(bounds.width as u32);
    canvas.set_height(bounds.height as u32);
    context
        .put_image_data(&pixels, -(bounds.left as f64), -(bounds.top as f64))
        .ok()?;
    let [r, g, b] = bounds.ground;
    Some(format!("rgb({r} {g} {b})"))
}

/// A game can appear before its map finishes rendering. Poll only while
/// this revision is mounted and missing, then keep the decoded canvas.
#[cfg(target_arch = "wasm32")]
async fn load(pin: Pin, id: String, session: Session) -> Option<(&'static str, String)> {
    let revision = pin.revision.to_string();
    let input = json!({"map":pin.map.to_string(), "revision":revision});
    while allowed(session, "tiles.status") && allowed(session, "tiles.thumbnail") {
        match read::<Previews>(&(session.client)(), "tiles.status", &input).await {
            Ok(status) => {
                for preset in status.presets(&revision) {
                    if let Some(ground) = draw(&pin, &id, preset, session).await {
                        return Some((preset, ground));
                    }
                }
            }
            Err(e) if e.code == ErrorCode::Unauthorized => {
                session.expired.call(());
                return None;
            }
            Err(e) if e.code == ErrorCode::Forbidden => return None,
            Err(_) => {}
        }
        crate::live::interval().await;
    }
    None
}

#[component]
pub(super) fn Picture(
    template: Option<String>,
    pin: Option<Pin>,
    #[props(default)] alternate: bool,
) -> Element {
    // Keep the key inside a fragment so a new revision replaces the canvas
    // and cancels any in-flight download for the preceding revision.
    rsx! {
        if let Some(pin)=pin {
            Photo { key:"{pin.map}/{pin.revision}", pin, template, alternate }
        } else if let Some(template)=template {
            span { class:"games-picture", aria_hidden:"true", Art { template, alternate } }
        }
    }
}

#[component]
fn Photo(pin: Pin, template: Option<String>, alternate: bool) -> Element {
    let loaded = use_signal(|| None::<(&'static str, String)>);
    let preview = loaded.read();
    let pending = preview.is_none() && template.is_none();
    let id = format!(
        "game-picture-{}-{}",
        pin.map,
        dioxus::core::current_scope_id().0
    );
    #[cfg(target_arch = "wasm32")]
    let session = use_context::<Session>();
    rsx! {
        if pending {
            span { class:"games-note", "The picture of this map is being made." }
            span { "Open map" }
        }
        span { class:"games-picture", aria_hidden:"true", hidden:pending,
            canvas { id:id.clone(), class:"ui-pixelated", hidden:preview.is_none(),
                "data-preset":preview.as_ref().map(|(preset,_)|*preset),
                background_color:preview.as_ref().filter(|(preset,_)|*preset=="overhead").map(|(_,ground)|ground.clone()),
                onmounted:move |_| {
                    #[cfg(target_arch = "wasm32")]
                    {
                        let mut loaded = loaded;
                        let (pin, id) = (pin.clone(), id.clone());
                        spawn(async move { loaded.set(load(pin, id, session).await); });
                    }
                }
            }
            if preview.is_none() {
                if let Some(template)=template { Art { template, alternate } }
            }
        }
    }
}

/// Small, original pixel scenes. The second game of a kind gets a dusk sky.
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
    fn a_new_revision_requests_a_new_canvas_but_a_refresh_keeps_the_picture() {
        use dioxus::core::Mutation;
        let mut dom = VirtualDom::new(|| {
            let revision = if dioxus::core::generation() == 0 {
                "first"
            } else {
                "next"
            };
            let pin = Pin {
                map: "house".parse().unwrap(),
                branch: "main".parse().unwrap(),
                revision: revision.parse().unwrap(),
            };
            rsx! { Picture { pin } }
        });
        dom.rebuild_in_place();
        let mut mounts_canvas = || {
            dom.mark_dirty(ScopeId::APP);
            dom.render_immediate_to_vec().edits.iter().any(|change| {
                matches!(change, Mutation::NewEventListener { name, .. } if name == "mounted")
            })
        };
        assert!(mounts_canvas());
        assert!(!mounts_canvas());
    }

    #[test]
    fn the_pinned_revision_chooses_isometric_then_overhead_without_guessing() {
        let mut status: Previews = serde_json::from_value(json!({
            "revision":"published","thumbnail":"top","isometric":"side"
        }))
        .unwrap();
        assert_eq!(
            status.presets("published").collect::<Vec<_>>(),
            ["isometric", "overhead"]
        );
        assert!(status.presets("earlier").next().is_none());
        status.isometric = None;
        assert_eq!(
            status.presets("published").collect::<Vec<_>>(),
            ["overhead"]
        );
        status.thumbnail = None;
        assert!(status.presets("published").next().is_none());
    }

    #[test]
    fn transparent_margins_and_a_house_in_the_middle_do_not_shrink_or_tint_the_map() {
        let mut rgba = vec![0_u8; 8 * 5 * 4];
        assert_eq!(crop(&rgba, 8), None);
        for y in 1..4 {
            for x in 2..7 {
                let i = (8 * y + x) * 4;
                let pixel = if x == 2 || x == 6 {
                    [50, 160, 40, 255]
                } else {
                    [90, 90, 90, 255]
                };
                rgba[i..i + 4].copy_from_slice(&pixel);
            }
        }
        assert_eq!(
            crop(&rgba, 8),
            Some(Crop {
                left: 2,
                top: 1,
                width: 5,
                height: 3,
                ground: [50, 160, 40],
            })
        );
        assert_eq!(crop(&rgba[..rgba.len() - 1], 8), None);
    }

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
