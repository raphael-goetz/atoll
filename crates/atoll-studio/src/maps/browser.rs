//! One animation-frame loop per mounted canvas. A dropped worker aborts the
//! browser fetch even while it is reading the response body.
use atoll_mapview::{
    atlas::MAX_BYTES,
    gpu::{self, Mesh, Renderer, Upload},
    pick::pick_with_atlas,
    stream::{Source, Stream},
    tile::{Decoder, Tile, TileId},
};
use atoll_types::Scope;
use dioxus::prelude::{EventHandler, ReadableExt, WritableExt};
use futures_channel::oneshot;
use js_sys::{ArrayBuffer, Uint8Array};
use wasm_bindgen_futures::JsFuture;
use web_sys::{
    AbortController, HtmlCanvasElement, Request, RequestInit, Response, Window,
    wasm_bindgen::{JsCast, JsValue, closure::Closure},
};

use super::{
    Report, Selection, Session,
    viewport::{Extent, LOADING_TEXTURES, View, tile_extent, union},
};
use std::{cell::Cell, ops::RangeInclusive, rc::Rc};

struct Abort(AbortController);
impl Drop for Abort {
    fn drop(&mut self) {
        self.0.abort();
    }
}

fn canvas(window: &Window, id: &str) -> Option<HtmlCanvasElement> {
    window.document()?.get_element_by_id(id)?.dyn_into().ok()
}

async fn get(url: &str, session: Session, abort: &AbortController) -> Result<Response, JsValue> {
    crate::live::wait_until_visible().await;
    let win = web_sys::window().ok_or(JsValue::NULL)?;
    let init = RequestInit::new();
    init.set_signal(Some(&abort.signal()));
    let request = Request::new_with_str_and_init(url, &init)?;
    if let Some(id) = session.network {
        let scope = serde_json::to_string(&Scope::Network(id)).map_err(|_| JsValue::NULL)?;
        request.headers().set("x-atoll-scope", &scope)?;
    }
    let response: Response = JsFuture::from(win.fetch_with_request(&request))
        .await?
        .dyn_into()?;
    if abort.signal().aborted() {
        return Err(JsValue::NULL);
    }
    if response.status() == 401 {
        session.expired.call(());
    } else if response.status() == 403 {
        session.memory.refused("map tiles");
    }
    Ok(response)
}

#[derive(Default)]
struct Downloads {
    resume: Cell<f64>,
    denied: Cell<bool>,
}

impl Downloads {
    async fn read(
        &self,
        url: &str,
        session: Session,
        handle: &AbortController,
        size: RangeInclusive<usize>,
    ) -> Result<ArrayBuffer, JsValue> {
        // Share backoff across the queue. Studio's other reads and writes
        // use the same quota. Keep retries in their original request slot.
        let mut response = get(url, session, handle).await?;
        for delay in [3_000., 6_000., 12_000.] {
            if response.status() != 429 {
                break;
            }
            self.resume
                .set(self.resume.get().max(js_sys::Date::now() + delay));
            while !handle.signal().aborted() {
                let remaining = self.resume.get() - js_sys::Date::now();
                if remaining <= 0. {
                    break;
                }
                crate::live::wait(remaining.ceil() as u32).await;
            }
            if handle.signal().aborted() {
                return Err(JsValue::NULL);
            }
            response = get(url, session, handle).await?;
        }
        if matches!(response.status(), 401 | 403 | 404 | 410) {
            self.denied.set(true);
        }
        if !response.ok()
            || response
                .headers()
                .get("content-length")?
                .is_some_and(|n| !n.parse::<usize>().is_ok_and(|len| len <= *size.end()))
        {
            return Err(JsValue::NULL);
        }
        let buffer: ArrayBuffer = JsFuture::from(response.array_buffer()?).await?.dyn_into()?;
        if !size.contains(&(buffer.byte_length() as usize)) {
            return Err(JsValue::NULL);
        }
        Ok(buffer)
    }
}

struct Geometry {
    mesh: Mesh,
    // Surface samples can never authorize a pick. Release their CPU copy.
    detail: Option<Box<Tile>>,
}

enum Work {
    Fetch {
        _guard: Abort,
        rx: oneshot::Receiver<Result<ArrayBuffer, JsValue>>,
        source: Source,
    },
    Copy {
        browser: Uint8Array,
        bytes: Vec<u8>,
        blob: String,
    },
    Decode(Box<Decoder>),
    Upload {
        tile: Box<Tile>,
        stage: Box<Upload>,
        bytes: usize,
    },
}

type Scene = Stream<Option<Work>, Geometry>;

fn fetch(base: &str, session: Session, source: &Source, downloads: Rc<Downloads>) -> Option<Work> {
    let guard = Abort(AbortController::new().ok()?);
    let handle = guard.0.clone();
    let url = format!("{base}/{}", source.key);
    let (tx, rx) = oneshot::channel();
    let expected = source.bytes;
    dioxus::prelude::spawn(async move {
        let result = downloads
            .read(&url, session, &handle, expected..=expected)
            .await;
        let _ = tx.send(result);
    });
    Some(Work::Fetch {
        _guard: guard,
        rx,
        source: source.clone(),
    })
}

// Advance a single active decoder or uploader. Encoded responses stay in JS
// until admitted. No async task retains a mutable borrow of the render cache.
fn advance(
    scene: &mut Scene,
    gpu: &Renderer,
    active: &mut Option<TileId>,
    blocks: &mut Option<Extent>,
) -> Result<bool, TileId> {
    let pending = scene.pending().collect::<Vec<_>>();
    if active.is_some_and(|id| !pending.contains(&id)) {
        *active = None;
    }
    for id in pending {
        if active.is_some_and(|current| current != id) {
            continue;
        }
        let work = scene.worker(id).and_then(Option::take).ok_or(id)?;
        let next = match work {
            Work::Fetch {
                _guard,
                mut rx,
                source,
            } => {
                let Some(result) = rx.try_recv().map_err(|_| id)? else {
                    if let Some(slot) = scene.worker(id) {
                        *slot = Some(Work::Fetch { _guard, rx, source });
                    }
                    continue;
                };
                let buffer = result.map_err(|_| id)?;
                Work::Copy {
                    browser: Uint8Array::new(&buffer),
                    bytes: Vec::with_capacity(source.bytes),
                    blob: source.blob,
                }
            }
            Work::Copy {
                browser,
                mut bytes,
                blob,
            } => {
                // Copy in slices too. A maximal detail response is over 40 MiB.
                let start = bytes.len();
                let length = browser.length() as usize;
                let end = (start + (512 << 10)).min(length);
                bytes.resize(end, 0);
                browser
                    .subarray(start as u32, end as u32)
                    .copy_to(&mut bytes[start..]);
                if end < length {
                    Work::Copy {
                        browser,
                        bytes,
                        blob,
                    }
                } else {
                    let decoder = Decoder::new(id, &blob, bytes).map_err(|_| id)?;
                    if !scene.reserve(id, decoder.geometry_bytes()) {
                        *active = None;
                        return Ok(true);
                    }
                    Work::Decode(Box::new(decoder))
                }
            }
            Work::Decode(mut decoder) => match decoder.step().map_err(|_| id)? {
                None => Work::Decode(decoder),
                Some(tile) => {
                    if let Some(extent) = tile_extent(&tile) {
                        *blocks = Some(union(*blocks, extent));
                    }
                    let bytes = gpu::bytes(&tile);
                    if !scene.reserve(id, bytes + tile.bytes()) {
                        *active = None;
                        return Ok(true);
                    }
                    let stage = Box::new(gpu.begin(&tile));
                    Work::Upload {
                        tile: Box::new(tile),
                        stage,
                        bytes,
                    }
                }
            },
            Work::Upload {
                tile,
                mut stage,
                bytes,
            } => {
                if gpu.advance(&mut stage, &tile) {
                    let mesh = stage.finish().ok_or(id)?;
                    let detail = (id.level == 0).then_some(tile);
                    let cost = bytes + detail.as_ref().map_or(0, |t| t.bytes());
                    scene.finish(id, Geometry { mesh, detail }, cost);
                    *active = None;
                    return Ok(true);
                }
                Work::Upload { tile, stage, bytes }
            }
        };
        *active = Some(id);
        if let Some(slot) = scene.worker(id) {
            *slot = Some(next);
        }
        return Ok(false);
    }
    Ok(false)
}

// A suspended tab may never deliver its next frame. Dispose the callback
// and cancel the outstanding browser request when the component unmounts.
struct Frame<'a>(&'a Window, i32);
impl Drop for Frame<'_> {
    fn drop(&mut self) {
        let _ = self.0.cancel_animation_frame(self.1);
    }
}

async fn frame(window: &Window) -> Result<(), String> {
    let (tx, rx) = oneshot::channel();
    let callback = Closure::once(move |_: f64| {
        let _ = tx.send(());
    });
    let _frame = Frame(
        window,
        window
            .request_animation_frame(callback.as_ref().unchecked_ref())
            .map_err(|_| "Unable to schedule the next frame.")?,
    );
    rx.await.map_err(|_| "Frame cancelled.".into())
}

pub(super) async fn run(
    selection: Selection,
    report: Rc<Report>,
    session: Session,
    mut view: View,
    on_refresh: Option<EventHandler<()>>,
) -> Result<(), String> {
    let window = web_sys::window().ok_or("Browser unavailable.")?;
    let canvas = canvas(&window, "map-canvas").ok_or("Canvas unavailable.")?;
    let mut gpu = Renderer::new(canvas.clone())
        .await
        .map_err(|e| e.to_string())?;
    let downloads = Rc::new(Downloads::default());
    let changed = || {
        if let Some(refresh) = on_refresh {
            refresh.call(());
        }
        "This preview has changed or you no longer have access to the map.".to_owned()
    };
    if let Some((url, expected)) = report.atlas_request(&selection) {
        view.status.set(LOADING_TEXTURES.into());
        // Finish and drop the transfer before starting the tile queue. The
        // renderer checks the digest and format before uploading any pixels.
        {
            let guard = Abort(AbortController::new().map_err(|_| "Couldn’t load block textures.")?);
            let buffer = downloads
                .read(&url, session, &guard.0, 1..=MAX_BYTES)
                .await
                .map_err(|_| {
                    if downloads.denied.get() {
                        changed()
                    } else {
                        "Couldn’t load block textures. Try again.".to_owned()
                    }
                })?;
            gpu.begin_atlas(expected, &Uint8Array::new(&buffer).to_vec())
                .map_err(|e| e.to_string())?;
        }
        while !gpu.advance_atlas() {
            frame(&window).await?;
        }
    }
    let mut dimension = view.dimension.peek().clone();
    let mut scene = Scene::new(&report.tiles, &dimension).with_atlas(gpu.atlas());
    let base = format!(
        "/v1/maps/{}/{}/tiles/{}",
        selection.map, selection.revision, report.report
    );
    let mut active = None;
    let mut blocks = None;
    let mut previous = None;
    let mut lighting = None;
    let root = window.document().and_then(|d| d.document_element());
    let system = window
        .match_media("(prefers-color-scheme: light)")
        .ok()
        .flatten();
    let mut message = String::new();
    let mut loading = true;
    loop {
        frame(&window).await?;
        if report.atlas.is_some() && downloads.denied.get() {
            // Drop this canvas and its private atlas on a rejected tile read,
            // even if the request left the visible queue before completion.
            return Err(changed());
        }
        if *view.dimension.peek() != dimension {
            // Dimensions share the same atlas. Only the tile queue, geometry
            // and the frame of the previous dimension need to be discarded.
            dimension = view.dimension.peek().clone();
            scene = Scene::new(&report.tiles, &dimension).with_atlas(gpu.atlas());
            active = None;
            previous = None;
            blocks = None;
            view.blocks.set(None);
        }
        let night = report.atlas.is_some() && *view.night.peek();
        let light = if report.atlas.is_some() {
            !night
        } else {
            let theme = root
                .as_ref()
                .and_then(|root| root.get_attribute("data-theme"));
            match theme.as_deref() {
                Some("light") => true,
                Some("system") => system.as_ref().is_some_and(|m| m.matches()),
                _ => false,
            }
        };
        let w = f64::from(canvas.client_width()).max(1.);
        let h = f64::from(canvas.client_height()).max(1.);
        let ratio = window
            .device_pixel_ratio()
            .clamp(1., 2.)
            .min(4096. / w.max(h));
        let width = (w * ratio).round().max(1.) as u32;
        let height = (h * ratio).round().max(1.) as u32;
        let aspect = f64::from(width) / f64::from(height);
        let mut camera = *view.camera.peek();
        let visible = *view.terrain.peek();
        let zoom = *view.zoom.peek();
        if let Some((cursor, factor)) = zoom {
            view.zoom.set(None);
            let draw = scene.draw();
            let meshes = draw.iter().filter_map(|(g, _)| g.detail.as_deref());
            if visible
                && let Some(hit) = pick_with_atlas(
                    camera.ray(cursor, aspect),
                    meshes,
                    camera.clip,
                    scene.missing(),
                    gpu.atlas(),
                )
            {
                camera.zoom_at(factor, hit.point);
            } else {
                camera.zoom(factor, cursor, aspect);
            }
            view.camera.set(camera);
        }
        // A change of light redraws the same meshes without rebuilding the
        // visible set or disturbing downloads already in progress.
        let state = (camera, width, height, visible);
        let moved = previous != Some(state);
        let mut redraw = moved || lighting != Some((light, night));
        lighting = Some((light, night));
        if !redraw
            && !loading
            && !gpu.needs_redraw()
            && !*view.retry.peek()
            && view.pick.peek().is_none()
        {
            continue;
        }
        if moved {
            previous = Some(state);
            if *view.aspect.peek() != aspect {
                view.aspect.set(aspect);
            }
            gpu.resize(width, height);
            if visible {
                scene.update(camera, width, height);
            } else {
                scene.hide();
            }
        }
        if *view.retry.peek() {
            view.retry.set(false);
            scene.retry();
        }
        let throttled = js_sys::Date::now() < downloads.resume.get();
        if !throttled {
            scene.fill(|source| fetch(&base, session, source, downloads.clone()));
        }
        // Share a short time slice across small copy/decode steps, with a
        // hard cap even on coarse clocks and only one GPU upload per frame.
        let start = js_sys::Date::now();
        for _ in 0..8 {
            let uploading = active
                .is_some_and(|id| matches!(scene.worker(id), Some(Some(Work::Upload { .. }))));
            match advance(&mut scene, &gpu, &mut active, &mut blocks) {
                Ok(changed) => redraw |= changed,
                Err(id) => {
                    scene.fail(id);
                    active = None;
                }
            }
            if uploading || active.is_none() || js_sys::Date::now() - start >= 3. {
                break;
            }
        }
        let progress = scene.progress();
        if *view.progress.peek() != progress {
            view.progress.set(progress);
            redraw = true;
        }
        let [loaded, wanted, failed, limited] = progress;
        loading = loaded + failed + limited < wanted;
        // Wait for the whole view. A frame around half of the map would jump.
        if visible
            && !loading
            && failed == 0
            && let Some(extent) = blocks
        {
            let shown = (view.dimension.peek().clone(), extent);
            if view.blocks.peek().as_ref() != Some(&shown) {
                view.blocks.set(Some(shown));
            }
        }
        let status = if !visible {
            "Terrain hidden"
        } else if throttled && loading {
            "Waiting for a request slot"
        } else if failed > 0 {
            "Some tiles are unavailable"
        } else if limited > 0 {
            "Geometry limit reached"
        } else if loaded < wanted {
            "Loading terrain"
        } else if wanted == 0 {
            "No terrain in view"
        } else {
            "Ready"
        };
        if !message.ends_with(status) {
            message = format!("{} · {status}", gpu.backend());
            view.status.set(message.clone());
        }
        let cursor = *view.pick.peek();
        if cursor.is_some() {
            view.pick.set(None);
        }
        if redraw || gpu.needs_redraw() || cursor.is_some() {
            let draw = if visible { scene.draw() } else { Vec::new() };
            if let Some(cursor) = cursor {
                let tiles = draw.iter().filter_map(|(g, _)| g.detail.as_deref());
                let hit = pick_with_atlas(
                    camera.ray(cursor, aspect),
                    tiles,
                    camera.clip,
                    scene.missing(),
                    gpu.atlas(),
                );
                view.block.set(hit.map(|h| h.block));
                view.notice.set(if hit.is_some() { String::new() } else {
                    "No detailed block here. Show terrain, zoom in or wait for detail, then try again.".into()
                });
            }
            let tiles = draw
                .iter()
                .map(|(g, mask)| (&g.mesh, *mask))
                .collect::<Vec<_>>();
            gpu.draw(
                gpu::View {
                    eye: camera.eye(),
                    matrix: camera.matrix(aspect),
                    clip: camera.clip.unwrap_or(f64::INFINITY) as f32,
                    fog: (camera.distance * 3.5).max(500.) as f32,
                    light,
                    night,
                },
                &tiles,
            )
            .map_err(|e| e.to_string())?;
        }
    }
}
