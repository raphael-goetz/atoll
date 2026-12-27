//! Native HTML snapshots. Review updates with
//! `ATOLL_UPDATE_SNAPSHOTS=1 cargo test -p atoll-ui --test ssr`.
#![cfg(not(target_arch = "wasm32"))]

use atoll_ui::*;
use dioxus::prelude::*;
use std::path::Path;

fn snapshot(name: &str, component: fn() -> Element) -> std::io::Result<String> {
    let mut dom = VirtualDom::new(component);
    dom.rebuild_in_place();
    let rendered = dioxus::ssr::render(&dom);
    // Keep each element on its own line without normalizing text or attributes.
    let actual = format!("{}\n", rendered.replace("><", ">\n<"));
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/snapshots")
        .join(format!("{name}.html"));
    if std::env::var("ATOLL_UPDATE_SNAPSHOTS").as_deref() == Ok("1") {
        std::fs::write(&path, &actual)?;
    }
    let expected = std::fs::read_to_string(path)?;
    assert_eq!(actual, expected, "{name} SSR snapshot drifted");
    Ok(rendered)
}

fn scope() -> Scope {
    Scope {
        network: "Driftwood".into(),
        environment: "Preview".into(),
        target: "Lobby".into(),
    }
}

#[test]
fn shell() -> std::io::Result<()> {
    let html = snapshot("shell", || {
        rsx! {
            AppShell {
                title:"Network overview", route:"/overview", scope:scope(),
                groups:vec![NavGroup {id:"network".into(), name:"Network".into(), links:vec![
                    Destination {href:"/overview".into(),icon:Glyph::Overview,name:"Overview".into(),count:None}
                ]}],
                connection:Connection::Reconnecting {last_updated:"08:41 UTC".into()},
                commands:vec![], on_command: |_| {}, on_action: |_| {},
                p { "Showing last confirmed values." }
            }
        }
    })?;
    assert!(
        html.starts_with("<div class=\"ui-shell\" data-collapsed=\"false\"><a class=\"ui-skip\"")
    );
    assert_eq!(html.matches("<main").count(), 1);
    assert_eq!(html.matches("<h1").count(), 1);
    assert!(html.contains("Last updated 08:41 UTC"));
    assert!(html.contains("aria-current=\"page\""));
    assert!(html.contains("aria-keyshortcuts=\"Control+k Meta+k\""));
    Ok(())
}

#[test]
fn controls() -> std::io::Result<()> {
    let html = snapshot("controls", || {
        rsx! {
            Button { label:"Save", variant:ButtonVariant::Primary, pending:"Saving", on_press: |_| {} }
            Button { label:"Search", icon:Glyph::Search, icon_only:true, on_press: |_| {} }
            Toggle { label:"Running", pressed:true, on_toggle: |_| {} }
            TextField { id:"name", label:"Name", value:"", required:true, error:"Enter a name.", on_edit: |_| {} }
            Select { id:"group", label:"Group", value:"lobby", options:vec![Choice::new("lobby","Lobby")], on_select: |_| {} }
            Tabs { id:"group-tabs", label:"Group details", selected:"one", tabs:vec![Choice::new("one","Overview"),Choice::new("two","Logs")],
                on_select: |_| {}, "Server status" }
        }
    })?;
    for cue in [
        "aria-busy=\"true\"",
        "aria-label=\"Search\"",
        "aria-pressed=\"true\"",
        "aria-describedby=\"name-error\"",
        "aria-invalid=\"true\"",
        "role=\"tablist\"",
        "role=\"tabpanel\"",
        "aria-selected=\"true\"",
    ] {
        assert!(html.contains(cue), "{cue}");
    }
    Ok(())
}

#[test]
fn review_and_palette() -> std::io::Result<()> {
    let html = snapshot("overlays", || {
        rsx! {
            ReviewDialog { id:"review", active:Scope {environment:"Live".into(),..scope()}, permitted:true, connection:Connection::Connected,
                review:Review {scope:scope(),action:"Restart Lobby".into(),effect:"184 players will return to the queue.".into()},
                on_confirm: |_| {}, on_dismiss: |_| {}, on_compare: |_| {} }
            CommandPalette { id:"find", commands:vec![Command {id:"logs".into(),group:"Recent".into(),label:"View logs".into(),
                context:"Lobby".into(),icon:Glyph::Terminal,shortcut:None,intent:CommandIntent::Navigate("/logs".into())}],
                on_select: |_| {}, on_dismiss: |_| {} }
            Drawer { id:"properties", title:"Properties", kind:DrawerKind::Inspector, docked:true, on_dismiss: |_| {}, "Lobby" }
        }
    })?;
    assert!(html.contains("Driftwood · Preview · Lobby"));
    assert!(html.contains("The target or action changed"));
    assert!(html.split("<button ").any(|b| {
        b.split('>')
            .next()
            .is_some_and(|tag| tag.contains("destructive") && tag.contains("disabled"))
    }));
    assert!(html.contains("role=\"complementary\""));
    assert!(html.contains("aria-activedescendant=\"find-option-logs\""));
    assert_eq!(html.matches("aria-modal=\"true\"").count(), 2);
    Ok(())
}

#[test]
fn chart_and_table() -> std::io::Result<()> {
    let html = snapshot("data", || {
        rsx! {
            Card { title:"Last deployment", Badge {label:"Preview"} StatusPill {status:Status::Healthy} }
            StatTile { label:"Tick rate", reading:Reading::Unavailable {last_updated:"08:41 UTC".into()} }
            Chart { title:"Online", period:"Last hour", unit:"players", time_zone:"UTC", show_data:true,
                timestamps:vec!["08:00".into(),"08:30".into(),"09:00".into()],
                series:vec![ChartSeries {name:"Lobby".into(),slot:SeriesSlot::Circle,values:vec![Some(3.),None,Some(4.)]}] }
            DataTable { id:"groups",title:"Groups",primary:"Group",initial_sort:TableSort::default(),
                columns:vec![TableColumn {label:"Players".into(),numeric:true,secondary:true}],
                rows:ReadState::Ready(vec![TableRow {id:"lobby".into(),label:"Lobby".into(),href:"/lobby".into(),
                    cells:vec![TableCell::Number(4.,"4".into())],selected:false,actions:vec![]}]),on_intent: |_| {} }
        }
    })?;
    for cue in [
        "No sample",
        "Unavailable",
        "Group · ascending</div>",
        "aria-sort=\"ascending\"",
        "role=\"slider\"",
        "scope=\"row\"",
        "href=\"/lobby\"",
    ] {
        assert!(html.contains(cue), "{cue}");
    }
    assert!(!html.contains("1 result"));
    assert!(!html.contains("ui-data-paging"));
    Ok(())
}

#[test]
fn operations() -> std::io::Result<()> {
    let html = snapshot("panes", || {
        rsx! {
            CodePane { id:"config", name:"lobby.toml", language:"TOML", value:"capacity = 64", on_intent: |_| {} }
            ConsolePane { id:"console", connection:Connection::Connected, on_intent: |_| {},
                session:ConsoleSession {id:1,scope:scope(),group:"Lobby".into(),draft:String::new(),history:vec![]} }
            LogViewer { id:"stream", scope:scope(), zone:"UTC", feed:LogWindow::new(scope()), start_paused:true,
                connection:Connection::Connected, on_intent: |_| {} }
        }
    })?;
    assert!(html.contains("No commands run"));
    assert!(html.contains("aria-live=\"off\""));
    assert!(html.contains("Jump to latest"));
    Ok(())
}

#[test]
fn styles_cover_both_input_modes_and_system_preferences() {
    let css = stylesheet();
    for cue in [
        "--size-sm: 32px",
        "--size-lg: 44px",
        "--stroke-focus: 2px",
        "--stroke-offset: 2px",
        "outline: var(--stroke-focus) solid var(--focus)",
        "outline-offset: var(--stroke-offset)",
        "(pointer: coarse)",
        "--ui-target: var(--size-lg)",
        "(prefers-reduced-motion: reduce)",
        "animation: none !important",
        "transition-timing-function: var(--ease-exit)",
        "transition-timing-function: var(--ease-standard)",
        "(forced-colors: active)",
        "outline-color: Highlight",
        "[data-theme=\"light\"]",
        "(width < 768px)",
        "(width >= 1200px)",
    ] {
        assert!(css.contains(cue), "missing rule {cue}");
    }
}

#[test]
fn component_families_share_label_focus_and_corner_tokens() {
    let css = stylesheet();
    let rules = css
        .strip_prefix(include_str!("../../../design/tokens.css"))
        .unwrap();
    for (selector, declarations) in rules.split('}').filter_map(|s| s.rsplit_once('{')) {
        let value = |name| {
            declarations
                .split(';')
                .filter_map(|s| s.split_once(':'))
                .find_map(|(key, value)| (key.trim() == name).then(|| value.trim()))
        };
        if value("text-transform") == Some("uppercase") {
            assert!(
                matches!(
                    value("font"),
                    Some("var(--type-label)" | "var(--type-caption)" | "var(--type-eyebrow)")
                ),
                "missing pixel label style in {selector}"
            );
        }
        if value("outline").is_some_and(|s| s.contains("var(--focus)")) {
            assert_eq!(
                value("outline"),
                Some("var(--stroke-focus) solid var(--focus)"),
                "{selector}"
            );
            assert_eq!(
                value("outline-offset"),
                Some("var(--stroke-offset)"),
                "{selector}"
            );
        }
        if let Some(radius) = value("border-radius") {
            assert!(
                radius == "0" || radius.starts_with("var(--radius-"),
                "unexpected {radius} in {selector}"
            );
            if radius == "var(--radius-pill)" {
                assert!(
                    selector.contains("[type=radio]") || selector.contains(".ui-avatar-status"),
                    "{selector}"
                );
            }
        }
    }
}

// Look for a declaration on a particular selector, independent of formatting
// or the order of other selectors in the same rule.
fn assert_style(css: &str, selector: &str, property: &str, value: &str) {
    let found = css
        .split('}')
        .filter_map(|rule| rule.rsplit_once('{'))
        .any(|(head, body)| {
            head.rsplit(['{', '/']).next().is_some_and(|group| {
                // A functional selector such as :is() can contain commas.
                group.trim() == selector || group.split(',').any(|s| s.trim() == selector)
            }) && body
                .split(';')
                .filter_map(|s| s.split_once(':'))
                .any(|(key, val)| key.trim() == property && val.trim() == value)
        });
    assert!(found, "missing {property} = {value} on {selector}");
}

#[test]
fn narrow_workspaces_scale_plots_and_keep_table_scrolling_local() {
    let css = stylesheet();
    // The automatic minimum of any intervening flex or grid item can propagate
    // intrinsic content width. The reset must stay weaker than target sizes.
    assert!(css.contains(":where(.ui, .ui *) { min-inline-size: 0 }"));
    for selector in [
        ".ui-shell",
        ".ui-workspace",
        ".ui-bar",
        ".ui-main",
        ".ui-stat-reading",
        ".ui-chart-grid",
        ".ui-chart-legend",
        ".ui-chart-data",
        ".ui-plot",
        ".ui-data-scroll",
    ] {
        assert_style(&css, selector, "min-inline-size", "0");
    }
    for selector in [
        ".ui-shell",
        ".ui-main",
        ".ui-data-examples",
        ".ui-stat",
        ".ui-chart",
        ".ui-data-table",
    ] {
        assert_style(&css, selector, "grid-template-columns", "minmax(0,1fr)");
    }
    assert_style(
        &css,
        ".ui-workspace",
        "container",
        "workspace / inline-size",
    );
    assert_style(&css, ".ui-bar", "flex-wrap", "wrap");
    assert_style(&css, ".ui-page-heading", "flex-direction", "column");
    assert_style(&css, ".ui-bar > .ui-connection", "grid-row", "2");
    for selector in [".ui-plot-svg", ".ui-spark svg"] {
        assert_style(&css, selector, "inline-size", "100%");
        assert_style(&css, selector, "max-inline-size", "100%");
    }
    assert_style(&css, ".ui-chart-legend", "display", "grid");
    assert_style(
        &css,
        ".ui-chart-legend",
        "grid-template-columns",
        "repeat(2,minmax(0,1fr))",
    );
    assert_style(&css, ".ui-data-scroll", "max-inline-size", "100%");
    assert_style(&css, ".ui-data-scroll", "contain", "inline-size");
    assert_style(&css, ".ui-data-scroll", "overflow", "auto");
    assert_style(&css, ".ui-status-pill", "overflow-wrap", "normal");
    assert_style(
        &css,
        ".ui-data-scroll .ui-status-pill",
        "white-space",
        "nowrap",
    );
    assert_style(
        &css,
        ".ui-data-scroll .ui-status-pill",
        "min-inline-size",
        "max-content",
    );
    assert_style(
        &css,
        ".ui-data-scroll table",
        "min-inline-size",
        "min-content",
    );
    assert_style(
        &css,
        ".ui-data-table [data-secondary=true]",
        "display",
        "none",
    );
    assert_style(&css, ".ui-row-details", "display", "block");
}

#[test]
fn themed_native_controls_keep_their_full_keyboard_and_pointer_targets() {
    let css = stylesheet();
    for scheme in ["dark", "light"] {
        assert_style(
            &css,
            &format!("[data-theme=\"{scheme}\"]"),
            "color-scheme",
            scheme,
        );
    }
    assert_style(
        &css,
        ".ui-row-selector .ui-check",
        "--control-height",
        "var(--ui-target)",
    );
    for axis in ["inline-size", "block-size"] {
        assert_style(
            &css,
            ":is(.ui-field,.ui-row-selector) input.ui-check",
            axis,
            "var(--control-height)",
        );
    }
    let ring = ".ui-check:enabled:is(:focus-visible,.ui-preview-focus *)";
    assert_style(
        &css,
        ring,
        "outline",
        "var(--stroke-focus) solid var(--focus)",
    );
    assert_style(&css, ring, "outline-offset", "var(--stroke-offset)");
    assert_style(&css, ".ui-check::after", "content", "\"\"");
    assert_style(
        &css,
        ".ui-check[type=radio]::after",
        "border-radius",
        "var(--radius-pill)",
    );
    assert_style(
        &css,
        ".ui-check[type=checkbox]:not([role=switch]):checked::after",
        "border-width",
        "0 0 var(--stroke-strong) var(--stroke-strong)",
    );
}

#[test]
fn closed_popups_and_empty_notifications_have_no_actions_or_visible_labels() {
    let mut dom = VirtualDom::new(|| {
        rsx! {
            DataTable {
                id:"servers", title:"Servers", primary:"Group", columns:vec![],
                rows:ReadState::Ready(vec![TableRow {id:"lobby".into(),label:"Lobby".into(),href:"/lobby".into(),
                    cells:vec![],selected:false,actions:vec![RowAction {id:"inspect".into(),label:"Inspect group".into()}]}]),
                on_intent: |_| {}
            }
            ComboBox { id:"choose", label:"Group", options:ReadState::Ready(vec![Choice::new("one","Survival")]),
                on_select: |_| {}, on_retry: |_| {} }
            ToastStack { queue:ToastQueue::default(), on_intent: |_| {} }
        }
    });
    dom.rebuild_in_place();
    let html = dioxus::ssr::render(&dom);
    assert!(html.contains("aria-label=\"Actions for Lobby\""));
    assert!(html.contains("aria-expanded=\"false\" aria-controls=\"servers-actions-lobby\""));
    assert!(html.contains("class=\"ui-row-menu\" hidden=true></div>"));
    assert!(!html.contains(">Actions for Lobby<"));
    assert!(!html.contains("Inspect group"));
    assert!(html.contains("class=\"ui-combo-popup\" hidden=true"));
    assert!(!html.contains("role=\"option\""));
    assert!(!html.contains("ui-toasts"));
    let css = stylesheet();
    assert!(css.contains(":is(:hover,:focus-visible)::after {\n    content:attr(aria-label)"));
    assert!(css.contains(".ui-top-menu { display: none }"));
    assert!(css.contains(".ui-bar details[open] > .ui-top-menu"));
    assert!(css.contains("[hidden]) { display: none !important }"));
}

#[test]
fn an_open_review_cannot_follow_a_network_switch() {
    use std::{cell::Cell, rc::Rc};

    fn owner(switched: Rc<Cell<bool>>) -> Element {
        let mut target = scope();
        if switched.get() {
            target.environment = "Live".into();
        }
        rsx! {
            ReviewDialog {
                id: "confirmation",
                active: target.clone(),
                // Even if an owner recomputes both props, the mounted dialog
                // must retain the target the operator originally reviewed.
                review: Review {scope:target,action:"Restart Lobby".into(),effect:"Players will queue.".into()},
                connection: Connection::Connected, permitted: true,
                on_confirm: |_| {}, on_dismiss: |_| {}, on_compare: |_| {}
            }
        }
    }

    let switched = Rc::new(Cell::new(false));
    let mut dom = VirtualDom::new_with_props(owner, switched.clone());
    dom.rebuild_in_place();
    let before = dioxus::ssr::render(&dom);
    assert!(!before.contains("disabled=true"));
    switched.set(true);
    dom.mark_dirty(ScopeId::APP);
    dom.render_immediate_to_vec();
    let after = dioxus::ssr::render(&dom);
    assert!(after.contains("Driftwood · Preview · Lobby"));
    assert!(after.contains("The target or action changed"));
    assert!(after.contains("data-variant=\"destructive\" disabled=true"));
}
