//! Static complements to the catalog's form, scoped review, drawer, empty
//! search and feedback examples. The catalog renders each in both themes.
use crate::{
    AlertDialog, Button, Command, CommandIntent, CommandPalette, Connection, ContextMenu, Drawer,
    DrawerKind, DropdownMenu, Glyph, MenuItem, Modal, ModalKind, Popover, Review, ReviewDialog,
    Scope, Sheet, Side, TextField, Toast, ToastKind, ToastQueue, ToastStack, Tooltip,
};
use dioxus::prelude::*;

fn items() -> Vec<MenuItem> {
    vec![
        MenuItem::new("rename", "Rename")
            .icon(Glyph::Files)
            .shortcut("F2"),
        MenuItem::new("follow", "Follow updates").checked(true),
        MenuItem::new("offline", "Show offline").checked(false),
        MenuItem::new("export", "Export")
            .icon(Glyph::Download)
            .submenu(vec![
                MenuItem::new("copy", "Copy link").icon(Glyph::Copy),
                MenuItem::new("download", "Download archive").icon(Glyph::Download),
            ]),
        MenuItem::new("delete", "Delete").disabled(true),
    ]
}

fn commands() -> Vec<Command> {
    [
        (
            "open",
            "Recent",
            "Open lobby",
            "Preview",
            Glyph::Servers,
            "G",
        ),
        ("logs", "Tools", "View logs", "Lobby", Glyph::Terminal, "L"),
        ("map", "Tools", "Explore maps", "Local", Glyph::Map, "M"),
    ]
    .map(|(id, group, label, context, icon, shortcut)| Command {
        id: id.into(),
        group: group.into(),
        label: label.into(),
        context: context.into(),
        icon,
        shortcut: Some(shortcut.into()),
        intent: CommandIntent::Navigate(format!("#{id}")),
    })
    .into()
}

fn notices(entries: &[(ToastKind, &str, &str, Option<&str>)]) -> ToastQueue {
    let mut queue = ToastQueue::default();
    for (index, &(kind, summary, detail, action)) in entries.iter().enumerate() {
        queue.push(Toast {
            id: index as u64,
            kind,
            summary: summary.into(),
            detail: Some(detail.into()),
            action: action.map(String::from),
        });
    }
    queue
}

/// Expanded previews of transient surfaces, keyboard states and notifications.
#[component]
pub fn OverlaysGallery() -> Element {
    let scope = Scope {
        network: "Reef".into(),
        environment: "Preview".into(),
        target: "Lobby".into(),
    };
    rsx! {
        div { class: "ui-stack ui-overlay-samples",
            h3 { "Confirmations and forms" }
            div { class: "gallery-pair",
                div { class: "ui-force-focus",
                    AlertDialog {
                        id: "ov-remove", title: "Delete the draft?", action: "Delete draft",
                        description: "The unsaved map changes will be lost. The published map stays online.",
                        on_action: |_| {}, on_cancel: |_| {},
                    }
                }
                AlertDialog {
                    id: "ov-removing", title: "Delete the draft?", action: "Delete draft",
                    pending: "Deleting draft", description: "Removing the draft from Preview.",
                    on_action: |_| {}, on_cancel: |_| {},
                }
                AlertDialog {
                    id: "ov-blocked", title: "Remove the build?", action: "Remove build",
                    disabled: true, cancel: "Go back", description: "Move the lobby to another build first.",
                    on_action: |_| {}, on_cancel: |_| {},
                }
                Modal { id: "ov-help", title: "Preview builds", on_dismiss: |_| {},
                    "Preview lets your team join a build before players see it."
                }
                div { class: "ui-force-hover",
                    ReviewDialog {
                        id: "ov-review", active: scope.clone(), permitted: true, connection: Connection::Connected,
                        review: Review { scope: scope.clone(), action: "Stop the lobby".into(), effect: "Three players will return to the queue.".into() },
                        on_confirm: |_| {}, on_dismiss: |_| {}, on_compare: |_| {},
                    }
                }
                div { class: "ui-force-active",
                    Modal { id: "ov-form", title: "Rename build", kind: ModalKind::Form, on_dismiss: |_| {},
                        actions: rsx! { Button { label: "Rename", disabled: true, on_press: |_| {} } },
                        TextField { id: "ov-build-name", label: "Name", value: "Reef",
                            error: "Another build already uses this name.", on_edit: |_| {} }
                    }
                }
            }
            h3 { "Sheets" }
            div { class: "gallery-drawers",
                for (id, side, title) in [
                    ("left", Side::Left, "Left"), ("right", Side::Right, "Right"),
                    ("top", Side::Top, "Top"), ("bottom", Side::Bottom, "Bottom")
                ] {
                    Sheet { key: "{id}", id: "ov-sheet-{id}", title: "{title} edge", side,
                        on_dismiss: |_| {}, footer: rsx! { Button { label: "Done", on_press: |_| {} } },
                        p { "Lobby · Preview" }
                        p { "The last build passed all checks." }
                    }
                }
                Drawer { id: "ov-nav", title: "Navigation", docked: true, kind: DrawerKind::Navigation, on_dismiss: |_| {},
                    a { href: "#dialogs", "Dialogs and drawers" }
                }
            }
            h3 { "Popovers and tooltips" }
            div { class: "gallery-pair",
                for (id, state, side) in [
                    ("default", "", Side::Bottom), ("hover", "ui-force-hover", Side::Top),
                    ("focus", "ui-force-focus", Side::Right), ("active", "ui-force-active", Side::Left)
                ] {
                    div { key: "{id}", class: "ui-stack {state}",
                        span { class: "ui-eyebrow", "{side:?} · {id}" }
                        Popover { id: "ov-report-{id}", label: "Build report", icon: Glyph::Files, title: "Build 18",
                            side, initial_open: true, "All 12 checks passed."
                        }
                        Tooltip { id: "ov-copy-{id}", label: "Copy build ID", icon: Glyph::Copy, side,
                            text: "Use this ID to find the build in logs.", initial_open: true, on_press: |_| {} }
                    }
                }
            }
            div { class: "ui-row",
                Popover { id: "ov-closed", label: "Details", title: "Details", "Build 18" }
                Popover { id: "ov-disabled", label: "Details unavailable", disabled: true, title: "Details", "No build selected" }
                Tooltip { id: "ov-id", label: "Copy ID", text: "Copies the build ID.", on_press: |_| {} }
                Tooltip { id: "ov-no-id", label: "No ID to copy", text: "No build selected.", disabled: true, on_press: |_| {} }
            }
            h3 { "Menus" }
            div { class: "gallery-pair",
                div { class: "ui-force-hover",
                    DropdownMenu { id: "ov-options", label: "Build options", icon: Glyph::Settings, items: items(),
                        initial_open: true, on_select: |_| {} }
                }
                div { class: "ui-force-focus",
                    ContextMenu { id: "ov-context", label: "Map actions", items: items(),
                        initial_open: true, on_select: |_| {}, span { "Reef map" } }
                }
                div { class: "ui-force-active",
                    DropdownMenu { id: "ov-export", label: "Build actions", items: items(),
                        initial_open: true, initial_submenu: "export", on_select: |_| {} }
                }
                ContextMenu { id: "ov-empty", label: "Selection actions", items: vec![], initial_open: true, on_select: |_| {} }
            }
            div { class: "ui-row",
                DropdownMenu { id: "ov-dd", label: "Options", subject: "Build 18", items: items(), on_select: |_| {} }
                ContextMenu { id: "ov-ctx", label: "Actions", subject: "Build 18", items: items(), on_select: |_| {} }
                DropdownMenu { id: "ov-dd-off", label: "Options", subject: "Build 17", disabled: true, items: items(), on_select: |_| {} }
                ContextMenu { id: "ov-ctx-off", label: "Actions", subject: "Build 17", disabled: true, items: items(), on_select: |_| {} }
            }
            h3 { "Command search" }
            div { class: "gallery-pair",
                for (id, state) in [("hover","ui-force-hover"), ("focus","ui-force-focus")] {
                    div { key: "{id}", class: "{state}",
                        CommandPalette { id: "ov-find-{id}", initial_query: "lo", commands: commands(), on_select: |_| {}, on_dismiss: |_| {} }
                    }
                }
                CommandPalette { id: "ov-loading", pending: true, commands: vec![], on_select: |_| {}, on_dismiss: |_| {} }
                CommandPalette { id: "ov-failed", error: "Could not load commands. Reconnect and try again.",
                    commands: vec![], on_select: |_| {}, on_dismiss: |_| {} }
            }
            h3 { "Notifications" }
            div { class: "gallery-pair",
                div { class: "ui-toast-hover",
                    ToastStack { queue: notices(&[
                        (ToastKind::Neutral, "Moved to drafts", "Reef is now a draft.", Some("Undo")),
                        (ToastKind::Success, "Build ready", "All 12 checks passed.", None),
                        (ToastKind::Info, "Preview available", "Join the lobby to test the map.", Some("View")),
                    ]), on_intent: |_| {} }
                }
                div { class: "ui-stack",
                    div { class: "ui-toast-focus",
                        ToastStack { queue: notices(&[(ToastKind::Warning, "Storage running low", "One build slot left.", Some("Manage"))]), on_intent: |_| {} }
                    }
                    div { class: "ui-toast-active",
                        ToastStack { queue: notices(&[(ToastKind::Danger, "Build failed", "The map archive could not be read.", Some("Retry"))]), on_intent: |_| {} }
                    }
                }
            }
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[test]
fn gallery_includes_open_surfaces_and_transient_states() {
    let html = super::render(OverlaysGallery);
    for class in [
        "ui-alert-dialog",
        "ui-modal-form",
        "ui-sheet-top",
        "ui-sheet-bottom",
        "ui-sheet-left",
        "ui-sheet-right",
        "ui-popover",
        "ui-tooltip",
        "ui-menu-panel",
        "ui-force-hover",
        "ui-force-active",
        "ui-force-focus",
        "ui-toasts",
        "ui-palette",
    ] {
        assert!(html.contains(class), "missing {class}");
    }
    assert!(html.contains("<mark>"));
    assert!(html.contains("aria-busy=\"true\""));
    assert!(html.contains("aria-invalid=\"true\""));
}
