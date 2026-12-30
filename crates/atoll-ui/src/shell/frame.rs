//! Single-row frame for a Studio workspace whose pages own their headings.
//! The gallery's general-purpose AppShell also supports grouped directories
//! and a dockable inspector. Studio keeps those functions on individual pages.
use super::*;
use crate::page::CopyField;

fn remember(recent: &mut Vec<CommandIntent>, intent: CommandIntent) {
    recent.retain(|entry| entry != &intent);
    recent.insert(0, intent);
    recent.truncate(5);
}

// Keep only the intent. Names, links and availability are taken from the
// current authorized list each time. No session data survives a scope change.
fn with_recent(mut commands: Vec<Command>, recent: &[CommandIntent]) -> Vec<Command> {
    for intent in recent {
        if let Some(item) = commands.iter().find(|c| {
            &c.intent == intent && !matches!(c.group.as_str(), "Operations" | "Developer console")
        }) {
            let mut item = item.clone();
            item.id = format!("recent-{}", item.id);
            if matches!(item.group.as_str(), "Do" | "Go to" | "Account") {
                item.context.clear();
            }
            item.group = "You did this lately".into();
            commands.push(item);
        }
    }
    commands
}

/// What a person at the address would run into. The ordinary state is silence.
/// `door` is the sentence of a network that does not let everyone in.
fn join_hint(local_only: bool, door: Option<String>) -> Option<String> {
    let place = local_only.then(|| "Only from this computer.".to_owned());
    let hints: Vec<_> = door.into_iter().chain(place).collect();
    (!hints.is_empty()).then(|| hints.join(" "))
}

#[component]
fn Places(
    links: Vec<Destination>,
    current: String,
    settings: Destination,
    address: Option<String>,
    local_only: bool,
    door: Option<String>,
    share: Option<String>,
    on_follow: EventHandler<()>,
) -> Element {
    let navigate = try_consume_context::<ShellNavigation>();
    rsx! {
        nav { class: "ui-sidebar ui-places", aria_label: "Primary", onkeydown: keyboard::travel,
            div { class: "ui-nav-scroll",
                for link in links {
                    NavLink { key: "{link.href}", link: link.clone(), current: current.clone(), on_follow }
                }
            }
            div { class: "ui-settings",
                if let Some(value) = address.filter(|s| !s.trim().is_empty()) {
                    CopyField { label: "Players join at", value, compact: true,
                        hint: join_hint(local_only, door) }
                    if let Some(href) = share.filter(|_| local_only) {
                        a { class: "ui-share", href: href.clone(),
                            onclick: move |event| {
                                if follow(event, &href, navigate) { on_follow.call(()); }
                            },
                            "Let friends join" }
                    }
                }
                NavLink { link: settings, current, on_follow }
            }
        }
    }
}

#[component]
pub(super) fn StudioHeader(
    home: String,
    network: Element,
    tools: Element,
    notice: Option<Element>,
    open: bool,
    /// The highest number in the menu, which a phone hides behind a button.
    waiting: Option<u64>,
    on_menu: EventHandler<()>,
    on_search: EventHandler<()>,
) -> Element {
    let navigate = try_consume_context::<ShellNavigation>();
    let label = waiting.map_or_else(
        || "Open navigation".to_owned(),
        |count| format!("Open navigation, {count}"),
    );
    rsx! {
        header { class: "ui-studio-header",
            div { class: "ui-studio-row",
                div { class: "ui-studio-brand",
                    button { class: "ui-mobile-toggle", r#type: "button", aria_label: label,
                        aria_haspopup: "dialog", aria_expanded: "{open}",
                        onclick: move |_| on_menu.call(()), Icon { glyph: Glyph::Menu, size: 20 }
                        if let Some(count) = waiting { Badge { label: count.to_string() } } }
                    a { aria_label: "Atoll home", href: home.clone(),
                        onclick: move |event| { follow(event, &home, navigate); },
                        StudioBrand {}
                    }
                    div { class: "ui-studio-network", {network} }
                }
                button { id: "ui-find", class: "ui-find", r#type: "button", aria_label: "Find a page, a player or an action",
                    aria_keyshortcuts: "Control+k Meta+k /", aria_haspopup: "dialog",
                    onclick: move |_| on_search.call(()),
                    Icon { glyph: Glyph::Search }
                    span { "Find a page, a player or an action" }
                    kbd { "⌘ K" }
                }
                div { class: "ui-studio-tools", {tools} }
            }
            {notice}
        }
    }
}

/// A flat workspace. Supply only authorized places, a separate Settings link,
/// the committed location and the matching place href as `current`.
#[component]
pub fn StudioFrame(
    title: String,
    home: String,
    location: String,
    current: String,
    network: Element,
    tools: Element,
    notice: Option<Element>,
    links: Vec<Destination>,
    settings: Destination,
    address: Option<String>,
    #[props(default)] local_only: bool,
    door: Option<String>,
    /// Page that explains how to let other computers in, for people who may.
    share: Option<String>,
    commands: Vec<Command>,
    palette_open: Option<Signal<bool>>,
    palette_query: Option<Signal<String>>,
    search_status: Option<String>,
    #[props(default)] on_shortcuts: EventHandler<()>,
    on_command: EventHandler<CommandIntent>,
    fallback: Option<Callback<String, Option<Command>>>,
    #[props(default)] editor: bool,
    children: Element,
) -> Element {
    let mut menu = use_signal(|| false);
    let local = use_signal(|| false);
    let mut palette = palette_open.unwrap_or(local);
    let mut recent = use_signal(Vec::new);
    #[cfg(target_arch = "wasm32")]
    {
        use_shortcut(palette);
        shortcuts::use_keys(palette, links.clone(), on_shortcuts);
        let mut previous = use_signal(|| location.clone());
        use_effect(use_reactive((&location,), move |(location,)| {
            if *previous.peek() != location {
                previous.set(location);
                menu.set(false);
                palette.set(false);
                spawn(async {
                    gloo_timers::future::TimeoutFuture::new(0).await;
                    // Not the heading: a page replaces it when its data
                    // arrives, and the focus would fall back to the document.
                    crate::focus_id("ui-page-title");
                });
            }
        }));
    }
    // Home counts what waits for somebody, with the Inbox in it. Adding the
    // numbers would count the same person twice.
    let waiting = links
        .iter()
        .filter_map(|link| link.count.as_ref()?.parse::<u64>().ok())
        .max();
    rsx! {
        div { class: "ui-shell ui-studio",
            SkipLink {}
            StudioHeader { home, network, tools, notice, open: menu(), waiting,
                on_menu: move |_| menu.set(true), on_search: move |_| palette.set(true) }
            div { class: "ui-permanent",
                Places { links: links.clone(), current: current.clone(), settings: settings.clone(),
                    address: address.clone(), local_only, door: door.clone(), share: share.clone(), on_follow: |_| {} }
            }
            div { class: "ui-workspace",
                main { class: "ui-main", id: "ui-page-title", tabindex: "-1", aria_label: title,
                    "data-editor": "{editor}", {children} }
            }
            if menu() {
                Drawer { id: "ui-places-drawer", kind: DrawerKind::Navigation, title: "Navigation",
                    on_dismiss: move |_| menu.set(false),
                    Places { links, current, settings, address, local_only, door, share, on_follow: move |_| menu.set(false) }
                }
            }
            if palette() {
                CommandPalette { id: "ui-commands", studio: true, fallback, query: palette_query, search_status,
                    commands: with_recent(commands, &recent.read()),
                    on_dismiss: move |_| palette.set(false),
                    on_select: move |intent: CommandIntent| {
                        remember(&mut recent.write(), intent.clone());
                        palette.set(false);
                        on_command.call(intent);
                    } }
            }
        }
    }
}

pub(crate) const CSS: &str = r#"
.ui-studio-header { grid-column:1/-1; background:var(--canvas); border-block-end:1px solid var(--border);
  z-index:var(--layer-sticky); position:relative }
.ui-studio-row { display:grid; grid-template-columns:minmax(0,1fr) min(32vw,28.75rem) minmax(0,1fr);
  min-block-size:calc(var(--layout-bar) - 1px); align-items:center; padding-inline:var(--space-5); gap:var(--space-4) }
.ui-studio-brand,.ui-studio-tools,.ui-find { display:flex; align-items:center }
.ui-studio-brand { gap:var(--space-4) }
.ui-studio-brand > a { color:var(--text); flex:none }
.ui-studio-brand .ui-mark { inline-size:1.75rem; block-size:1.75rem }
.ui-studio-network { padding-inline-start:var(--space-4); border-inline-start:1px solid var(--border); color:var(--muted) }
.ui-studio-network:empty { display:none }
.ui-studio-network > span { display:block; white-space:nowrap; text-overflow:ellipsis; overflow:hidden }
.ui-studio-network .ui-popover-root { display:flex }
.ui-studio-network .ui-btn { max-inline-size:100% }
.ui-studio-tools { gap:var(--space-1); justify-content:end }
.ui-studio-tools > #studio-account { flex:none; inline-size:var(--ui-target) }
.ui-studio-tools > .ui-btn,.ui-studio-tools .ui-popover-root > .ui-btn { padding-inline:.5rem; min-inline-size:var(--ui-target) }
.ui-studio-tools #studio-account-trigger { color:light-dark(var(--on-action),var(--text)); background:var(--game-accent);
  min-block-size:var(--ui-target); inline-size:var(--ui-target); padding:0; justify-content:center }
.ui-studio-tools #studio-account-panel { gap:var(--space-4) }
.ui-studio-tools #studio-account-panel .ui-theme-picker { margin-inline-start:0 }
.ui-find { width:100%; min-block-size:max(36px,var(--ui-target)); gap:.625rem; padding-inline:.75rem;
  font:inherit; text-transform:none; color:var(--muted); background:var(--canvas-band); border:1px solid var(--border) }
.ui-find:is(:hover,:focus-visible) { color:var(--text); border-color:var(--edge) }
.ui-find span { white-space:nowrap; overflow:hidden; text-overflow:ellipsis }
.ui-find kbd { margin-inline-start:auto; font-size:.75rem; border:0; background:none; padding:0 }
.ui-places { background:var(--canvas); padding-block:var(--space-1) }
.ui-places .ui-nav-scroll { gap:2px }
.ui-places .ui-nav-link { padding-inline:.5rem .75rem; border-inline-start-width:3px; color:var(--edge-strong);
  font:400 .9375rem/1.4667 var(--font-body) }
.ui-places .ui-nav-link { transition:none }
.ui-places .ui-nav-link:is([aria-current],:active) { border-inline-start-color:var(--series-1); color:var(--text); background:var(--raised); font-weight:600 }
.ui-places:has(.ui-nav-link:active) .ui-nav-link[aria-current]:not(:active) {
  border-inline-start-color:transparent; color:var(--edge-strong); background:transparent; font-weight:400 }
:is(.ui-places .ui-nav-count,.ui-studio-brand .ui-mobile-toggle) .ui-badge { background:var(--tag-yellow); color:var(--on-tag-yellow); border:0 }
.ui-places .ui-settings { border:0; display:grid; gap:var(--space-3); grid-template-columns:minmax(0,1fr) }
.ui-places .ui-share { padding-inline-start:.75rem; font:400 .8125rem/1.46 var(--font-body) }
.ui-studio .ui-main { margin-inline:0 auto; padding-block-start:var(--space-8) }
/* The page scrolls, so its parts keep their full height. Without this a
   part with its own horizontal scrolling collapses to its scrollbar. */
:where(.ui-studio .ui-main) > :where(*) { flex-shrink:0 }
/* A grid or column must not turn a single action into a full-width bar. */
:where(.ui-studio .ui-main) .ui-btn:where(:not([data-full],[data-square])) {
  justify-self:start; inline-size:fit-content }
/* Route changes move reading focus to the heading or its fallback region.
   Interactive controls, including editable fields, retain their own focus ring. */
.ui-studio #ui-page-title[tabindex="-1"]:focus,.ui-studio h1[tabindex="-1"]:focus {
  outline:none; caret-color:transparent }
.ui-studio .ui-main > :is(.ui-page-head,.ui-page-tabs) { margin-block-end:0 }
.ui-studio .ui-main > :is(.ui-page-row,.ui-thing) + .ui-page-row { margin-block-start:calc(-1 * var(--space-6)) }
.ui-studio .ui-main:has(.ui-side-panel) { max-inline-size:none }
.ui-studio-notice { padding:.375rem var(--space-4); background:var(--warning-soft); color:var(--warning); text-align:center }
@container rail (width <= 64px) {
  .ui-places :is(.ui-copy-field,.ui-share) { display:none }
  .ui-places .ui-nav-link:is(:hover,:focus-visible) .ui-nav-name { inset-inline-start:var(--layout-rail); z-index:var(--layer-popover) }
}
@media (width >= 1200px) { .ui-studio { --ui-gutter:var(--space-10) } }
@media (width < 1024px) {
  .ui-studio-row { grid-template-columns:minmax(0,1fr) auto auto; padding-inline:.75rem; gap:.5rem }
  .ui-find { padding:0; justify-content:center; background:none; border:0; color:var(--text) }
  .ui-find span,.ui-find kbd { display:none }
}
@media (width < 768px) {
  /* The popover wrapper can shrink to zero even though its trigger cannot.
     Reserve the controls first and give only the brand the leftover room. */
  .ui-studio-row { --header-target:max(44px,var(--ui-target)); display:flex; padding-inline:.5rem; gap:.25rem }
  .ui-studio-brand { flex:1 1 0; gap:.25rem }
  .ui-studio-row > .ui-find,.ui-studio-tools > #studio-account,.ui-studio-tools > #studio-assistant-open,
  .ui-studio-brand > .ui-mobile-toggle,.ui-studio-brand > .ui-studio-network {
    flex:none; inline-size:var(--header-target); min-inline-size:var(--header-target) }
  .ui-studio-tools #studio-account-trigger,.ui-studio-tools > #studio-assistant-open,
  .ui-studio-row > .ui-find,.ui-studio-brand > .ui-mobile-toggle {
    min-block-size:var(--header-target); padding:0 }
  .ui-studio-tools #studio-account-trigger { inline-size:100% }
  .ui-studio-brand .ui-mobile-toggle { position:relative }
  .ui-studio-brand .ui-mobile-toggle .ui-badge { position:absolute; inset-block-start:0; inset-inline-end:0;
    min-block-size:0; padding:0 .3125rem; font-size:.6875rem; line-height:1.125rem; pointer-events:none }
  .ui-studio-brand .ui-wordmark { display:none }
  .ui-studio-tools #studio-assistant-open .ui-btn-text,.ui-studio-network .ui-popover-root > button .ui-btn-text {
    position:absolute; inline-size:1px; block-size:1px; overflow:hidden; clip-path:inset(50%) }
  .ui-studio-network:not(:has(.ui-popover-root)) { display:none }
  .ui-studio-brand .ui-studio-network { padding:0; border:0 }
  .ui-studio-network .ui-popover-root > button { padding:0; inline-size:var(--header-target); justify-content:center }
  .ui-studio-tools { flex:none; gap:.25rem }
  .ui-studio .ui-main { padding-block-start:var(--space-5) }
}
@media (width < 340px) { .ui-studio-brand > a { display:none } }
@media (height < 440px) { .ui-places :is(.ui-copy-field,.ui-share) { display:none } }
"#;

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use crate::page::PageHead;

    #[test]
    fn narrow_headers_reserve_the_account_wrapper_as_well_as_its_trigger() {
        let phone = CSS.split_once("@media (width < 768px)").unwrap().1;
        assert!(phone.contains(".ui-studio-brand { flex:1 1 0;"));
        assert!(phone.contains(".ui-studio-tools { flex:none;"));
        let controls = phone
            .split_once("flex:none; inline-size:var(--header-target)")
            .unwrap()
            .0;
        for id in [
            "#studio-account,",
            "#studio-assistant-open,",
            ".ui-find,",
            ".ui-mobile-toggle,",
            ".ui-studio-network {",
        ] {
            assert!(controls.contains(id), "Missing reserved space for {id}");
        }
        assert!(phone.contains("#studio-account-trigger { inline-size:100% }"));
    }

    #[test]
    fn the_menu_button_carries_the_highest_number_of_the_menu() {
        fn frame(counts: [Option<&str>; 2]) -> String {
            let mut dom = VirtualDom::new_with_props(
                |counts: [Option<String>; 2]| {
                    let [home, players] = counts;
                    let link = |name: &str, count| Destination {
                        name: name.into(),
                        href: format!("/{name}"),
                        count,
                        icon: Glyph::Home,
                    };
                    rsx! {
                        StudioFrame { title: "Home", home: "/Home", location: "/Home", current: "/Home",
                            network: rsx! {}, tools: rsx! {}, commands: vec![], on_command: |_| {},
                            links: vec![link("Home", home), link("Players", players)],
                            settings: link("Settings", None) }
                    }
                },
                counts.map(|count| count.map(str::to_owned)),
            );
            dom.rebuild_in_place();
            let html = dioxus::ssr::render(&dom);
            let button = html.split_once("class=\"ui-mobile-toggle\"").unwrap().1;
            button.split_once("</button>").unwrap().0.to_owned()
        }
        let button = frame([Some("4"), Some("3")]);
        assert!(button.contains("aria-label=\"Open navigation, 4\""));
        assert!(button.contains(">4</"), "{button}");
        let quiet = frame([None, None]);
        assert!(quiet.contains("aria-label=\"Open navigation\""));
        assert!(!quiet.contains("ui-badge"));
    }

    /// A scrolling table inside a full-height column would otherwise give up
    /// its height first and leave one unreadable strip.
    #[test]
    fn parts_of_a_page_never_shrink_to_fit_the_window() {
        assert!(CSS.contains(":where(.ui-studio .ui-main) > :where(*) { flex-shrink:0 }"));
    }

    /// The focus after a click on a link rests on this element, so a page
    /// that finishes loading must not take it away.
    #[test]
    fn the_focused_landmark_outlives_the_heading_of_a_loading_page() {
        use dioxus::core::Mutation;
        #[component]
        fn Frame() -> Element {
            let loaded = dioxus::core::generation() > 0;
            rsx! {
                StudioFrame { title: "Games", home: "/overview", location: "/games/hill", current: "/games",
                    network: rsx! {}, tools: rsx! {}, links: vec![], commands: vec![],
                    settings: Destination { name: "Settings".into(), href: "/settings".into(), count: None, icon: Glyph::Settings },
                    on_command: |_| {},
                    if loaded { PageHead { title: "Hill" } p { "Open to players" } }
                    else { p { "Loading the game" } PageHead { title: "Game" } }
                }
            }
        }
        let mut dom = VirtualDom::new(Frame);
        dom.rebuild_in_place();
        assert!(dioxus::ssr::render(&dom).contains("Loading the game"));
        dom.mark_dirty(ScopeId::APP);
        let edits = dom.render_immediate_to_vec().edits;
        let html = dioxus::ssr::render(&dom);
        assert!(html.contains("Open to players") && !html.contains("Loading the game"));
        let main = html
            .split_once("<main")
            .unwrap()
            .1
            .split_once('>')
            .unwrap()
            .0;
        assert!(main.contains("id=\"ui-page-title\"") && main.contains("tabindex=\"-1\""));
        // A new landmark would get its name again. Only its content is new.
        assert!(!edits.iter().any(|edit| matches!(edit,
            Mutation::SetAttribute { name: "aria-label", value: dioxus::core::AttributeValue::Text(name), .. } if name == "Games")));
    }

    #[test]
    fn recently_used_commands_must_still_be_available() {
        let intent = CommandIntent::Navigate("/games".into());
        let mut recent = vec![intent.clone(), CommandIntent::Navigate("/reports".into())];
        remember(&mut recent, intent.clone());
        assert_eq!(recent.len(), 2);
        let game = Command {
            id: "games".into(),
            group: "Go to".into(),
            label: "Games".into(),
            context: String::new(),
            icon: Glyph::Play,
            shortcut: None,
            intent,
        };
        let offered = with_recent(vec![game.clone()], &recent);
        assert_eq!(offered.len(), 2);
        assert_eq!(offered[1].label, game.label);
        assert_eq!(offered[1].group, "You did this lately");
        assert!(with_recent(vec![], &recent).is_empty());
    }

    #[test]
    fn only_the_page_names_its_work_and_the_address_appears_above_settings() {
        let mut dom = VirtualDom::new(|| {
            rsx! {
                StudioFrame { title: "Home", home: "/overview", location: "/overview", current: "/overview",
                    network: rsx! { "Island" }, tools: rsx! { "Account" },
                    links: vec![Destination { name: "Home".into(), href: "/overview".into(), count: None, icon: Glyph::Overview }],
                    settings: Destination { name: "Settings".into(), href: "/settings".into(), count: None, icon: Glyph::Settings },
                    address: "play.example.org", commands: vec![], on_command: |_| {},
                    PageHead { title: "All servers are running" }
                }
            }
        });
        dom.rebuild_in_place();
        let html = dioxus::ssr::render(&dom);
        assert_eq!(html.matches("<h1").count(), 1);
        assert!(html.contains("<h1 tabindex=\"-1\""));
        assert!(html.contains("Atoll home") && html.contains("Island"));
        assert!(!html.contains("Breadcrumbs") && !html.contains("Connected"));
        assert!(html.find("play.example.org").unwrap() < html.find("href=\"/settings\"").unwrap());
        assert!(html.contains("Copy Players join at"));
        assert!(!html.contains("Only from this computer."));
    }

    #[test]
    fn a_door_that_is_not_open_to_everyone_stands_under_the_address() {
        assert_eq!(join_hint(false, None), None);
        let door = || Some("Closed for players.".to_owned());
        assert_eq!(join_hint(false, door()), door());
        assert_eq!(
            join_hint(true, door()).as_deref(),
            Some("Closed for players. Only from this computer.")
        );
    }

    #[test]
    fn the_local_join_warning_belongs_to_the_address_and_never_to_the_clipboard_value() {
        let mut dom = VirtualDom::new(|| {
            rsx! {
                Places { links: vec![], current: "/overview",
                    settings: Destination { name: "Settings".into(), href: "/settings".into(), count: None, icon: Glyph::Settings },
                    address: "127.0.0.1:25566", local_only: true, on_follow: |_| {} }
            }
        });
        dom.rebuild_in_place();
        let html = dioxus::ssr::render(&dom);
        assert!(html.contains("<code>127.0.0.1:25566</code>"));
        let warning = html.find("Only from this computer.").unwrap();
        assert!(html.find("</code>").unwrap() < warning);
        assert!(warning < html.find("href=\"/settings\"").unwrap());
        assert!(!html.contains("Let friends join"));
    }

    #[test]
    fn only_a_local_address_offers_the_way_to_let_friends_join() {
        #[component]
        fn Sample(local_only: bool) -> Element {
            rsx! {
                Places { links: vec![], current: "/overview",
                    settings: Destination { name: "Settings".into(), href: "/settings".into(), count: None, icon: Glyph::Settings },
                    address: "127.0.0.1", local_only, share: "/settings/joining", on_follow: |_| {} }
            }
        }
        let render = |local_only| {
            let mut dom = VirtualDom::new_with_props(Sample, SampleProps { local_only });
            dom.rebuild_in_place();
            dioxus::ssr::render(&dom)
        };
        let html = render(true);
        assert!(html.contains("href=\"/settings/joining\"") && html.contains("Let friends join"));
        assert!(!render(false).contains("Let friends join"));
    }
}
