//! Keep the inspector alive if GPU initialization, a tile or a render fails.
use std::collections::BTreeSet;

use atoll_mapview::{camera::Camera, stream::fit};
use atoll_ui::{
    ButtonVariant, Choice, ControlSize, Progress, ProgressVariant, Select, Status, StatusPill,
};

use super::*;

pub(super) const LOADING_TEXTURES: &str = "Loading block textures…";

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
    pub night: Signal<bool>,
    /// Keep a failed canvas out of the way until a retry or a new report.
    pub graphics_error: Signal<Option<(String, String)>>,
    /// The blocks that exist in the shown dimension, once they are loaded.
    pub blocks: Signal<Option<(String, Extent)>>,
}

#[component]
fn Lighting(mut night: Signal<bool>) -> Element {
    rsx! {
        Button {
            id:"map-lighting",
            label:if night() { "Show in daylight" } else { "Show at night" },
            icon:if night() { Glyph::Sun } else { Glyph::Moon },
            icon_only:true, variant:ButtonVariant::Quiet, size:ControlSize::Small,
            on_press:move |_| night.toggle(),
        }
    }
}

/// Lowest and highest corner in blocks.
pub(super) type Extent = [[f64; 3]; 2];

#[cfg(any(test, target_arch = "wasm32"))]
pub(super) fn union(a: Option<Extent>, b: Extent) -> Extent {
    a.map_or(b, |a| {
        [
            std::array::from_fn(|i| a[0][i].min(b[0][i])),
            std::array::from_fn(|i| a[1][i].max(b[1][i])),
        ]
    })
}

/// The room a loaded tile takes. A tile covers whole chunks, most of them
/// empty on a small map.
#[cfg(any(test, target_arch = "wasm32"))]
pub(super) fn tile_extent(tile: &atoll_mapview::tile::Tile) -> Option<Extent> {
    use atoll_mapview::tile::{OCCUPIED, SIDE, Tile};
    let origin = tile.origin();
    let place = |p: [f64; 3]| std::array::from_fn(|i| p[i] + origin[i]);
    match tile {
        Tile::Detail(detail) => detail
            .bounds
            .map(|corners| corners.map(|corner| place(corner.map(f64::from)))),
        Tile::Surface(surface) => {
            // The last row and column belong to the next tile.
            let cells = SIDE - 1;
            let step = tile.id().span() as f64 / cells as f64;
            let mut extent = None;
            for (z, x) in (0..cells).flat_map(|z| (0..cells).map(move |x| (z, x))) {
                let Some(sample) = surface.get(x, z).filter(|s| s.flags & OCCUPIED != 0) else {
                    continue;
                };
                let [x, z] = [x, z].map(|v| v as f64 * step);
                let y = f64::from(sample.height);
                let column = [place([x, y - 1., z]), place([x + step, y, z + step])];
                extent = Some(union(extent, column));
            }
            extent
        }
    }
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
            Self::Cut => "Cut",
            Self::Comments => "Comments",
        }
    }

    fn heading(self) -> &'static str {
        match self {
            Self::Cut => "Cut at a height",
            _ => self.label(),
        }
    }
}

pub(super) fn dimensions(page: &Page) -> BTreeSet<String> {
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

/// Frame the blocks that exist when they are known, never wider than the
/// bounds the map declares.
pub(super) fn fit_map(
    page: &Page,
    dimension: &str,
    aspect: f64,
    blocks: Option<&(String, Extent)>,
) -> Camera {
    let blocks = blocks
        .filter(|(name, _)| name == dimension)
        .map(|(_, extent)| *extent);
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
        let [min, max] = [min.map(f64::from), max.map(|v| f64::from(v) + 1.)];
        let inside = blocks
            .map(|[low, high]| {
                [
                    std::array::from_fn(|i| low[i].max(min[i])),
                    std::array::from_fn(|i| high[i].min(max[i])),
                ]
            })
            .filter(|[low, high]: &Extent| low.iter().zip(high).all(|(lo, hi)| lo < hi));
        let [min, max] = inside.unwrap_or([min, max]);
        return corner(min, max, aspect);
    }
    if let Some([min, max]) = blocks {
        return corner(min, max, aspect);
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
    // Seen at an angle, the middle of the box is not the middle of the
    // picture, so move the picture to the middle and look again.
    for round in 0..4 {
        let mut near = 0.25;
        let mut far = 2. * span.iter().sum::<f64>() / aspect.clamp(0.001, 1.);
        for _ in 0..24 {
            camera.distance = (near + far) * 0.5;
            let fits = frame(&camera, min, max, aspect).is_some_and(|[low, high]| {
                low[0] >= 0.04 && high[0] <= 0.96 && low[1] >= 0.08 && high[1] <= 0.96
            });
            if fits {
                far = camera.distance;
            } else {
                near = camera.distance;
            }
        }
        camera.distance = far;
        if round < 3
            && let Some([low, high]) = frame(&camera, min, max, aspect)
        {
            // The viewer sees 60 degrees from top to bottom. This is the
            // height of the picture at the depth of the target.
            let height = 2. * far * 30_f64.to_radians().tan();
            camera.pan(
                ((low[0] + high[0]) * 0.5 - 0.5) * height * aspect,
                (0.52 - (low[1] + high[1]) * 0.5) * height,
            );
        }
    }
    camera
}

/// The part of the picture that a box takes, if all of it is in view.
fn frame(camera: &Camera, min: [f64; 3], max: [f64; 3], aspect: f64) -> Option<[[f64; 2]; 2]> {
    (0..8).try_fold([[f64::MAX; 2], [f64::MIN; 2]], |[low, high], mask| {
        let corner = std::array::from_fn(|i| if mask & (1 << i) == 0 { min[i] } else { max[i] });
        let point = camera.project(corner, aspect)?;
        Some([
            std::array::from_fn(|i| low[i].min(point[i])),
            std::array::from_fn(|i| high[i].max(point[i])),
        ])
    })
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
        (fit_map(&page, &dim, 1., None), dim, link.is_some())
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
        night: use_signal(|| false),
        graphics_error: use_signal(|| None),
        blocks: use_signal(|| None),
    };
    // Markers of the open group and the selected one. All at once would hide
    // the map behind circles.
    let mut shown = use_signal(|| Rc::new(BTreeSet::<String>::new()));
    let changes = use_signal(|| Rc::new(Vec::<comparison::Mark>::new()));
    let mut tool = use_signal(|| None::<Tool>);
    let mut opened_markers = use_signal(|| false);
    let marker_pending = use_signal(|| false);
    // Refine the initial framing once the canvas has dimensions, the first
    // render arrives or the blocks are known. Never replace a bookmark or a
    // user's movement.
    let mut fitted = use_signal(|| (link.is_none() || invalid).then_some(start));
    use_effect(use_reactive((&page,), move |(page,)| {
        let aspect = (view.aspect)();
        let blocks = (view.blocks)();
        let Some(previous) = *fitted.peek() else {
            return;
        };
        if *view.camera.peek() != previous {
            fitted.set(None);
        } else {
            let next = fit_map(&page, &view.dimension.peek(), aspect, blocks.as_ref());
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
        view.camera.set(fit_map(
            &fit_page,
            &(view.dimension)(),
            (view.aspect)(),
            (view.blocks)().as_ref(),
        ));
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
    let show_markers = active == Some(Tool::Markers);
    let show_comparison = active == Some(Tool::Compare) && !changes.read().is_empty();
    let error = (view.graphics_error)()
        .filter(|(id, _)| page.report.as_ref().is_some_and(|r| r.report == *id));
    let failed_graphics = error.is_some();
    let loading_textures =
        has_terrain && !failed_graphics && view.status.read().as_str() == LOADING_TEXTURES;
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
                    icon:choice.icon(),
                    variant:ButtonVariant::Quiet, pressed:active==Some(choice),
                    controls:"map-inspector",
                    on_press:move |_| {
                        if choice == Tool::Comments { opened_comments.set(true); }
                        if choice == Tool::Markers { opened_markers.set(true); }
                        tool.set((active != Some(choice)).then_some(choice));
                    } }
            }
            if has_terrain && !failed_graphics {
                Button { id:"map-fit", label:"Fit", icon:Glyph::FullScreen, variant:ButtonVariant::Quiet,
                    size:ControlSize::Small, on_press:move |_| on_fit.call(()) }
                if page.report.as_ref().is_some_and(|r| r.atlas.is_some()) {
                    Lighting { night:view.night }
                }
            }
        }
                if loading_textures || current.clip.is_some() || view.block.read().is_some() {
                    div { class:"map-readout ui-row",
                        if loading_textures {
                            span { class:"ui-caption", role:"status", {LOADING_TEXTURES} }
                        }
                        if let Some(y) = current.clip {
                            span { class:"ui-caption", "Clipped above Y {y}" }
                        }
                        if let Some([x,y,z]) = (view.block)() {
                            code { role:"status", "X {x}  Y {y}  Z {z}" }
                        }
                    }
                }
                if let Some(report) = &page.report {
                    if let Some((_, message)) = error {
                        FlatPreview { selection:selection.clone(), error:message,
                            on_retry:move |_| view.graphics_error.set(None) }
                    } else if has_terrain || (report.atlas.is_some() && !report.tiles.is_empty()) {
                        // Visiting an empty dimension must not discard the shared atlas.
                        div { hidden:!has_terrain,
                            for data in [report.clone()] {
                                Canvas { key:"{data.report}", selection:selection.clone(), report:data,
                                    view, on_fit, on_refresh,
                                    if show_markers || view.block.read().is_some() || show_comparison {
                                        markers::Overlay { changes:if show_comparison {changes()} else {Rc::default()},
                                            metadata:if show_markers { preview().or_else(||page.metadata.clone()).unwrap_or_default() } else { Rc::default() },
                                            shown:shown(), selected:(view.block)(), camera:current, aspect:(view.aspect)(), dimension:dim.clone() }
                                    }
                                }
                            }
                        }
                        if has_terrain && (failed>0 || limited>0 || (wanted>0 && loaded<wanted)) {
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
                    }
                    if !has_terrain && !failed_graphics {
                        div { class:"map-placeholder", role:"status",
                            p { "Build and save some terrain in this dimension to see it here." }
                        }
                    }
                } else {
                    div { class:"map-placeholder",
                        render::Status { selection:selection.clone(), report:None, picture:page.picture,
                            writable:page.picture.can_make() && allowed(session, "map.render"), on_refresh }
                    }
                }
            }
            // Keep the editors mounted while switching tools, including
            // unsaved coordinates, comparison pages and comment drafts.
            aside { id:"map-inspector", class:"map-inspector", hidden:active.is_none(), aria_label:"Map inspector",
                if let Some(open) = active {
                    div { class:"ui-row map-inspector-head",
                        h2 { "{open.heading()}" }
                        Button { label:"Close panel", icon:Glyph::Close, icon_only:true, variant:ButtonVariant::Quiet,
                            on_press:move |_| tool.set(None) }
                    }
                }
                div { hidden:active!=Some(Tool::Move), class:"ui-stack",
                    if names.len()>1 {
                        Select { id:"map-dimension", label:"Dimension", value:dim.clone(),
                            options:names.iter().map(|name| Choice::new(name,name)).collect::<Vec<_>>(),
                            on_select:move |name:String| {
                                let camera = fit_map(&switch_page,&name,(view.aspect)(),(view.blocks)().as_ref());
                                fitted.set(Some(camera));
                                restore.call((camera,name));
                            } }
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
                        camera::Clip { camera:view.camera }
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
                        markers::Inspector { metadata:metadata.clone(), dimension:dim, picked:(view.block)(), writable,
                            pending:marker_pending,
                            selection:selection.clone(), on_open_revision, on_preview:move |value|preview.set(Some(Rc::new(value))),
                            on_show:move |ids| shown.set(Rc::new(ids)),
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
        // The inspector can be hidden while its edits are still on the page.
        crate::kraken::LeavePrompt {
            pending:marker_pending(), can_save:false, action:"", on_save:|()| {}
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
            p { role:"status", "The 3D view couldn’t load, so here’s the map from above." }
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
    fn lighting_starts_in_daylight_and_switches_both_ways() {
        let mut dom = VirtualDom::new(|| {
            let night = use_signal(|| false);
            rsx! { Lighting { night } }
        });
        dom.rebuild_in_place();
        assert!(dioxus::ssr::render(&dom).contains("aria-label=\"Show at night\""));
        crate::route_tests::interact(&mut dom, "map-lighting", None);
        assert!(dioxus::ssr::render(&dom).contains("aria-label=\"Show in daylight\""));
        crate::route_tests::interact(&mut dom, "map-lighting", None);
        assert!(dioxus::ssr::render(&dom).contains("aria-label=\"Show at night\""));
    }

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
    fn a_small_map_is_framed_by_its_blocks_and_not_by_its_chunks() {
        use atoll_mapview::tile::{Detail, OCCUPIED, SIDE, Sample, Surface, Tile};
        let empty = Sample {
            rgba: [0; 4],
            height: 0.,
            light: 0,
            flags: 0,
        };
        let mut samples = vec![empty; SIDE * SIDE];
        for (x, z, height) in [(4, 6, 70.), (30, 9, 80.), (SIDE - 1, SIDE - 1, 200.)] {
            samples[z * SIDE + x] = Sample {
                height,
                flags: OCCUPIED,
                ..empty
            };
        }
        let surface = |samples| {
            Tile::Surface(Surface {
                grid: [-1, 0],
                level: 1,
                samples,
            })
        };
        let blocks = tile_extent(&surface(samples)).unwrap();
        assert_eq!(blocks, [[-252., 69., 6.], [-225., 80., 10.]]);
        assert_eq!(tile_extent(&surface(vec![empty; SIDE * SIDE])), None);
        let detail = Tile::Detail(Detail {
            grid: [-8, 0],
            bounds: Some([[4., 60., 6.], [8., 71., 9.]]),
            ..Detail::default()
        });
        let all = union(Some(blocks), tile_extent(&detail).unwrap());
        assert_eq!(all, [[-252., 60., 6.], [-225., 80., 10.]]);

        let page = |bounds: Value| Page {
            record: Record {
                id: "sky".into(),
                name: "Sky Steps".into(),
                category: None,
                archived: false,
                branches: BTreeMap::new(),
            },
            metadata: Some(Rc::new(
                serde_json::json!({"dimensions": {"minecraft:overworld": {"bounds": bounds}}}),
            )),
            report: None,
            picture: Picture::Manual(false),
        };
        let chunks = page(serde_json::json!({"min": [-512, 0, -256], "max": [255, 255, 255]}));
        let dim = "minecraft:overworld";
        let blocks = (dim.to_owned(), all);
        for aspect in [0.6, 1.78] {
            let before = fit_map(&chunks, dim, aspect, None);
            let view = fit_map(&chunks, dim, aspect, Some(&blocks));
            assert!(view.distance * 8. < before.distance);
            // The blocks reach across most of the narrower axis.
            let [low, high] = frame(&view, all[0], all[1], aspect).unwrap();
            let reach = [high[0] - low[0], high[1] - low[1]];
            assert!(reach[0].max(reach[1]) > 0.8, "{reach:?}");
            // Another dimension keeps its own frame.
            let other = ("minecraft:the_end".to_owned(), all);
            assert_eq!(fit_map(&chunks, dim, aspect, Some(&other)), before);
        }
        // Loose blocks outside the declared bounds do not widen the view.
        let tight = page(serde_json::json!({"min": [-252, 60, 6], "max": [-226, 79, 9]}));
        let wide = (dim.to_owned(), [[-900., 0., -900.], [900., 300., 900.]]);
        assert_eq!(
            fit_map(&tight, dim, 1., Some(&wide)),
            fit_map(&tight, dim, 1., None)
        );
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

// Key this component by report. Dioxus drops the frame task,
// requests, signals and canvas together on navigation or a replacement render.
#[component]
pub(super) fn Canvas(
    selection: Selection,
    report: Rc<Report>,
    view: View,
    on_fit: EventHandler<()>,
    on_refresh: Option<EventHandler<()>>,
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
                let id = report.report.clone();
                if let Err(message) = browser::run(target, report, session, view, on_refresh).await
                {
                    view.block.set(None);
                    view.pick.set(None);
                    view.zoom.set(None);
                    view.graphics_error.set(Some((id, message)));
                }
            });
        }
        #[cfg(not(target_arch = "wasm32"))]
        let _ = (&target, &report, on_refresh);
    };
    rsx! {
        camera::Canvas { camera:view.camera, zoom:view.zoom, aspect:view.aspect,
            on_pick:move |point| view.pick.set(Some(point)), on_ready:ready, on_fit,
            {children}
        }
    }
}
