use dioxus::prelude::*;

use super::*;
use crate::{Button, ButtonVariant, ControlSize, ReadState};

fn columns() -> Vec<TableColumn> {
    [
        ("Health", false, false),
        ("Servers", true, true),
        ("Players", true, true),
    ]
    .map(|(label, numeric, secondary)| TableColumn {
        label: label.into(),
        numeric,
        secondary,
    })
    .into()
}

fn records() -> Vec<TableRow> {
    [
        ("Lobby", Status::Healthy, 3, 184),
        ("Survival", Status::Degraded, 5, 628),
        ("Minigames", Status::Starting, 4, 472),
    ]
    .into_iter()
    .map(|(label, status, servers, players)| TableRow {
        id: label.to_lowercase(),
        label: label.into(),
        href: format!("#last-groups-link-{}", label.to_lowercase()),
        cells: vec![
            TableCell::Status(status),
            TableCell::Number(servers.into(), format!("{servers} / {servers}")),
            TableCell::Number(players.into(), players.to_string()),
        ],
        selected: label == "Survival",
        actions: vec![RowAction {
            id: "inspect".into(),
            label: "Inspect group".into(),
        }],
    })
    .collect()
}

/// Static, fictional samples covering the operational data components.
#[component]
pub fn DataGallery() -> Element {
    let labels = [
        "08:00", "09:00", "10:00", "11:00", "12:00", "13:00", "14:00", "15:00", "16:00",
    ]
    .map(String::from);
    let series = [
        (
            SeriesSlot::Circle,
            "Lobby",
            vec![184., 220., 204., 256., 231., 286., 273., 328., 308.],
        ),
        (
            SeriesSlot::Square,
            "Survival",
            vec![428., 457., 532., 494., 550., 578., 541., 604., 628.],
        ),
        (
            SeriesSlot::Triangle,
            "Minigames",
            vec![372., 396., 350., 398., 420., 381., 423., 441., 472.],
        ),
        (
            SeriesSlot::Diamond,
            "Build",
            vec![58., 72., 63., 61., 53., 83., 81., 90., 87.],
        ),
        (
            SeriesSlot::Cross,
            "Creative",
            vec![251., 282., 299., 285., 291., 311., 352., 390., 371.],
        ),
        (
            SeriesSlot::Plus,
            "Arcade",
            vec![119., 152., 121., 139., 104., 169., 156., 201., 189.],
        ),
    ]
    .map(|(slot, name, values)| ChartSeries {
        slot,
        name: name.into(),
        values: values.into_iter().map(Some).collect(),
    });
    let mut groups = series.to_vec();
    groups[2].values[3] = None;
    rsx! {
        div { class:"ui-stack",
            div {class:"ui-data-examples",
                StatTile { label:"Players online", reading:Reading::Available {
                    value:"1,284".into(), unit:String::new(), comparison:"+12.4% vs 24 hours ago".into(),
                    samples:[8.,10.,9.,12.,16.,12.,14.,13.,17.,19.,18.,22.].map(Some).into()
                } }
                StatTile { label:"Running servers", href:"#groups-link-survival", animate:true, reading:Reading::Available {
                    value:"12".into(), unit:"/ 12".into(), comparison:"−1 vs 24 hours ago".into(),
                    samples:[13.,13.,12.,12.,14.,14.,13.,13.,12.,12.].map(Some).into()
                } }
                StatTile { label:"Ticks per second", reading:Reading::Unavailable { last_updated:"15:47 UTC".into() } }
            }
            div {class:"ui-data-examples",
                Card { title:"Sessions this week", compact:true,
                    div { class:"ui-row",
                        AnimatedCounter { value: 32_708 }
                        Sparkline { kind:ChartKind::Bar, slot:SeriesSlot::Square,
                            samples:vec![Some(28.), Some(37.), None, Some(21.), Some(39.), Some(48.), Some(42.)] }
                    }
                }
                Card { title:"Completed builds", compact:true,
                    div { class:"ui-row",
                        AnimatedCounter { value: 1_872, separator:" " }
                        Sparkline { slot:SeriesSlot::Triangle, samples:series[2].values.clone() }
                    }
                }
                Card { title:"Queued exports", compact:true,
                    div { class:"ui-row",
                        AnimatedCounter { value: 0 }
                        span { class:"ui-caption", "Queue empty" }
                    }
                }
            }
            Chart { title:"Players by group", period:"Last 8 hours", unit:"players", time_zone:"UTC",
                timestamps:labels.to_vec(), series:groups, show_data:true }
            div { class:"ui-data-examples",
                div { class:"ui-data-hover",
                    Chart { title:"Lobby activity", period:"Last 8 hours", unit:"players", time_zone:"UTC",
                        timestamps:labels.to_vec(), series:vec![series[0].clone()], initial_sample:"11:00" }
                }
                div { class:"ui-data-focus",
                    Chart { title:"Change in queue size", period:"Last 4 hours", unit:"players", time_zone:"UTC",
                        kind:ChartKind::Bar, timestamps:labels[4..].to_vec(), initial_sample:"14:00",
                        series:vec![
                            ChartSeries { slot:SeriesSlot::Square, name:"Survival".into(),
                                values:vec![Some(23.), Some(9.), Some(-12.), None, Some(16.)] },
                            ChartSeries { slot:SeriesSlot::Triangle, name:"Minigames".into(),
                                values:vec![Some(14.), Some(-9.), Some(15.), Some(7.), Some(0.)] },
                        ] }
                }
            }
            Chart { title:"Queue history", period:"Last hour", unit:"players", time_zone:"UTC",
                timestamps:vec![], series:vec![] }
            DataTable { id:"groups", title:"Server groups", primary:"Group", columns:columns(),
                rows:ReadState::Ready(records()), on_intent:move |_| {}, selection:TableSelection::Multiple,
                initial_sort:TableSort {column:3,descending:true}, pending_rows:2,
                filters:rsx! { Button { label:"Filters", size:ControlSize::Small, on_press:move |_| {} } }
            }
            DataTable { id:"last-groups", title:"Last known capacity", primary:"Group", columns:columns(),
                rows:ReadState::Stale {data:records(), last_updated:"15:47 UTC".into()},
                compact:true, selection:TableSelection::Single, initial_sort:TableSort::default(), on_intent:move |_| {} }
            div { class:"ui-data-examples",
                for (page, state, label) in [(0,"hover","Hover"),(1,"focus","Keyboard focus"),(2,"active","Pressed")] {
                    div { key:"{state}", class:"ui-stack ui-data-{state}",
                        h3 { "{label}" }
                        StatTile { label:"Ready instances", href:"#groups-title",
                            reading:Reading::Available {
                                value:"6".into(), unit:"/ 6".into(), comparison:"Unchanged over 1 hour".into(),
                                samples:vec![],
                            }
                        }
                        DataTable {
                            id:"instances-{state}", title:"Instances", primary:"Instance ID",
                            columns:vec![TableColumn {label:"Players".into(),numeric:true,secondary:false}],
                            compact:true, page, page_size:2, on_page_change: |_| {},
                            initial_sort:TableSort::default(), on_intent: |_| {},
                            rows:ReadState::Ready((1..=6).map(|i| TableRow {
                                id:i.to_string(), label:format!("arena-{i:02}"), href:"#groups-title".into(),
                                cells:vec![TableCell::Number(f64::from(i * 3), (i * 3).to_string())],
                                selected:false, actions:vec![],
                            }).collect())
                        }
                    }
                }
            }
            div {class:"ui-data-examples",
                Card { title:"Deployment", action:rsx!{ Badge {label:"Preview"} }, footer:rsx!{StatusPill {status:Status::Saved}},
                    "Draft saved. Players still see version 8."
                }
                Card { title:"Survival", compact:true, href:"#groups-link-survival", last_updated:"15:47 UTC",
                    "5 running servers · 628 players"
                }
                Card { title:"Activity",
                    div { class:"ui-stack", aria_busy:"true", aria_label:"Loading activity", role:"region",
                        Skeleton {} Skeleton {} Skeleton {}
                    }
                }
                Card { title:"Row actions", compact:true,
                    table::RowMenu { id:"example-actions", row:"lobby", label:"Lobby", initially_expanded:true,
                        actions:vec![RowAction {id:"inspect".into(),label:"Inspect group".into()}], on_intent: |_| {} }
                }
            }
            div { class:"ui-row",
                for status in [Status::Healthy,Status::Saved,Status::Degraded,Status::Stale,Status::Failed,
                    Status::Blocked,Status::Starting,Status::Syncing,Status::Offline,Status::Unknown] {
                    StatusPill {status}
                }
            }
            div { class:"ui-row",
                Badge {label:"Draft"}
                for rarity in [Rarity::Common,Rarity::Uncommon,Rarity::Rare,Rarity::Epic,Rarity::Legendary,Rarity::Mythic] {
                    Badge {label:format!("{rarity:?}"),rarity}
                }
            }
            div { class:"ui-data-examples",
                DataTable { id:"initial", title:"Loading maps", primary:"Map", columns:vec![], selection:TableSelection::Multiple,
                    rows:ReadState::Loading, on_intent:move |_| {} }
                DataTable { id:"unused", title:"Releases", primary:"Version", columns:vec![], rows:ReadState::Empty, on_intent:move |_| {} }
                DataTable { id:"filtered", title:"Filtered maps", primary:"Map", columns:vec![], rows:ReadState::Empty, filtered:true, on_intent:move |_| {} }
                DataTable { id:"failure", title:"Build history", primary:"Build", columns:vec![], rows:ReadState::Failed {message:"Check the connection and try again.".into()}, on_intent:move |_| {} }
            }
            div { class:"ui-data-examples",
                EmptyState {kind:EmptyKind::FirstUse, title:"No maps yet", guidance:"Add a map to explore the lobby.",
                    action:rsx!{ Button {label:"Import map", variant:ButtonVariant::Primary, on_press:move |_| {}} }
                }
                EmptyState {kind:EmptyKind::MissingAccess, title:"Map access required", guidance:"Ask a network administrator for map read access."}
            }
        }
    }
}
