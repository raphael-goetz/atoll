//! Keep the inspector alive if GPU initialization, a tile or a render fails.
use std::collections::BTreeSet;

use atoll_mapview::{
    camera::{Camera, Mode},
    stream::fit,
};
use atoll_ui::{Choice, ControlSize, Select};

use super::*;

#[derive(Clone, Copy, PartialEq)]
pub(super) struct View {
    pub camera: Signal<Camera>,
    pub zoom: Signal<Option<camera::Zoom>>,
    pub dimension: Signal<String>,
    pub aspect: Signal<f64>,
    pub pick: Signal<Option<[f64; 2]>>,
    pub block: Signal<Option<[i32; 3]>>,
    pub notice: Signal<String>,
    pub status: Signal<String>,
    pub progress: Signal<[usize; 4]>,
    pub retry: Signal<bool>,
    pub terrain: Signal<bool>,
}

fn dimensions(page: &Page) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    if let Some(fields) = page
        .metadata
        .as_ref()
        .and_then(|v| v["dimensions"].as_object())
    {
        names.extend(fields.keys().cloned());
    }
    if let Some(report) = &page.report {
        names.extend(report.tiles.iter().map(|t| t.id.dimension.clone()));
    }
    names
}

fn fit_map(page: &Page, dimension: &str, aspect: f64) -> Camera {
    let tiles = page
        .report
        .iter()
        .flat_map(|data| &data.tiles)
        .filter(|s| s.id.dimension == dimension);
    Camera {
        mode: Mode::TopDown,
        ..fit(tiles, aspect)
    }
}

fn initial(page: &Page, dimension: &str) -> Camera {
    if let Some(spawns) = page.metadata.as_ref().and_then(|v| v["spawns"].as_object()) {
        for spawn in spawns.values() {
            if spawn["position"]["dimension"] == dimension
                && let Ok(target) = serde_json::from_value(spawn["position"]["xyz"].clone())
            {
                return Camera {
                    target,
                    distance: 40.,
                    ..Camera::default()
                };
            }
        }
    }
    fit_map(page, dimension, 1.)
}

#[component]
pub(super) fn Viewer(
    selection: Selection,
    page: Rc<Page>,
    link: Option<String>,
    writable: bool,
) -> Element {
    let session = use_context::<Session>();
    let nav = use_navigator();
    let names = use_memo(use_reactive((&page,), |(page,)| dimensions(&page)))();
    let (start, name, invalid) = use_hook(|| {
        let restored = link
            .as_ref()
            .and_then(|s| Camera::restore(s, &selection.revision))
            .filter(|(_, name)| names.contains(name));
        if let Some((camera, dimension)) = restored {
            return (camera, dimension, false);
        }
        let dim = names
            .get("minecraft:overworld")
            .or_else(|| names.first())
            .cloned()
            .unwrap_or_default();
        (initial(&page, &dim), dim, link.is_some())
    });
    let mut view = View {
        camera: use_signal(|| start),
        zoom: use_signal(|| None),
        dimension: use_signal(|| name),
        aspect: use_signal(|| 1.),
        pick: use_signal(|| None),
        block: use_signal(|| None),
        notice: use_signal(|| {
            if invalid {
                "This camera link is invalid for this revision.".into()
            } else {
                String::new()
            }
        }),
        status: use_signal(String::new),
        progress: use_signal(|| [0; 4]),
        retry: use_signal(|| false),
        terrain: use_signal(|| true),
    };
    let mut labels = use_signal(|| true);
    // Sharing the immutable document keeps camera updates independent of its size.
    let mut preview = use_signal(|| None::<Rc<Value>>);
    let dim = (view.dimension)();
    let restore = use_callback({
        let names = names.clone();
        move |(camera, dimension): (Camera, String)| {
            if names.contains(&dimension) {
                view.dimension.set(dimension);
                view.camera.set(camera);
                view.zoom.set(None);
                view.block.set(None);
                view.pick.set(None);
                view.notice.set(String::new());
            } else {
                view.notice.set("This dimension is unavailable.".into());
            }
        }
    });
    let fit_page = page.clone();
    let switch_page = page.clone();
    let on_fit = use_callback(move |_| {
        view.camera
            .set(fit_map(&fit_page, &(view.dimension)(), (view.aspect)()))
    });
    let [loaded, wanted, failed, limited] = (view.progress)();
    let current = (view.camera)();
    let save_target = selection.clone();
    let on_saved = move |revision| {
        let next = Selection {
            revision,
            ..save_target.clone()
        };
        let bookmark = (view.camera)().bookmark(&next.revision, &(view.dimension)());
        nav.push(next.route(session.network, Some(bookmark)));
    };
    rsx! {
        div { class:"map-workspace",
            div { class:"ui-stack map-scene",
                if let Some(report) = &page.report {
                    if report.tiles.iter().any(|t| t.id.dimension == dim) {
                        for data in [report.clone()] {
                            Canvas { key:"{data.report}/{dim}", selection:selection.clone(), report:data,
                                view, on_fit, on_restore:restore,
                                if labels() || view.block.read().is_some() {
                                    markers::Overlay { metadata:if labels() && page.metadata.is_some() { preview().or_else(||page.metadata.clone()).unwrap_or_default() } else { Rc::default() },
                                        selected:(view.block)(), camera:current, aspect:(view.aspect)(), dimension:dim.clone() }
                                }
                            }
                        }
                        div { class:"ui-row map-progress",
                            span { role:"status", "{(view.status)()}" }
                            span { "{loaded} / {wanted} tiles" }
                            if failed>0 {
                                span { "{failed} failed" }
                                Button { label:"Retry failed tiles", size:ControlSize::Small, on_press:move |_| view.retry.set(true) }
                            }
                            if limited>0 { span { "{limited} deferred at the geometry limit" } }
                        }
                    } else {
                        p { class:"map-placeholder", role:"status", "No saved terrain in this dimension. Generated worlds need saved chunks before they appear here." }
                    }
                } else {
                    p { class:"map-placeholder", "Render this revision to explore its terrain." }
                }
            }
            aside { class:"ui-stack map-inspector", aria_label:"Map inspector",
                h3 { "Layers" }
                Select { id:"map-dimension", label:"Dimension", value:dim.clone(),
                    options:names.iter().map(|name| Choice::new(name,name)).collect::<Vec<_>>(),
                    on_select:move |name:String| restore.call((initial(&switch_page,&name),name)) }
                div { class:"ui-row",
                    Button { label:"Terrain", size:ControlSize::Small, pressed:(view.terrain)(), on_press:move |_| {
                        view.terrain.toggle(); view.block.set(None); view.pick.set(None);
                    } }
                    Button { label:"Annotations", size:ControlSize::Small, pressed:labels(), on_press:move |_|labels.toggle() }
                }
                h3 { "Selected block" }
                div { role:"status", aria_atomic:"true",
                    if let Some([x,y,z]) = (view.block)() { code { "X {x} · Y {y} · Z {z}" } }
                    else { p { "No exact block selected" } }
                    if !view.notice.read().is_empty() { p { "{(view.notice)()}" } }
                }
                if let Some(metadata) = &page.metadata {
                    markers::Inspector { metadata:metadata.clone(), dimension:dim, picked:(view.block)(), writable,
                        can_save:allowed(session,"map.markers"), map:selection.map, branch:selection.branch, revision:selection.revision,
                        on_saved, on_preview:move |value|preview.set(Some(Rc::new(value))),
                        on_locate:move |(dimension,target)| {
                            let mut camera = (view.camera)();
                            camera.target = target;
                            camera.distance = 40.;
                            camera.clip = None;
                            restore.call((camera,dimension));
                        }
                    }
                }
            }
        }
    }
}

// Key this component by report and dimension. Dioxus drops the frame task,
// requests, signals and canvas together on navigation or a replacement render.
#[component]
fn Canvas(
    selection: Selection,
    report: Rc<Report>,
    view: View,
    on_fit: EventHandler<()>,
    on_restore: EventHandler<(Camera, String)>,
    children: Element,
) -> Element {
    #[cfg(target_arch = "wasm32")]
    let session = use_context::<Session>();
    let target = selection.clone();
    let ready = move |_| {
        #[cfg(target_arch = "wasm32")]
        {
            let (target, report, mut view) = (target.clone(), report.clone(), view);
            spawn(async move {
                view.status.set("Preparing graphics…".into());
                view.progress.set([0; 4]);
                if let Err(message) = browser::run(target, report, session, view).await {
                    view.status.set(message);
                }
            });
        }
        #[cfg(not(target_arch = "wasm32"))]
        let _ = (&target, &report);
    };
    rsx! {
        camera::Stage { selection, camera:view.camera, zoom:view.zoom, dimension:view.dimension, aspect:view.aspect,
            on_pick:move |point| view.pick.set(Some(point)), on_ready:ready, on_fit, on_restore,
            {children}
        }
    }
}
