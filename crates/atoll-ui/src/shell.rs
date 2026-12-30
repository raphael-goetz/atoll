//! Navigation, scope and the global command shortcut.

use crate::{
    Badge, Button, ButtonVariant, Command, CommandIntent, CommandPalette, Connection,
    ConnectionStatus, ControlSize, Drawer, DrawerKind, Glyph, Icon, IslandMark, Scope,
};
use dioxus::prelude::*;
use std::collections::BTreeMap;

/// A permission-filtered destination. The URL is also the stable navigation key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Destination {
    /// Studio route.
    pub href: String,
    /// Accessible link text, retained on the rail.
    pub name: String,
    /// Navigation glyph.
    pub icon: Glyph,
    /// Optional localized count.
    pub count: Option<String>,
}

/// A named group of destinations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NavGroup {
    /// Stable identifier suitable for HTML IDs.
    pub id: String,
    /// Visible heading.
    pub name: String,
    /// Only destinations the user can read.
    pub links: Vec<Destination>,
}

/// Display name of the optional Studio assistant. This is the only place the
/// product name is defined; code identifiers use the role name `Assistant`.
pub const ASSISTANT_NAME: &str = "Tern";

/// Shell operations handled by the view owner.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ShellAction {
    /// Open the network picker.
    SwitchNetwork,
    /// Open the scoped assistant.
    Assistant,
    /// Inspect recent events.
    Activity,
}

/// Optional client-side router for shell links. Modified clicks retain native
/// behavior, including opening a destination in a new tab.
#[derive(Clone, Copy)]
pub struct ShellNavigation(pub EventHandler<String>);

/// Let the workspace prepare read-only content for a likely destination.
#[derive(Clone, Copy)]
pub struct ShellPrefetch(pub EventHandler<(String, Intent)>);

/// A pointer may pass over several links on its way to one of them.
#[derive(Clone, Copy)]
pub enum Intent {
    /// Wait for the pointer to rest on this link.
    Hover,
    /// Cancel a hover that has not started a read.
    Leave,
    /// Keyboard focus or touch starts the read immediately.
    Direct,
}

pub(crate) fn use_intent(href: &str, current: bool) -> Callback<Intent> {
    let prefetch = try_consume_context::<ShellPrefetch>();
    let href = href.to_owned();
    use_callback(move |intent| {
        if !current && let Some(ShellPrefetch(start)) = prefetch {
            start.call((href.clone(), intent));
        }
    })
}

pub(crate) mod frame;
#[cfg(feature = "gallery")]
mod gallery;
pub use frame::StudioFrame;
mod header;
mod keyboard;
pub(crate) mod pagination;
pub(crate) mod progress;
#[cfg(any(test, target_arch = "wasm32"))]
mod shortcuts;
pub(crate) mod switching;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;

#[cfg(feature = "gallery")]
pub use gallery::*;
pub use header::*;
pub use pagination::*;
pub use progress::*;
pub use switching::*;

pub(crate) fn follow(event: MouseEvent, href: &str, navigate: Option<ShellNavigation>) -> bool {
    if !event.default_action_enabled()
        || !event.modifiers().is_empty()
        || event.trigger_button() != Some(dioxus_elements::input_data::MouseButton::Primary)
    {
        return false;
    }
    if let Some(ShellNavigation(handler)) = navigate {
        event.prevent_default();
        handler.call(href.to_owned());
    }
    true
}

/// First focus stop in a workspace. Pass a bare ID for a focusable target.
#[component]
pub fn SkipLink(
    #[props(default = "ui-page-title".into())] target: String,
    #[props(default = "Skip to content".into())] label: String,
) -> Element {
    rsx! { a { class: "ui-skip", href: "#{target}", "{label}" } }
}

/// The current page is text. Each parent remains a real, routable link.
#[component]
pub fn Breadcrumbs(
    ancestors: Vec<Destination>,
    current: String,
    #[props(default = "Breadcrumbs".into())] label: String,
    on_follow: Option<EventHandler<()>>,
) -> Element {
    let navigate = try_consume_context::<ShellNavigation>();
    rsx! {
        nav { class: "ui-crumbs", aria_label: label,
            ol { role: "list",
                for crumb in ancestors {
                    li { key: "{crumb.href}",
                        a { href: crumb.href.clone(),
                            onclick: move |event| {
                                if follow(event, &crumb.href, navigate) && let Some(done) = on_follow {
                                    done.call(());
                                }
                            },
                            "{crumb.name}"
                        }
                        Icon { glyph: Glyph::ChevronRight }
                    }
                }
                li { aria_current: "page", "{current}" }
            }
        }
    }
}

#[component]
fn NavLink(link: Destination, current: String, on_follow: EventHandler<()>) -> Element {
    let navigate = try_consume_context::<ShellNavigation>();
    let selected = current == link.href;
    let intent = use_intent(&link.href, selected);
    let name = match &link.count {
        Some(count) => format!("{}, {count}", link.name),
        None => link.name.clone(),
    };
    rsx! {
        a { class: "ui-nav-link", href: link.href.clone(), aria_current: selected.then_some("page"),
            aria_label: name, title: link.name.clone(),
            onpointerenter: move |_| intent.call(Intent::Hover),
            onpointerleave: move |_| intent.call(Intent::Leave),
            ontouchstart: move |_| intent.call(Intent::Direct),
            onfocus: move |_| intent.call(Intent::Direct),
            onclick: move |event| {
                if follow(event, &link.href, navigate) { on_follow.call(()); }
            },
            Icon { glyph: link.icon, size: 20 }
            span { class: "ui-nav-name", "{link.name}" }
            if let Some(count) = link.count { span { class: "ui-nav-count", Badge { label: count } } }
        }
    }
}

#[component]
fn Group(
    id: String,
    group: NavGroup,
    current: String,
    on_follow: EventHandler<()>,
    initially_closed: bool,
) -> Element {
    let mut expanded = use_signal(|| !initially_closed);
    rsx! {
        section { class: "ui-nav-group", aria_label: group.name.clone(),
            h2 { class: "ui-nav-head",
                button { class: "ui-eyebrow", r#type: "button", aria_expanded: "{expanded}", aria_controls: "{id}",
                    title: group.name.clone(),
                    onclick: move |_| expanded.toggle(),
                    span { class: "ui-nav-label", "{group.name}" }
                    Icon { glyph: if expanded() { Glyph::ChevronDown } else { Glyph::ChevronRight } }
                }
            }
            div { id, class: "ui-nav-items", "data-expanded": "{expanded}",
                for link in group.links {
                    NavLink { key: "{link.href}", link: link.clone(), current: current.clone(), on_follow }
                }
            }
        }
    }
}

/// A grouped navigation landmark. Use a distinct ID prefix for each instance.
/// The rail hides group buttons, keeping every permitted link reachable even
/// when its group was collapsed on desktop. Pass group IDs in
/// `initially_closed` to start with those sections folded.
#[component]
pub fn Sidebar(
    id: String,
    groups: Vec<NavGroup>,
    current: String,
    settings: Option<Destination>,
    on_follow: EventHandler<()>,
    #[props(default = true)] show_brand: bool,
    #[props(default)] initially_closed: Vec<String>,
) -> Element {
    rsx! {
        nav { class: "ui-sidebar", aria_label: "Primary", onkeydown: keyboard::travel,
            if show_brand { StudioBrand {} }
            div { class: "ui-nav-scroll", role: "region", aria_label: "Destinations",
                if groups.iter().all(|group| group.links.is_empty()) {
                    p { class: "ui-caption ui-nav-name", "No pages available." }
                }
                for group in groups.iter().filter(|group| !group.links.is_empty()) {
                    Group { key: "{group.id}", id: "{id}-{group.id}", group: group.clone(), current: current.clone(),
                        initially_closed: initially_closed.contains(&group.id), on_follow }
                }
            }
            if let Some(link) = settings {
                div { class: "ui-settings", NavLink { link, current, on_follow } }
            }
        }
    }
}

// A 320px inspector leaves at least 560px for the main pane. Measure the
// workspace after the sidebar or rail has taken its share.
fn can_dock(width: f64) -> bool {
    width >= 880.0
}

/// A single responsive Studio workspace. Use `route` for the committed URL.
/// Keep the owner mounted across route changes to retain the rail preference.
/// Supply recent permitted commands first and handle [`CommandIntent::Review`]
/// by opening a scoped review, never by immediately executing a write.
/// Optional `descriptions` are keyed by destination URL. Keep any inspector
/// draft in the owner so closing the drawer cannot discard it.
/// Use `sidebar_header` for a desktop navigation filter. It stays outside
/// the navigation landmark so the field keeps its native arrow keys.
#[component]
pub fn AppShell(
    title: String,
    route: String,
    scope: Scope,
    connection: Connection,
    groups: Vec<NavGroup>,
    settings: Option<Destination>,
    #[props(default)] ancestors: Vec<Destination>,
    commands: Vec<Command>,
    on_command: EventHandler<CommandIntent>,
    on_action: EventHandler<ShellAction>,
    #[props(default)] editor: bool,
    #[props(default)] initially_collapsed: bool,
    actions: Option<Element>,
    sidebar_header: Option<Element>,
    tools: Option<Element>,
    wordmark: Option<Element>,
    #[props(default)] descriptions: BTreeMap<String, String>,
    inspector: Option<Element>,
    #[props(default = "Inspector".into())] inspector_title: String,
    children: Element,
) -> Element {
    let mut collapsed = use_signal(|| initially_collapsed);
    let mut palette = use_signal(|| false);
    let mut scrolled = use_signal(|| false);
    let mut docked = use_signal(|| cfg!(not(target_arch = "wasm32")));
    let mut inspector_open = use_signal(|| None::<bool>);
    let visible = inspector_open().unwrap_or(docked());
    #[cfg(target_arch = "wasm32")]
    {
        use_shortcut(palette);
        let mut last_route = use_signal(|| route.clone());
        use_effect(use_reactive((&route,), move |(route,)| {
            if *last_route.peek() != route {
                palette.set(false);
                inspector_open.set(None);
                last_route.set(route);
                // Wait for the closing dialog to return focus first.
                spawn(async {
                    gloo_timers::future::TimeoutFuture::new(0).await;
                    crate::focus_id("ui-page-title");
                });
            }
        }));
    }
    rsx! {
        div { class: "ui-shell", "data-collapsed": "{collapsed}",
            SkipLink {}
            TopBar { id: "ui-bar-studio", sidebar_id: "ui-primary", scope, connection, ancestors, current: title.clone(), collapsed: collapsed(), tools,
                groups: groups.clone(), settings: settings.clone(), route: route.clone(), descriptions, wordmark,
                scrolled: scrolled(), on_collapse: move |_| collapsed.toggle(), on_menu: |_| {},
                on_search: move |_| palette.set(true), on_action }
            div { id: "ui-primary", class: "ui-permanent",
                if let Some(header) = sidebar_header {
                    div { class: "ui-sidebar-header", {header} }
                }
                Sidebar { id: "ui-nav", groups, current: route, settings, show_brand: false, on_follow: |_| {} }
            }
            div { class: "ui-workspace",
                onresize: move |event| {
                    if let Ok(size) = event.get_content_box_size() {
                        let next = can_dock(size.width);
                        if next != *docked.peek() { docked.set(next); }
                    }
                },
                main { class: "ui-main", aria_labelledby: "ui-page-title", "data-editor": "{editor}",
                    onscroll: move |event| {
                        let away = event.scroll_top() > 0.0;
                        if away != *scrolled.peek() { scrolled.set(away); }
                    },
                    div { class: "ui-page-heading",
                        h1 { id: "ui-page-title", tabindex: "-1", "{title}" }
                        {actions}
                        if inspector.is_some() {
                            Button { label: inspector_title.clone(), icon: Glyph::Settings, expanded: visible,
                                controls: "ui-inspector", on_press: move |_| inspector_open.set(Some(!visible)) }
                        }
                    }
                    {children}
                }
                if let Some(content) = inspector {
                    if visible {
                        Drawer { id: "ui-inspector", title: inspector_title, kind: DrawerKind::Inspector,
                            docked: docked(), on_dismiss: move |_| inspector_open.set(Some(false)), {content} }
                    } else {
                        div { id: "ui-inspector", hidden: true }
                    }
                }
            }
            if palette() {
                CommandPalette { id: "ui-commands", commands, on_dismiss: move |_| palette.set(false),
                    on_select: move |intent| { palette.set(false); on_command.call(intent); } }
            }
        }
    }
}
#[cfg(target_arch = "wasm32")]
fn use_shortcut(mut palette: Signal<bool>) {
    use wasm_bindgen::{JsCast, closure::Closure};
    // Listen on document so the shortcut also works before the first Tab.
    let listener = use_hook(|| {
        let doc = web_sys::window()?.document()?;
        let root = doc.clone();
        let callback =
            Closure::<dyn FnMut(web_sys::KeyboardEvent)>::new(move |e: web_sys::KeyboardEvent| {
                if e.default_prevented()
                    || e.is_composing()
                    || e.repeat()
                    || e.alt_key()
                    || e.shift_key()
                    || !(e.ctrl_key() || e.meta_key())
                    || !e.key().eq_ignore_ascii_case("k")
                    || root.query_selector("dialog:modal").ok().flatten().is_some()
                {
                    return;
                }
                e.prevent_default();
                palette.set(true);
            });
        doc.add_event_listener_with_callback("keydown", callback.as_ref().unchecked_ref())
            .ok()?;
        Some(std::rc::Rc::new((doc, callback)))
    });
    use_drop(move || {
        if let Some(listener) = listener {
            let _ = listener.0.remove_event_listener_with_callback(
                "keydown",
                listener.1.as_ref().unchecked_ref(),
            );
        }
    });
}

pub(crate) const CSS: &str = r#"
.ui-shell,.ui-workspace,.ui-bar,.ui-main,.ui-page-heading,.ui-grid {
  min-inline-size: 0; inline-size: 100%; max-inline-size: 100% }
.ui-main > *,.ui-page-heading > *,.ui-bar > *,.ui-bar-row > *,.ui-bar-extra > * { max-inline-size: 100% }
.ui-shell { --ui-gutter: var(--space-8); --ui-cols: 12; --ui-gap: var(--space-4);
  --nav-track: var(--layout-sidebar); display: grid; grid-template-columns: var(--nav-track) minmax(0,1fr);
  grid-template-rows: auto minmax(0,1fr); block-size: 100dvh; isolation: isolate; background: var(--canvas) }
.ui-skip:focus,.ui-nav-demo .ui-skip { position: fixed; inset: var(--space-2) auto auto var(--space-2);
  z-index: var(--layer-popover); background: var(--action); color: var(--on-action); padding: var(--space-3) }
.ui-workspace { container: workspace / inline-size; display: grid; min-block-size: 0; background: var(--canvas);
  grid-template-columns: minmax(0,1fr) auto; grid-template-rows: minmax(0,1fr) auto }
/* Every scroll container is a containing block, so absolutely positioned
   descendants such as visually hidden text stay inside it instead of
   stretching the document past the shell. */
.ui-main { overflow: auto; padding: var(--ui-gutter); max-inline-size: var(--layout-main);
  margin-inline: auto; display: grid; align-content: start; grid-template-columns: minmax(0,1fr); gap: var(--space-6);
  position: relative }
.ui-main[data-editor=true] { max-inline-size: none }
.ui-workspace > .ui-inspector[data-docked=true] { grid-column: 2; grid-row: 1; inline-size: var(--layout-inspector) }
.ui-page-heading { display: flex; align-items: center; flex-wrap: wrap; gap: var(--space-3) }
.ui-page-heading h1 { margin-inline-end: auto; font: 400 2.5rem/1.05 var(--font-display,sans-serif); letter-spacing: normal }
.ui-grid { display: grid; grid-template-columns: repeat(var(--ui-cols),minmax(0,1fr)); gap: var(--ui-gap) }
/* A static render has no ResizeObserver. Keep its inspector in reading order. */
@container workspace (width < 880px) {
  .ui-workspace > .ui-inspector[data-docked=true] {
    grid-column: 1 / -1; grid-row: 2; max-block-size: 40dvh; inline-size: 100% }
}

/* The bar spans the sidebar and workspace, so the center links stay on axis
   when a rail opens or an inspector is docked. */
.ui-bar { grid-column: 1 / -1; position: sticky; inset-block-start: 0; z-index: var(--layer-sticky);
  display: flex; align-items: center; flex-wrap: wrap; gap: var(--space-1) var(--space-3);
  padding: 0 var(--ui-gutter,var(--space-4)) var(--space-2); min-block-size: var(--layout-bar);
  background-color: color-mix(in srgb,var(--canvas) 82%,transparent);
  border-block-end: var(--stroke-hairline) solid var(--border); transition: background-color var(--motion-slow) var(--ease-standard) }
.ui-bar[data-scrolled=true],.ui-bar:has(details[open]) { background-color: var(--canvas-band,var(--surface)) }
.ui-bar-row { flex: 1 0 100%; display: grid; align-items: center; min-block-size: var(--layout-bar);
  grid-template-columns: minmax(0,1fr) minmax(0,1fr) minmax(0,1fr); column-gap: var(--space-3);
  padding-block: var(--space-2); border-block-end: var(--stroke-hairline) solid var(--border) }
.ui-brand,.ui-bar-brand,.ui-bar-center,.ui-bar-end,.ui-bar-scope,.ui-search,.ui-bar-extra,.ui-network,.ui-explore summary {
  display: flex; align-items: center; gap: var(--space-2) }
.ui-bar-brand,.ui-bar-center,.ui-bar-end,.ui-bar-scope,.ui-bar-extra { flex-wrap: wrap }
.ui-brand { flex: none }
.ui-nav-label { min-inline-size: 0; white-space: nowrap; overflow: hidden; text-overflow: ellipsis }
.ui-bar-brand { gap: var(--space-4) }
.ui-bar-center { justify-content: center; gap: var(--space-4) }
.ui-bar-end,.ui-bar-extra { justify-content: end }
.ui-network,.ui-explore summary { color: var(--muted); font: 600 1rem/1.4 var(--font-body,sans-serif);
  text-transform: none; letter-spacing: var(--tracking-body); text-align: start; padding-inline: var(--space-1) }
.ui-network { color: var(--text) }
.ui-explore summary { list-style: none }
.ui-explore summary::-webkit-details-marker { display: none }
.ui-explore summary svg { transition: transform var(--motion-base) var(--ease-standard) }
.ui-explore[open] summary svg { transform: rotate(180deg) }
.ui-explore[open] summary,.ui-explore summary:hover,.ui-network:hover,.ui-crumbs a:hover,.ui-nav-hover .ui-crumbs a {
  color: var(--text); text-decoration: underline; text-underline-offset: var(--space-1) }
.ui-crumbs a:active,.ui-nav-press .ui-crumbs a { color: var(--text); background: var(--raised) }
.ui-search { justify-content: center; padding: var(--space-1) var(--space-3); min-block-size: max(var(--ui-target),var(--size-md));
  color: var(--on-action); background: var(--action); border: var(--stroke-hairline) solid var(--action-edge);
  text-transform: none; font: var(--type-label); letter-spacing: var(--tracking-label) }
.ui-search:hover,.ui-nav-hover .ui-search { background: var(--action-hover); border-color: var(--edge-strong,var(--text)) }
.ui-search:active,.ui-nav-press .ui-search { background: var(--action-pressed) }
.ui-search kbd { color: inherit; background: transparent; border: 0; border-inline-start: var(--stroke-hairline) solid currentColor;
  padding: 0; padding-inline-start: var(--space-2); font: var(--type-code); letter-spacing: var(--tracking-code) }
.ui-bar > .ui-connection { margin-inline-start: auto; grid-row: 2 }
.ui-mobile-toggle,.ui-mobile-context { display: none }
.ui-crumbs ol,.ui-crumbs li { display: flex; align-items: center; gap: var(--space-2); color: var(--muted) }
.ui-crumbs ol { list-style: none; flex-wrap: wrap; margin: 0; padding: 0 }
.ui-crumbs a { color: var(--muted); text-decoration: none }
.ui-crumbs li[aria-current] { color: var(--text); font-weight: 600 }

/* Grouped disclosure. Only the list can scroll, never the bar with it. */
.ui-top-menu { display: none }
.ui-bar details[open] > .ui-top-menu { display: block; position: absolute; inset-block-start: 100%;
  inset-inline: var(--ui-gutter,var(--space-4)); margin-inline: auto; max-inline-size: 56rem;
  z-index: var(--layer-popover); max-block-size: min(60dvh,36rem); overflow: auto; padding: var(--space-5);
  background: var(--canvas-band); border: var(--stroke-hairline) solid var(--card-edge);
  animation: ui-nav-reveal var(--motion-base) var(--ease-standard) }
@keyframes ui-nav-reveal { from { opacity: 0; filter: blur(3px) } }
.ui-directory { display: grid; gap: var(--space-6); grid-template-columns: repeat(auto-fit,minmax(min(100%,17rem),1fr)) }
.ui-directory section { display: grid; align-content: start; gap: var(--space-2) }
.ui-directory a { display: flex; align-items: center; gap: var(--space-3); padding: var(--space-3);
  background: var(--card); border: var(--stroke-hairline) solid var(--card-edge);
  text-decoration: none; color: var(--text) }
.ui-directory a:is(:hover,:focus-visible),.ui-nav-hover .ui-directory a { border-color: var(--card-edge-hover,var(--text)) }
.ui-directory a:is(:active,[aria-current]),.ui-nav-press .ui-directory a { border-inline-start: var(--stroke-strong) solid currentColor }
.ui-directory-icon { flex: none; display: grid; place-items: center; inline-size: var(--size-lg); aspect-ratio: 1;
  background: var(--tag-blue,var(--raised)); color: var(--on-tag-blue,var(--text)) }
.ui-directory a:nth-of-type(3n+2) .ui-directory-icon { background: var(--tag-yellow,var(--raised)); color: var(--on-tag-yellow,var(--text)) }
.ui-directory a:nth-of-type(3n) .ui-directory-icon { background: var(--tag-pink,var(--raised)); color: var(--on-tag-pink,var(--text)) }
.ui-directory strong { display: block; font: 400 1.625rem/1.1 var(--font-display,sans-serif); letter-spacing: normal }
.ui-directory-detail { display: block; color: var(--muted); margin-block-start: var(--space-1) }
.ui-directory .ui-badge { margin-inline-start: auto }
.ui-nav-sheet { display: grid; gap: var(--space-5); grid-template-columns: minmax(0,1fr) }
.ui-nav-sheet .ui-directory { grid-template-columns: minmax(0,1fr) }
.ui-nav-sheet .ui-network { justify-content: space-between }
.ui-nav-sheet .ui-directory a { padding: var(--space-2); gap: var(--space-2) }

/* Keep settings pinned while the group list scrolls. A collapsed group stays
   collapsed when returning from the compact, always-expanded icon rail. */
.ui-permanent { container: rail / inline-size; min-block-size: 0; z-index: 1 }
.ui-permanent:has(> .ui-sidebar-header) { display:flex; flex-direction:column }
.ui-sidebar-header { padding:var(--space-4); background:var(--canvas-band); border-inline-end:var(--stroke-hairline) solid var(--border) }
.ui-sidebar-header + .ui-sidebar { flex:1 }
.ui-sidebar { block-size: 100%; display: flex; flex-direction: column; min-block-size: 0;
  background: var(--canvas-band); border-inline-end: var(--stroke-hairline) solid var(--border) }
.ui-sidebar .ui-brand { padding-inline: var(--space-5); min-block-size: var(--layout-bar) }
.ui-nav-scroll,.ui-settings { padding: var(--space-3) }
.ui-nav-scroll { flex: 1; min-block-size: 0; overflow: auto; position: relative; display: flex; flex-direction: column; gap: var(--space-5) }
.ui-nav-group,.ui-settings { flex: none }
.ui-settings { border-block-start: var(--stroke-hairline) solid var(--border) }
.ui-nav-head button,.ui-nav-link { display: flex; gap: var(--space-3); align-items: center; inline-size: 100%;
  padding: var(--space-2) var(--space-3); text-align: start }
.ui-nav-head button { justify-content: space-between }
.ui-nav-link { min-block-size: max(var(--ui-target),var(--space-10)); text-decoration: none; color: var(--muted);
  border-inline-start: var(--stroke-strong) solid transparent; font: 500 1rem/1.4 var(--font-body); letter-spacing: var(--tracking-body) }
.ui-nav-items { display: grid; gap: var(--space-1); padding-block-start: var(--space-1); grid-template-columns: minmax(0,1fr) }
.ui-nav-count { margin-inline-start: auto }
.ui-nav-items[data-expanded=false] { display: none }
.ui-nav-link:hover,.ui-nav-head button:hover,.ui-nav-hover .ui-nav-group:first-child .ui-nav-link:first-child { color: var(--text); background: var(--raised) }
.ui-nav-link[aria-current],.ui-nav-link:active,.ui-nav-press .ui-nav-group:first-child .ui-nav-link:first-child {
  color: var(--text); background: var(--raised); border-inline-start-color: currentColor }
.ui-navigation .ui-sidebar { border: 0 }
.ui-navigation .ui-panel-body:has(> .ui-sidebar) { padding: 0 }
@container rail (width <= 64px) {
  .ui-sidebar-header { display:none }
  .ui-sidebar .ui-wordmark,.ui-sidebar .ui-nav-name,.ui-nav-count,.ui-nav-head { display: none }
  .ui-sidebar .ui-nav-link,.ui-sidebar .ui-brand { padding: 0; justify-content: center }
  .ui-sidebar .ui-nav-link { border-inline-end: var(--stroke-strong) solid transparent }
  .ui-nav-items[data-expanded=false] { display: grid }
  .ui-nav-scroll,.ui-settings { padding-inline: var(--space-2) }
  /* Fixed, because the positioned link scroller would clip an absolute flyout. */
  .ui-nav-link:is(:hover,:focus-visible) .ui-nav-name { display: block; position: fixed; inset-inline-start: 100%;
    inline-size: max-content; max-inline-size: 45vw; background: var(--raised); color: var(--text);
    padding: var(--space-2) var(--space-3); border: var(--stroke-hairline) solid var(--edge); font: var(--type-body) }
}
@media (width >= 1200px) { .ui-shell[data-collapsed=true] { --nav-track: var(--layout-rail) } }
@media (width < 1200px) {
  .ui-shell { --nav-track: var(--layout-rail); --ui-gutter: var(--space-6); --ui-cols: 8 }
  .ui-desktop-toggle,.ui-search kbd { display: none }
  .ui-bar-row { grid-template-columns: minmax(0,1fr) minmax(0,1.3fr) minmax(0,1fr) }
}
@media (width < 1024px) {
  .ui-bar-row { grid-template-columns: minmax(0,1fr) minmax(0,2fr) minmax(0,1.5fr) }
  .ui-search span { display: none }
  .ui-search { padding-inline: var(--space-2) }
}
@media (width < 768px) {
  .ui-shell { grid-template-columns: minmax(0,1fr); --ui-gutter: var(--space-4); --ui-cols: 4; --ui-gap: var(--space-3) }
  .ui-permanent,.ui-permanent:has(> .ui-sidebar-header),.ui-bar-center,.ui-bar > .ui-crumbs,.ui-bar-extra { display: none }
  .ui-mobile-toggle { display: grid; place-items: center }
  .ui-mobile-context { display: block }
  /* A standalone bar keeps its own tools. Let each group use the actual
     panel width, including when the bar sits inside a padded workspace. */
  .ui-bar[data-managed=false] .ui-bar-row { display: flex; flex-wrap: wrap; row-gap: var(--space-2) }
  .ui-bar[data-managed=false] .ui-bar-extra { display: flex; max-inline-size: 100% }
  .ui-bar[data-managed=false] .ui-bar-end { margin-inline-start: auto }
  .ui-bar[data-managed=false] .ui-bar-center { display: flex; justify-content: start }
  .ui-bar-brand .ui-brand { max-inline-size: 100% }
  .ui-bar-brand .ui-wordmark { flex-shrink: 1 }
  .ui-bar[data-managed=false] .ui-mobile-context { display: none }
  .ui-bar[data-managed=false] > .ui-crumbs { display: block; grid-column: 1 / -1; grid-row: 3 }
  .ui-bar-row { grid-template-columns: minmax(0,1fr) auto }
  .ui-bar { display: grid; grid-template-columns: minmax(0,1fr) fit-content(48%); gap: var(--space-2) }
  .ui-bar-row { grid-column: 1 / -1 }
  .ui-bar-scope { grid-column: 1; grid-row: 2 }
  .ui-bar > .ui-connection { grid-column: 2 }
  .ui-page-heading { flex-direction: column; align-items: flex-start }
  .ui-page-heading h1 { font-size: 2rem }
}
@media (max-height: 480px) {
  .ui-shell > .ui-bar:not(:has(details[open])) { max-block-size: 45dvh; overflow: auto }
}
.ui-nav-demo { display: grid; gap: var(--space-4); grid-template-columns: repeat(auto-fit,minmax(min(100%,14rem),1fr)) }
.ui-nav-sheet-demo > .ui-bar { display: none }
.ui-nav-demo > div { padding: var(--space-2) }
.ui-nav-demo .ui-sidebar { block-size: 19rem }
.ui-nav-demo .ui-skip:not(:focus),.ui-nav-demo .ui-skip:focus { position: static; clip-path: none; white-space: normal;
  inline-size: auto; block-size: auto; overflow: visible }
.ui-nav-focus :is(.ui-skip,.ui-nav-link:not([aria-current]):first-child,.ui-search,.ui-crumbs a:first-child) {
  outline: var(--stroke-focus) solid var(--focus); outline-offset: var(--stroke-offset) }
"#;
