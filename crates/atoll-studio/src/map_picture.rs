//! A scoped, revision-pinned map preview. A pending canvas reserves its
//! space without first displaying artwork for a different scene.
#[cfg(target_arch = "wasm32")]
use crate::instances::read;
use crate::{live, workspace::Session};
use atoll_types::ApiError;
#[cfg(target_arch = "wasm32")]
use atoll_types::ErrorCode;
use dioxus::prelude::*;
#[cfg(any(target_arch = "wasm32", test))]
use serde::Deserialize;
use serde_json::json;

/// Remember just the authorization of this report. Full tile lists live only
/// in the viewer. A missing status retires both thumbnail projections.
pub(crate) async fn watch<T: Clone + 'static>(
    session: Session,
    map: &str,
    revision: &str,
    private: bool,
    fetch: impl Future<Output = Result<T, ApiError>>,
    has_atlas: impl Fn(&T) -> bool,
) -> Result<T, ApiError> {
    session
        .query("tiles.status", json!({"map":map,"revision":revision}))
        .picture(private, fetch, has_atlas)
        .await
}

/// Recheck visible pictures on Studio's existing discovery cycle. No
/// per-card clock and no concurrent replay of a slow request.
pub(crate) fn use_recheck(mut check: impl FnMut() + 'static) {
    let heartbeat = try_consume_context::<Signal<live::Heartbeat>>();
    let mut previous = use_signal(|| heartbeat.map(|beat| beat.peek().count));
    use_effect(move || {
        let count = heartbeat.map(|beat| beat.read().count);
        if count != *previous.peek() {
            previous.set(count);
            check();
        }
    });
}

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
#[derive(Clone, Deserialize)]
struct Previews {
    revision: String,
    isometric: Option<String>,
    thumbnail: Option<String>,
    #[cfg(target_arch = "wasm32")]
    #[serde(default)]
    can_render: bool,
    #[cfg(target_arch = "wasm32")]
    refresh: Option<String>,
    #[cfg(target_arch = "wasm32")]
    atlas: Option<String>,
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
#[derive(Clone, Debug, PartialEq)]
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

#[cfg(target_arch = "wasm32")]
#[derive(Clone)]
struct Thumbnail {
    pixels: web_sys::ImageData,
    bounds: Crop,
    preset: &'static str,
    digest: String,
    private: bool,
}

#[cfg(target_arch = "wasm32")]
fn canvas(
    id: &str,
) -> Option<(
    web_sys::HtmlCanvasElement,
    web_sys::CanvasRenderingContext2d,
)> {
    use web_sys::wasm_bindgen::JsCast;
    let canvas: web_sys::HtmlCanvasElement = web_sys::window()?
        .document()?
        .get_element_by_id(id)?
        .dyn_into()
        .ok()?;
    let context = canvas.get_context("2d").ok()??.dyn_into().ok()?;
    Some((canvas, context))
}

#[cfg(target_arch = "wasm32")]
impl Thumbnail {
    fn paint(&self, id: &str) -> Option<(&'static str, String)> {
        let (canvas, context) = canvas(id)?;
        canvas.set_width(self.bounds.width as u32);
        canvas.set_height(self.bounds.height as u32);
        context
            .put_image_data(
                &self.pixels,
                -(self.bounds.left as f64),
                -(self.bounds.top as f64),
            )
            .ok()?;
        let [r, g, b] = self.bounds.ground;
        Some((self.preset, format!("rgb({r} {g} {b})")))
    }
}

#[cfg(target_arch = "wasm32")]
fn thumbnail(session: Session, map: &str, revision: &str, overhead: bool) -> live::memory::Query {
    session.query(
        "tiles.thumbnail",
        json!({"map":map,"revision":revision,"overhead":overhead}),
    )
}

/// The thumbnail endpoint needs the network scope header. A plain img URL
/// would lose that scope, and the Studio policy disallows data URLs.
#[cfg(target_arch = "wasm32")]
async fn download(
    map: &str,
    revision: &str,
    private: bool,
    preset: &'static str,
    digest: String,
    session: Session,
) -> Option<Thumbnail> {
    use wasm_bindgen_futures::JsFuture;
    use web_sys::{
        AbortController, Blob, ImageBitmap, Request, RequestInit, Response, wasm_bindgen::JsCast,
    };
    struct Fetch(AbortController);
    impl Drop for Fetch {
        fn drop(&mut self) {
            self.0.abort();
        }
    }
    let win = web_sys::window()?;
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
    if response.status() == 403 {
        session.memory.refused("tiles.thumbnail");
    } else if response.status() == 404 {
        for overhead in [false, true] {
            thumbnail(session, map, revision, overhead).forget();
        }
    }
    if !response.ok() || response.headers().get("etag").ok()?? != format!("\"{digest}\"") {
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
    // Decode away from the visible canvas. Only a live memory ticket may
    // paint these pixels, even if access changed while the bitmap decoded.
    let canvas: web_sys::HtmlCanvasElement = win
        .document()?
        .create_element("canvas")
        .ok()?
        .dyn_into()
        .ok()?;
    let context: web_sys::CanvasRenderingContext2d =
        canvas.get_context("2d").ok()??.dyn_into().ok()?;
    canvas.set_width(width);
    canvas.set_height(height);
    let drawn = context.draw_image_with_image_bitmap(&bitmap, 0., 0.);
    bitmap.close();
    drawn.ok()?;
    let pixels = context
        .get_image_data(0., 0., width.into(), height.into())
        .ok()?;
    let bounds = crop(&pixels.data().0, width as usize)?;
    Some(Thumbnail {
        pixels,
        bounds,
        preset,
        digest,
        private,
    })
}

#[cfg(any(target_arch = "wasm32", test))]
async fn read_and_paint<T: Clone + 'static>(
    query: &crate::live::memory::Query,
    id: &str,
    load: impl Future<Output = Result<T, ApiError>>,
    paint: impl FnOnce(&T, &str) -> Option<(&'static str, String)>,
) -> Option<(&'static str, String)> {
    let image = query.run(load).await.ok()?;
    paint(&image, id)
}

#[derive(Clone, PartialEq)]
struct Shown {
    preset: &'static str,
    ground: String,
    #[cfg(target_arch = "wasm32")]
    digest: String,
    #[cfg(target_arch = "wasm32")]
    private: bool,
}

#[cfg(target_arch = "wasm32")]
async fn load(
    map: &str,
    revision: &str,
    id: &str,
    overhead: bool,
    session: Session,
    mut shown: Signal<Option<Shown>>,
) -> Result<Picture, Picture> {
    live::wait_until_visible().await;
    let input = json!({"map":map,"revision":revision});
    let private = shown.peek().as_ref().is_some_and(|p| p.private);
    let status = watch(
        session,
        map,
        revision,
        private,
        read::<Previews>(&(session.client)(), "tiles.status", &input),
        |status| status.atlas.is_some(),
    )
    .await
    .map_err(|error| {
        if error.code == ErrorCode::NotFound {
            Picture::missing(&error)
        } else {
            Picture::Unavailable
        }
    })?;
    let private = status.atlas.is_some();
    let state = Picture::refresh(status.refresh.as_deref(), status.can_render);
    let query = thumbnail(session, map, revision, overhead);
    let mut available = false;
    for preset in status
        .presets(revision)
        .filter(|p| !overhead || *p == "overhead")
    {
        let digest = if preset == "overhead" {
            &status.thumbnail
        } else {
            &status.isometric
        };
        let Some(digest) = digest else { continue };
        available = true;
        if shown.peek().as_ref().is_some_and(|view| {
            view.preset == preset && view.digest == *digest && view.private == private
        }) {
            return Ok(state);
        }
        if let Some((preset, ground)) = read_and_paint(
            &query,
            id,
            async {
                if let Some(saved) = query.last::<Thumbnail>().value
                    && saved.preset == preset
                    && &saved.digest == digest
                    && saved.private == private
                {
                    return Ok(saved);
                }
                download(map, revision, private, preset, digest.clone(), session)
                    .await
                    .ok_or_else(|| {
                        ApiError::new(ErrorCode::Unavailable, "Could not load the map picture.")
                    })
            },
            Thumbnail::paint,
        )
        .await
        {
            shown.set(Some(Shown {
                preset,
                ground,
                digest: digest.clone(),
                private,
            }));
            return Ok(state);
        }
    }
    if available {
        Err(Picture::Unavailable)
    } else {
        query.forget();
        Err(Picture::Manual(status.can_render))
    }
}

/// Supply map and revision as strings. Without a fallback a missing preview
/// occupies no space. Maps can request just the overhead view or watch its job.
#[component]
pub(crate) fn MapPicture(
    map: String,
    revision: String,
    fallback: Option<Element>,
    /// The fallback describes progress instead of drawing another picture.
    #[props(default)]
    explain: bool,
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
    if map.parse::<crate::maps::Segment>().is_err()
        || revision.parse::<crate::maps::Segment>().is_err()
    {
        // An invalid address can never produce a preview. This is different
        // from waiting for a valid picture or lacking permission to see it.
        return fallback.unwrap_or_else(|| rsx! {});
    }
    if !permitted {
        return if explain {
            fallback.unwrap_or_else(|| rsx! {})
        } else {
            rsx! {}
        };
    }
    // A changed revision or projection must cancel a pending download
    // and mount a fresh canvas. Ordinary refreshes retain the same one.
    rsx! {
        for revision in [revision] {
            Canvas { key:"{map}/{revision}/{overhead}", map:map.clone(), revision:revision.clone(),
                overhead, generation, state, explain, fallback:fallback.clone() }
        }
    }
}

#[component]
fn Canvas(
    map: String,
    revision: String,
    overhead: bool,
    explain: bool,
    generation: u64,
    state: Option<Signal<Picture>>,
    fallback: Option<Element>,
) -> Element {
    let loaded = use_signal(|| None::<Shown>);
    let missing = use_signal(|| false);
    let preview = loaded.read();
    let top = preview
        .as_ref()
        .map_or(overhead, |view| view.preset == "overhead");
    let id = format!("map-thumb-{map}-{}", dioxus::core::current_scope_id().0);
    #[cfg(target_arch = "wasm32")]
    let session = use_context::<Session>();
    #[cfg(not(target_arch = "wasm32"))]
    let _ = (revision, state, generation);
    #[cfg(target_arch = "wasm32")]
    let mut mounted = use_signal(|| false);
    #[cfg(target_arch = "wasm32")]
    {
        let mut busy = use_signal(|| false);
        let check = use_callback({
            let (map, revision, id) = (map.clone(), revision.clone(), id.clone());
            move |()| {
                if !*mounted.peek() || *busy.peek() {
                    return;
                }
                busy.set(true);
                let (map, revision, id) = (map.clone(), revision.clone(), id.clone());
                let (mut loaded, mut missing) = (loaded, missing);
                spawn(async move {
                    let result = load(&map, &revision, &id, overhead, session, loaded).await;
                    busy.set(false);
                    if let Err(error) = result {
                        if error == Picture::Unavailable
                            && thumbnail(session, &map, &revision, overhead)
                                .last::<Thumbnail>()
                                .value
                                .is_some()
                        {
                            return;
                        }
                        if let Some((canvas, _)) = canvas(&id) {
                            canvas.set_width(0);
                        }
                        loaded.set(None);
                    }
                    let (Ok(picture) | Err(picture)) = result;
                    missing.set(matches!(
                        picture,
                        Picture::Large(_) | Picture::Failed(_) | Picture::Manual(_)
                    ));
                    if let Some(mut state) = state {
                        state.set(picture);
                    }
                });
            }
        });
        use_recheck(move || check.call(()));
        use_effect(use_reactive((&generation,), move |_| {
            if mounted() {
                check.call(());
            }
        }));
    }
    rsx! {
        canvas { id:id.clone(),class:"ui-pixelated map-picture",role:"img",
            aria_label:if top {"Overhead preview"} else {"Isometric preview"},
            hidden:preview.is_none(), display:if preview.is_none() {"none"} else {"block"},
            background_color:preview.as_ref().filter(|_|top).map(|view|view.ground.clone()),
            onmounted:move |_| {
                #[cfg(target_arch="wasm32")]
                {
                    // Palette pixels may be shown immediately. Always recheck
                    // access before repainting a remembered private picture.
                    if let Some(saved)=thumbnail(session,&map,&revision,overhead).last::<Thumbnail>().value
                        && !saved.private
                        && let Some((preset,ground))=saved.paint(&id)
                    {
                        let mut loaded=loaded;
                        loaded.set(Some(Shown{preset,ground,digest:saved.digest,private:false}));
                    }
                    mounted.set(true);
                }
            }
        }
        if preview.is_none() && (missing() || explain) { {fallback} }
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
    fn a_map_with_unknown_availability_does_not_mount_the_template_art() {
        let html = dioxus::ssr::render_element(rsx! {
            MapPicture { map:"island",revision:"first",fallback:rsx! { span { "template art" } } }
        });
        assert!(html.contains("<canvas"));
        assert!(!html.contains("template art"));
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

    #[tokio::test]
    async fn two_pictures_reserve_then_paint_separate_canvases_for_the_same_revision() {
        let mut dom = VirtualDom::new(|| {
            rsx! {
                MapPicture { map:"house",revision:"one",fallback:rsx! { "House drawing" } }
                MapPicture { map:"house",revision:"one" }
                MapPicture { map:"../outside",revision:"one",fallback:rsx! { "No map" } }
            }
        });
        dom.rebuild_in_place();
        let html = dioxus::ssr::render(&dom);
        assert!(!html.contains("House drawing"));
        assert!(html.contains("No map") && !html.contains("outside"));
        assert_eq!(html.matches("<canvas").count(), 2);
        assert!(!html.contains("<img") && !html.contains("data:image"));
        let ids = html
            .split("id=\"")
            .skip(1)
            .map(|s| s.split('"').next().unwrap())
            .filter(|id| id.starts_with("map-thumb-house-"))
            .collect::<Vec<_>>();
        assert_eq!(ids.len(), 2);
        assert_ne!(ids[0], ids[1]);

        // The native renderer has no canvas API. Record where each decoded
        // picture is painted, with both downloads in flight at once.
        let query = dom.in_scope(ScopeId::APP, || {
            crate::live::memory::Query::for_test(
                "tiles.thumbnail",
                json!({"map":"house", "revision":"one", "overhead":false}),
            )
        });
        let painted = std::cell::RefCell::new(std::collections::BTreeSet::new());
        let draw = |i: usize| {
            read_and_paint(
                &query,
                ids[i],
                async {
                    tokio::task::yield_now().await;
                    Ok(42u8)
                },
                |pixel, id| {
                    assert_eq!(*pixel, 42);
                    painted.borrow_mut().insert(id.to_owned());
                    Some(("isometric", String::new()))
                },
            )
        };
        let (first, second) = tokio::join!(draw(0), draw(1));
        assert!(first.is_some() && second.is_some());
        assert!(ids.iter().all(|id| painted.borrow().contains(*id)));
    }
}
