//! A scoped, revision-pinned map preview. Keep the fallback until a complete
//! canvas can replace it. The caller owns all copy and layout around the image.
use atoll_types::ApiError;
use dioxus::prelude::*;

#[cfg(target_arch = "wasm32")]
use crate::{instances::read, live, workspace::Session};
#[cfg(target_arch = "wasm32")]
use atoll_types::ErrorCode;
#[cfg(any(target_arch = "wasm32", test))]
use serde::Deserialize;
#[cfg(any(target_arch = "wasm32", test))]
use serde_json::json;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Picture {
    Ready,
    Working,
    Large(bool),
    Failed(bool),
    Manual(bool),
    #[cfg(target_arch = "wasm32")]
    Unavailable,
}

impl Picture {
    pub(crate) fn missing(error: &ApiError) -> Self {
        Self::refresh(
            Some(error.details["preview"].as_str().unwrap_or("manual")),
            error.details["can_render"] == true,
        )
    }

    pub(crate) fn refresh(state: Option<&str>, can_render: bool) -> Self {
        match state {
            None => Self::Ready,
            Some("large") => Self::Large(can_render),
            Some("working") => Self::Working,
            Some("failed") => Self::Failed(can_render),
            _ => Self::Manual(can_render),
        }
    }

    pub(crate) fn can_make(self) -> bool {
        matches!(
            self,
            Self::Large(true) | Self::Failed(true) | Self::Manual(true)
        )
    }
}

#[cfg(any(target_arch = "wasm32", test))]
#[derive(Deserialize)]
struct Previews {
    revision: String,
    isometric: Option<String>,
    thumbnail: Option<String>,
    #[cfg(target_arch = "wasm32")]
    #[serde(default)]
    can_render: bool,
    #[cfg(target_arch = "wasm32")]
    refresh: Option<String>,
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
async fn draw(
    map: &str,
    revision: &str,
    id: &str,
    preset: &str,
    session: Session,
) -> Option<String> {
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
    let url = format!("/v1/maps/{map}/{revision}/thumbnail?preset={preset}");
    let request = Request::new_with_str_and_init(&url, &init).ok()?;
    if let Some(network) = session.network {
        let scope = serde_json::to_string(&atoll_types::Scope::Network(network)).ok()?;
        request.headers().set("x-atoll-scope", &scope).ok()?;
    }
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

#[cfg(target_arch = "wasm32")]
async fn load(
    map: &str,
    revision: &str,
    id: &str,
    overhead: bool,
    session: Session,
    mut loaded: Signal<Option<(&'static str, String)>>,
) -> Result<(&'static str, String, Picture), Picture> {
    let input = json!({"map":map,"revision":revision});
    let mut delay = 4_000;
    loop {
        live::wait_until_visible().await;
        match read::<Previews>(&(session.client)(), "tiles.status", &input).await {
            Ok(status)
                if status.refresh.as_deref() == Some("working") && loaded.peek().is_some() => {}
            Ok(status) => {
                let refreshing = status.refresh.as_deref() == Some("working");
                for preset in status
                    .presets(revision)
                    .filter(|p| !overhead || *p == "overhead")
                {
                    if let Some(ground) = draw(map, revision, id, preset, session).await {
                        if refreshing {
                            loaded.set(Some((preset, ground)));
                            break;
                        }
                        return Ok((
                            preset,
                            ground,
                            Picture::refresh(status.refresh.as_deref(), status.can_render),
                        ));
                    }
                }
                if !refreshing {
                    return Err(Picture::Unavailable);
                }
            }
            Err(error) if error.code == ErrorCode::Unauthorized => {
                session.expired.call(());
                return Err(Picture::Unavailable);
            }
            Err(error) if error.code == ErrorCode::NotFound => {
                let state = Picture::missing(&error);
                if state != Picture::Working {
                    return Err(state);
                }
            }
            Err(_) => return Err(Picture::Unavailable),
        }
        live::wait(delay).await;
        delay = (delay * 2).min(60_000);
    }
}

/// Supply map and revision as strings. Without a fallback a missing preview
/// occupies no space. Maps can request just the overhead view or watch its job.
#[component]
pub(crate) fn MapPicture(
    map: String,
    revision: String,
    fallback: Option<Element>,
    #[props(default)] overhead: bool,
    #[props(default)] generation: u64,
    state: Option<Signal<Picture>>,
) -> Element {
    #[cfg(target_arch = "wasm32")]
    let permitted = {
        let session = use_context::<Session>();
        let can_read = use_memo(move || {
            let operations = session.catalog.read();
            ["tiles.status", "tiles.thumbnail"]
                .iter()
                .all(|op| operations.iter().any(|entry| entry.name == *op))
        });
        can_read()
    };
    #[cfg(not(target_arch = "wasm32"))]
    let permitted = true;
    if !permitted
        || map.parse::<crate::maps::Segment>().is_err()
        || revision.parse::<crate::maps::Segment>().is_err()
    {
        return fallback.unwrap_or_else(|| rsx! {});
    }
    // A changed revision or projection must cancel a pending download
    // and mount a fresh canvas. Ordinary refreshes retain the same one.
    rsx! {
        for version in [generation] {
            Canvas { key:"{map}/{revision}/{overhead}/{version}", map:map.clone(), revision:revision.clone(),
                overhead, state, fallback:fallback.clone() }
        }
    }
}

#[component]
fn Canvas(
    map: String,
    revision: String,
    overhead: bool,
    state: Option<Signal<Picture>>,
    fallback: Option<Element>,
) -> Element {
    let loaded = use_signal(|| None::<(&'static str, String)>);
    let preview = loaded.read();
    let top = preview
        .as_ref()
        .map_or(overhead, |(preset, _)| *preset == "overhead");
    let id = format!("map-thumb-{map}-{}", dioxus::core::current_scope_id().0);
    #[cfg(target_arch = "wasm32")]
    let session = use_context::<Session>();
    #[cfg(not(target_arch = "wasm32"))]
    let _ = (revision, state);
    rsx! {
        canvas { id:id.clone(),class:"ui-pixelated map-picture",role:"img",
            aria_label:if top {"Overhead preview"} else {"Isometric preview"},
            hidden:preview.is_none(), display:if preview.is_none() {"none"} else {"block"},
            background_color:preview.as_ref().filter(|_|top).map(|(_,ground)|ground.clone()),
            onmounted:move |_| {
                #[cfg(target_arch="wasm32")]
                {
                    let mut loaded=loaded;
                    let (map,revision,id)=(map.clone(),revision.clone(),id.clone());
                    spawn(async move {
                        let outcome=load(&map,&revision,&id,overhead,session,loaded).await;
                        if let Some(mut state)=state {
                            state.set(outcome.as_ref().map_or_else(|e|*e, |p| p.2));
                        }
                        loaded.set(outcome.ok().map(|(preset, ground, _)| (preset, ground)));
                    });
                }
            }
        }
        if preview.is_none() { {fallback} }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn only_editors_can_make_a_missing_or_retained_picture() {
        for reason in ["large", "manual", "failed"] {
            let mut error = ApiError::new(atoll_types::ErrorCode::NotFound, "No picture");
            error.details = json!({"preview":reason, "can_render":false});
            assert!(!Picture::missing(&error).can_make());
            error.details["can_render"] = true.into();
            assert!(Picture::missing(&error).can_make());
        }
        assert!(!Picture::refresh(Some("working"), true).can_make());
    }

    #[test]
    fn a_new_revision_requests_a_new_canvas_but_a_refresh_keeps_the_picture() {
        use dioxus::core::Mutation;
        let mut dom = VirtualDom::new(|| {
            let revision = if dioxus::core::generation() == 0 {
                "first"
            } else {
                "next"
            };
            rsx! { MapPicture { map:"house", revision:revision.to_string() } }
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
    fn pictures_fit_the_occupied_pixels_even_for_dark_or_off_center_worlds() {
        let mut pixels = [0; 6 * 5 * 4];
        assert_eq!(
            crop(&pixels, 6).map(|p| [p.left, p.top, p.width, p.height]),
            None
        );
        pixels[(6 + 2) * 4 + 3] = 255;
        pixels[(18 + 5) * 4 + 3] = 1;
        assert_eq!(
            crop(&pixels, 6).map(|p| [p.left, p.top, p.width, p.height]),
            Some([2, 1, 4, 3])
        );
    }

    #[test]
    fn missing_pictures_only_show_the_selected_fallback_and_reject_invalid_segments() {
        let html = dioxus::ssr::render_element(rsx! {
            MapPicture { map:"house",revision:"one",fallback:rsx! { "House drawing" } }
            MapPicture { map:"house",revision:"one" }
            MapPicture { map:"../outside",revision:"one",fallback:rsx! { "No map" } }
        });
        assert_eq!(html.matches("House drawing").count(), 1);
        assert!(html.contains("No map") && !html.contains("outside"));
        assert_eq!(html.matches("<canvas").count(), 2);
        assert!(!html.contains("<img") && !html.contains("data:image"));
        let ids = html
            .split("id=\"map-thumb-house-")
            .skip(1)
            .map(|s| s.split('"').next().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(ids.len(), 2);
        assert_ne!(ids[0], ids[1]);
    }
}
