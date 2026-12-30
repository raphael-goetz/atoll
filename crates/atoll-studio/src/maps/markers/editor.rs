use std::rc::Rc;

use atoll_ui::{Button, ButtonVariant, Checkbox, Choice, Glyph, Select, TextField, Toggle};
use dioxus::prelude::*;

use super::model::{AXES, Draft, Issue, Kind, Layers, Metadata};

#[component]
pub(super) fn Editor(
    initial: Draft,
    source: Rc<Metadata>,
    dimension: String,
    picked: Option<[i32; 3]>,
    mut layers: Signal<Layers>,
    on_stage: EventHandler<()>,
    on_cancel: EventHandler<()>,
    #[props(default)] on_modified: EventHandler<bool>,
) -> Element {
    let mut draft = use_signal(|| initial.clone());
    let mut issue = use_signal(|| None::<Issue>);
    let current = draft();
    let modified = current != initial;
    use_effect(use_reactive((&modified,), move |(changed,)| {
        on_modified.call(changed)
    }));
    let kind = current.kind;
    let label = kind.label();
    let available = picked.filter(|_| current.dimension == dimension);
    let error = move |name: &str| issue().filter(|e| e.0 == name).map(|e| e.1.to_string());
    let dimensions: Vec<_> = source
        .dimensions
        .keys()
        .map(|name| Choice::new(name, name))
        .collect();
    let teams: Vec<_> = std::iter::once(Choice::new("", "No team"))
        .chain(
            source
                .teams
                .iter()
                .map(|(id, team)| Choice::new(id, format!("{} · {id}", team.label))),
        )
        .collect();
    #[cfg(target_arch = "wasm32")]
    use_effect(move || {
        if issue().is_some() {
            let _ = atoll_ui::focus_first_invalid("map-marker-editor");
        }
    });
    let save = move |_| {
        let result = draft.read().stage(&source, &mut layers.write());
        match result {
            Ok(()) => on_stage.call(()),
            Err(err) => issue.set(Some(err)),
        }
    };
    rsx! {
        section { id: "map-marker-editor", class: "ui-stack", aria_label: "Edit {label}",
            h5 { if current.existing { "Edit {label}" } else { "New {label}" } }
            TextField {
                id: "map-entry-id", label: "Stable ID", value: current.id,
                read_only: current.existing, autofocus: true, error: error("id"),
                on_edit: move |v| draft.write().id = v,
            }
            if kind != Kind::Region {
                TextField {
                    id: "map-entry-title", label: match kind { Kind::Spawn => "Purpose", Kind::Objective => "Kind", _ => "Label" },
                    value: current.title, error: error("title"), on_edit: move |v| draft.write().title = v,
                }
            }
            Select {
                id: "map-entry-dimension", label: "Dimension", options: dimensions,
                value: current.dimension, error: error("dimension"),
                on_select: move |v| {
                    let mut d = draft.write();
                    d.dimension = v;
                    d.manual_edit();
                }
            }
            p { class: "ui-field-help",
                match kind {
                    Kind::Region => "Pick two opposite corners or type coordinates. Bounds include both blocks and round down.",
                    Kind::Marker => "Pick a block to mark its center or enter an exact point.",
                    Kind::Spawn => "Pick a floor block to place feet above it or enter the exact feet position.",
                    Kind::Objective => "Pick the block itself or enter its coordinates.",
                }
            }
            if available.is_none() {
                p { class: "ui-field-help", id: "map-exact-hint",
                    "To use a selection, pick detailed terrain in this dimension. A surface preview cannot set a position."
                }
            }
            for second in [false, true].into_iter().filter(|second| !*second || kind == Kind::Region) {
                div { key: "{second}", class:"ui-stack", role: "group", aria_label: if second { "Opposite corner" } else { "Position" },
                    div { class: "map-coordinates",
                        for (i, field) in AXES[usize::from(second)].into_iter().enumerate() {
                            TextField {
                                key: "{field}", id: "map-entry-{field}", label: field.to_uppercase(),
                                value: if second { current.opposite[i].clone() } else { current.xyz[i].clone() },
                                error: error(field), on_edit: move |v| {
                                    let mut d = draft.write();
                                    if second { d.opposite[i] = v; } else { d.xyz[i] = v; }
                                    d.manual_edit();
                                },
                            }
                        }
                    }
                    div { class: "ui-row",
                        Button {
                            label: if second { "Set opposite corner" } else if kind == Kind::Region { "Set first corner" } else { "Use selected block" },
                            disabled: available.is_none(),
                            described_by: available.is_none().then(|| "map-exact-hint".to_owned()),
                            on_press: move |_| {
                                if let Some(block) = available {
                                    draft.write().pick(block, second);
                                    issue.set(None);
                                }
                            },
                        }
                        if kind != Kind::Region {
                            Button { label: "Snap to block", on_press: move |_| issue.set(draft.write().snap().err()) }
                        }
                    }
                }
            }
            if kind == Kind::Marker {
                Toggle { label: "Visible to players", pressed: current.public, on_toggle: move |v| draft.write().public = v }
            } else if kind == Kind::Spawn {
                Select { id: "map-entry-team", label: "Team", value: current.team, options: teams,
                    error: error("team"), on_select: move |v| draft.write().team = v }
                div { class:"map-orientation",
                    TextField { id: "map-entry-yaw", label: "Yaw (degrees)", value: current.yaw,
                        error: error("yaw"), on_edit: move |v| draft.write().yaw = v }
                    TextField { id: "map-entry-pitch", label: "Pitch (degrees)", value: current.pitch,
                        error: error("pitch"), on_edit: move |v| draft.write().pitch = v }
                }
            } else if let Some(side) = current.stand {
                Select { id:"map-entry-stand", label:"Where can a player stand?", value:side,
                    options:vec![
                        Choice::new("north","North (−Z)"), Choice::new("south","South (+Z)"),
                        Choice::new("west","West (−X)"), Choice::new("east","East (+X)"),
                    ],
                    error:error("stand"),on_select:move |side| draft.write().stand = Some(side) }
                p { class:"ui-field-help", "This adds the standing marker one block lower on that side. You can move it later." }
            } else if kind == Kind::Region {
                TextField { id: "map-entry-priority", label: "Priority", value: current.priority,
                    error: error("priority"), on_edit: move |v| draft.write().priority = v }
            }
            if current.manual {
                Checkbox { id:"map-confirm-position", label: "I checked the typed coordinates",
                    checked: current.confirmed, error: error("confirm"),
                    on_toggle: move |v| { draft.write().confirmed = v; issue.set(None); } }
            }
            div { class: "ui-row",
                Button { label: "Stage {label}", icon: Glyph::Check, variant: ButtonVariant::Primary, on_press: save }
                Button { label: "Cancel edit", on_press: on_cancel }
            }
        }
    }
}
