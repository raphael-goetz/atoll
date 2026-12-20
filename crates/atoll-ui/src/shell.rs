//! Navigation, scope and the global command shortcut.

use crate::{
    Badge, Button, ButtonVariant, Command, CommandIntent, CommandPalette, Connection,
    ConnectionStatus, ControlSize, Drawer, DrawerKind, Glyph, Icon, IslandMark, Scope,
};
use dioxus::prelude::*;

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

/// Shell operations handled by the view owner.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ShellAction {
    /// Open the network picker.
    SwitchNetwork,
    /// Open the scoped assistant.
    Copilot,
    /// Inspect recent events.
    Activity,
}

/// Optional client-side router for shell links. Modified clicks retain native
/// behavior, including opening a destination in a new tab.
#[derive(Clone, Copy)]
pub struct ShellNavigation(pub EventHandler<String>);

#[component]
fn NavLink(link: Destination, current: String, on_follow: EventHandler<()>) -> Element {
    let navigate = try_consume_context::<ShellNavigation>();
    let selected = current == link.href;
    let name = match &link.count {
        Some(count) => format!("{}, {count}", link.name),
        None => link.name.clone(),
    };
    rsx! {
        a { class: "ui-nav-link", href: link.href.clone(), aria_current: selected.then_some("page"),
            aria_label: name, title: link.name.clone(),
            onclick: move |event| {
                if event.modifiers().is_empty()
                    && event.trigger_button() == Some(dioxus_elements::input_data::MouseButton::Primary)
                {
                    if let Some(ShellNavigation(handler)) = navigate {
                        event.prevent_default();
                        handler.call(link.href.clone());
                    }
                    on_follow.call(());
                }
            },
            Icon { glyph: link.icon, size: 20 }
            span { class: "ui-nav-name", "{link.name}" }
            if let Some(count) = link.count { span { class: "ui-nav-count", Badge { label: count } } }
        }
    }
}

// A native disclosure handles Space and Enter. Escape only closes the one
// containing the event, without dismissing an ancestor interaction.
fn dismiss_menu(event: KeyboardEvent) {
    #[cfg(not(target_arch = "wasm32"))]
    let _ = event;
    #[cfg(target_arch = "wasm32")]
    {
        use dioxus::web::WebEventExt;
        use wasm_bindgen::JsCast;
        if event.is_composing() || !event.default_action_enabled() || event.key() != Key::Escape {
            return;
        }
        if let Some(menu) = event
            .try_as_web_event()
            .and_then(|e| e.target())
            .and_then(|e| e.dyn_into::<web_sys::Element>().ok())
            .and_then(|e| e.closest("details[open]").ok().flatten())
        {
            event.prevent_default();
            event.stop_propagation();
            let _ = menu.remove_attribute("open");
            if let Some(trigger) = menu
                .query_selector("summary")
                .ok()
                .flatten()
                .and_then(|e| e.dyn_into::<web_sys::HtmlElement>().ok())
            {
                let _ = trigger.focus();
            }
        }
    }
}

#[component]
fn Group(id: String, group: NavGroup, current: String, on_follow: EventHandler<()>) -> Element {
    let mut expanded = use_signal(|| true);
    rsx! {
        section { class: "ui-nav-group", aria_label: group.name.clone(),
            h2 { class: "ui-nav-head",
                button { class: "ui-eyebrow", r#type: "button", aria_expanded: "{expanded}", aria_controls: "{id}",
                    onclick: move |_| expanded.toggle(),
                    "{group.name}" Icon { glyph: if expanded() { Glyph::ChevronDown } else { Glyph::ChevronRight } }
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
#[component]
pub fn Sidebar(
    id: String,
    groups: Vec<NavGroup>,
    current: String,
    settings: Option<Destination>,
    on_follow: EventHandler<()>,
) -> Element {
    rsx! {
        nav { class: "ui-sidebar", aria_label: "Primary",
            div { class: "ui-brand",
                IslandMark {}
                span { class: "ui-nav-name", "Atoll" }
                span { class: "ui-sr-only", " Studio" }
            }
            div { class: "ui-nav-scroll", role: "region", aria_label: "Destinations",
                for group in groups {
                    Group { key: "{group.id}", id: "{id}-{group.id}", group: group.clone(), current: current.clone(), on_follow }
                }
            }
            if let Some(link) = settings {
                div { class: "ui-settings", NavLink { link, current, on_follow } }
            }
        }
    }
}

#[component]
fn Actions(on_action: EventHandler<ShellAction>, connected: bool) -> Element {
    rsx! {
        Button { label: "Copilot", variant: ButtonVariant::Quiet, icon: Glyph::Copilot, disabled: !connected,
            on_press: move |_| on_action.call(ShellAction::Copilot) }
        Button { label: "Activity", variant: ButtonVariant::Quiet, icon: Glyph::Activity, icon_only: true, size: ControlSize::Small,
            on_press: move |_| on_action.call(ShellAction::Activity) }
    }
}

/// Persistent workspace context. Ancestors are links. The current crumb is text.
#[component]
pub fn TopBar(
    scope: Scope,
    connection: Connection,
    ancestors: Vec<Destination>,
    current: String,
    collapsed: bool,
    on_collapse: EventHandler<()>,
    on_menu: EventHandler<()>,
    on_search: EventHandler<()>,
    on_action: EventHandler<ShellAction>,
    tools: Option<Element>,
) -> Element {
    let connected = connection.is_connected();
    let tools = tools.unwrap_or_else(|| rsx! { Actions { on_action, connected } });
    rsx! {
        header { class: "ui-bar",
            span { class: "ui-desktop-toggle",
                Button { label: if collapsed {"Expand sidebar"} else {"Collapse sidebar"}, variant: ButtonVariant::Quiet,
                    icon: Glyph::Menu, icon_only: true, expanded: !collapsed, controls: "ui-primary", on_press: on_collapse }
            }
            span { class: "ui-mobile-toggle",
                Button { label: "Open navigation", variant: ButtonVariant::Quiet, icon: Glyph::Menu, icon_only: true, on_press: on_menu }
            }
            button { class: "ui-network", r#type: "button", aria_label: "Switch network, {scope.network}",
                onclick: move |_| on_action.call(ShellAction::SwitchNetwork),
                "{scope.network}" Icon { glyph: Glyph::ChevronDown }
            }
            nav { class: "ui-crumbs", aria_label: "Breadcrumbs",
                if !ancestors.is_empty() {
                    div { class: "ui-ancestors",
                        for crumb in &ancestors {
                            a { key: "{crumb.href}", href: crumb.href.clone(), "{crumb.name}" }
                            span { aria_hidden: "true", "/" }
                        }
                    }
                    details { class: "ui-short-crumbs", onkeydown: dismiss_menu,
                        summary { aria_label: "Show parent pages", Icon { glyph: Glyph::More } }
                        div { class: "ui-top-menu",
                            for crumb in &ancestors {
                                a { key: "{crumb.href}", href: crumb.href.clone(), "{crumb.name}" }
                            }
                        }
                    }
                }
                strong { aria_current: "page", "{current}" }
            }
            Badge { label: scope.environment }
            ConnectionStatus { connection }
            button { class: "ui-shell-action ui-search", r#type: "button", aria_label: "Search commands and groups",
                title: "Search commands and groups", aria_keyshortcuts: "Control+k Meta+k", aria_haspopup: "dialog",
                onclick: move |_| on_search.call(()),
                Icon { glyph: Glyph::Search }
                span { "Search" } kbd { "⌘ / Ctrl K" }
            }
            div { class: "ui-bar-extra", {tools.clone()} }
            details { class: "ui-bar-more", onkeydown: dismiss_menu,
                summary { aria_label: "More actions", Icon { glyph: Glyph::More } }
                div { class: "ui-top-menu", {tools} }
            }
        }
    }
}

/// A single responsive Studio workspace. Use `route` for the committed URL.
/// Keep the owner mounted across route changes to retain the rail preference.
/// Supply recent permitted commands first and handle [`CommandIntent::Review`]
/// by opening a scoped review, never by immediately executing a write.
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
    tools: Option<Element>,
    children: Element,
) -> Element {
    let mut collapsed = use_signal(|| initially_collapsed);
    let mut menu = use_signal(|| false);
    let mut palette = use_signal(|| false);
    #[cfg(target_arch = "wasm32")]
    {
        use_shortcut(palette);
        let mut last_route = use_signal(|| route.clone());
        use_effect(use_reactive((&route,), move |(route,)| {
            if *last_route.peek() != route {
                menu.set(false);
                palette.set(false);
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
            a { class: "ui-skip", href: "#ui-page-title", "Skip to content" }
            div { id: "ui-primary", class: "ui-permanent",
                Sidebar { id: "ui-nav", groups: groups.clone(), current: route.clone(), settings: settings.clone(), on_follow: |_| {} }
            }
            if menu() {
                Drawer { id: "ui-menu", title: "Navigation", kind: DrawerKind::Navigation, on_dismiss: move |_| menu.set(false),
                    Sidebar { id: "ui-drawer-nav", groups: groups.clone(), current: route.clone(), settings: settings.clone(), on_follow: move |_| menu.set(false) }
                }
            }
            div { class: "ui-workspace",
                TopBar { key: "{route}", scope, connection, ancestors, current: title.clone(), collapsed: collapsed(), tools,
                    on_collapse: move |_| collapsed.toggle(), on_menu: move |_| menu.set(true),
                    on_search: move |_| palette.set(true), on_action }
                main { class: "ui-main", "data-editor": "{editor}",
                    div { class: "ui-page-heading",
                        h1 { id: "ui-page-title", tabindex: "-1", "{title}" }
                        {actions}
                    }
                    {children}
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
.ui-main > *,.ui-page-heading > * { max-inline-size: 100% }
.ui-shell { --ui-gutter: var(--space-8); --ui-cols: 12; --ui-gap: var(--space-4);
  --nav-track: var(--layout-sidebar); display: grid; grid-template-columns: var(--nav-track) minmax(0,1fr);
  min-block-size: 100dvh; isolation: isolate; background: var(--canvas) }
.ui-skip:focus { position: fixed; inset: var(--space-2) auto auto var(--space-2); z-index: var(--layer-popover); background: var(--surface); padding: var(--space-3) }
.ui-permanent { position: sticky; inset-block-start: 0; block-size: 100dvh; min-inline-size: 0; container: rail / inline-size }
.ui-sidebar { block-size: 100%; display: flex; flex-direction: column; background: var(--surface); border-inline-end: 1px solid var(--border) }
.ui-brand { display: flex; align-items: center; gap: var(--space-2); padding-inline: var(--space-5);
  min-block-size: var(--layout-bar); font: var(--type-heading); font-weight: 700; letter-spacing: var(--tracking-heading) }
.ui-nav-scroll,.ui-settings { padding: var(--space-3) }
.ui-nav-scroll { flex: 1; overflow: auto; display: flex; flex-direction: column; gap: var(--space-5) }
.ui-nav-head button,.ui-nav-link { display: flex; gap: var(--space-3); align-items: center; inline-size: 100%; padding-inline: var(--space-3) }
.ui-nav-head button { justify-content: space-between }
.ui-nav-link { min-block-size: var(--space-10); text-decoration: none; color: var(--text); border-radius: var(--radius-control);
  font: var(--type-label); letter-spacing: var(--tracking-label) }
.ui-nav-count { margin-inline-start: auto }
.ui-nav-items { display: grid; gap: var(--space-2); padding-block-start: var(--space-1) }
.ui-nav-items[data-expanded=false] { display: none }
.ui :is(.ui-nav-link,.ui-network,.ui-nav-head button,.ui-bar summary):hover { background: var(--raised) }
.ui .ui-nav-link[aria-current=page],.ui .ui-nav-link:active { color: var(--accent); background: var(--selected); box-shadow: inset 3px 0 var(--accent) }
.ui .ui-nav-link:dir(rtl)[aria-current=page] { box-shadow: inset -3px 0 var(--accent) }
.ui-navigation .ui-sidebar { border: 0 }
.ui-navigation .ui-panel-body { padding: 0 }
.ui-workspace { container: workspace / inline-size; background: var(--canvas) }
.ui-bar,.ui-crumbs,.ui-ancestors,.ui-network,.ui-search,.ui-bar-extra,.ui-page-heading {
 display: flex; align-items: center; gap: var(--space-3); flex-wrap: wrap }
.ui-bar { position: sticky; inset-block-start: 0; z-index: var(--layer-sticky); padding: var(--space-2) var(--ui-gutter);
  min-block-size: var(--layout-bar); background: var(--surface); border-bottom: 1px solid var(--border) }
.ui-bar > *, .ui-crumbs > *, .ui-ancestors > *, .ui-bar-extra > * { max-inline-size: 100% }
@supports not ((position-area:bottom) and (anchor-scope:--ui-tip)) {
 .ui-bar-extra .ui-btn[data-square]::after { inset-inline-end: 0 }
 :is(.ui-desktop-toggle,.ui-mobile-toggle) .ui-btn[data-square]::after { inset-inline-start: 0 }
}
.ui-bar :is(summary,.ui-search) { position: relative }
.ui-bar summary:is(:hover,:focus-visible)::after { content: attr(aria-label); position: absolute;
  inset-block-start: calc(100% + var(--space-1h)); inset-inline-end: 0; padding: var(--space-1h) var(--space-2);
  inline-size: max-content; max-inline-size: 40vw; color: var(--text); background: var(--raised);
  border-radius: var(--radius-control); border: 1px solid var(--edge);
  font: var(--type-caption); letter-spacing: var(--tracking-caption) }
.ui-bar details[open] summary::after { display: none }
.ui-crumbs span { color: var(--muted) }
.ui-crumbs a { color: var(--text); text-decoration: none }
.ui-network { min-block-size: var(--size-md); padding-inline: var(--space-2); gap: var(--space-2) }
.ui-network:active { background: var(--selected); color: var(--accent) }
.ui-search { margin-inline-start: auto; gap: var(--space-2); color: var(--muted); background: var(--canvas); font: var(--type-body); letter-spacing: var(--tracking-body) }
.ui-search kbd { margin-inline-start: auto }
.ui-bar details { position: relative }
.ui-bar summary { display: grid; place-items: center; border-radius: var(--radius-control); list-style: none }
.ui-top-menu { display: none }
.ui-bar details[open] > .ui-top-menu { position: absolute; inset-block-start: calc(100% + var(--space-1)); inset-inline-end: 0; z-index: var(--layer-popover);
 display: grid; width: max-content; max-width: min(240px, 85vw); padding: var(--space-2); border: 1px solid var(--edge);
 border-radius: var(--radius-panel); background: var(--surface); box-shadow: var(--shadow-menu); animation: ui-pop var(--motion-base) var(--ease-standard) }
.ui-bar details.ui-short-crumbs[open] > .ui-top-menu { inset-inline: 0 auto }
.ui-mobile-toggle,.ui-short-crumbs,.ui-bar-more { display: none }
.ui-main { padding: var(--ui-gutter); max-inline-size: var(--layout-main); margin-inline: auto; display: grid; grid-template-columns: minmax(0,1fr); gap: var(--space-6) }
.ui-main[data-editor=true] { max-inline-size: none }
.ui-page-heading { justify-content: space-between; gap: var(--space-2) }
.ui-grid { display: grid; grid-template-columns: repeat(var(--ui-cols),minmax(0,1fr)); gap: var(--ui-gap) }
@media (width >= 1200px) { .ui-shell[data-collapsed=true] { --nav-track: var(--layout-rail) } }
@media (width < 1200px) {
  .ui-shell { --nav-track: var(--layout-rail); --ui-gutter: var(--space-6); --ui-cols: 8 }
  .ui-desktop-toggle,.ui-ancestors { display: none }
  .ui-short-crumbs { display: block }
}
@container rail (width <= 64px) {
  .ui-permanent .ui-nav-name,.ui-nav-count,.ui-nav-head { display: none }
  .ui-permanent .ui-nav-link,.ui-brand { padding: 0; justify-content: center }
  .ui-nav-items[data-expanded=false] { display: grid }
}
@media (width < 960px) {
 .ui-search span,.ui-search kbd,.ui-bar-extra { display: none }
 .ui-search:is(:hover,:focus-visible) span { display:block; position:absolute; inset-block-start:calc(100% + var(--space-1h));
  background:var(--raised); padding:var(--space-1h) var(--space-2); color:var(--text); border-radius:var(--radius-control);
  font:var(--type-caption); letter-spacing:var(--tracking-caption) }
 .ui-search { padding: 0; inline-size: max(var(--ui-target),var(--size-md)); justify-content: center }
 .ui-bar-more { display: block }
}
@media (width < 768px) {
  .ui-shell { grid-template-columns: minmax(0,1fr); --ui-gutter: var(--space-4); --ui-cols: 4; --ui-gap: var(--space-3) }
  .ui-permanent,.ui-crumbs strong { display: none }
  .ui-mobile-toggle { display: inline-flex }
  .ui-page-heading { flex-direction: column; align-items: flex-start }
  .ui-bar { gap: var(--space-2); max-block-size: 45dvh; overflow: auto }
  .ui-bar:has(details[open]) { overflow: visible }
  .ui-bar details[open] > .ui-top-menu { position: fixed; inset: auto var(--space-4); max-inline-size: calc(100% - var(--space-8)); width: auto }
  .ui-bar details.ui-short-crumbs[open] > .ui-top-menu { inset-inline: var(--space-4) }
  .ui-workspace :where([tabindex],a,button,input,textarea,select,summary) { scroll-margin-block-start: calc(45dvh + var(--space-1)) }
}
@container workspace (width < 560px) {
  .ui-bar { --button-track: max(var(--ui-target),var(--size-md)); display: grid;
    grid-template-columns: var(--button-track) minmax(0,1fr) var(--button-track) fit-content(36%) }
  .ui-bar > .ui-network { justify-self: start; padding-inline: var(--space-1); gap: var(--space-1) }
  .ui-bar > .ui-badge { grid-column: 4; justify-self: end; min-inline-size: 0 }
  .ui-bar > .ui-connection { grid-column: 1 / 3; grid-row: 2 }
  .ui-bar > .ui-search { grid-column: 3; grid-row: 2 }
  .ui-bar > .ui-bar-more { grid-column: 4; grid-row: 2; justify-self: end }
  .ui-bar > .ui-search:is(:hover,:focus-visible) span { inset-inline-end: 0 }
}
@media (pointer: coarse) { .ui-nav-link, .ui-network,.ui-shell-action,.ui-cancel { min-block-size: var(--size-lg) }
  .ui-nav-scroll,.ui-settings { padding-inline: var(--space-2) } }
@media (max-height: 480px) { .ui-bar { position: static } }
"#;
