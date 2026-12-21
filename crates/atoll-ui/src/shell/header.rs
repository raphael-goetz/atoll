use super::*;
use crate::AtollWordmark;

/// The compact island and wordmark pair used in the shell and sign-in header.
/// The two decorative drawings share one accessible name.
#[component]
pub fn StudioBrand() -> Element {
    rsx! {
        div { class: "ui-brand",
            IslandMark {}
            AtollWordmark { size: 16, decorative: true }
            span { class: "ui-sr-only", "Atoll Studio" }
        }
    }
}

#[component]
fn Actions(on_action: EventHandler<ShellAction>, connected: bool) -> Element {
    rsx! {
        Button { label: ASSISTANT_NAME, variant: ButtonVariant::Quiet, icon: Glyph::Assistant, disabled: !connected,
            on_press: move |_| on_action.call(ShellAction::Assistant) }
        Button { label: "Activity", variant: ButtonVariant::Quiet, icon: Glyph::Activity, icon_only: true, size: ControlSize::Small,
            on_press: move |_| on_action.call(ShellAction::Activity) }
    }
}

// Existing destinations have no description field. Give the standard Studio
// glyphs useful defaults and let callers override them by URL.
fn description<'a>(
    link: &Destination,
    group: &'a str,
    descriptions: &'a BTreeMap<String, String>,
) -> &'a str {
    descriptions.get(&link.href).map_or_else(
        || match link.icon {
            Glyph::Overview => "Network health and activity",
            Glyph::Servers => "Groups and running instances",
            Glyph::Terminal => "Commands and diagnostics",
            Glyph::Map => "Worlds and map previews",
            Glyph::Players => "Profiles and sessions",
            Glyph::Settings => "Workspace preferences",
            _ => group,
        },
        String::as_str,
    )
}

#[component]
pub(super) fn Directory(
    groups: Vec<NavGroup>,
    route: String,
    descriptions: BTreeMap<String, String>,
    on_follow: EventHandler<()>,
) -> Element {
    let navigate = try_consume_context::<ShellNavigation>();
    rsx! {
        nav { class: "ui-directory", aria_label: "Workspace pages", onkeydown: keyboard::travel,
            for group in groups.iter().filter(|group| !group.links.is_empty()) {
                section { key: "{group.id}", aria_label: group.name.clone(),
                    h2 { class: "ui-eyebrow", "{group.name}" }
                    for link in &group.links {
                        a { key: "{link.href}", href: link.href.clone(), aria_current: (route == link.href).then_some("page"),
                            onclick: {
                                let href = link.href.clone();
                                move |event| { if follow(event, &href, navigate) { on_follow.call(()); } }
                            },
                            span { class: "ui-directory-icon", Icon { glyph: link.icon, size: 24 } }
                            span {
                                strong { "{link.name}" }
                                span { class: "ui-directory-detail", {description(link, &group.name, &descriptions)} }
                            }
                            if let Some(count) = &link.count { Badge { label: count.clone() } }
                        }
                    }
                }
            }
        }
    }
}

// A disclosure of ordinary links, not an ARIA application menu. Preserve
// native Tab order and modified link clicks. Escape returns to the summary.
#[component]
fn Explore(
    id: String,
    groups: Vec<NavGroup>,
    route: String,
    descriptions: BTreeMap<String, String>,
) -> Element {
    let mut open = use_signal(|| false);
    let focus_root = id.clone();
    let trigger = format!("{id}-trigger");
    let summary = trigger.clone();
    let menu = format!("{id}-pages");
    let arrow_menu = menu.clone();
    rsx! {
        details { class: "ui-explore", id, open: open(),
            onfocusout: move |event| {
                if keyboard::left(event, &focus_root) { open.set(false); }
            },
            onkeydown: move |event| {
                if open() && keyboard::owns(&event) && event.key() == Key::Escape {
                    event.prevent_default();
                    event.stop_propagation();
                    open.set(false);
                    crate::focus_id(&trigger);
                }
            },
            summary { id: "{summary}", aria_expanded: "{open}", aria_controls: "{menu}",
                onclick: move |event| {
                    event.prevent_default();
                    crate::focus_id(&summary);
                    open.toggle();
                },
                onkeydown: move |event| {
                    if keyboard::owns(&event) && matches!(event.key(), Key::ArrowUp | Key::ArrowDown) {
                        event.prevent_default();
                        open.set(true);
                        focus_edge(arrow_menu.clone(), event.key());
                    }
                },
                "Explore" Icon { glyph: Glyph::ChevronDown }
            }
            div { id: menu, class: "ui-top-menu",
                Directory { groups, route, descriptions, on_follow: move |_| open.set(false) }
            }
        }
    }
}

fn focus_edge(_id: String, _key: Key) {
    #[cfg(target_arch = "wasm32")]
    spawn(async move {
        gloo_timers::future::TimeoutFuture::new(0).await;
        if let Some(menu) = web_sys::window()
            .and_then(|w| w.document())
            .and_then(|doc| doc.get_element_by_id(&_id))
        {
            keyboard::move_focus(&menu, _key);
        }
    });
}

#[component]
fn NetworkButton(name: String, on_press: EventHandler<()>) -> Element {
    rsx! {
        button { class: "ui-network", r#type: "button", aria_label: "Switch network, {name}", title: name.clone(),
            aria_haspopup: "dialog", onclick: move |_| on_press.call(()),
            span { class: "ui-nav-label", "{name}" }
            Icon { glyph: Glyph::ChevronDown }
        }
    }
}

/// Workspace header. Pass `groups` to use the built-in mobile sheet. Without
/// them, `on_menu` continues to delegate the sheet to the caller. The optional
/// wordmark replaces the default island and name. Set `scrolled` when the
/// owning scroll region moves away from its start. Use `id` to supply a stable
/// prefix for disclosure IDs. `initially_open` starts with the mobile sheet
/// visible. Supply `external_menu_open` for a caller-owned sheet. [`AppShell`]
/// supplies its own ID, `sidebar_id` and scroll state.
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
    wordmark: Option<Element>,
    id: Option<String>,
    sidebar_id: Option<String>,
    external_menu_open: Option<bool>,
    groups: Option<Vec<NavGroup>>,
    settings: Option<Destination>,
    #[props(default)] descriptions: BTreeMap<String, String>,
    #[props(default)] route: String,
    #[props(default)] scrolled: bool,
    #[props(default)] initially_open: bool,
) -> Element {
    let mut mobile = use_signal(|| initially_open && groups.is_some());
    let connected = connection.is_connected();
    let tools = tools.unwrap_or_else(|| rsx! {
        Actions { connected, on_action: move |action| { mobile.set(false); on_action.call(action); } }
    });
    let wordmark = wordmark.unwrap_or_else(|| rsx! { StudioBrand {} });
    let id = id.unwrap_or_else(|| format!("ui-bar-{}", dioxus::core::current_scope_id().0));
    let managed = groups.is_some();
    let mut groups = groups.unwrap_or_default();
    if let Some(settings) = settings {
        groups.push(NavGroup {
            id: format!("{id}-settings"),
            name: "Preferences".into(),
            links: vec![settings],
        });
    }
    let switch = move |_| {
        mobile.set(false);
        on_action.call(ShellAction::SwitchNetwork);
    };
    rsx! {
        header { class: "ui-bar", "data-scrolled": "{scrolled}", "data-managed": "{managed}",
            div { class: "ui-bar-row",
                div { class: "ui-bar-brand",
                    {wordmark}
                    span { class: "ui-desktop-toggle",
                        Button { label: if collapsed { "Expand sidebar" } else { "Collapse sidebar" }, variant: ButtonVariant::Quiet,
                            icon: Glyph::Menu, icon_only: true, expanded: !collapsed, controls: sidebar_id, on_press: on_collapse }
                    }
                }
                div { class: "ui-bar-center",
                    NetworkButton { name: scope.network.clone(), on_press: switch }
                    if groups.iter().any(|group| !group.links.is_empty()) {
                        Explore { id: "{id}-explore", groups: groups.clone(), route: route.clone(), descriptions: descriptions.clone() }
                    }
                }
                div { class: "ui-bar-end",
                    if !mobile() { div { class: "ui-bar-extra", {tools.clone()} } }
                    button { class: "ui-search", r#type: "button", aria_label: "Search commands and groups",
                        title: "Search commands and groups", aria_keyshortcuts: "Control+k Meta+k", aria_haspopup: "dialog",
                        onclick: move |_| on_search.call(()),
                        Icon { glyph: Glyph::Search }
                        span { "Search" } kbd { "⌘ / Ctrl K" }
                    }
                    button { class: "ui-mobile-toggle", r#type: "button", aria_label: "Open navigation",
                        aria_haspopup: "dialog",
                        aria_expanded: if managed { Some(mobile().to_string()) } else { external_menu_open.map(|open| open.to_string()) },
                        aria_controls: managed.then(|| format!("{id}-sheet")),
                        onclick: move |_| {
                            if managed { mobile.set(true); }
                            on_menu.call(());
                        },
                        Icon { glyph: Glyph::Menu, size: 24 }
                    }
                }
            }
            Breadcrumbs { ancestors: ancestors.clone(), current: current.clone() }
            div { class: "ui-bar-scope",
                span { class: "ui-mobile-context", "{scope.network}" }
                Badge { label: scope.environment }
            }
            ConnectionStatus { connection }
        }
        if mobile() {
            Drawer { id: "{id}-sheet", title: "Navigation", kind: DrawerKind::Navigation, on_dismiss: move |_| mobile.set(false),
                div { class: "ui-nav-sheet",
                    NetworkButton { name: scope.network, on_press: switch }
                    if !ancestors.is_empty() { Breadcrumbs { ancestors, current, on_follow: move |_| mobile.set(false) } }
                    Directory { groups, route, descriptions, on_follow: move |_| mobile.set(false) }
                    div { class: "ui-row", {tools} }
                    Button { label: "Search", icon: Glyph::Search, variant: ButtonVariant::Primary,
                        on_press: move |_| { mobile.set(false); on_search.call(()); } }
                }
            }
        } else if managed {
            div { id: "{id}-sheet", hidden: true }
        }
    }
}
