//! Replica health and operator-provided actions. The owner supplies authorized
//! menu items and decides which intents require a review.

use super::{InstanceRole, count, duration};
use crate::{
    Card, Choice, DropdownMenu, EmptyKind, EmptyState, Glyph, Icon, MenuItem, Meter, Select,
    Status, StatusPill, Tag,
};
use dioxus::prelude::*;
use std::collections::BTreeMap;

/// One replica's last confirmed measurements. Missing samples stay distinct
/// from zero, including tick rates on instances that do not run a simulation.
#[derive(Clone, Debug, PartialEq)]
pub struct InstanceSnapshot {
    /// Stable, HTML-safe identity, unique within a grid.
    pub id: String,
    /// Operator-facing name.
    pub name: String,
    /// Workload category.
    pub role: InstanceRole,
    /// Location label. A blank label groups with unknown regions.
    pub region: String,
    /// Current health, independent of the workload category.
    pub status: Status,
    /// Current occupancy.
    pub players: Option<u64>,
    /// Ticks per second.
    pub tps: Option<f64>,
    /// Share of the memory budget in use, from zero to one hundred.
    pub memory_percent: Option<f64>,
    /// Share of the CPU budget in use, from zero to one hundred.
    pub cpu_percent: Option<f64>,
    /// Time since this process started.
    pub uptime_seconds: Option<u64>,
    /// Permitted menu entries. An empty list omits the trigger.
    pub actions: Vec<MenuItem>,
    /// Visible reason to disable the entire menu, such as a lost connection.
    pub actions_disabled: Option<String>,
}

/// A selection scoped to a replica, even after regrouping or reordering.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstanceAction {
    /// Stable identity from the snapshot.
    pub instance_id: String,
    /// Selected menu leaf.
    pub action_id: String,
}

/// The grouping to display in an [`InstanceGrid`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum InstanceGrouping {
    /// Group replicas by workload.
    #[default]
    Role,
    /// Group workloads by location.
    Region,
}

fn region_label(region: &str) -> &str {
    match region.trim() {
        "" => "Unknown region",
        label => label,
    }
}

/// A region name with a map glyph. No country or flag is inferred.
#[component]
pub fn RegionBadge(region: String) -> Element {
    let label = region_label(&region);
    rsx! {
        span { class: "ui-badge ui-region-badge",
            Icon { glyph: Glyph::Map }
            span { class: "ui-sr-only", "Region " }
            "{label}"
        }
    }
}

fn percentage(sample: Option<f64>) -> Option<f64> {
    sample
        .filter(|value| (0.0..=100.0).contains(value))
        .map(|value| (value * 10.0).round() / 10.0)
}

/// An instance's workload, measurements, uptime and actions. Supply a
/// document-unique `id` independent of the snapshot's operation target. Use
/// `compact` for player and tick readings without resource meters. Supply a
/// `footer` to replace region and uptime with other reported metadata.
#[component]
pub fn InstanceCard(
    id: String,
    instance: InstanceSnapshot,
    on_action: EventHandler<InstanceAction>,
    #[props(default)] compact: bool,
    footer: Option<Element>,
) -> Element {
    let players = instance.players.map(count);
    let tps = instance
        .tps
        .filter(|value| value.is_finite() && *value >= 0.0)
        .map(|value| crate::format_number(format_args!("{value:.1}")));
    let uptime = instance.uptime_seconds.map(duration);
    let menu = (!instance.actions.is_empty()).then(|| {
        let instance_id = instance.id;
        rsx! {
            DropdownMenu {
                id: "{id}-actions", label: "Actions", subject: "{instance.name}", items: instance.actions,
                disabled: instance.actions_disabled.is_some(),
                on_select: move |action_id| on_action.call(InstanceAction {
                    instance_id: instance_id.clone(), action_id,
                }),
            }
        }
    });
    rsx! {
        div { id: "{id}", class: "ui-instance-card", role: "group", aria_label: "{instance.name}",
            Card {
                title: "{instance.name}", action: menu, compact,
                tag: rsx! {
                    div { class: "ui-row",
                        Tag { label: instance.role.label(), tone: instance.role.tone() }
                        StatusPill { status: instance.status }
                    }
                },
                footer: footer.unwrap_or_else(|| rsx! {
                    RegionBadge { region: instance.region }
                    span { class: "ui-instance-uptime",
                        "Uptime " code { {uptime.as_deref().unwrap_or("No sample")} }
                    }
                }),
                div { class: "ui-stack",
                    dl { class: "ui-instance-stats",
                        for (label, reading) in [("Players", players), ("TPS", tps)] {
                            div {
                                dt { class: "ui-caption", "{label}" }
                                dd {
                                    if let Some(value) = reading { "{value}" }
                                    else { span { "No sample" } }
                                }
                            }
                        }
                    }
                    if !compact {
                        div { class: "ui-instance-meters",
                            Meter { label: "Memory", value: percentage(instance.memory_percent), unit: "%" }
                            Meter { label: "CPU", value: percentage(instance.cpu_percent), unit: "%" }
                        }
                    }
                    if let Some(reason) = instance.actions_disabled {
                        p { class: "ui-instance-reason", "{reason}" }
                    }
                }
            }
        }
    }
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Group {
    Role(InstanceRole),
    Region(String),
}

impl Group {
    fn label(&self) -> &str {
        match self {
            Self::Role(role) => role.label(),
            Self::Region(region) => region,
        }
    }
}

/// Responsive groups in role or region order, preserving caller order within
/// each group. Provide `on_group_change` to show a controlled grouping selector.
/// Update `group_by` with its choice.
#[component]
pub fn InstanceGrid(
    id: String,
    instances: Vec<InstanceSnapshot>,
    #[props(default)] group_by: InstanceGrouping,
    on_group_change: Option<EventHandler<InstanceGrouping>>,
    on_action: EventHandler<InstanceAction>,
) -> Element {
    let mut groups = BTreeMap::<Group, Vec<InstanceSnapshot>>::new();
    for instance in instances {
        let key = match group_by {
            InstanceGrouping::Role => Group::Role(instance.role),
            InstanceGrouping::Region => Group::Region(region_label(&instance.region).to_owned()),
        };
        groups.entry(key).or_default().push(instance);
    }
    rsx! {
        div { id: "{id}", class: "ui-stack ui-instance-grid",
            if let Some(change) = on_group_change {
                div { class: "ui-instance-grouping",
                    Select {
                        id: "{id}-grouping", label: "Group by",
                        value: if group_by == InstanceGrouping::Role { "role" } else { "region" },
                        options: vec![Choice::new("role", "Role"), Choice::new("region", "Region")],
                        on_select: move |key: String| change.call(if key == "role" {
                            InstanceGrouping::Role
                        } else {
                            InstanceGrouping::Region
                        }),
                    }
                }
            }
            if groups.is_empty() {
                EmptyState { kind: EmptyKind::NoMatches, compact: true, title: "No instances",
                    guidance: "Check the selected environment and filters." }
            }
            for (group, entries) in groups {
                div { key: "{group.label()}", class: "ui-stack", role: "group", aria_label: "{group.label()}",
                    div { class: "ui-row",
                        h4 { "{group.label()}" }
                        span { class: "ui-caption", "{entries.len()}" }
                    }
                    div { class: "ui-instance-cards",
                        for instance in entries {
                            InstanceCard {
                                key: "{instance.id}", id: "{id}-card-{instance.id}", instance, on_action,
                            }
                        }
                    }
                }
            }
        }
    }
}

pub(super) const CSS: &str = r#"
.ui-instance-grouping { inline-size:min(100%,14rem) }
.ui-instance-cards {
    display:grid; grid-template-columns:repeat(auto-fill,minmax(min(100%,19rem),1fr));
    gap:var(--space-4)
}
.ui-instance-card > .ui-card { block-size:100%; grid-template-rows:auto 1fr auto }
.ui-instance-card :is(.ui-card-tag .ui-row,footer) { justify-content:space-between }
.ui-instance-card footer { padding-block-start:var(--space-3); border-block-start:var(--stroke-hairline) solid var(--border) }
.ui-instance-uptime,.ui-instance-reason { color:var(--muted) }
.ui-instance-uptime code { color:var(--text) }
.ui-region-badge { gap:var(--space-1); color:var(--muted) }
.ui-instance-stats,.ui-instance-meters {
    display:grid; grid-template-columns:repeat(auto-fit,minmax(min(100%,7rem),1fr));
    gap:var(--space-3); font-variant-numeric:tabular-nums
}
.ui-instance-stats dd { font:var(--type-metric); letter-spacing:var(--tracking-metric); margin-block-start:var(--space-1) }
.ui-instance-stats dd span { font:var(--type-body); letter-spacing:var(--tracking-body); color:var(--muted) }
.ui-instance-meters .ui-readout-label { gap:var(--space-1) }
.ui-instance-meters .ui-readout-track { block-size:var(--space-2); background:var(--surface); color:var(--series-1) }
.ui-instance-meters .ui-meter + .ui-meter .ui-readout-track { color:var(--series-2) }
.ui-preview-hover > .ui-instance-card .ui-menu-trigger { border-color:var(--edge-strong) }
.ui-preview-focus > .ui-instance-card .ui-menu-trigger {
    outline:var(--stroke-focus) solid var(--focus); outline-offset:var(--stroke-offset)
}
.ui-preview-press > .ui-instance-card .ui-menu-trigger {
    background:var(--selected); color:var(--accent); border-color:var(--accent)
}
"#;

#[cfg(any(feature = "gallery", all(test, not(target_arch = "wasm32"))))]
fn sample(name: &str, role: InstanceRole, region: &str, players: u64) -> InstanceSnapshot {
    let (memory, cpu, uptime) = match role {
        InstanceRole::Proxy => (64.0, 27.1, 745_100),
        InstanceRole::Lobby => (37.5, 41.0, 48_960),
        InstanceRole::Queue => (15.3, 5.2, 12_480),
        InstanceRole::Game => (48.5, 32.0, 184_200),
        InstanceRole::Dev => (21.0, 73.8, 18),
        InstanceRole::Build => (0.0, 0.0, 0),
    };
    InstanceSnapshot {
        id: name.to_owned(),
        name: name.to_owned(),
        role,
        region: region.to_owned(),
        status: Status::Healthy,
        players: Some(players),
        tps: (!matches!(role, InstanceRole::Proxy | InstanceRole::Queue)).then_some(20.0),
        memory_percent: Some(memory),
        cpu_percent: Some(cpu),
        uptime_seconds: Some(uptime),
        actions: vec![
            MenuItem::new("logs", "View logs").icon(Glyph::Terminal),
            MenuItem::new("metrics", "Show metrics").icon(Glyph::Activity),
            MenuItem::new("restart", "Review restart").icon(Glyph::Retry),
        ],
        actions_disabled: None,
    }
}

#[cfg(feature = "gallery")]
#[component]
pub(super) fn InstancesGallery() -> Element {
    use InstanceRole::{Build, Dev, Game, Lobby, Proxy, Queue};
    let mut grouping = use_signal(|| InstanceGrouping::Region);
    let mut reef = sample("reef-02", Game, "West", 132);
    reef.status = Status::Degraded;
    reef.tps = Some(15.7);
    reef.memory_percent = Some(91.0);
    reef.cpu_percent = Some(84.0);
    let mut dev = sample("workshop", Dev, "West", 0);
    dev.status = Status::Starting;
    dev.tps = None;
    dev.actions_disabled = Some("Actions unlock when startup finishes.".into());
    let mut build = sample("shipyard", Build, "West", 0);
    build.status = Status::Offline;
    build.players = None;
    build.memory_percent = None;
    build.cpu_percent = None;
    build.tps = None;
    build.uptime_seconds = None;
    build.actions.clear();
    let mut shoal = sample("reef-03", Game, "West", 126);
    shoal.cpu_percent = Some(53.3);
    shoal.memory_percent = Some(58.0);
    shoal.uptime_seconds = Some(7_500);
    rsx! {
        h3 { "Instances" }
        InstanceGrid {
            id: "network-instances", group_by: grouping(),
            on_group_change: move |value| grouping.set(value), on_action: |_| {},
            instances: vec![
                sample("gateway", Proxy, "East", 1284),
                sample("pier", Lobby, "East", 64),
                sample("standby", Queue, "East", 12),
                reef.clone(), dev, build,
            ],
        }
        h3 { "Replicas by role" }
        InstanceGrid {
            id: "network-replicas", on_action: |_| {},
            instances: vec![
                sample("reef-01", Game, "East", 112),
                reef.clone(), shoal,
            ],
        }
        h3 { "Compact reporting" }
        div { class: "ui-instance-cards",
            InstanceCard {
                id: "network-compact", compact: true, instance: reef, on_action: |_| {},
                footer: rsx! { span { class: "ui-caption", "Last report 15:47 UTC" } },
            }
        }
        h3 { "Instance actions" }
        div { class: "ui-instance-cards",
            for (state, label) in [("hover", "Hover"), ("focus", "Keyboard focus"), ("press", "Pressed")] {
                div { class: "ui-stack ui-preview-{state}",
                    span { class: "ui-caption", "{label}" }
                    InstanceCard {
                        id: "network-action-{state}",
                        instance: sample("pier", Lobby, "East", 64), on_action: |_| {},
                    }
                }
            }
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use crate::network::render;

    #[test]
    fn card_names_its_target_and_preserves_numbers_and_units() {
        let instance = sample("reef", InstanceRole::Game, "West", 12_345);
        let html = render(move || {
            rsx! {
                InstanceCard { id: "preview", instance, on_action: |_| {} }
            }
        });
        for part in [
            "class=\"ui-instance-card\" role=\"group\" aria-label=\"reef\"",
            "class=\"ui-tag ui-tag-",
            "class=\"ui-status-pill\"",
            "class=\"ui-badge ui-region-badge\"",
            "aria-haspopup=\"menu\"",
            "aria-label=\"Actions for reef\"",
            "id=\"preview-actions-trigger\"",
            "aria-valuetext=\"48.5 %\"",
            "aria-valuetext=\"32 %\"",
            "12,345",
            "20.0",
            "2d 3h",
        ] {
            assert!(html.contains(part), "missing {part}");
        }
        assert_eq!(html.matches("role=\"meter\"").count(), 2);
    }

    #[test]
    fn compact_card_limits_its_readings_to_reported_metrics() {
        let instance = sample("reef", InstanceRole::Game, "", 12_345);
        let html = render(move || {
            rsx! {
                InstanceCard { id: "selected", instance, compact: true, on_action: |_| {},
                    footer: rsx! { span { "Latest report" } } }
            }
        });
        for cue in ["Latest report", "Players", "12,345", "TPS", "20.0"] {
            assert!(html.contains(cue), "missing {cue}");
        }
        for cue in ["role=\"meter\"", "Uptime", "ui-region-badge"] {
            assert!(!html.contains(cue), "unexpected {cue}");
        }
    }

    #[test]
    fn invalid_measurements_stay_unavailable_and_disabled_actions_have_a_reason() {
        let mut instance = sample("reef", InstanceRole::Game, " ", 0);
        instance.tps = Some(f64::NAN);
        instance.cpu_percent = Some(f64::INFINITY);
        instance.memory_percent = Some(-1.0);
        instance.actions_disabled = Some("Reconnect to see actions.".into());
        let html = render(move || {
            rsx! {
                InstanceCard { id: "preview", instance, on_action: |_| {} }
            }
        });
        assert!(html.contains("Unknown region"));
        assert!(html.contains("No sample"));
        assert!(html.contains("Reconnect to see actions."));
        assert!(html.contains("disabled"));
        assert!(!html.contains("role=\"meter\""));
        assert!(!html.contains("NaN"));
        assert_eq!(html.matches("No reading").count(), 2);
        assert_eq!(percentage(Some(0.0)), Some(0.0));
        assert_eq!(percentage(Some(100.0)), Some(100.0));
        assert_eq!(percentage(Some(20.321)), Some(20.3));
    }

    #[test]
    fn grouping_changes_buckets_but_keeps_replica_ids() {
        for (group_by, groups) in [
            (InstanceGrouping::Role, ["Proxy", "Game"]),
            (InstanceGrouping::Region, ["East", "West"]),
        ] {
            let html = render(move || {
                rsx! {
                    InstanceGrid {
                        id: "live", group_by, on_group_change: |_| {}, on_action: |_| {},
                        instances: vec![
                            sample("reef", InstanceRole::Game, "West", 39),
                            sample("entry", InstanceRole::Proxy, "East", 78),
                            sample("reef-2", InstanceRole::Game, "East", 39),
                        ],
                    }
                }
            });
            for group in groups {
                assert_eq!(
                    html.matches(&format!("role=\"group\" aria-label=\"{group}\""))
                        .count(),
                    1,
                );
            }
            assert_eq!(html.matches("class=\"ui-instance-cards\"").count(), 2);
            assert!(html.contains("for=\"live-grouping\""));
            for replica in ["entry", "reef", "reef-2"] {
                assert!(html.contains(&format!("id=\"live-card-{replica}-actions-trigger\"")));
            }
        }
    }

    #[test]
    fn no_records_or_permitted_actions_create_no_menu() {
        let mut instance = sample("read-only", InstanceRole::Lobby, "North", 0);
        instance.actions.clear();
        let html = render(move || {
            rsx! {
                InstanceGrid { id: "empty", instances: vec![], on_action: |_| {} }
                InstanceCard { id: "view-only", instance, on_action: |_| {} }
            }
        });
        assert!(html.contains("No instances"));
        assert!(!html.contains("aria-haspopup"));
        assert!(!html.contains("<select"));
    }
}
