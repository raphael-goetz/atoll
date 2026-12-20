use super::*;

pub(super) fn render(root: fn() -> Element) -> String {
    let mut dom = VirtualDom::new(root);
    dom.rebuild_in_place();
    dioxus::ssr::render(&dom)
}

fn scope() -> Scope {
    Scope {
        network: "Tidepool".into(),
        environment: "Preview".into(),
        target: "Spawn".into(),
    }
}

fn pages() -> Vec<NavGroup> {
    vec![NavGroup {
        id: "build".into(),
        name: "Build".into(),
        links: vec![Destination {
            name: "Maps".into(),
            href: "/maps".into(),
            icon: Glyph::Map,
            count: Some("12".into()),
        }],
    }]
}

fn assert_controls(html: &str) {
    for reference in html.split(" aria-controls=\"").skip(1) {
        let Some((id, _)) = reference.split_once('"') else {
            panic!("unterminated aria-controls");
        };
        assert_eq!(html.matches(&format!(" id=\"{id}\"")).count(), 1, "{id}");
    }
}

#[test]
fn shell_links_and_disclosures_share_committed_scope() {
    let html = render(|| {
        rsx! {
            AppShell {
                title: "Maps", route: "/maps", scope: scope(), groups: pages(),
                connection: Connection::Connected, commands: vec![], on_command: |_| {}, on_action: |_| {},
                descriptions: BTreeMap::from([("/maps".into(),"Preview terrain".into())]),
                wordmark: rsx! { "Island workshop" }, tools: rsx! { button { id: "custom-tool", r#type: "button", "Export" } },
                "Terrain"
            }
        }
    });
    assert!(html.starts_with("<div class=\"ui-shell\" data-collapsed=\"false\"><a class=\"ui-skip\" href=\"#ui-page-title\""));
    assert_eq!(html.matches("id=\"custom-tool\"").count(), 1);
    assert_eq!(html.matches("href=\"/maps\"").count(), 2);
    assert_eq!(html.matches("aria-current=\"page\"").count(), 3);
    for marker in [
        "Island workshop",
        "Preview terrain",
        "title=\"Tidepool\"",
        "class=\"ui-nav-label\">Tidepool</span>",
        "Preview",
        "Connected",
        "aria-label=\"Primary\"",
        "aria-label=\"Workspace pages\"",
        "aria-label=\"Breadcrumbs\"",
        "aria-expanded=\"false\" aria-controls=\"ui-bar-",
        "aria-expanded=\"true\" aria-controls=\"ui-nav-build\"",
        "aria-label=\"Maps, 12\"",
        "aria-keyshortcuts=\"Control+k Meta+k\"",
    ] {
        assert!(html.contains(marker), "missing {marker}");
    }
    assert_controls(&html);
}

#[test]
fn open_sheet_retains_directory_and_tools_once() {
    let html = render(|| {
        rsx! {
            TopBar {
                scope: scope(), groups: pages(), route: "/maps", ancestors: vec![], current: "Maps",
                connection: Connection::Connected, collapsed: true, initially_open: true, scrolled: true,
                on_collapse: |_| {}, on_menu: |_| {}, on_action: |_| {}, on_search: |_| {},
                tools: rsx! { "Tools slot" }
            }
        }
    });
    assert_controls(&html);
    assert!(html.contains("data-scrolled=\"true\""));
    assert_eq!(html.matches("class=\"ui-wordmark\"").count(), 1);
    assert_eq!(html.matches(">Atoll Studio</span>").count(), 1);
    assert!(html.contains("aria-haspopup=\"dialog\" aria-expanded=\"true\""));
    assert!(html.contains("aria-modal=\"true\""));
    assert_eq!(html.matches("Tools slot").count(), 1);
    let Some((_, sheet)) = html.split_once("class=\"ui-nav-sheet\"") else {
        panic!("missing navigation sheet");
    };
    for marker in [
        "Tools slot",
        "Search",
        "Tidepool",
        "Worlds and map previews",
        "aria-current=\"page\"",
    ] {
        assert!(sheet.contains(marker), "missing {marker}");
    }
}

#[test]
fn closed_groups_keep_rail_links_and_footer_outside_the_scroll_region() {
    let html = render(|| {
        rsx! {
            Sidebar { id: "side", groups: pages(), current: "/maps", initially_closed: vec!["build".into()],
                settings: Destination { name: "Settings".into(), href: "/settings".into(), icon: Glyph::Settings, count: None },
                on_follow: |_| {} }
        }
    });
    assert_controls(&html);
    assert!(html.contains("aria-expanded=\"false\" aria-controls=\"side-build\""));
    assert!(html.contains("id=\"side-build\" class=\"ui-nav-items\" data-expanded=\"false\""));
    assert!(html.contains("aria-label=\"Maps, 12\""));
    assert!(html.contains("</section></div><div class=\"ui-settings\">"));
    assert!(CSS.contains(".ui-nav-items[data-expanded=false] { display: grid }"));
}

#[test]
fn standalone_bar_delegates_the_sheet_without_dangling_ids() {
    let html = render(|| {
        rsx! {
            TopBar {
                scope: scope(), ancestors: pages().remove(0).links, current: "Spawn",
                connection: Connection::Connected, collapsed: false, external_menu_open: true,
                on_collapse: |_| {}, on_menu: |_| {}, on_action: |_| {}, on_search: |_| {},
            }
        }
    });
    assert_controls(&html);
    assert!(!html.contains("<dialog"));
    assert!(html.contains("data-managed=\"false\""));
    assert!(html.contains("aria-haspopup=\"dialog\" aria-expanded=\"true\""));
    assert!(html.contains("href=\"/maps\""));
    assert!(html.contains("class=\"ui-bar-extra\""));
    assert!(
        CSS.contains(".ui-bar[data-managed=false] .ui-bar-row { display: flex; flex-wrap: wrap")
    );
    assert!(CSS.contains(
        ".ui-bar[data-managed=false] .ui-bar-extra { display: flex; max-inline-size: 100%"
    ));
    assert!(CSS.contains(".ui-bar-brand .ui-wordmark { flex-shrink: 1 }"));
}

#[test]
fn breadcrumbs_end_in_text_and_skip_link_names_a_local_target() {
    let html = render(|| {
        rsx! {
            SkipLink { target: "preview", label: "Skip to preview" }
            Breadcrumbs { ancestors: pages().remove(0).links, current: "Spawn" }
            h1 { id: "preview", tabindex: "-1", "Preview" }
        }
    });
    assert!(html.contains("href=\"#preview\">Skip to preview</a>"));
    assert!(html.contains("href=\"/maps\">Maps</a>"));
    assert!(html.contains("<li aria-current=\"page\">Spawn</li>"));
}

#[test]
fn responsive_shell_preserves_one_main_and_reserves_inspector_space() {
    let html = render(|| {
        rsx! {
            AppShell {
                title: "Maps", route: "/maps", scope: scope(), groups: pages(),
                connection: Connection::Connected, commands: vec![], on_command: |_| {}, on_action: |_| {},
                editor: true, initially_collapsed: true, inspector: rsx! { "Spawn position" },
                inspector_title: "Properties", "Terrain"
            }
        }
    });
    assert_eq!(html.matches("<main").count(), 1);
    assert_controls(&html);
    for marker in [
        "data-collapsed=\"true\"",
        "ui-permanent",
        "ui-mobile-toggle",
        "ui-workspace",
        "ui-main",
        "data-editor=\"true\"",
        "role=\"complementary\"",
        "ui-inspector",
        "Spawn position",
    ] {
        assert!(html.contains(marker), "missing {marker}");
    }
    for (viewport, track, dock) in [
        (320, 0, false),
        (390, 0, false),
        (768, 64, false),
        (1024, 64, true),
        (1440, 224, true),
    ] {
        assert_eq!(can_dock(f64::from(viewport - track)), dock, "{viewport}px");
    }
    assert!(!can_dock(879.0));
    assert!(can_dock(880.0));
    for rule in [
        ".ui-shell { grid-template-columns: minmax(0,1fr)",
        "@media (width < 768px)",
        "@media (width < 1200px)",
        "@container rail (width <= 64px)",
        "--nav-track: var(--layout-rail)",
        "--nav-track: var(--layout-sidebar)",
        "@container workspace (width < 880px)",
        "grid-template-columns: minmax(0,1fr) auto",
        ".ui-nav-scroll { flex: 1; min-block-size: 0; overflow: auto",
        ".ui-main { overflow: auto",
    ] {
        assert!(CSS.contains(rule), "missing responsive contract {rule}");
    }
}
