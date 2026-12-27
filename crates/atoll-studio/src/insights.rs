//! Network trends. Keep the two aggregate reads independent. The case list
//! has a separate grant and is fetched only on explicit request.

mod board;
mod games;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;

use std::collections::BTreeMap;

use atoll_types::{
    ApiError, ErrorCode, GroupId, NetworkId, OperationDescriptor, Timestamp,
    insights::{Activity, CaseRow, OversightReport, Range},
};
use atoll_ui::{
    Button, Choice, DataTable, DropdownMenu, EmptyKind, EmptyState, Glyph, MenuItem, ReadState,
    SegmentedControl, TableCell, TableColumn, TableIntent, TableRow,
    page::{BackLink, PageHead, Trouble, Waiting},
};
use dioxus::prelude::*;
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};

use crate::{Route, control, instances::read, workspace::Session};

pub(super) const ACTIVITY: &str = "insights.activity";
pub(super) const OVERSIGHT: &str = "insights.oversight";
const CASES: &str = "insights.cases";

impl Route {
    pub(super) fn insights(network: Option<NetworkId>) -> Self {
        Self::Insights {
            network: network.map(|id| id.to_string()),
        }
    }
}

pub(super) fn offers(catalog: &[OperationDescriptor], name: &str) -> bool {
    catalog
        .iter()
        .any(|op| op.name == name && !op.supports_plan)
}

pub(super) fn available(catalog: &[OperationDescriptor]) -> bool {
    offers(catalog, ACTIVITY) || offers(catalog, OVERSIGHT)
}

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Period {
    pub range: Range,
    id: &'static str,
    pub label: &'static str,
}

// The time range is a browser preference. Keep server identifiers in memory
// only, shared with Tern for the lifetime of this network's workspace.
#[derive(Clone, Copy)]
pub(super) struct Filters {
    pub period: Signal<Period>,
    pub group: Signal<Option<GroupId>>,
}

pub(super) fn use_filters() {
    use_context_provider(|| Filters {
        period: Signal::new(preferred_period()),
        group: Signal::new(None),
    });
}

const PERIODS: [Period; 4] = [
    Period {
        range: Range::Hours24,
        id: "24h",
        label: "24 hours",
    },
    Period {
        range: Range::Days7,
        id: "7d",
        label: "7 days",
    },
    Period {
        range: Range::Days30,
        id: "30d",
        label: "30 days",
    },
    Period {
        range: Range::Days90,
        id: "90d",
        label: "90 days",
    },
];

fn preferred_period() -> Period {
    // Match the shared segmented control before issuing the first request.
    atoll_ui::preferences::read("filter", "insights-range")
        .and_then(|index| PERIODS.get(index))
        .copied()
        .unwrap_or(PERIODS[0])
}

#[component]
pub(super) fn Insights(network: Option<String>) -> Element {
    let session = use_context::<Session>();
    let Some(network) = session.network else {
        return rsx! {
            EmptyState { title: "Choose a network", kind: EmptyKind::FirstUse,
                guidance: "Choose a network to see when people play.",
                action: rsx! { Button { label: "Choose network", on_press: session.switch_network } } }
        };
    };
    let catalog = session.catalog.read();
    if !available(&catalog) {
        return rsx! {
            EmptyState { title: "Insights unavailable", kind: EmptyKind::MissingAccess,
                guidance: "Ask a network owner for access to Trends." }
        };
    }
    let activity = offers(&catalog, ACTIVITY);
    let oversight = offers(&catalog, OVERSIGHT);
    let cases = offers(&catalog, CASES);
    let names = offers(&catalog, "group.list");
    let game_names = names && offers(&catalog, "game.get");
    // Drop previously authorized results when a grant goes away.
    rsx! {
        for key in [format!("{network}/{activity}/{oversight}/{cases}/{names}/{game_names}")] {
            Dashboard { key: "{key}", network, activity, oversight, cases, names, game_names }
        }
    }
}

pub(super) async fn query<T: DeserializeOwned>(
    session: Session,
    name: &str,
    input: Value,
) -> Result<T, ApiError> {
    crate::live::wait_until_visible().await;
    let result = read(&(session.client)(), name, &input).await;
    if let Err(error) = &result
        && error.code == ErrorCode::Unauthorized
    {
        session.expired.call(());
    }
    result
}

pub(super) fn failure(error: &ApiError) -> &'static str {
    match error.code {
        ErrorCode::Forbidden | ErrorCode::Unauthorized => "You no longer have access to this view.",
        ErrorCode::NotFound => "Check that the network and server still exist.",
        ErrorCode::RateLimited => "Too many requests. Wait a moment and try again.",
        _ => "Check your connection and try again.",
    }
}

#[derive(Deserialize)]
struct Group {
    id: GroupId,
    name: String,
    kind: String,
}

fn group_choices(names: &[Group], history: &[GroupId], selected: Option<GroupId>) -> Vec<Choice> {
    // A server can have history after it leaves the live directory. The
    // viewer may also lack the separate permission to look up its name.
    let mut groups: BTreeMap<_, _> = history
        .iter()
        .copied()
        .chain(selected)
        .map(|id| (id, None))
        .collect();
    for group in names {
        groups.insert(group.id, Some(group.name.clone()));
    }
    let mut options = vec![Choice::new("network", "Entire network")];
    options.extend(groups.into_iter().enumerate().map(|(index, (id, name))| {
        let label = name.unwrap_or_else(|| format!("Server {}", index + 1));
        Choice::new(id.to_string(), label)
    }));
    options
}

async fn directory(
    session: Session,
    network: NetworkId,
    game_names: bool,
) -> Result<Vec<Group>, ApiError> {
    crate::live::wait_until_visible().await;
    let client = (session.client)();
    let mut groups =
        control::list::<Group>(&client, "group.list", json!({"network_id":network})).await?;
    if game_names {
        let names =
            crate::words::ServerNames::load(&client, groups.iter().map(|g| g.name.as_str()))
                .await?;
        for group in &mut groups {
            group.name = names.server(group.id, &group.name).to_owned();
        }
    }
    Ok(groups)
}

#[component]
fn Dashboard(
    network: NetworkId,
    activity: bool,
    oversight: bool,
    cases: bool,
    names: bool,
    game_names: bool,
) -> Element {
    let session = use_context::<Session>();
    let Filters {
        mut period,
        mut group,
    } = use_context::<Filters>();
    let mut directory = use_resource(move || async move {
        if activity && names {
            let result = directory(session, network, game_names).await;
            if let Err(error) = &result
                && error.code == ErrorCode::Unauthorized
            {
                session.expired.call(());
            }
            return result;
        }
        Ok(Vec::new())
    });
    let mut counts = use_resource(move || async move {
        if !activity {
            return None;
        }
        let (range, group) = (period().range, group());
        let result =
            query::<Activity>(session, ACTIVITY, json!({"range":range, "group":group})).await;
        Some((range, group, result))
    });
    let mut review = use_resource(move || async move {
        if !oversight {
            return None;
        }
        let range = period().range;
        let result = query::<OversightReport>(session, OVERSIGHT, json!({"range":range})).await;
        Some((range, result))
    });
    use_future(move || async move {
        loop {
            crate::live::wait(60_000).await;
            crate::live::wait_until_visible().await;
            if !counts.pending() {
                counts.restart();
            }
            if !review.pending() {
                review.restart();
            }
            if !directory.pending() {
                directory.restart();
            }
        }
    });
    // A refresh may keep the last confirmed reading, but a different range
    // or group must never relabel the old numbers.
    let current = period();
    let data = counts.read();
    let snapshot = data.as_ref().and_then(Option::as_ref);
    let history = snapshot
        .and_then(|(_, _, result)| result.as_ref().ok())
        .map_or(&[][..], |s| s.groups.as_slice());
    let view = snapshot.filter(|(r, g, _)| *r == current.range && *g == group());
    let totals = review.read();
    let audit = totals
        .as_ref()
        .and_then(Option::as_ref)
        .filter(|(r, _)| *r == current.range);
    let names = directory.read();
    let options = group_choices(
        names
            .as_ref()
            .and_then(|d| d.as_deref().ok())
            .unwrap_or_default(),
        history,
        group(),
    );
    let selected = group().map_or_else(|| "network".to_owned(), |id| id.to_string());
    let filter = options
        .iter()
        .find(|item| item.id == selected && selected != "network")
        .map(|item| item.label.clone());
    let summary = view
        .and_then(|(_, _, result)| result.as_ref().ok())
        .map(|data| rsx! { "{board::summary(data)}" });
    rsx! {
        PageHead { title: "Trends", summary,
            actions: rsx! {
                if activity && options.len() > 1 {
                    DropdownMenu {
                        id: "insights-group", label: "Choose a server", icon: Glyph::More,
                        items: options.into_iter().map(|choice| {
                            let checked = choice.id == selected;
                            MenuItem::new(choice.id, choice.label).checked(checked)
                        }).collect::<Vec<_>>(),
                        on_select: move |id: String| {
                            if id == "network" {
                                group.set(None);
                            } else if let Ok(id) = id.parse() {
                                group.set(Some(id));
                            }
                        }
                    }
                }
            },
            back: BackLink { label: "Home".into(), href: Route::overview(Some(network)).to_string() } }
        div { class: "ui-stack studio-insights",
            div { class: "ui-row insights-filters",
                SegmentedControl { id: "insights-range", label: "Time range",
                    options: PERIODS.iter().map(|p| Choice::new(p.id, p.label)).collect::<Vec<_>>(),
                    selected: current.id,
                    on_select: move |id| {
                        if let Some(selected) = PERIODS.iter().find(|p| p.id == id) {
                            period.set(*selected);
                        }
                    }
                }
                if activity && let Some(name) = filter {
                    span { class: "ui-caption", "Players and wait times for {name}" }
                }
            }
            if let Some(Err(error)) = &*names {
                Trouble { title: "Server names unavailable", body: failure(error),
                    on_retry: move |_| directory.restart() }
            }
            if activity {
                match view {
                    Some((_, _, Ok(data))) => board::activity(data, current),
                    Some((_, _, Err(error))) => rsx! {
                        Trouble { title: "Activity unavailable", body: failure(error),
                            on_retry: move |_| counts.restart() }
                    },
                    None => rsx! { Waiting { what: "player activity" } },
                }
            }
            if let Some((_, None, Ok(data))) = view
                && let Some(Ok(directory)) = &*names {
                {games::comparison(directory, data, current)}
            }
            if let Some((_, _, Ok(data))) = view {
                {board::more(data, current, cases)}
            }
            if oversight {
                match audit {
                    Some((_, Ok(data))) => board::oversight(data, current),
                    Some((_, Err(error))) => rsx! {
                        Trouble { title: "Staff decisions unavailable", body: failure(error),
                            on_retry: move |_| review.restart() }
                    },
                    None => rsx! { Waiting { what: "staff decisions" } },
                }
            }
        }
    }
}

// Use the browser offset at the sample, including past changes to daylight
// saving time. Native renders have no browser and use UTC.
fn local_stamp(time: Timestamp, pattern: &str) -> String {
    #[cfg(target_arch = "wasm32")]
    let time = {
        let date = js_sys::Date::new(&(time.into_jiff().as_millisecond() as f64).into());
        let offset = date.get_timezone_offset() as i64;
        let span = std::time::Duration::from_secs(offset.unsigned_abs() * 60);
        if offset < 0 {
            time.checked_add(span)
        } else {
            time.checked_sub(span)
        }
        .unwrap_or(time)
    };
    time.into_jiff().strftime(pattern).to_string()
}

#[component]
fn CaseDisclosure(updated: Timestamp) -> Element {
    let mut expanded = use_signal(|| false);
    rsx! {
        div { class: "ui-stack",
            div { class: "ui-row",
                Button { id: "insights-cases", label: "View unresolved cases",
                    expanded: expanded(), controls: "insights-case-list",
                    on_press: move |_| expanded.toggle() }
            }
            div { id: "insights-case-list", hidden: !expanded(),
                if expanded() { Cases { key: "{updated}" } }
            }
        }
    }
}

#[component]
fn Cases() -> Element {
    let session = use_context::<Session>();
    let mut data = use_resource(move || async move {
        let result = control::list::<CaseRow>(&(session.client)(), CASES, json!({})).await;
        if let Err(error) = &result
            && error.code == ErrorCode::Unauthorized
        {
            session.expired.call(());
        }
        result
    });
    let rows = match &*data.read() {
        None => ReadState::Loading,
        Some(Err(error)) => ReadState::Failed {
            message: failure(error).into(),
        },
        Some(Ok(items)) if items.is_empty() => ReadState::Empty,
        Some(Ok(items)) => ReadState::Ready(
            items
                .iter()
                .enumerate()
                .map(|(index, case)| TableRow {
                    id: case.id.to_string(),
                    label: format!("Case {}", index + 1),
                    href: Route::Support {
                        network: session.network.map(|id| id.to_string()),
                        case: Some(case.id.to_string()),
                    }
                    .to_string(),
                    cells: vec![
                        TableCell::Number(
                            case.opened.into_jiff().as_millisecond() as f64,
                            local_stamp(case.opened, "%d %b %Y, %H:%M"),
                        ),
                        TableCell::Text(if case.claimed { "Claimed" } else { "Open" }.into()),
                    ],
                    actions: vec![],
                    selected: false,
                })
                .collect(),
        ),
    };
    rsx! {
        DataTable { id: "insights-open", title: "Unresolved cases · oldest first",
            primary: "Case", shell_links: true, rows,
            columns: vec![
                TableColumn {label: "Opened".into(), numeric:false, secondary:true},
                TableColumn {label: "Status".into(), numeric:false, secondary:false},
            ],
            on_intent: move |intent| if intent == TableIntent::Retry { data.restart() },
            empty: rsx! { EmptyState { kind: EmptyKind::NoMatches, compact: true,
                title: "No unresolved cases", guidance: "Refresh to update the count." } }
        }
    }
}
