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

const SIZES: [ControlSize; 3] = [ControlSize::Small, ControlSize::Medium, ControlSize::Large];

/// Static examples rendered in each gallery theme. In-flow menus leave the
/// neighboring samples visible even when the gallery collapses to one column.
#[component]
pub fn ControlsGallery() -> Element {
    rsx! {
        div { class: "ui-stack ui-control-samples",
            Actions {}
            h3 { "Fields and selection" }
            for states in [
                [Sample::Small, Sample::Default, Sample::Large],
                [Sample::Hover, Sample::Focus, Sample::Pressed],
                [Sample::Empty, Sample::Invalid, Sample::Disabled],
            ] {
                div { class: "ui-control-grid ui-control-columns",
                    for state in states {
                        FieldSamples { state }
                    }
                }
            }
            h3 { "Read only" }
            div { class: "ui-control-grid",
                TextField { id: "group-id", label: "Group ID", read_only: true, value: "survival", on_edit: |_| {} }
                SearchField { id: "query-locked", label: "Saved query", read_only: true, value: "Spawn", on_edit: |_| {} }
                PasswordField { id: "locked-key", label: "Access key", read_only: true, value: "", on_edit: |_| {} }
                NumberField { id: "locked-count", label: "Replicas", read_only: true, value: "3", on_edit: |_| {} }
                TextArea { id: "locked-notes", label: "Release notes", read_only: true, value: "New entry point at the pier.", on_edit: |_| {} }
            }
            h3 { "Drafts and validation" }
            div { class: "ui-control-grid",
                Field { id: "review-date", label: "Review date", required: true, hint: "Use the network calendar.",
                    input { id: "review-date", r#type: "date", required: true, aria_describedby: "review-date-hint" }
                }
                TextArea { id: "details-growing", label: "Welcome message", rows: 2, max_length: 140,
                    value: "Welcome to Driftwood!\nFollow the path to the ferry.\nThe boat leaves at sunset.", on_edit: |_| {} }
                TextArea { id: "details-manual", label: "Scratchpad", autosize: false, counter: false,
                    hint: "Drag the lower edge to resize.", value: "Inspect the new spawn.", on_edit: |_| {} }
                NumberField { id: "count-min", label: "Minimum replicas", value: "0", min: 0, max: 10, on_edit: |_| {} }
                NumberField { id: "count-max", label: "Maximum replicas", value: "10", min: 0, max: 10, on_edit: |_| {} }
                Slider { id: "equal-range", label: "Fixed time", value: SliderValue::Range(12, 12), max: 24, on_change: |_| {} }
                TextField { id: "legacy-secret", label: "One-time code", kind: TextKind::Password, value: "", required: true, on_edit: |_| {} }
                TextField { id: "legacy-number", label: "Capacity", kind: TextKind::Number, unit: "players", value: "64", on_edit: |_| {} }
                TextField { id: "legacy-multi", label: "Group description", kind: TextKind::Multiline,
                    value: "A quiet place to build.", on_edit: |_| {} }
            }
            ChoiceStates {}
            TabStates {}
        }
    }
}

#[component]
fn Actions() -> Element {
    let variants = [
        (ButtonVariant::Primary, "Add server", Glyph::Plus),
        (ButtonVariant::Secondary, "Search", Glyph::Search),
        (ButtonVariant::Destructive, "Discard", Glyph::Trash),
        (ButtonVariant::Ghost, "Copy", Glyph::Copy),
        (ButtonVariant::Link, "Details", Glyph::ArrowRight),
        (ButtonVariant::Game, "Play", Glyph::Play),
    ];
    rsx! {
        h3 { "Actions" }
        for size in SIZES {
            div { class: "ui-row ui-action-line",
                strong { "{size:?}" }
                for (variant, label, icon) in variants {
                    Button { label, size, variant, icon, on_press: |_| {} }
                }
            }
            div { class: "ui-row ui-action-line",
                strong { "Icons" }
                for (variant, label, icon) in variants {
                    Button { label, size, variant, icon, icon_only: true, on_press: |_| {} }
                }
                Toggle { label: "Running", size, pressed: true, on_toggle: |_| {} }
                Toggle { label: "Offline", size, pressed: false, on_toggle: |_| {} }
            }
        }
        for (caption, class, disabled, loading) in [
            ("Default", "", false, false),
            ("Hover", "ui-preview-hover", false, false),
            ("Focus", "ui-preview-focus", false, false),
            ("Pressed", "ui-preview-press", false, false),
            ("Disabled", "", true, false),
            ("Loading", "", false, true),
        ] {
            div { class: "ui-row ui-action-line {class}",
                strong { "{caption}" }
                for (variant, label, _) in variants {
                    Button { label, variant, disabled, loading, described_by: disabled.then(|| "controls-blocked".to_owned()), on_press: |_| {} }
                }
                Button { label: "Open map", icon: Glyph::Map, icon_only: true, disabled, loading, on_press: |_| {} }
                if !loading { Toggle { label: "Live", pressed: true, disabled, on_toggle: |_| {} } }
                if disabled { span { class: "ui-caption", id: "controls-blocked", "Reconnect to use these actions." } }
            }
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
        div { class: "ui-row",
            Button { label: "Save draft", variant: ButtonVariant::Primary, pending: "Saving draft", on_press: |_| {} }
            Button { label: "Save draft", described_by: "save-error", on_press: |_| {} }
            span { class: "ui-field-error", id: "save-error", role: "alert", "Save failed. Your edits are still here. Try again." }
        }
        div { class: "ui-control-grid",
            Button { label: "Open groups", full_width: true, variant: ButtonVariant::Primary, href: "#groups-title" }
            Button { label: "View settings", full_width: true, variant: ButtonVariant::Secondary, href: "#navigation", disabled: true }
            Button { label: "Explore maps", full_width: true, variant: ButtonVariant::Game, href: "#controls", icon: Glyph::Map }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Sample {
    Small,
    Default,
    Large,
    Hover,
    Focus,
    Pressed,
    Empty,
    Invalid,
    Disabled,
}

impl Sample {
    fn class(self) -> &'static str {
        match self {
            Self::Hover => "ui-preview-hover",
            Self::Focus => "ui-preview-focus",
            Self::Pressed => "ui-preview-press",
            _ => "",
        }
    }

    fn size(self) -> ControlSize {
        match self {
            Self::Small => ControlSize::Small,
            Self::Large => ControlSize::Large,
            _ => ControlSize::Medium,
        }
    }
}

#[component]
fn FieldSamples(state: Sample) -> Element {
    let size = state.size();
    let disabled = state == Sample::Disabled;
    let empty = state == Sample::Empty;
    let invalid = state == Sample::Invalid;
    let error = |message: &str| invalid.then(|| message.to_owned());
    let prefix = format!("sample-{state:?}");
    let groups = options();
    let checked = !matches!(state, Sample::Small | Sample::Empty | Sample::Invalid);
    rsx! {
        div { class: "ui-stack {state.class()}",
            h4 { "{state:?}" }
            TextField { id: "{prefix}-name", label: "Server name", size, disabled, required: true,
                value: if empty { "" } else if invalid { "Lobby 2" } else { "lobby-2" },
                placeholder: "lobby-2", hint: "Use a unique name.", error: error("Use lowercase letters, digits and hyphens."), on_edit: |_| {} }
            SearchField { id: "{prefix}-search", label: "Find a map", size, disabled,
                value: if empty { "" } else { "Harbor" }, placeholder: "Search maps",
                error: error("Choose a map in this network."), on_edit: |_| {} }
            PasswordField { id: "{prefix}-secret", label: "Password", size, disabled, required: true,
                value: "", autocomplete: "current-password", error: error("Enter your password."), on_edit: |_| {} }
            NumberField { id: "{prefix}-number", label: "Capacity", size, disabled, unit: "players",
                value: if empty { "" } else if invalid { "90" } else { "32" }, min: 0, max: 64, step: 4,
                error: error("Use a multiple of four up to 64."), on_edit: |_| {} }
            TextArea { id: "{prefix}-notes", label: "Release notes", size, disabled, rows: 2, max_length: 100,
                value: if empty || invalid { "" } else { "Rebuilt the east dock." }, placeholder: "Describe this change",
                error: error("Summarize your changes."), on_edit: |_| {} }
            Select { id: "{prefix}-group", label: "Default group", size, disabled, required: true,
                value: if empty { "" } else { "survival" }, options: if empty { vec![] } else { groups.clone() },
                error: error("Choose a group with an open slot."), on_select: |_| {} }
            ComboBox { id: "{prefix}-combo", label: "Find a group", size, disabled,
                selected: (!empty).then(|| groups[0].clone()), options: ReadState::Ready(groups.clone()),
                error: error("Choose a different group."), on_select: |_| {}, on_retry: |_| {} }
            Switch { id: "{prefix}-switch", label: "Live updates", size, disabled, checked,
                error: error("Enable updates to follow the log."), on_toggle: |_| {} }
            Checkbox { id: "{prefix}-check", label: "Include builds", size, disabled, checked,
                error: error("Include at least one group."), on_toggle: |_| {} }
            Checkbox { id: "{prefix}-mixed", label: "All groups", size, disabled, checked: false,
                indeterminate: !empty, on_toggle: |_| {} }
            RadioGroup { id: "{prefix}-radios", label: "Destination", size, disabled,
                value: if invalid { "" } else { "lobby" }, options: if empty { vec![] } else { groups },
                required: true, error: error("Select a destination."), on_select: |_| {} }
            Slider { id: "{prefix}-weight", label: "Spawn weight", size, disabled,
                step: 5, value: SliderValue::Single(if empty { 0 } else { 60 }),
                error: error("The combined weight exceeds 100."), on_change: |_| {} }
            Slider { id: "{prefix}-range", label: "Party size", size, disabled,
                min: 1, max: 16, value: SliderValue::Range(3, 10),
                error: error("Choose a range within the arena capacity."), on_change: |_| {} }
        }
    }
}

#[component]
fn ChoiceStates() -> Element {
    let groups = options();
    rsx! {
        h3 { "Options and refresh" }
        div { class: "ui-control-grid",
            ComboBox { id: "combo-open", label: "Available groups", initially_open: true, selected: groups[1].clone(),
                options: ReadState::Ready(groups.clone()), on_select: |_| {}, on_retry: |_| {} }
            ComboBox { id: "combo-empty", label: "Matching groups", initially_open: true,
                options: ReadState::Empty, on_select: |_| {}, on_retry: |_| {} }
            ComboBox { id: "combo-loading", label: "Refreshing groups", selected: groups[1].clone(),
                options: ReadState::Loading, on_select: |_| {}, on_retry: |_| {} }
            ComboBox { id: "combo-failed", label: "Current group", selected: groups[0].clone(),
                options: ReadState::Failed { message: "Groups could not refresh.".into() }, on_select: |_| {}, on_retry: |_| {} }
            ComboBox { id: "combo-stale", label: "Last known groups", selected: groups[1].clone(),
                options: ReadState::Stale { data: groups, last_updated: "08:40 UTC".into() }, on_select: |_| {}, on_retry: |_| {} }
        }
    }
}

#[component]
fn TabStates() -> Element {
    let mut tabs = vec![
        Choice::new("instances", "Instances"),
        Choice::new("metrics", "Metrics"),
        Choice::new("console", "Console"),
        Choice::new("settings", "Settings"),
    ];
    tabs[3].disabled = true;
    rsx! {
        h3 { "Tabs" }
        for state in [Sample::Small, Sample::Default, Sample::Large, Sample::Hover, Sample::Focus, Sample::Pressed] {
            div { class: "{state.class()}",
                Tabs { id: "tabs-{state:?}", label: "Group details · {state:?}", tabs: tabs.clone(),
                    selected: "instances", size: state.size(), on_select: |_| {},
                    p { class: "ui-caption", "{state:?} · Three Lobby instances are running." }
                }
            }
        }
        Tabs { id: "failed-tabs", label: "Unavailable metrics", selected: "metrics", on_select: |_| {}, tabs,
            div { class: "ui-row", role: "alert",
                "Metrics could not load."
                Button { label: "Retry", size: ControlSize::Small, on_press: |_| {} }
            }
        }
        Tabs { id: "empty-tabs", label: "No available groups", selected: "", tabs: vec![], on_select: |_| {},
            span { "No groups" }
        }
    }
}
