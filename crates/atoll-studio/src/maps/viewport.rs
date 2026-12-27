//! Keep the inspector alive if GPU initialization, a tile or a render fails.
use std::collections::BTreeSet;

use atoll_mapview::{camera::Camera, stream::fit};
use atoll_ui::{
    ButtonVariant, Choice, ControlSize, Progress, ProgressVariant, Select, Status, StatusPill,
};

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
    pub graphics_error: Signal<Option<String>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tool {
    Move,
    Markers,
    Compare,
    Cut,
    Comments,
}

impl Tool {
    fn icon(self) -> Glyph {
        match self {
            Self::Move => Glyph::ArrowRight,
            Self::Markers => Glyph::Circle,
            Self::Compare => Glyph::Copy,
            Self::Cut => Glyph::ArrowDown,
            Self::Comments => Glyph::Chat,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Move => "Move",
            Self::Markers => "Markers",
            Self::Compare => "Compare",
            Self::Cut => "Cut at a height",
            Self::Comments => "Comments",
        }
    }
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
    if let Some(bounds) = page
        .metadata
        .as_ref()
        .and_then(|v| v["dimensions"][dimension].get("bounds"))
        && let (Ok(min), Ok(max)) = (
            serde_json::from_value::<[i32; 3]>(bounds["min"].clone()),
            serde_json::from_value::<[i32; 3]>(bounds["max"].clone()),
        )
        && min.iter().zip(max).all(|(&lo, hi)| lo <= hi)
    {
        return corner(min.map(f64::from), max.map(|v| f64::from(v) + 1.), aspect);
    }
    let tiles = page
        .report
        .iter()
        .flat_map(|data| &data.tiles)
        .filter(|s| s.id.dimension == dimension);
    // A historical version may have no metadata. Keep the saved horizontal
    // extent from the renderer, with extra room for a diagonal view.
    let mut camera = fit(tiles, aspect);
    camera.yaw = 35.;
    camera.pitch = 32.;
    camera.distance *= 1.15;
    camera
}

fn corner(min: [f64; 3], max: [f64; 3], aspect: f64) -> Camera {
    let span = std::array::from_fn::<_, 3, _>(|i| max[i] - min[i]);
    let mut camera = Camera {
        target: [
            min[0] + span[0] * 0.5,
            min[1] + span[1] * 0.3,
            min[2] + span[2] * 0.5,
        ],
        yaw: 35.,
        pitch: 32.,
        ..Camera::default()
    };
    // Use the viewer's own perspective projection. The nearest corner,
    // a tall roof or the narrow axis of a phone may determine the distance.
    let mut near = 0.25;
    let mut far = 2. * span.iter().sum::<f64>() / aspect.clamp(0.001, 1.);
    for _ in 0..24 {
        camera.distance = (near + far) * 0.5;
        let fits = (0..8).all(|mask| {
            let point = std::array::from_fn(|i| if mask & (1 << i) == 0 { min[i] } else { max[i] });
            camera
                .project(point, aspect)
                .is_some_and(|[x, y]| (0.04..=0.96).contains(&x) && (0.08..=0.96).contains(&y))
        });
        if fits {
            far = camera.distance;
        } else {
            near = camera.distance;
        }
    }
    camera.distance = far;
    camera
}

#[component]
pub(super) fn Viewer(
    selection: Selection,
    page: Rc<Page>,
    link: Option<String>,
    writable: bool,
    on_refresh: EventHandler<()>,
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
        (fit_map(&page, &dim, 1.), dim, link.is_some())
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
        graphics_error: use_signal(|| None),
    };
    let mut labels = use_signal(|| true);
    let changes = use_signal(|| Rc::new(Vec::<comparison::Mark>::new()));
    let mut tool = use_signal(|| None::<Tool>);
    let mut opened_markers = use_signal(|| false);
    // Refine the initial framing once the canvas has dimensions or the
    // first render arrives. Never replace a bookmark or a user's movement.
    let mut fitted = use_signal(|| (link.is_none() || invalid).then_some(start));
    use_effect(use_reactive((&page,), move |(page,)| {
        let aspect = (view.aspect)();
        let Some(previous) = *fitted.peek() else {
            return;
        };
        if *view.camera.peek() != previous {
            fitted.set(None);
        } else {
            let next = fit_map(&page, &view.dimension.peek(), aspect);
            if previous != next {
                view.camera.set(next);
                fitted.set(Some(next));
            }
        }
    }));
    let mut opened_comments = use_signal(|| false);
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
    let locate = use_callback(move |(dimension, position): (String, [i32; 3])| {
        let mut camera = (view.camera)();
        camera.target = position.map(|c| f64::from(c) + 0.5);
        camera.distance = 24.;
        camera.clip = None;
        restore.call((camera, dimension));
    });
    let fit_page = page.clone();
    let switch_page = page.clone();
    let on_fit = use_callback(move |_| {
        view.camera
            .set(fit_map(&fit_page, &(view.dimension)(), (view.aspect)()))
    });
    let [loaded, wanted, failed, limited] = (view.progress)();
    let has_terrain = page
        .report
        .as_ref()
        .is_some_and(|report| report.tiles.iter().any(|tile| tile.id.dimension == dim));
    let current = (view.camera)();
    let compare = allowed(session, "map.compare");
    let comments = allowed(session, "map.comments");
    let tools = [
        Some(Tool::Move),
        page.metadata.is_some().then_some(Tool::Markers),
        compare.then_some(Tool::Compare),
        has_terrain.then_some(Tool::Cut),
        comments.then_some(Tool::Comments),
    ];
    let active = tool().filter(|choice| tools.contains(&Some(*choice)));
    let show_markers = active == Some(Tool::Markers) && labels();
    let show_comparison = active == Some(Tool::Compare) && !changes.read().is_empty();
    let failed_graphics = view.graphics_error.read().is_some();
    let save_target = selection.clone();
    let on_open_revision = move |revision| {
        let next = Selection {
            revision,
            ..save_target.clone()
        };
        let bookmark = (view.camera)().bookmark(&next.revision, &(view.dimension)());
        nav.push(next.route(session.network, Some(bookmark)));
    };
    rsx! {
        if !view.notice.read().is_empty() { p { role:"status", "{(view.notice)()}" } }
        div { class:"map-workspace", "data-panel":active.is_some().to_string(),
            section { class:"map-scene", aria_label:"Terrain preview",
              div { class: "map-tools ui-row", role:"group", aria_label:"Map tools",
            for choice in tools.into_iter().flatten() {
                Button { key:"{choice.label()}", label:choice.label(), size:ControlSize::Small,
                    id:format!("map-tool-{}",choice.label().split_whitespace().next().unwrap_or_default().to_lowercase()),
                    icon:choice.icon(), icon_only:true,
                    variant:ButtonVariant::Quiet, pressed:active==Some(choice),
                    controls:"map-inspector",
                    on_press:move |_| {
                        if choice == Tool::Comments { opened_comments.set(true); }
                        if choice == Tool::Markers { opened_markers.set(true); }
                        tool.set((active != Some(choice)).then_some(choice));
                    } }
            }
            if has_terrain && !failed_graphics {
                Button { id:"map-fit", label:"Fit map", icon:Glyph::FullScreen, icon_only:true, variant:ButtonVariant::Quiet,
                    size:ControlSize::Small, on_press:move |_| on_fit.call(()) }
            }
            if let Some(y) = current.clip {
                span { class:"ui-caption", "Clipped above Y {y}" }
            }
            if let Some([x,y,z]) = (view.block)() {
                code { role:"status", "X {x}  Y {y}  Z {z}" }
            }
        }
                if let Some(report) = &page.report {
                    if failed_graphics {
                        FlatPreview { selection:selection.clone(), error:(view.graphics_error)().unwrap_or_default(),
                            on_retry:move |_| view.graphics_error.set(None) }
                    } else if has_terrain {
                        for data in [report.clone()] {
                            Canvas { key:"{data.report}/{dim}", selection:selection.clone(), report:data,
                                view, on_fit,
                                if show_markers || view.block.read().is_some() || show_comparison {
                                    markers::Overlay { changes:if show_comparison {changes()} else {Rc::default()},
                                        metadata:if show_markers { preview().or_else(||page.metadata.clone()).unwrap_or_default() } else { Rc::default() },
                                        selected:(view.block)(), camera:current, aspect:(view.aspect)(), dimension:dim.clone() }
                                }
                            }
                        }
                        if failed>0 || limited>0 || (wanted>0 && loaded<wanted) {
                            div { class:"ui-row map-progress",
                                if failed>0 {
                                    StatusPill { status:Status::Failed, label:"{format_number(failed)} tiles unavailable" }
                                    Button { label:"Retry failed tiles", icon:Glyph::Retry, size:ControlSize::Small, on_press:move |_| view.retry.set(true) }
                                }
                                if limited>0 { span { "{format_number(limited)} tiles are waiting for space." } }
                                if wanted>0 && loaded<wanted {
                                    Progress { label:"Tiles loaded", value:loaded as f64, max:wanted as f64,
                                        variant:ProgressVariant::Pixel }
                                }
                            }
                        }
                    } else {
                        div { class:"map-placeholder", role:"status",
                            p { "Build and save some terrain in this dimension to see it here." }
                        }
                    }
                } else {
                    div { class:"map-placeholder",
                        render::Status { selection:selection.clone(), report:None, picture:page.picture,
                            writable:!page.record.archived && allowed(session, "map.render"), on_refresh }
                    }
                }
            }
            // Keep the editors mounted while switching tools, including
            // unsaved coordinates, comparison pages and comment drafts.
            aside { id:"map-inspector", class:"map-inspector", hidden:active.is_none(), aria_label:"Map inspector",
                if let Some(open) = active {
                    div { class:"ui-row map-inspector-head",
                        h2 { "{open.label()}" }
                        Button { label:"Close panel", icon:Glyph::Close, icon_only:true, variant:ButtonVariant::Quiet,
                            on_press:move |_| tool.set(None) }
                    }
                }
                div { hidden:active!=Some(Tool::Move), class:"ui-stack",
                    if names.len()>1 {
                        Select { id:"map-dimension", label:"Dimension", value:dim.clone(),
                            options:names.iter().map(|name| Choice::new(name,name)).collect::<Vec<_>>(),
                            on_select:move |name:String| restore.call((fit_map(&switch_page,&name,(view.aspect)()),name)) }
                    }
                    if !failed_graphics {
                        div { class:"ui-row",
                            Toggle { label:"Terrain", size:ControlSize::Small, pressed:(view.terrain)(), on_toggle:move |v| {
                                view.terrain.set(v); view.block.set(None); view.pick.set(None);
                            } }
                        }
                    }
                    camera::Movement { selection:selection.clone(), camera:view.camera,
                        aspect:view.aspect, dimension:view.dimension,
                        on_pick:move |point| view.pick.set(Some(point)), on_restore:restore }
                }
                if has_terrain {
                    div { hidden:active!=Some(Tool::Cut),
                        camera::Clip { key:"{current.clip:?}", camera:view.camera }
                    }
                }
                if compare {
                    div { hidden:active!=Some(Tool::Compare),
                        comparison::ComparePanel {selection:selection.clone(),branches:page.record.branches.clone(),marks:changes,on_locate:locate}
                    }
                }
                if comments && opened_comments() {
                    div { hidden:active!=Some(Tool::Comments),
                        discussion::Threads {selection:selection.clone(),dimension:dim.clone(),picked:(view.block)(),on_locate:locate}
                    }
                }
                if let Some(metadata) = page.metadata.as_ref().filter(|_|opened_markers()) {
                    div { hidden:active!=Some(Tool::Markers),
                        Toggle { label:"Annotations", size:ControlSize::Small, pressed:labels(), on_toggle:move |v|labels.set(v) }
                        markers::Inspector { metadata:metadata.clone(), dimension:dim, picked:(view.block)(), writable,
                            selection:selection.clone(), on_open_revision, on_preview:move |value|preview.set(Some(Rc::new(value))),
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
        atoll_ui::page::Details { label:"Technical details",
            atoll_ui::page::CopyField { label:"Map", value:selection.map.clone(), compact:false }
            atoll_ui::page::CopyField { label:"Revision", value:selection.revision.clone(), compact:false }
            if let Some(report) = &page.report {
                p { "{format_number(report.tiles.len())} tiles" }
            }
            if has_terrain && !failed_graphics {
                p { "{(view.status)()} · {format_number(loaded)} of {format_number(wanted)} tiles" }
            }
        }
    }
}

#[component]
fn FlatPreview(selection: Selection, error: String, on_retry: EventHandler<()>) -> Element {
    rsx! {
        div { class:"map-flat ui-stack",
            p { role:"status", "This browser couldn’t draw the 3D view, so here’s the map from above." }
            Thumbnail { map:selection.map, revision:selection.revision, isometric:false }
            div { class:"ui-row",
                Button { label:"Try 3D again", on_press:on_retry }
                atoll_ui::page::Details { label:"Graphics error", error:true, p { "{error}" } }
            }
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    #[test]
    fn first_view_fits_all_corners_on_desktop_and_phone() {
        let min = [-40., 59., -40.];
        let max = [40., 100., 40.];
        for aspect in [0.48, 1., 1.78, 3.] {
            let view = corner(min, max, aspect);
            assert_eq!(view.mode, atoll_mapview::camera::Mode::Orbit);
            assert!(view.yaw > 0. && view.yaw < 90.);
            assert!(view.pitch > 0. && view.pitch < 45.);
            for x in [min[0], max[0]] {
                for y in [min[1], max[1]] {
                    for z in [min[2], max[2]] {
                        assert!(view.project([x, y, z], aspect).is_some());
                    }
                }
            }
        }
    }

    #[test]
    fn graphics_failure_offers_the_matching_overhead_preview_and_a_retry() {
        let mut dom = VirtualDom::new(|| {
            rsx! {
                FlatPreview { selection:Selection { map:"test-map".into(), branch:"main".into(), revision:"test".into() },
                    error:"No adapter", on_retry: |_| {} }
            }
        });
        dom.rebuild_in_place();
        let html = dioxus::ssr::render(&dom);
        for text in [
            "from above",
            "map-thumb-test-map",
            "Overhead preview",
            "Try 3D again",
        ] {
            assert!(html.contains(text), "{text}");
        }
        assert!(!html.contains("map-canvas"));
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
                    view.block.set(None);
                    view.pick.set(None);
                    view.zoom.set(None);
                    view.graphics_error.set(Some(message));
                }
            });
        }
        #[cfg(not(target_arch = "wasm32"))]
        let _ = (&target, &report);
    };
    rsx! {
        camera::Canvas { camera:view.camera, zoom:view.zoom, aspect:view.aspect,
            on_pick:move |point| view.pick.set(Some(point)), on_ready:ready, on_fit,
            {children}
        }
    }
}
