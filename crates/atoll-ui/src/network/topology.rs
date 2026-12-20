//! An SVG routing diagram with native button nodes and an equivalent table.

use super::{
    InstanceRole, SampleRegion, count,
    layout::{HEIGHT, Layout, Route, WIDTH},
};
use crate::{
    Alert, AlertTone, Button, ButtonVariant, ControlSize, EmptyKind, EmptyState, Glyph, Icon,
    Status, StatusPill, Tag, TagSize, Toolbar, ToolbarAction, ToolbarPriority::*, focus_id,
};
use dioxus::{html::input_data::MouseButton, prelude::*};
use std::collections::BTreeMap;
use std::rc::Rc;

/// A unique instance in a routing snapshot. The ID is independent of its display label.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TopologyNode {
    /// Stable identity referenced by player flows and selection.
    pub id: String,
    /// Operator-facing name.
    pub label: String,
    /// Workload category and minimum layer.
    pub role: InstanceRole,
    /// Last confirmed health.
    pub status: Status,
}

/// One directed route measured over the same period as all other routes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlayerFlow {
    /// Source node ID.
    pub from: String,
    /// Destination node ID.
    pub to: String,
    /// Observed transfers. Zero indicates an idle route.
    pub players: u64,
}

/// A top-down network snapshot. Give the graph a document-unique `id`.
/// Up and Down follow routes, Left and Right visit nodes in reading order.
/// Selecting a node in either view emits the same stable ID. A narrow
/// container shows a stacked list of the same routes. Pass a reason to block selection without
/// blocking inspection. The owner decides when to replace the snapshot.
/// For an inventory without transfer telemetry, pass `instances_only` with
/// empty `flows`. This omits destination claims and transfer-specific controls.
/// Pass `selected_id` to control selection alongside an external inspector.
#[component]
pub fn TopologyGraph(
    id: String,
    title: String,
    period: String,
    nodes: Vec<TopologyNode>,
    flows: Vec<PlayerFlow>,
    initial_selected: Option<String>,
    selected_id: Option<String>,
    #[props(default)] on_select: EventHandler<String>,
    #[props(default = true)] show_data: bool,
    disabled_reason: Option<String>,
    #[props(default)] instances_only: bool,
) -> Element {
    let instances_only = instances_only && flows.is_empty();
    let mut local = use_signal(|| initial_selected);
    let controlled = selected_id.is_some();
    let selected = selected_id.or_else(|| local.read().clone());
    let disabled = disabled_reason.is_some();
    let choose = use_callback(move |key: String| {
        if !disabled {
            if !controlled {
                local.set(Some(key.clone()));
            }
            on_select.call(key);
        }
    });
    if nodes.is_empty() && flows.is_empty() {
        return rsx! {
            EmptyState { title: "No instances", kind: EmptyKind::FirstUse, compact: true,
                guidance: if instances_only { "Start an instance to see it here." } else { "Start an instance to see its routes." } }
        };
    }
    let layout = Layout::build(&nodes, &flows);
    let mut targets = BTreeMap::new();
    for node in &nodes {
        targets.insert(&node.id, &node.label);
    }
    let mut routes = BTreeMap::<_, Vec<_>>::new();
    for flow in &flows {
        routes.entry(&flow.from).or_default().push(flow);
    }
    let expanded = show_data || layout.is_err();
    let caption = if instances_only {
        period
    } else {
        format!("Player transfers · {period}")
    };
    let mut headers = vec!["Instance", "Role", "Health"];
    if !instances_only {
        headers.extend(["Destination", "Players"]);
    }
    let select_node = |node: &TopologyNode| {
        let key = node.id.clone();
        rsx! {
            Button { label: node.label.clone(), size: ControlSize::Small,
                variant: ButtonVariant::Link, pressed: selected.as_ref() == Some(&node.id),
                disabled, described_by: disabled.then(|| format!("{id}-reason")),
                on_press: move |_| choose.call(key.clone())
            }
        }
    };
    let route_summary = |flow: &PlayerFlow| {
        let name = targets
            .get(&flow.to)
            .map_or("Unknown instance", |name| name.as_str());
        rsx! {
            div { class: "ui-topology-transfer",
                span { "To {name}" }
                span { code { {count(flow.players)} } " players" }
            }
        }
    };
    rsx! {
        section { class: "ui-chart ui-topology", id: "{id}",
            div { class: "ui-chart-head",
                h3 { class: "ui-data-heading", "{title}" }
                span { class: "ui-data-caption", "{caption}" }
            }
            if let Some(reason) = disabled_reason {
                p { id: "{id}-reason", "{reason}" }
            }
            match layout {
                Ok(layout) => rsx! {
                    Diagram { id: id.clone(), title: title.clone(), layout: Rc::new(layout),
                        selected: selected.clone(), disabled, choose, instances_only }
                },
                Err(problem) => rsx! {
                    Alert { tone: AlertTone::Danger, title: "Cannot draw this network", body: problem.message() }
                },
            }
            SampleRegion {
                caption: "{title} · {caption}", show_data: expanded,
                headers: headers.into_iter().map(String::from).collect(),
                for node in &nodes {
                    for (index, route) in routes.get(&node.id).map_or_else(|| vec![None], |edges| edges.iter().copied().map(Some).collect()).into_iter().enumerate() {
                        tr {
                            th { scope: "row",
                                if index == 0 {
                                    {select_node(node)}
                                } else {
                                    "{node.label}"
                                }
                            }
                            td { Tag { label: node.role.label(), tone: node.role.tone(), size: TagSize::Small } }
                            td { StatusPill { status: node.status } }
                            if let Some(flow) = route {
                                td { {targets.get(&flow.to).map_or("Unknown instance", |name| name.as_str())} }
                                td { "data-numeric": "true", {count(flow.players)} }
                            } else if !instances_only {
                                td { "No outgoing route" }
                                td { "Not applicable" }
                            }
                        }
                    }
                }
                for flow in flows.iter().filter(|flow| !targets.contains_key(&flow.from)) {
                    tr {
                        th { scope: "row", "Unknown source" }
                        td { "Unknown" }
                        td { "Unknown" }
                        td { {targets.get(&flow.to).map_or("Unknown instance", |name| name.as_str())} }
                        td { "data-numeric": "true", {count(flow.players)} }
                    }
                }
            }
            ul { class: "ui-topology-list", role: "list", aria_label: "{title} · {caption}",
                for node in &nodes {
                    li {
                        {select_node(node)}
                        div { class: "ui-row",
                            Tag { label: node.role.label(), tone: node.role.tone(), size: TagSize::Small }
                            StatusPill { status: node.status }
                        }
                        if let Some(edges) = routes.get(&node.id) {
                            for edge in edges { {route_summary(edge)} }
                        } else if !instances_only {
                            span { "No outgoing route" }
                        }
                    }
                }
                for flow in flows.iter().filter(|flow| !targets.contains_key(&flow.from)) {
                    li { "Unknown source" {route_summary(flow)} }
                }
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Camera {
    zoom: i32,
    x: f64,
    y: f64,
}

const RESET: Camera = Camera {
    zoom: 100,
    x: 0.0,
    y: 0.0,
};
const MIN_ZOOM: i32 = 75;
const MAX_ZOOM: i32 = 200;

#[derive(Clone, Copy)]
struct Frame {
    scale: f64,
    width: f64,
    height: f64,
    max_x: f64,
    max_y: f64,
}

impl Frame {
    fn new(world: (f64, f64), view: (f64, f64), zoom: i32) -> Self {
        // Fit ordinary networks. Keep wide ones readable and let operators
        // pan the excess instead of reducing every node to a few pixels.
        let fit = (view.0 / world.0).min(view.1 / world.1).clamp(0.82, 1.0);
        let scale = fit * f64::from(zoom) / 100.0;
        let width = view.0 / scale;
        let height = view.1 / scale;
        Self {
            scale,
            width,
            height,
            max_x: (world.0 - width) / 2.0,
            max_y: (world.1 - height) / 2.0,
        }
    }

    fn bounded(self, camera: Camera) -> Camera {
        let x = self.max_x.max(0.0);
        let y = self.max_y.max(0.0);
        Camera {
            x: camera.x.clamp(-x, x),
            y: camera.y.clamp(-y, y),
            ..camera
        }
    }

    fn view_box(self, camera: Camera) -> String {
        let camera = self.bounded(camera);
        format!(
            "{} {} {} {}",
            self.max_x + camera.x,
            self.max_y + camera.y,
            self.width,
            self.height
        )
    }

    fn reveal(self, camera: Camera, x: usize, y: usize) -> Camera {
        let mut next = self.bounded(camera);
        let left = self.max_x + next.x;
        let top = self.max_y + next.y;
        let margin = 8.0;
        if (x as f64) < left + margin || (x + WIDTH) as f64 > left + self.width - margin {
            next.x = (x + WIDTH / 2) as f64 - self.width / 2.0 - self.max_x;
        }
        if (y as f64) < top + margin || (y + HEIGHT) as f64 > top + self.height - margin {
            next.y = (y + HEIGHT / 2) as f64 - self.height / 2.0 - self.max_y;
        }
        self.bounded(next)
    }
}

#[derive(Clone, Copy)]
struct Drag {
    pointer: i32,
    start: Camera,
    x: f64,
    y: f64,
}

// Pointer capture is not exposed by Dioxus. Browsers release it on up/cancel.
fn capture(_id: &str, _pointer: i32) -> bool {
    #[cfg(target_arch = "wasm32")]
    if let Some(element) = web_sys::window()
        .and_then(|window| window.document())
        .and_then(|document| document.get_element_by_id(_id))
    {
        return element.set_pointer_capture(_pointer).is_ok();
    }
    false
}

#[component]
fn Diagram(
    id: String,
    title: String,
    layout: Rc<Layout>,
    selected: Option<String>,
    disabled: bool,
    choose: EventHandler<String>,
    instances_only: bool,
) -> Element {
    let mut focused = use_signal(|| selected.clone());
    let mut camera = use_signal(|| RESET);
    let mut viewport = use_signal(|| None);
    let mut paused = use_signal(|| false);
    let mut drag = use_signal(|| None::<Drag>);
    let world = (layout.width as f64, layout.height as f64);
    let view = viewport().unwrap_or(world);
    let frame = Frame::new(world, view, camera().zoom);
    let position = frame.bounded(camera());
    // A table selection changes the next tab stop without stealing focus.
    // Recheck the selected card after measuring the real viewport on mount.
    let target = layout
        .stations
        .iter()
        .find(|station| Some(&station.node.id) == selected.as_ref())
        .or_else(|| layout.stations.first())
        .map(|station| (station.node.id.clone(), station.x, station.y));
    use_effect(use_reactive((&target, &view), move |(target, _)| {
        if let Some((key, x, y)) = target {
            focused.set(Some(key));
            camera.set(frame.reveal(position, x, y));
        }
    }));
    let zoom = position.zoom;
    let mut magnify = move |delta: i32| {
        let previous = camera();
        let zoom = (previous.zoom + delta).clamp(MIN_ZOOM, MAX_ZOOM);
        let frame = Frame::new(world, view, zoom);
        camera.set(frame.bounded(Camera { zoom, ..previous }));
    };
    let active = layout
        .stations
        .iter()
        .position(|node| Some(&node.node.id) == focused.read().as_ref())
        .unwrap_or_default();
    let stage = format!("{id}-stage");
    let mut commands = vec![
        ToolbarAction::new("Zoom out", Primary, move || magnify(-25)).disabled(zoom == MIN_ZOOM),
        ToolbarAction::new("Zoom in", Primary, move || magnify(25)).disabled(zoom == MAX_ZOOM),
        ToolbarAction::new("Reset view", Secondary, move || camera.set(RESET)).icon(Glyph::Retry),
    ];
    for (direction, icon, dx, dy) in [
        ("left", Glyph::ArrowLeft, -144., 0.),
        ("up", Glyph::ArrowUp, 0., -112.),
        ("down", Glyph::ArrowDown, 0., 112.),
        ("right", Glyph::ArrowRight, 144., 0.),
    ] {
        let next = frame.bounded(Camera {
            x: position.x + dx,
            y: position.y + dy,
            ..position
        });
        commands.push(
            ToolbarAction::new(format!("Pan {direction}"), Tertiary, move || {
                camera.set(next)
            })
            .id(format!("{id}-pan-{direction}"))
            .disabled(next == position)
            .icon_only(icon)
            .controls(stage.clone()),
        );
    }
    if !instances_only {
        commands.push(
            ToolbarAction::new(
                if paused() {
                    "Resume motion"
                } else {
                    "Pause motion"
                },
                Primary,
                move || paused.toggle(),
            )
            .id(format!("{id}-motion"))
            .icon(if paused() { Glyph::Play } else { Glyph::Pause }),
        );
    }
    let finish = move |event: PointerEvent| {
        if drag().is_some_and(|action| action.pointer == event.pointer_id()) {
            drag.set(None);
        }
    };
    rsx! {
        div { class: "ui-stack ui-topology-diagram",
            div { class: "ui-topology-tools", role: "group", aria_label: "Diagram controls",
                Toolbar { label: "{title} diagram", actions: commands,
                    code { "{zoom}%" }
                }
            }
            div { id: "{stage}", class: "ui-topology-stage", "data-dragging": "{drag().is_some()}",
                onresize: move |event| {
                    if let Ok(size) = event.get_content_box_size()
                        && size.width > 0.0 && size.height > 0.0 {
                        viewport.set(Some((size.width, size.height)));
                    }
                },
                onwheel: move |event| {
                    let y = event.delta().strip_units().y;
                    if event.modifiers() == Modifiers::ALT && y != 0.0 {
                        event.prevent_default();
                        magnify(if y < 0.0 { 25 } else { -25 });
                    }
                },
                onpointerdown: {
                    let stage = stage.clone();
                    move |event| {
                        if event.is_primary() && event.trigger_button() == Some(MouseButton::Primary)
                            && capture(&stage, event.pointer_id()) {
                            event.prevent_default();
                            let p = event.client_coordinates();
                            drag.set(Some(Drag { pointer: event.pointer_id(), start: position, x: p.x, y: p.y }));
                        }
                    }
                },
                onpointermove: move |event| {
                    if let Some(grab) = drag() && grab.pointer == event.pointer_id() {
                        let p = event.client_coordinates();
                        camera.set(frame.bounded(Camera {
                            x: grab.start.x + (grab.x - p.x) / frame.scale,
                            y: grab.start.y + (grab.y - p.y) / frame.scale,
                            ..position
                        }));
                    }
                },
                onpointerup: finish, onpointercancel: finish, onlostpointercapture: finish,
                svg { role: "group", "aria-label": "{title}", "aria-describedby": "{id}-help",
                    class: "ui-topology-graph", "data-paused": "{paused()}",
                    width: "100%", height: "{layout.height.min(524)}", view_box: frame.view_box(position),
                    Connections { layout: layout.clone() }
                    for (i, station) in layout.stations.iter().enumerate() {
                        foreignObject { key: "{station.node.id}", class: "ui-topology-object",
                            x: "{station.x}", y: "{station.y}", width: "{WIDTH}", height: "{HEIGHT}",
                            button {
                                id: "{id}-node-{i}", class: "ui-topology-node", r#type: "button",
                                tabindex: if active == i { "0" } else { "-1" },
                                aria_pressed: "{selected.as_ref() == Some(&station.node.id)}",
                                aria_disabled: "{disabled}", aria_describedby: disabled.then(|| format!("{id}-reason")),
                                title: "{station.node.label}",
                                onpointerdown: move |event| event.stop_propagation(),
                                onclick: { let key = station.node.id.clone(); move |_| choose.call(key.clone()) },
                                onfocus: {
                                    let key = station.node.id.clone();
                                    let (x, y) = (station.x, station.y);
                                    move |_| {
                                        focused.set(Some(key.clone()));
                                        camera.set(frame.reveal(camera(), x, y));
                                    }
                                },
                                onkeydown: {
                                    let layout = layout.clone();
                                    let id = id.clone();
                                    move |event| {
                                        if !event.default_action_enabled() || event.is_composing() || !event.modifiers().is_empty() { return; }
                                        if let Some(next) = layout.neighbor(i, event.key()) {
                                            event.prevent_default();
                                            event.stop_propagation();
                                            focus_id(&format!("{id}-node-{next}"));
                                        }
                                    }
                                },
                                {node_face(&station.node, selected.as_ref() == Some(&station.node.id))}
                            }
                        }
                    }
                }
            }
            p { id: "{id}-help", class: "ui-topology-help",
                if !instances_only { "Up and Down follow routes. " }
                "Left and Right visit each instance. Drag to pan or use Alt + wheel to zoom."
            }
        }
    }
}

pub(super) fn node_face(node: &TopologyNode, selected: bool) -> Element {
    rsx! {
        span { class: "ui-topology-tags",
            Tag { label: node.role.label(), tone: node.role.tone(), size: TagSize::Small }
            StatusPill { status: node.status }
        }
        span { class: "ui-topology-name",
            span { "{node.label}" }
            if selected { Icon { glyph: Glyph::Check, size: 20 } }
        }
    }
}

#[component]
fn Connections(layout: Rc<Layout>) -> Element {
    let mut routes: Vec<Route> = Vec::new();
    for (i, node) in layout.stations.iter().enumerate() {
        for slot in 0..node.incoming.len() {
            routes.push(layout.route(i, slot));
        }
    }
    rsx! {
        g { "aria-hidden": "true", class: "ui-topology-edges",
            for route in &routes {
                g { "data-live": "{route.players > 0}",
                    path { class: "ui-topology-route", d: "{route.path}" }
                    path { class: "ui-topology-arrow", d: "M{route.x} {route.y} l-6 -9 h12 Z" }
                }
            }
            for route in &routes {
                text { x: "{route.x}", y: "{route.label_y}", text_anchor: "middle", dominant_baseline: "central",
                    {count(route.players)}
                }
            }
        }
    }
}

pub(super) const CSS: &str = r#"
.ui-topology { container:ui-topology / inline-size }
.ui-topology-tools code { inline-size:5ch; text-align:center }
.ui-topology-tools .ui-toolbar-action:has([id$="-pan-left"]) { margin-inline-start:auto }
/* Panning describes physical directions in either writing direction. */
.ui-topology-tools :is(.ui-btn[id*="-pan-"],.ui-menu-item) svg[data-directional=true] { transform:none }
.ui-topology-stage {
    background:var(--canvas-band); background-image:radial-gradient(var(--border) 1px, transparent 1px);
    background-size:16px 16px; border:var(--stroke-hairline) solid var(--border);
    overflow:clip; touch-action:pinch-zoom; cursor:grab; user-select:none
}
.ui-topology-stage[data-dragging=true] { cursor:grabbing }
.ui-topology-graph { display:block }
.ui-topology-object { overflow:visible }
.ui .ui-topology-node {
    display:flex; flex-direction:column; justify-content:space-between;
    inline-size:100%; block-size:100%; padding:var(--space-3) var(--space-4);
    background:var(--card); border:var(--stroke-hairline) solid var(--card-edge);
    color:var(--text); text-transform:none; text-align:start
}
.ui-topology-tags,.ui-topology-name {
    display:flex; align-items:center; justify-content:space-between;
    inline-size:100%; gap:var(--space-2)
}
.ui-topology-name { font:var(--type-subhead); letter-spacing:var(--tracking-subhead); line-height:1 }
.ui-topology-name > span { white-space:nowrap; overflow:hidden; text-overflow:ellipsis }
.ui-topology-name svg { color:var(--accent) }
.ui .ui-topology-node[aria-pressed=true] { background:var(--selected); border:var(--stroke-strong) solid var(--accent) }
.ui .ui-topology-node:not([aria-disabled=true]):hover,.ui-preview-hover > .ui-topology-node { border-color:var(--card-edge-hover) }
.ui .ui-topology-node:not([aria-disabled=true]):active,.ui-preview-press > .ui-topology-node { background:var(--selected); border-color:var(--accent) }
.ui-preview-focus > .ui-topology-node { outline:var(--stroke-focus) solid var(--focus); outline-offset:var(--stroke-offset) }
.ui .ui-topology-node[aria-disabled=true] { color:var(--muted); background:var(--canvas) }
.ui-topology-help { color:var(--muted) }
.ui-topology-edges { pointer-events:none; color:var(--muted) }
.ui-topology-edges [data-live=true] { color:var(--series-1) }
.ui-topology-arrow { fill:currentColor }
.ui-topology-route { fill:none; stroke:currentColor; stroke-width:2; stroke-dasharray:2 6 }
.ui-topology-edges [data-live=true] .ui-topology-route { stroke-dasharray:8 4 }
.ui-topology-edges text {
    font:var(--type-code); letter-spacing:var(--tracking-code); font-variant-numeric:tabular-nums;
    fill:var(--text); stroke:var(--canvas-band); stroke-width:8; paint-order:stroke
}
.ui-topology .ui-data-scroll { max-block-size:20rem }
.ui-topology .ui-samples :is(th,td) { text-align:start }
.ui-topology .ui-samples :is(th,td):last-child { text-align:end }
.ui-topology .ui-samples .ui-btn { max-inline-size:18rem; text-transform:none; font:var(--type-code); letter-spacing:var(--tracking-code) }
.ui-topology-examples { display:grid; grid-template-columns:repeat(auto-fit,minmax(min(100%,14rem),1fr)); gap:var(--space-4) }
.ui-topology-examples > div { display:grid; gap:var(--space-2); grid-template-rows:auto 92px }
.ui-topology-list { display:none; margin:0; padding:0; list-style:none }
@container ui-topology (width < 42rem) {
    .ui-topology-diagram,.ui-topology > .ui-chart-data { display:none }
    .ui-topology-list,.ui-topology-list > li { display:grid; grid-template-columns:minmax(0,1fr); gap:var(--space-2) }
    .ui-topology-list > li { padding:var(--space-3); background:var(--canvas-band); border:var(--stroke-hairline) solid var(--card-edge) }
    .ui-topology-list .ui-btn {
        justify-self:start; justify-content:start; text-align:start; text-transform:none;
        font:var(--type-code); letter-spacing:var(--tracking-code); padding-inline:var(--space-1)
    }
    .ui-topology-list .ui-btn-text > span { white-space:normal; overflow-wrap:anywhere; overflow:visible }
    .ui-topology-transfer { display:flex; flex-wrap:wrap; justify-content:space-between; gap:var(--space-1) var(--space-3) }
    .ui-topology-transfer > span { max-inline-size:100%; overflow-wrap:anywhere }
}
@media (prefers-reduced-motion:no-preference) {
    .ui-topology-graph[data-paused=false] [data-live=true] .ui-topology-route {
        animation:ui-topology-flow 600ms linear infinite
    }
}
@keyframes ui-topology-flow { to { stroke-dashoffset:-12 } }
@media (prefers-reduced-motion:reduce) { .ui-topology-tools .ui-toolbar-action:has([id$="-motion"]) { display:none } }
@media (forced-colors:active) {
    .ui-topology-edges,.ui-topology-edges [data-live=true] { color:CanvasText }
    .ui-topology-edges text { fill:CanvasText; stroke:Canvas }
    .ui .ui-topology-node[aria-pressed=true] { border-color:Highlight }
}
"#;

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use crate::network::render;

    fn nodes() -> Vec<TopologyNode> {
        [
            ("edge", "Gateway", InstanceRole::Proxy, Status::Healthy),
            ("pier", "Pier", InstanceRole::Lobby, Status::Degraded),
            ("race", "Sky race", InstanceRole::Game, Status::Starting),
        ]
        .map(|(id, label, role, status)| TopologyNode {
            id: id.into(),
            label: label.into(),
            role,
            status,
        })
        .to_vec()
    }

    fn flow(from: &str, to: &str, players: u64) -> PlayerFlow {
        PlayerFlow {
            from: from.into(),
            to: to.into(),
            players,
        }
    }

    #[test]
    fn inventory_selection_is_shared_without_implying_transfer_data() {
        let html = render(|| {
            rsx! {
                TopologyGraph { id: "inventory", title: "Server topology", period: "By workload",
                    nodes: nodes(), flows: vec![], instances_only: true, selected_id: "pier" }
            }
        });
        assert!(html.contains("Server topology · By workload"));
        assert_eq!(html.matches("scope=\"col\"").count(), 3);
        // The diagram, data table and compact list share the selection.
        assert_eq!(html.matches("aria-pressed=\"true\"").count(), 3);
        for cue in [
            "Player transfers",
            "No outgoing route",
            "Destination",
            "Pause motion",
            "follow routes",
        ] {
            assert!(!html.contains(cue), "unexpected {cue}");
        }
    }

    #[test]
    fn labelled_group_has_roving_focus_and_an_equivalent_interactive_table() {
        let html = render(|| {
            rsx! {
                TopologyGraph { id: "routes", title: "Test routes", period: "Last hour",
                    nodes: nodes(), flows: vec![flow("edge","pier",1234), flow("pier","race",0)],
                    initial_selected: "pier" }
            }
        });
        let (plot, data) = html.split_once("<details").unwrap();
        for part in [
            "class=\"ui-topology-graph\"",
            "role=\"group\"",
            "aria-label=\"Test routes\"",
            "aria-describedby=\"routes-help\"",
            "id=\"routes-help\"",
            "Up and Down follow routes",
            "class=\"ui-tag ui-tag-blue ui-tag-sm\"",
            "Degraded",
            "data-live=\"true\"",
            "data-live=\"false\"",
            "1,234",
            "Zoom in",
            "Zoom out",
            "Reset view",
            "Pause motion",
            "aria-label=\"Pan left\"",
            "aria-label=\"Pan down\"",
        ] {
            assert!(plot.contains(part), "missing {part}");
        }
        let buttons = plot
            .split("<button ")
            .filter_map(|s| s.split_once('>').map(|(a, _)| a))
            .filter(|s| s.contains("class=\"ui-topology-node\""))
            .collect::<Vec<_>>();
        assert_eq!(buttons.len(), 3);
        assert!(buttons[1].contains("tabindex=\"0\""));
        assert!(buttons[1].contains("aria-pressed=\"true\""));
        assert_eq!(
            buttons
                .iter()
                .filter(|s| s.contains("tabindex=\"-1\""))
                .count(),
            2
        );
        for part in [
            "View data",
            "class=\"ui-data-scroll\"",
            "role=\"region\"",
            "tabindex=\"0\"",
            "aria-label=\"Test routes · Player transfers · Last hour samples\"",
            "<table class=\"ui-samples\"",
            "<caption>",
            "scope=\"col\"",
            "scope=\"row\"",
            "Gateway",
            "Pier",
            "Sky race",
            "No outgoing route",
            "Degraded",
            "1,234",
            ">0</td>",
            "aria-pressed=\"true\"",
        ] {
            assert!(data.contains(part), "missing {part}");
        }
        assert_eq!(data.matches("scope=\"row\"").count(), 3);
        assert!(CSS.contains("@media (prefers-reduced-motion:no-preference)"));
        assert!(CSS.contains("@container ui-topology"));
        assert!(CSS.contains("var(--series-1)"));
    }

    #[test]
    fn narrow_graph_lists_all_destinations_and_full_selectable_names() {
        let html = render(|| {
            let mut network = nodes();
            network[0].label = "Gateway-with-a-long-instance-name".into();
            network[1].label = "Pier-with-a-long-instance-name".into();
            rsx! {
                TopologyGraph { id: "phone", title: "Phone routes", period: "Last hour",
                    nodes: network, flows: vec![flow("edge","pier",1284), flow("edge","race",0)],
                    initial_selected: "edge", show_data: false }
            }
        });
        let list = html.split_once("class=\"ui-topology-list\"").unwrap().1;
        assert_eq!(list.matches("<li>").count(), 3);
        assert_eq!(list.matches("class=\"ui-topology-transfer\"").count(), 2);
        for expected in [
            "Gateway-with-a-long-instance-name",
            "To Pier-with-a-long-instance-name",
            "To Sky race",
            "1,284",
            "No outgoing route",
            "aria-pressed=\"true\"",
        ] {
            assert!(list.contains(expected), "{expected}");
        }
        assert!(CSS.contains("@container ui-topology (width < 42rem)"));
        assert!(
            CSS.contains(".ui-topology-diagram,.ui-topology > .ui-chart-data { display:none }")
        );
        assert!(CSS.contains(
            ".ui-topology-list .ui-btn-text > span { white-space:normal; overflow-wrap:anywhere"
        ));
    }

    #[test]
    fn cycle_leaves_table_available_and_does_not_render_misleading_edges() {
        let html = render(|| {
            rsx! {
                TopologyGraph { id:"cycle", title:"Routes", period:"Last hour", show_data:false,
                    nodes:nodes(), flows:vec![flow("edge","pier",4),flow("pier","edge",5)],
                    disabled_reason:"Reconnect to select an instance." }
            }
        });
        for part in [
            "role=\"alert\"",
            "routing cycle",
            "class=\"ui-samples\"",
            ">4</td>",
            ">5</td>",
            "aria-describedby=\"cycle-reason\"",
            "Reconnect to select an instance.",
            " open",
        ] {
            assert!(html.contains(part), "missing {part}");
        }
        assert!(!html.contains("class=\"ui-topology-graph\""));
    }

    #[test]
    fn camera_bounds_large_motion_and_reveals_offscreen_focus() {
        let frame = Frame::new((5000., 1200.), (800., 500.), 125);
        let edge = frame.bounded(Camera {
            x: 10000.,
            y: -10000.,
            zoom: 125,
        });
        assert_eq!(edge.x, frame.max_x);
        assert_eq!(edge.y, -frame.max_y);
        let left = frame.reveal(edge, 24, 1084);
        let (x, y) = (frame.max_x + left.x, frame.max_y + left.y);
        assert!((0.0..=16.0).contains(&x));
        assert!(y <= 1076. && y + frame.height >= 1084. + HEIGHT as f64 + 8.);
        let small = Frame::new((400., 400.), (900., 500.), 100);
        assert_eq!(small.view_box(RESET), "-250 -50 900 500");
    }
}
