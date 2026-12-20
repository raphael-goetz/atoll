use super::*;
use crate::ReadState;

fn options() -> Vec<Choice> {
    let mut list = vec![
        Choice::new("lobby", "Lobby"),
        Choice::new("survival", "Survival"),
        Choice::new("build", "Build (unavailable)"),
        Choice::new("games", "Minigames"),
    ];
    list[2].disabled = true;
    list
}

/// Static examples for the native gallery. Popovers are laid out in flow so adjacent
/// examples stay visible at both review widths.
#[component]
pub fn ControlsGallery() -> Element {
    let variants = [
        (ButtonVariant::Primary, "Add server", Glyph::Plus),
        (ButtonVariant::Neutral, "Search", Glyph::Search),
        (ButtonVariant::Quiet, "Copy", Glyph::Copy),
        (ButtonVariant::Destructive, "Discard", Glyph::Trash),
    ];
    let sizes = [ControlSize::Small, ControlSize::Medium, ControlSize::Large];
    let groups = options();
    let mut tabs = vec![
        Choice::new("instances", "Instances"),
        Choice::new("metrics", "Metrics"),
        Choice::new("console", "Console"),
        Choice::new("settings", "Settings"),
    ];
    tabs[3].disabled = true;
    rsx! {
        div { class: "ui-stack ui-control-samples",
            h3 { "Actions" }
            for size in sizes {
                div { class: "ui-row",
                    strong { "{size:?}" }
                    for (variant, label, icon) in variants {
                        Button { label, size, variant, icon, on_press: |_| {} }
                        Button { label, size, variant, icon, icon_only: true, on_press: |_| {} }
                    }
                }
            }
            div { class: "ui-row ui-preview-hover",
                strong { "Hover" }
                for (variant, label, _) in variants { Button { label, variant, on_press: |_| {} } }
            }
            div { class: "ui-row ui-preview-press",
                strong { "Pressed" }
                for (variant, label, _) in variants { Button { label, variant, on_press: |_| {} } }
            }
            div { class: "ui-row ui-preview-focus",
                strong { "Keyboard focus" }
                for (variant, label, _) in variants { Button { label, variant, on_press: |_| {} } }
            }
            div { class: "ui-row",
                strong { "Disabled" }
                for (variant, label, _) in variants {
                    Button { label, variant, disabled: true, described_by: "actions-blocked", on_press: |_| {} }
                }
                span { class: "ui-caption", id: "actions-blocked", "Reconnect to use these actions." }
            }
            div { class: "ui-row",
                Button { label: "Save draft", variant: ButtonVariant::Primary, pending: "Saving draft", on_press: |_| {} }
                Button { label: "Save draft", described_by: "save-error", on_press: |_| {} }
                span { class: "ui-field-error", id: "save-error", role: "alert", "Save failed. Your edits are still here. Try again." }
            }
            div { class: "ui-row",
                Button { label: "More", expanded: false, on_press: |_| {} }
                Button { label: "Filters", expanded: true, controls: "control-filters", on_press: |_| {} }
                div { class: "ui-row", id: "control-filters",
                    Toggle { label: "Running", pressed: true, on_toggle: |_| {} }
                    Toggle { label: "Starting", pressed: false, on_toggle: |_| {} }
                    Toggle { label: "Offline", pressed: false, disabled: true, on_toggle: |_| {} }
                }
            }
            h3 { "Fields and validation" }
            div { class: "ui-control-grid",
                TextField { id: "group-search", label: "Find a group", kind: TextKind::Search, size: ControlSize::Small,
                    icon: Glyph::Search, value: "Lobby", clearable: true, on_edit: |_| {} }
                TextField { id: "network-name", label: "Network name", required: true,
                    value: "Driftwood", hint: "Shown in the workspace switcher.", on_edit: |_| {} }
                TextField { id: "server-name", label: "Server name", size: ControlSize::Large, value: "Lobby 2",
                    required: true, hint: "Use a unique name.", error: "Use lowercase letters, digits and hyphens, such as lobby-2.", on_edit: |_| {} }
                TextField { id: "capacity", label: "Capacity", kind: TextKind::Number, unit: "players", value: "64", on_edit: |_| {} }
                TextField { id: "group-id", label: "Group ID", read_only: true, value: "survival", on_edit: |_| {} }
                TextField { id: "quota", label: "Quota", disabled: true, hint: "Reconnect to edit the quota.", value: "4", on_edit: |_| {} }
                TextField { id: "sign-in", label: "Password", kind: TextKind::Password, value: "", required: true, on_edit: |_| {} }
                TextField { id: "translation", label: "Default description for newly created server groups", value: "", placeholder: "A quiet place to build", on_edit: |_| {} }
                TextField { id: "release-message", label: "Release notes", kind: TextKind::Multiline,
                    value: "New entry point at the pier.", on_edit: |_| {} }
            }
            h3 { "Selection" }
            div { class: "ui-control-grid",
                Select { id: "transfer", label: "Transfer to", value: "games", options: groups.clone(), on_select: |_| {} }
                Select { id: "picker", label: "Default group", value: "survival", required: true, options: groups.clone(), on_select: |_| {} }
                ComboBox { id: "combo", label: "Find a server group", selected: groups[0].clone(),
                    options: ReadState::Ready(groups.clone()), on_select: |_| {}, on_retry: |_| {} }
                Select { id: "locked-picker", label: "Target group", value: "lobby", disabled: true,
                    hint: "Cannot change the target after review.", options: groups.clone(), on_select: |_| {} }
                Select { id: "invalid-picker", label: "Fallback group", value: "lobby",
                    error: "Choose a group other than Lobby.", options: groups.clone(), on_select: |_| {} }
                ComboBox { id: "combo-open", label: "Available groups", initially_open: true, selected: groups[1].clone(),
                    options: ReadState::Ready(groups.clone()), on_select: |_| {}, on_retry: |_| {} }
                ComboBox { id: "combo-empty", label: "Matching groups", initially_open: true,
                    options: ReadState::Empty, on_select: |_| {}, on_retry: |_| {} }
                ComboBox { id: "combo-loading", label: "Refreshing groups", selected: groups[1].clone(),
                    options: ReadState::Loading, on_select: |_| {}, on_retry: |_| {} }
                ComboBox { id: "combo-failed", label: "Current group", selected: groups[0].clone(),
                    options: ReadState::Failed { message: "Groups could not refresh.".into() }, on_select: |_| {}, on_retry: |_| {} }
                ComboBox { id: "combo-stale", label: "Last known groups", selected: groups[1].clone(),
                    options: ReadState::Stale { data: groups.clone(), last_updated: "08:40 UTC".into() }, on_select: |_| {}, on_retry: |_| {} }
                ComboBox { id: "combo-disabled", label: "Deployment group", disabled: true, selected: groups[0].clone(),
                    options: ReadState::Ready(groups.clone()), hint: "Available after review.", on_select: |_| {}, on_retry: |_| {} }
            }
            div { class: "ui-control-grid",
                Select { id: "small-picker", label: "Server group · Small", value: "lobby", options: groups.clone(), size: ControlSize::Small, on_select: |_| {} }
                ComboBox { id: "small-combo", label: "Find a group · Small", selected: groups[0].clone(), size: ControlSize::Small,
                    options: ReadState::Ready(groups.clone()), on_select: |_| {}, on_retry: |_| {} }
                Select { id: "large-picker", label: "Server group · Large", value: "games", options: groups.clone(), size: ControlSize::Large, on_select: |_| {} }
                ComboBox { id: "large-combo", label: "Find a group · Large", selected: groups[3].clone(), size: ControlSize::Large,
                    options: ReadState::Ready(groups), on_select: |_| {}, on_retry: |_| {} }
            }
            h3 { "Tabs" }
            Tabs { id: "group-tabs", label: "Server group details", tabs, selected: "instances", on_select: |_| {},
                p { "Three Lobby instances are running." }
            }
            Tabs { id: "failed-tabs", label:"Unavailable metrics", selected:"metrics", on_select: |_| {},
                tabs: vec![Choice::new("instances", "Instances"), Choice::new("metrics", "Metrics")],
                div { class:"ui-row", role:"alert",
                    "Metrics could not load."
                    Button { label:"Retry", size:ControlSize::Small, on_press: |_| {} }
                }
            }
        }
    }
}
