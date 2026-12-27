//! Static examples rendered once per theme by the gallery runner.
use super::*;

fn link(name: &str, href: &str, icon: Glyph) -> Destination {
    Destination {
        name: name.into(),
        href: href.into(),
        icon,
        count: None,
    }
}

fn pages() -> Vec<NavGroup> {
    vec![
        NavGroup {
            id: "network".into(),
            name: "Network".into(),
            links: vec![
                link("Overview", "#data", Glyph::Overview),
                link("Operations", "#operations", Glyph::Terminal),
            ],
        },
        NavGroup {
            id: "build".into(),
            name: "Build".into(),
            links: vec![
                Destination {
                    count: Some("12".into()),
                    ..link("Maps", "#navigation", Glyph::Map)
                },
                link("Assets", "#icons", Glyph::Box),
            ],
        },
    ]
}

fn descriptions() -> BTreeMap<String, String> {
    BTreeMap::from([("#icons".into(), "Models, textures and sounds".into())])
}

#[component]
fn SampleBar(#[props(default)] scrolled: bool, #[props(default)] sheet: bool) -> Element {
    rsx! {
        TopBar {
            scope: Scope { network: "Tidepool".into(), environment: "Preview".into(), target: "Spawn".into() },
            groups: pages(), route: "#navigation", descriptions: descriptions(), current: "Maps",
            ancestors: vec![link("Build", "#navigation", Glyph::Box)],
            connection: Connection::Connected, scrolled, collapsed: scrolled, initially_open: sheet,
            on_collapse: |_| {}, on_menu: |_| {}, on_action: |_| {}, on_search: |_| {},
        }
    }
}

/// Navigation, view selection, disclosure and progress fixtures.
#[component]
pub fn NavigationGallery() -> Element {
    rsx! {
        div { class: "ui-stack",
            h3 { "Workspace header" }
            frame::StudioHeader { home: "#navigation", network: rsx! { "Island" }, tools: rsx! { "Account" },
                open: false, on_search: |_| {}, on_menu: |_| {} }
            SampleBar {}
            for (state, caption) in [("hover","Hover"), ("focus","Keyboard focus"), ("press","Pressed")] {
                div { class: "ui-nav-{state}", key: "{state}",
                    p { class: "ui-caption", "Scrolled header · {caption}" }
                    SampleBar { scrolled: true }
                }
            }
            h3 { "Explore menu" }
            Directory { groups: pages(), route: "#navigation", descriptions: descriptions(), on_follow: |_| {} }
            h3 { "Mobile navigation" }
            div { class: "ui-nav-sheet-demo", SampleBar { sheet: true } }
            div { class: "ui-nav-demo",
                for (id, name) in [("default","Sidebar"), ("hover","Hover"), ("focus","Keyboard focus"), ("press","Pressed")] {
                    div { class: "ui-nav-{id}", key: "{id}",
                        p { class: "ui-eyebrow", "{name}" }
                        Sidebar { id: "nav-example-{id}", groups: pages(), current: "#navigation",
                            initially_closed: if id == "default" { vec!["network".into()] } else { vec![] },
                            settings: link("Settings", "#controls", Glyph::Settings), on_follow: |_| {} }
                    }
                }
            }
            h3 { "Page location and skip link" }
            div { class: "ui-nav-demo",
                div { class: "ui-stack",
                    Breadcrumbs { label: "Map location", current: "Spawn",
                        ancestors: vec![link("Build","#navigation",Glyph::Box),link("Maps","#navigation",Glyph::Map)] }
                    Breadcrumbs { label: "Top level", current: "Overview", ancestors: vec![] }
                }
                div { class: "ui-nav-focus",
                    SkipLink { target: "nav-demo-target", label: "Skip to map details" }
                    p { class: "ui-caption", tabindex: "-1", id: "nav-demo-target", "Map details" }
                }
            }
            pagination::PaginationGallery {}
            switching::SwitchingGallery {}
            progress::ProgressGallery {}
            crate::page::PageGallery {}
        }
    }
}
