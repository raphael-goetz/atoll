//! Native SSR fixtures. Each viewport is a real document so media queries,
//! sticky positioning, anchor links and ID references stay local to it.

use std::{fs, path::Path};

use anyhow::{Context, Result};
use atoll_ui::*;
use dioxus::prelude::*;

fn main() -> Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .context("missing workspace root")?;
    let dir = root.join("target/ui-gallery");
    write_gallery(root, &dir)?;
    println!("{}", dir.join("index.html").display());
    Ok(())
}

fn write_gallery(root: &Path, dir: &Path) -> Result<()> {
    fs::create_dir_all(dir).context("creating target/ui-gallery")?;
    for family in fs::read_dir(root.join("design/fonts"))? {
        let family = family?;
        if family.file_type()?.is_dir() {
            let target = dir.join("fonts").join(family.file_name());
            fs::create_dir_all(&target)?;
            for entry in fs::read_dir(family.path())? {
                let entry = entry?;
                fs::copy(entry.path(), target.join(entry.file_name()))?;
            }
        }
    }
    fs::write(
        dir.join("studio.css"),
        format!("{}\n{GALLERY_CSS}\n{}", stylesheet(), filter_css()),
    )?;
    let content = render(Catalog);
    for theme in [Theme::Dark, Theme::Light] {
        let page = document(theme, &content);
        fs::write(dir.join(format!("{}.html", theme.name())), page)?;
    }
    fs::write(
        dir.join("index.html"),
        document(Theme::Dark, &render(Preview)),
    )?;
    Ok(())
}

fn render(root: fn() -> Element) -> String {
    let mut dom = VirtualDom::new(root);
    dom.rebuild_in_place();
    dioxus::ssr::render(&dom)
}

fn document(theme: Theme, body: &str) -> String {
    format!(
        r#"<!doctype html>
<html lang="en" data-theme="{mode}"><head>
<meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1">
<meta name="color-scheme" content="{mode}">
<title>Atoll Studio · Component gallery</title>
<link rel="stylesheet" href="studio.css"></head>
<body class="ui">{body}</body></html>"#,
        mode = theme.name()
    )
}

#[component]
fn Preview() -> Element {
    rsx! {
        div { class: "gallery-preview",
            header {
                StudioBrand {}
                nav { aria_label: "Preview size and theme",
                    for (mode, icon) in [("dark", Glyph::Moon), ("light", Glyph::Sun)] {
                        div { class: "gallery-modes",
                            span { class:"ui-caption ui-row", Icon { glyph:icon } "{mode}" }
                            for (device, label) in [("desktop", "Desktop"), ("phone", "390 px"), ("mobile", "320 px")] {
                                a { href: "#{device}-{mode}", aria_label: "{label}, {mode}", "{label}" }
                            }
                        }
                    }
                }
            }
            for (id, name, source, width) in [
                ("desktop-dark","Desktop, dark","dark.html",1280),
                ("desktop-light","Desktop, light","light.html",1280),
                ("mobile-dark","320 pixels, dark","dark.html",320),
                ("mobile-light","320 pixels, light","light.html",320),
                ("phone-dark","390 pixels, dark","dark.html",390),
                ("phone-light","390 pixels, light","light.html",390),
            ] {
                section { key: "{id}", id, aria_label: name,
                    iframe { title: "Component gallery · {name}", src: source, width: "{width}", "loading":"lazy" }
                }
            }
        }
    }
}

fn scope() -> Scope {
    Scope {
        network: "Driftwood".into(),
        environment: "Preview".into(),
        target: "Lobby".into(),
    }
}

fn review() -> Review {
    Review {
        scope: scope(),
        action: "Restart Lobby".into(),
        effect: "184 players will return to the queue.".into(),
    }
}

fn commands() -> Vec<Command> {
    [
        (
            "groups",
            "Recent",
            "Open server groups",
            "Network",
            Glyph::Servers,
            CommandIntent::Navigate("#groups-title".into()),
        ),
        (
            "logs",
            "Recent",
            "Inspect logs",
            "Lobby",
            Glyph::Terminal,
            CommandIntent::Navigate("#operations".into()),
        ),
        (
            "review",
            "Operations",
            "Restart Lobby",
            "Review required",
            Glyph::Retry,
            CommandIntent::Review(review()),
        ),
    ]
    .map(|(id, group, label, context, icon, intent)| Command {
        id: id.into(),
        group: group.into(),
        label: label.into(),
        context: context.into(),
        icon,
        intent,
        shortcut: (id == "groups").then(|| "G".to_owned()),
    })
    .into()
}

fn link(name: &str, href: &str, icon: Glyph) -> Destination {
    Destination {
        name: name.into(),
        href: href.into(),
        icon,
        count: None,
    }
}

// One entry per family builds both the section index and the corresponding
// SSR example. Keep the anchors stable so review links survive new additions.
struct Family {
    id: &'static str,
    title: &'static str,
    icon: Glyph,
    example: fn() -> Element,
    description: &'static str,
    topic: &'static str,
}

const FAMILIES: &[Family] = &[
    Family {
        id: "foundation",
        title: "Foundations",
        icon: Glyph::Sun,
        example: FoundationGallery,
        description: "Type, colors and brand marks",
        topic: "Essentials",
    },
    Family {
        id: "controls",
        title: "Controls",
        icon: Glyph::Settings,
        example: ControlsGallery,
        description: "Buttons, fields and choices",
        topic: "Essentials",
    },
    Family {
        id: "forms",
        title: "Advanced forms",
        icon: Glyph::Files,
        example: FormsGallery,
        description: "Dates, uploads and validation",
        topic: "Authoring",
    },
    Family {
        id: "display",
        title: "Display and feedback",
        icon: Glyph::Activity,
        example: DisplayGallery,
        description: "Cards, progress and alerts",
        topic: "Essentials",
    },
    Family {
        id: "data",
        title: "Tables and charts",
        icon: Glyph::Overview,
        example: DataGallery,
        description: "Sortable rows and trends",
        topic: "Operations",
    },
    Family {
        id: "network",
        title: "Network views",
        icon: Glyph::Servers,
        example: NetworkGallery,
        description: "Player routes and server health",
        topic: "Operations",
    },
    Family {
        id: "navigation",
        title: "Navigation",
        icon: Glyph::Menu,
        example: NavigationExamples,
        description: "Sidebars, steps and page links",
        topic: "Layout",
    },
    Family {
        id: "overlays",
        title: "Overlays and toasts",
        icon: Glyph::Bell,
        example: OverlayExamples,
        description: "Menus, dialogs and notices",
        topic: "Essentials",
    },
    Family {
        id: "operations",
        title: "Code, console and live logs",
        icon: Glyph::Terminal,
        example: PanesGallery,
        description: "Drafts and command history",
        topic: "Operations",
    },
    Family {
        id: "editor",
        title: "Content editors",
        icon: Glyph::Files,
        example: EditorGallery,
        description: "Markdown, JSON and diffs",
        topic: "Authoring",
    },
    Family {
        id: "game",
        title: "Game maker",
        icon: Glyph::Box,
        example: GameGallery,
        description: "Inventories, chat and HUDs",
        topic: "Authoring",
    },
    Family {
        id: "comms",
        title: "Support & moderation",
        icon: Glyph::Shield,
        example: CommsGallery,
        description: "Tickets, reports and replies",
        topic: "Operations",
    },
    Family {
        id: "sections",
        title: "Page sections",
        icon: Glyph::Map,
        example: SectionsGallery,
        description: "Heroes, grids and footers",
        topic: "Layout",
    },
    Family {
        id: "motion",
        title: "Motion and media",
        icon: Glyph::Play,
        example: MotionGallery,
        description: "Transitions, slides and video",
        topic: "Layout",
    },
];

// Keep the original icon anchor as a supplementary foundation reference.
const ICONS: Family = Family {
    id: "icons",
    title: "Icon set",
    icon: Glyph::Box,
    example: IconGallery,
    description: "All glyphs at three sizes",
    topic: "Essentials",
};

fn sections() -> impl Iterator<Item = &'static Family> {
    FAMILIES.iter().chain([&ICONS])
}

fn topics() -> std::collections::BTreeSet<&'static str> {
    FAMILIES.iter().map(|family| family.topic).collect()
}

// Native option selection also works in local, unhydrated HTML. Derive both
// filter scopes from the same registry as the cards and sidebar links.
fn filter_css() -> String {
    topics().into_iter().map(|topic| {
        let links = sections()
            .filter(|family| family.topic == topic)
            .map(|family| format!(r##"[href="#{}"]"##, family.id))
            .collect::<Vec<_>>().join(",");
        format!(r#"
@media (width >= 1200px) {{
  #ui-primary:has(#family-filter option[value="{topic}"]:checked) #ui-nav-library .ui-nav-link:not(:is({links})) {{ display:none }}
}}
@media (width < 1200px) {{
  .gallery-index:has(#index-filter option[value="{topic}"]:checked) .ui-card:not(:has(.ui-stretched:is({links}))) {{ display:none }}
}}
"#)
    }).collect()
}

#[component]
fn FamilyFilter(id: String) -> Element {
    let options = std::iter::once(Choice::new("", "All families"))
        .chain(topics().into_iter().map(|topic| Choice::new(topic, topic)))
        .collect::<Vec<_>>();
    rsx! { Select { id, label: "Filter families", value: "", options, on_select: |_| {} } }
}

fn groups() -> Vec<NavGroup> {
    vec![NavGroup {
        id: "library".into(),
        name: "Library".into(),
        links: sections()
            .map(|family| link(family.title, &format!("#{}", family.id), family.icon))
            .collect(),
    }]
}

#[component]
fn Catalog() -> Element {
    rsx! {
        div { class: "gallery",
            output { id: "viewport", class: "ui-caption", "CSS viewport " }
            AppShell { title: "Component gallery", scope: scope(), route: "gallery", groups: groups(),
                sidebar_header: rsx! { FamilyFilter { id: "family-filter" } },
                descriptions: sections().map(|family| (format!("#{}", family.id), family.description.to_owned())).collect::<std::collections::BTreeMap<_,_>>(),
                settings: link("Back to top", "#ui-page-title", Glyph::ArrowUp),
                commands: commands(), on_command: |_| {}, connection: Connection::Connected, on_action: |_| {},
                ancestors: vec![link("Studio", "#ui-page-title", Glyph::Overview)],
                actions: rsx! { nav { class:"gallery-switch", aria_label:"Gallery theme",
                    a { href:"dark.html", Icon { glyph:Glyph::Moon } "Dark" }
                    a { href:"light.html", Icon { glyph:Glyph::Sun } "Light" }
                } },
                nav { class:"gallery-index ui-stack", aria_labelledby:"family-heading",
                    div { class:"ui-row",
                        h2 { id:"family-heading", "Component families" }
                        a { href:"#icons", Icon { glyph:Glyph::Box } "Icon set" }
                    }
                    FamilyFilter { id: "index-filter" }
                    div { class:"gallery-cards",
                        for Family { id, title, icon, description, .. } in FAMILIES {
                            Card { key:"{id}", title:*title, href:"#{id}", compact:true,
                                action:rsx! { Icon { glyph:*icon, size:20 } },
                                p { "{description}" }
                            }
                        }
                    }
                }
                for Family { id, title, example, .. } in sections() {
                    section { class:"ui-stack", id:*id, aria_labelledby:"gallery-{id}",
                        h2 { id:"gallery-{id}", "{title}" }
                        {example()}
                    }
                }
                a { href:"#ui-page-title", class:"ui-row", Icon { glyph:Glyph::ArrowUp } "Back to top" }
                p { class:"ui-caption", "Static examples with fictional data. Application actions are inactive." }
            }
        }
    }
}

#[component]
fn FoundationGallery() -> Element {
    rsx! {
        div { class:"gallery-foundation",
            div { class:"ui-stack",
                p { class:"ui-caption", "Display · Jersey 10" }
                p { class:"ui-display", "Driftwood Island" }
                p { "Explore a network of islands, from the first lobby to a live game." }
                code { "lobby-04 / 20.0 TPS" }
                div { class:"ui-row",
                    for tone in [TagTone::Neutral, TagTone::Red, TagTone::Blue, TagTone::Yellow, TagTone::Green, TagTone::Pink, TagTone::Amber] {
                        Tag { tone, label: "{tone:?}" }
                    }
                }
            }
            div { class:"ui-stack",
                p { class:"ui-caption", "Island mark and wordmark" }
                for size in [16_u16, 24, 32, 48] {
                    div { class:"ui-row",
                        IslandMark { size }
                        AtollWordmark { size }
                        code { "{size} px" }
                    }
                }
            }
        }
        h3 { "Theme controls" }
        p { "Use the theme links above to switch palettes. The controls below are static examples." }
        div { class:"gallery-themes",
            for (label, class, preference) in [
                ("Default", "", ThemePreference::Dark),
                ("Hover", "ui-preview-hover", ThemePreference::Light),
                ("Focus", "ui-preview-focus", ThemePreference::System),
                ("Active", "ui-preview-press", ThemePreference::Dark),
            ] {
                div { class:"ui-stack {class}",
                    span { class:"ui-caption", "{label}" }
                    ThemePicker { preference, on_change: |_| {} }
                    ThemeToggle { theme: if preference == ThemePreference::Light { Theme::Light } else { Theme::Dark }, on_change: |_| {} }
                }
            }
        }
    }
}

#[component]
fn IconGallery() -> Element {
    rsx! {
        div { class:"gallery-icons",
            for glyph in Glyph::ALL {
                div { class:"ui-caption",
                    div { class:"ui-row",
                        for size in [16_u16, 20, 24] { Icon { glyph:*glyph, size } }
                    }
                    "{glyph:?}"
                }
            }
        }
    }
}

#[component]
fn NavigationExamples() -> Element {
    rsx! {
        NavigationGallery {}
        h3 { "Connection states" }
        for connection in [Connection::Reconnecting {last_updated:"08:41 UTC".into()}, Connection::Offline {last_updated:"08:41 UTC".into()}] {
            TopBar { scope: scope(), connection, current: "Lobby", ancestors: vec![link("Servers","#groups-title",Glyph::Servers)],
                collapsed:true, on_collapse: |_| {}, on_menu: |_| {}, on_search: |_| {}, on_action: |_| {} }
        }
        div { class: "ui-row gallery-rail",
            div { class: "ui-permanent",
                Sidebar { id: "rail", groups: groups(), current: "#navigation", on_follow: |_| {} }
            }
            p { class: "ui-caption", "Collapsed navigation · 64 px" }
        }
    }
}

#[component]
fn OverlayExamples() -> Element {
    rsx! {
        OverlaysGallery {}
        h3 { "Search results and empty search" }
        div { class: "gallery-pair",
            CommandPalette { id:"palette", commands: commands(), on_select: |_| {}, on_dismiss: |_| {} }
            CommandPalette { id:"empty-palette", initial_query:"Cove", commands: commands(), on_select: |_| {}, on_dismiss: |_| {} }
        }
        h3 { id: "dialogs", "Review states and drawers" }
        Dialogs {}
        h3 { id: "feedback", "Notification queues" }
        Feedback {}
    }
}

#[component]
fn Dialogs() -> Element {
    let scenarios = [
        ("review", WriteState::Idle),
        ("pending", WriteState::Pending { request_id: 1 }),
        ("saved", WriteState::Succeeded),
        (
            "failed",
            WriteState::Failed {
                message: "Restart failed. Check capacity and retry.".into(),
            },
        ),
        (
            "conflict",
            WriteState::Conflicted {
                revision: "8".into(),
            },
        ),
        ("switched", WriteState::Idle),
        ("restricted", WriteState::Idle),
        ("disconnected", WriteState::Idle),
    ];
    rsx! {
        div { class:"gallery-pair",
            for (id,state) in scenarios {
                ReviewDialog { key:"{id}", id, state, review:review(),
                    active: if id == "switched" {Scope {environment:"Live".into(), ..scope()}} else {scope()},
                    connection: if id == "disconnected" { Connection::Offline {last_updated:"08:41 UTC".into()} } else {Connection::Connected},
                    permitted:id!="restricted", on_confirm: |_| {}, on_dismiss: |_| {}, on_compare: |_| {} }
            }
            Modal { id:"form", title:"Add server", kind:ModalKind::Form, on_dismiss: |_| {},
                actions:rsx! { Button { label:"Add server", variant:ButtonVariant::Primary, on_press: |_| {} } },
                TextField {id:"instance-name", label:"Instance name", value:"lobby-4", required:true, on_edit: |_| {} }
            }
            Modal { id:"unsaved", title:"Save changes?", on_dismiss: |_| {},
                actions:rsx! {
                    Button { label:"Discard", variant:ButtonVariant::Destructive, on_press: |_| {} }
                    Button { label:"Save", variant:ButtonVariant::Primary, on_press: |_| {} }
                },
                "The draft has unsaved changes. Players still see version 8."
            }
        }
        div { class:"gallery-drawers",
            Drawer { id:"nav-drawer", kind: DrawerKind::Navigation, title:"Navigation", on_dismiss: |_| {},
                Sidebar {id:"drawer-preview",groups:groups(),current:"#controls",on_follow: |_| {}}
            }
            for (id,kind,title,docked) in [
                ("inspector",DrawerKind::Inspector,"Properties",false),
                ("assistant",DrawerKind::Assistant,ASSISTANT_NAME,false),
                ("docked",DrawerKind::Inspector,"Properties",true),
                ("assistant-docked",DrawerKind::Assistant,ASSISTANT_NAME,true)
            ] {
                Drawer { key:"{id}", id, kind, docked, title, on_dismiss: |_| {},
                    footer:rsx! { Button {label:"Cancel", on_press: |_| {} } },
                    div { class:"ui-stack",
                        Badge { label: if docked {"Docked"} else {"Floating"} }
                        p { "Driftwood · Preview · Lobby" }
                        if kind == DrawerKind::Inspector {
                            TextField {id:"{id}-capacity",label:"Capacity",value:"64",unit:"players",on_edit: |_| {} }
                        } else {
                            TextField {id:"{id}-question",label:"Ask about this group",kind:TextKind::Multiline,value:"",on_edit: |_| {} }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn Feedback() -> Element {
    let mut notices = ToastQueue::default();
    let mut errors = ToastQueue::default();
    for (id, kind, summary, detail) in [
        (1, ToastKind::Copy, "Copied group name", None),
        (
            2,
            ToastKind::Saved,
            "Draft saved",
            Some("Players still see version 8."),
        ),
        (
            3,
            ToastKind::Warning,
            "Metrics paused",
            Some("Last updated at 08:41 UTC."),
        ),
        (
            4,
            ToastKind::Error,
            "Update failed",
            Some("Your draft is still available."),
        ),
    ] {
        let target = if id == 4 { &mut errors } else { &mut notices };
        target.push(Toast {
            id,
            kind,
            summary: summary.into(),
            detail: detail.map(String::from),
            action: (id == 4).then(|| "Retry".into()),
        });
    }
    rsx! {
        div { class:"gallery-pair",
            ToastStack { queue:notices, on_intent: |_| {} }
            ToastStack { queue:errors, on_intent: |_| {} }
        }
    }
}

const GALLERY_CSS: &str = r##"
/* Static captures should show final state even on the first frame. */
.gallery *,.gallery *::before,.gallery *::after { animation:none !important; transition:none !important }
.gallery,.gallery-preview { min-inline-size:0; inline-size:100%; max-inline-size:100% }
/* Opt in on either standalone page with #viewport. The readout is outside
   the shell so measuring the viewport cannot influence its layout. */
#viewport { display:none }
#viewport:target { display:block; position:fixed; inset:auto auto var(--space-2) var(--space-2);
  z-index:var(--layer-toast); padding:var(--space-2); border:var(--stroke-hairline) solid var(--edge);
  border-radius:var(--radius-control); color:var(--text); background:var(--surface); pointer-events:none }
#viewport::after { content:"outside the 320px and 390px checks" }
@media (width:320px) { #viewport::after { content:"320px" } }
@media (width:390px) { #viewport::after { content:"390px" } }
@supports (opacity:calc(1px / 1px)) {
  #viewport::after { counter-reset: viewport calc(100vw / 1px); content:counter(viewport) "px" }
}
.gallery-preview { height: 100dvh; display: grid; grid-template-rows: auto minmax(0,1fr) }
.gallery-preview > header,.gallery-preview nav,.gallery-modes,.gallery-switch { display:flex; flex-wrap:wrap; align-items:center; gap:var(--space-2) }
.gallery-preview > header { padding:var(--space-3) var(--space-6); justify-content:space-between; border-bottom:var(--stroke-hairline) solid var(--border) }
.gallery-preview nav { gap:var(--space-6) }
.gallery-modes > span { margin-inline-end:var(--space-1) }
.gallery-preview nav a,.gallery-switch a { text-decoration:none; font:var(--type-label); letter-spacing:var(--tracking-label);
  text-transform:uppercase; white-space:nowrap; justify-content:center; padding-inline:var(--space-3);
  color:var(--text); border:var(--stroke-hairline) solid var(--border); background:var(--raised) }
.gallery-preview nav a:hover,.gallery-switch a:hover { border-color:var(--edge-strong) }
.gallery-preview .ui-mark { color:var(--tag-yellow) }
.gallery-preview [id^=desktop] iframe { min-width:100% }
html[data-theme=dark] .gallery-switch a[href="dark.html"],
html[data-theme=light] .gallery-switch a[href="light.html"],
.gallery-preview:not(:has(:target)) a[href="#desktop-dark"],
.gallery-preview:has(#desktop-dark:target) a[href="#desktop-dark"],
.gallery-preview:has(#desktop-light:target) a[href="#desktop-light"],
.gallery-preview:has(#phone-dark:target) a[href="#phone-dark"],
.gallery-preview:has(#phone-light:target) a[href="#phone-light"],
.gallery-preview:has(#mobile-dark:target) a[href="#mobile-dark"],
.gallery-preview:has(#mobile-light:target) a[href="#mobile-light"] { background:var(--action); color:var(--on-action); border-color:var(--action-edge); text-decoration:underline }
.gallery-preview > section { min-inline-size:0; overflow:auto; display:none; background:var(--canvas-band) }
.gallery-preview > section:target,.gallery-preview:not(:has(:target)) > #desktop-dark { display:block }
.gallery-preview iframe { display:block; margin-inline:auto; height:100%; border:0 }
.gallery .ui-page-heading a { gap:var(--space-1); padding-inline:var(--space-2) }
.gallery-index > .ui-row { justify-content:space-between }
.gallery-index > .ui-row a { gap:var(--space-2) }
.gallery-index > .ui-field { max-inline-size:20rem }
@media (width >= 1200px) { .gallery-index > .ui-field { display:none } }
.gallery-cards { display:grid; grid-template-columns:repeat(auto-fit,minmax(min(100%,17rem),1fr)); gap:var(--space-4) }
.gallery-cards .ui-card { gap:var(--space-2) }
.gallery-cards .ui-card-head { flex-wrap:nowrap }
.gallery-cards .ui-card-action { display:flex; flex:none; color:var(--accent); pointer-events:none }
.gallery-cards p { color:var(--muted) }
.gallery-foundation,.gallery-themes { display:grid; grid-template-columns:repeat(auto-fit,minmax(min(100%,340px),1fr)); gap:var(--space-4) }
.gallery-foundation > div,.gallery-themes > div { background:var(--card); padding:var(--space-6); border:var(--stroke-hairline) solid var(--card-edge); align-items:start }
.gallery-foundation code { color:var(--muted) }
.gallery-themes { grid-template-columns:repeat(auto-fit,minmax(min(100%,195px),1fr)) }
.gallery-themes .ui-theme-picker { margin:0 }
.gallery-themes > div { background:var(--canvas-band) }
.gallery .ui-main > section { min-inline-size:0; scroll-margin-block-start:calc(var(--layout-bar) + var(--space-4)) }
.gallery .ui-main > section + section { margin-block-start:var(--space-8); border-block-start:var(--stroke-hairline) solid var(--border); padding-block-start:var(--space-8) }
.gallery .ui-main > section:target > h2 { text-decoration:underline var(--accent) var(--stroke-strong); text-underline-offset:var(--space-1) }
.gallery .ui-main .ui-bar { position:static }
.gallery .gallery-rail .ui-permanent { display:block; position:static; inline-size:var(--layout-rail); block-size:auto }
.gallery-pair,.gallery-drawers,.gallery-icons { display:grid; inline-size:100%; gap:var(--space-4); grid-template-columns:repeat(auto-fit,minmax(min(100%,400px),1fr)); align-items:start }
.gallery-drawers { grid-template-columns:repeat(auto-fit,minmax(min(100%,var(--layout-assistant)),1fr)) }
@media (width < 768px) {
  .gallery-pair,.gallery-drawers { grid-template-columns:minmax(0,1fr) }
  .gallery-preview > header { padding:var(--space-2); justify-content:center }
  .gallery-preview nav { justify-content:center; gap:var(--space-2) }
  .gallery-preview nav a { padding-inline:var(--space-1) }
  .gallery-modes { gap:var(--space-1) }
  .gallery-foundation > div { padding:var(--space-3) }
  .gallery .ui-main > section { scroll-margin-block-start:calc(45dvh + var(--space-1)) }
}
.gallery .ui-main dialog,.gallery .ui-toasts { position:static; margin:0; max-width:100%; animation:none; max-block-size:none; overflow:visible; z-index:auto }
.gallery .ui-main dialog.ui-drawer { block-size:auto; min-block-size:320px }
.gallery .ui-main dialog:not(.ui-drawer) { inline-size:100% }
.gallery .ui-toasts { align-content:start }
.gallery-icons { grid-template-columns:repeat(auto-fill,minmax(min(100%,144px),1fr)) }
.gallery-icons > div { display:grid; grid-template-columns:minmax(0,1fr); justify-items:center; gap:var(--space-2); background:var(--surface); padding:var(--space-4); border-radius:var(--radius-control) }
.gallery-icons svg { color:var(--text) }
"##;

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn gallery_writes_every_local_face_license_and_index_target() -> Result<()> {
        let output = tempfile::tempdir()?;
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .context("workspace root")?;
        write_gallery(root, output.path())?;
        let css = fs::read_to_string(output.path().join("studio.css"))?;
        let mut count = 0;
        for rule in css.split("@font-face {").skip(1) {
            let source = rule
                .split_once("url(\"")
                .context("font URL")?
                .1
                .split_once('"')
                .context("font path")?
                .0;
            let font = output.path().join(source);
            assert!(fs::read(&font)?.starts_with(b"wOF2"));
            assert!(
                fs::read_to_string(font.with_file_name("OFL.txt"))?
                    .contains("SIL OPEN FONT LICENSE")
            );
            count += 1;
        }
        assert_eq!(count, 4);
        for mode in ["dark", "light"] {
            let html = fs::read_to_string(output.path().join(format!("{mode}.html")))?;
            for Family { id, .. } in sections() {
                assert!(html.contains(&format!("href=\"#{id}\"")));
                assert!(html.contains(&format!("id=\"{id}\"")));
            }
        }
        Ok(())
    }

    // Dioxus SSR emits double-quoted string attributes. Check all fixtures
    // together as accidental ID collisions can cross component boundaries.
    fn attributes<'a>(html: &'a str, key: &str) -> Vec<&'a str> {
        html.split(&format!(" {key}=\""))
            .skip(1)
            .filter_map(|s| s.split_once('"').map(|(value, _)| value))
            .collect()
    }

    #[test]
    fn catalog_has_unique_ids_resolvable_labels_and_named_icon_actions() {
        let html = render(Catalog);
        let mut ids = BTreeSet::new();
        for id in attributes(&html, "id") {
            assert!(ids.insert(id), "duplicate ID {id}");
        }
        for href in attributes(&html, "href") {
            if let Some(id) = href.strip_prefix('#') {
                assert!(ids.contains(id), "missing gallery destination {href}");
            }
        }
        for key in [
            "for",
            "aria-controls",
            "aria-labelledby",
            "aria-describedby",
            "aria-activedescendant",
        ] {
            for reference in attributes(&html, key) {
                for id in reference.split_whitespace() {
                    assert!(ids.contains(id), "unresolved {key} reference to {id}");
                }
            }
        }
        for tag in html
            .split('<')
            .filter_map(|s| s.strip_prefix("button "))
            .filter_map(|s| s.split_once('>').map(|v| v.0))
        {
            assert!(tag.contains("type="), "missing button type {tag}");
            if tag.contains("data-square=") {
                assert!(tag.contains("aria-label="), "missing icon label {tag}");
            }
        }
        assert!(!html.contains("<script"));
        assert!(!html.contains("dangerous_inner_html"));
        for text in [
            "Loading maps",
            "No matches",
            "Last updated",
            "Data unavailable",
            "Compare revisions",
            "The target or action changed",
            "No commands found",
            "Live logs",
            "Code, console",
            "Jump to latest",
        ] {
            assert!(html.contains(text), "missing example {text}");
        }
    }

    #[test]
    fn index_cards_and_both_native_filters_use_the_family_registry() {
        let html = render(Catalog);
        let cards = html
            .split_once("class=\"gallery-cards\"")
            .unwrap()
            .1
            .split_once("</nav>")
            .unwrap()
            .0;
        assert_eq!(cards.matches("class=\"ui-card\"").count(), 14);
        assert_eq!(html.matches(">Filter families</label>").count(), 2);
        let css = filter_css();
        for Family {
            id,
            description,
            topic,
            ..
        } in FAMILIES
        {
            assert!(cards.contains(&format!("href=\"#{id}\"")));
            assert!(cards.contains(description));
            for field in ["family-filter", "index-filter"] {
                let selector = format!("#{field} option[value=\"{topic}\"]:checked");
                let rule = css.lines().find(|line| line.contains(&selector)).unwrap();
                for other in sections() {
                    let href = format!("[href=\"#{}\"]", other.id);
                    assert_eq!(rule.contains(&href), other.topic == *topic);
                }
            }
        }
    }

    #[test]
    fn standalone_pages_bound_every_plot_and_table() {
        let catalog = render(Catalog);
        for theme in [Theme::Dark, Theme::Light] {
            let page = document(theme, &catalog);
            assert!(!page.contains("<iframe"));
            assert!(page.contains("width=device-width, initial-scale=1"));
            assert!(page.contains("class=\"ui-shell\""));
            let mut tables = 0;
            let mut plots = 0;
            let mut sparks = 0;
            // Both the record table and chart sample table must sit immediately
            // inside a named, keyboard-focusable scroll region in the actual page.
            let mut previous = "";
            for tag in page
                .split('<')
                .filter_map(|s| s.split_once('>').map(|v| v.0))
            {
                if tag == "table" || tag.starts_with("table ") {
                    tables += 1;
                    for attr in [
                        "class=\"ui-data-scroll\"",
                        "role=\"region\"",
                        "aria-label=",
                        "tabindex=\"0\"",
                    ] {
                        assert!(
                            previous.contains(attr),
                            "table outside a scroll region: {previous}"
                        );
                    }
                }
                let spark = previous.contains("class=\"ui-spark\"");
                let plot = previous.contains("class=\"ui-plot-line\"");
                if spark || plot {
                    sparks += usize::from(spark);
                    plots += usize::from(plot);
                    assert!(tag.starts_with("svg "));
                    assert_eq!(attributes(tag, "width"), ["100%"]);
                    assert_eq!(attributes(tag, "viewBox"), ["0 0 100 100"]);
                    assert_eq!(attributes(tag, "preserveAspectRatio"), ["none"]);
                }
                previous = tag;
            }
            assert!(tables >= 2 && plots >= 6 && sparks >= 2);
        }
    }

    #[test]
    fn preview_hosts_both_themes_at_desktop_and_phone_widths() {
        let preview = render(Preview);
        let widths = attributes(&preview, "width");
        for width in ["320", "390", "1280"] {
            assert_eq!(widths.iter().filter(|w| **w == width).count(), 2);
        }
        for theme in [Theme::Dark, Theme::Light] {
            assert_eq!(
                preview
                    .matches(&format!("src=\"{}.html\"", theme.name()))
                    .count(),
                3
            );
            let page = document(theme, "");
            assert!(page.contains(&format!("data-theme=\"{}\"", theme.name())));
            assert!(page.contains(&format!(
                "name=\"color-scheme\" content=\"{}\"",
                theme.name()
            )));
            assert!(page.contains("width=device-width, initial-scale=1"));
        }
    }
}
