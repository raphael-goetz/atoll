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
    let dir = &root.join("target/ui-gallery");
    fs::create_dir_all(dir).context("creating target/ui-gallery")?;
    fs::write(
        dir.join("studio.css"),
        format!("{}\n{GALLERY_CSS}", stylesheet()),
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
    println!("{}", dir.join("index.html").display());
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
                strong { class: "ui-row", IslandMark { size: 24 } "Atoll Studio" }
                nav { aria_label: "Preview size and theme",
                    a { href: "#desktop-dark", "Desktop · Dark" }
                    a { href: "#desktop-light", "Desktop · Light" }
                    a { href: "#mobile-dark", "320 px · Dark" }
                    a { href: "#mobile-light", "320 px · Light" }
                    a { href: "#phone-dark", "390 px · Dark" }
                    a { href: "#phone-light", "390 px · Light" }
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
                    iframe { title: "Component gallery · {name}", src: source, width: "{width}" }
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

fn groups() -> Vec<NavGroup> {
    vec![
        NavGroup {
            id: "library".into(),
            name: "Library".into(),
            links: vec![
                link("Data & status", "#data", Glyph::Overview),
                link("Controls", "#controls", Glyph::Settings),
                link("Navigation", "#navigation", Glyph::Menu),
                link("Dialogs", "#dialogs", Glyph::Chat),
                link("Feedback", "#feedback", Glyph::Activity),
            ],
        },
        NavGroup {
            id: "tools".into(),
            name: "Tools".into(),
            links: vec![
                link("Code & logs", "#operations", Glyph::Terminal),
                Destination {
                    count: Some(Glyph::ALL.len().to_string()),
                    ..link("Icons", "#icons", Glyph::Box)
                },
            ],
        },
    ]
}

#[component]
fn Catalog() -> Element {
    rsx! {
        div { class: "gallery",
            output { id: "viewport", class: "ui-caption", "CSS viewport " }
            AppShell { title: "Component gallery", scope: scope(), route: "#data", groups: groups(),
                settings: link("Back to top", "#ui-page-title", Glyph::ArrowUp),
                commands: commands(), on_command: |_| {}, connection: Connection::Connected, on_action: |_| {},
                ancestors: vec![link("Studio", "#ui-page-title", Glyph::Overview)],
                actions: rsx! { div { class:"ui-row",
                    a { href:"dark.html", Icon { glyph:Glyph::Moon } "Dark" }
                    a { href:"light.html", Icon { glyph:Glyph::Sun } "Light" }
                } },
                section { class:"ui-stack", id:"data",
                    h2 { "Data and status" }
                    DataGallery {}
                }
                section { class:"ui-stack", id:"display", h2 { "Display and feedback" } DisplayGallery {} }
                section { class:"ui-stack", id:"controls", h2 { "Controls" } ControlsGallery {} }
                section { class:"ui-stack", id:"navigation",
                    h2 { "Navigation" }
                    div { class:"ui-row",
                        ThemeToggle {theme:Theme::Dark, on_change: |_| {}}
                        ThemeToggle {theme:Theme::Light, on_change: |_| {}}
                    }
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
                    div { class: "gallery-pair",
                        CommandPalette { id:"palette", commands: commands(), on_select: |_| {}, on_dismiss: |_| {} }
                        CommandPalette { id:"empty-palette", initial_query:"Cove", commands: commands(), on_select: |_| {}, on_dismiss: |_| {} }
                    }
                }
                section { class:"ui-stack", id:"dialogs", h2 { "Dialogs and drawers" } Dialogs {} }
                section { class:"ui-stack", id:"feedback", h2 { "Feedback" } Feedback {} }
                section { class:"ui-stack", id:"operations", h2 { "Code, console and live logs" } PanesGallery {} }
                section { class:"ui-stack", id:"icons", h2 { "Icon set" }
                    div { class:"ui-row", IslandMark {size:16} IslandMark {size:24} IslandMark {} }
                    div { class:"gallery-icons",
                        for glyph in Glyph::ALL {
                            div { class:"ui-caption", Icon { glyph:*glyph, size:24 } "{glyph:?}" }
                        }
                    }
                }
                p { class:"ui-caption", "Static examples with fictional data. Application actions are inactive." }
            }
        }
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
                ("copilot",DrawerKind::Copilot,"Copilot",false),
                ("docked",DrawerKind::Inspector,"Properties",true),
                ("assistant",DrawerKind::Copilot,"Copilot",true)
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
  z-index:var(--layer-toast); padding:var(--space-2); border:1px solid var(--edge);
  border-radius:var(--radius-control); color:var(--text); background:var(--surface); pointer-events:none }
#viewport::after { content:"outside the 320px and 390px checks" }
@media (width:320px) { #viewport::after { content:"320px" } }
@media (width:390px) { #viewport::after { content:"390px" } }
@supports (opacity:calc(1px / 1px)) {
  #viewport::after { counter-reset: viewport calc(100vw / 1px); content:counter(viewport) "px" }
}
.gallery-preview { height: 100dvh; display: grid; grid-template-rows: auto minmax(0,1fr) }
.gallery-preview > header,.gallery-preview nav { display:flex; flex-wrap:wrap; align-items:center; gap:var(--space-3) }
.gallery-preview > header { padding: var(--space-2) var(--space-4); justify-content:space-between; border-bottom:1px solid var(--border) }
.gallery-preview nav a { text-decoration:none; padding-inline:var(--space-2); color:var(--muted); border-radius:var(--radius-control) }
.gallery-preview nav a:hover { background:var(--raised) }
.gallery-preview:not(:has(:target)) a[href="#desktop-dark"],
.gallery-preview:has(#desktop-dark:target) a[href="#desktop-dark"],
.gallery-preview:has(#desktop-light:target) a[href="#desktop-light"],
.gallery-preview:has(#phone-dark:target) a[href="#phone-dark"],
.gallery-preview:has(#phone-light:target) a[href="#phone-light"],
.gallery-preview:has(#mobile-dark:target) a[href="#mobile-dark"],
.gallery-preview:has(#mobile-light:target) a[href="#mobile-light"] { background:var(--selected); color:var(--accent); text-decoration:underline }
.gallery-preview > section { min-inline-size:0; overflow:auto; display:none; background:var(--raised) }
.gallery-preview > section:target,.gallery-preview:not(:has(:target)) > #desktop-dark { display:block }
.gallery-preview iframe { display:block; margin-inline:auto; height:100%; border:0 }
.gallery-preview [id^=desktop] iframe { min-width:100% }
.gallery .ui-page-heading a { gap:var(--space-1); padding-inline:var(--space-2) }
.gallery .ui-main > section { min-inline-size:0; scroll-margin-block-start:calc(var(--layout-bar) + var(--space-4)) }
.gallery .ui-main > section + section { margin-block-start:var(--space-8); border-block-start:1px solid var(--border); padding-block-start:var(--space-6) }
.gallery .ui-main .ui-bar { position:static }
.gallery .gallery-rail .ui-permanent { display:block; position:static; inline-size:var(--layout-rail); block-size:auto }
.gallery-pair,.gallery-drawers,.gallery-icons { display:grid; inline-size:100%; gap:var(--space-4); grid-template-columns:repeat(auto-fit,minmax(min(100%,400px),1fr)); align-items:start }
.gallery-drawers { grid-template-columns:repeat(auto-fit,minmax(min(100%,var(--layout-copilot)),1fr)) }
@media (width < 768px) {
  .gallery-pair,.gallery-drawers { grid-template-columns:minmax(0,1fr) }
}
.gallery .ui-main dialog,.gallery .ui-toasts { position:static; margin:0; max-width:100%; animation:none; max-block-size:none; overflow:visible; z-index:auto }
.gallery .ui-main dialog.ui-drawer { block-size:auto; min-block-size:320px }
.gallery .ui-main dialog:not(.ui-drawer) { inline-size:100% }
.gallery .ui-toasts { align-content:start }
.gallery-icons { grid-template-columns:repeat(auto-fill,minmax(min(100%,120px),1fr)) }
.gallery-icons > div { display:grid; grid-template-columns:minmax(0,1fr); justify-items:center; gap:var(--space-2); background:var(--surface); padding:var(--space-4); border-radius:var(--radius-control) }
.gallery-icons svg { color:var(--text) }
"##;

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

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
