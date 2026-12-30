//! Network trends. Activity and staff decisions have independent grants.

mod board;
mod games;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;

use std::collections::BTreeMap;

use atoll_types::{
    ApiError, ErrorCode, GroupId, NetworkId, OperationDescriptor, Timestamp,
    insights::{Activity, OversightReport, Range},
};
use atoll_ui::{
    Button, ButtonVariant, Choice, DropdownMenu, EmptyKind, EmptyState, Glyph, MenuItem,
    SegmentedControl,
    page::{BackLink, PageHead, Trouble, Waiting},
};
use dioxus::prelude::*;
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};

use crate::{
    Route, control,
    instances::read,
    live::{Kept, RefreshNotice},
    workspace::Session,
};

pub(super) const ACTIVITY: &str = "insights.activity";
pub(super) const OVERSIGHT: &str = "insights.oversight";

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
    let allowed = use_memo(move || {
        let catalog = session.catalog.read();
        let names = offers(&catalog, "group.list");
        (
            offers(&catalog, ACTIVITY),
            offers(&catalog, OVERSIGHT),
            names,
            names && offers(&catalog, "game.get"),
        )
    });
    let (activity, oversight, names, game_names) = allowed();
    if !activity && !oversight {
        return rsx! {
            EmptyState { title: "Insights unavailable", kind: EmptyKind::MissingAccess,
                guidance: "Ask a network owner for access to Trends." }
        };
    }
    // Drop previously authorized results when a grant goes away.
    rsx! {
        for key in [format!("{network}/{activity}/{oversight}/{names}/{game_names}")] {
            Dashboard { key: "{key}", network, activity, oversight, names, game_names }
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

#[derive(Clone, Deserialize)]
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

pub(crate) async fn prefetch(session: Session, filters: Filters) {
    let range = filters.period.peek().range;
    if offers(&session.catalog.peek(), ACTIVITY) {
        let input = json!({"range":range,"group":*filters.group.peek()});
        session
            .query(ACTIVITY, input.clone())
            .warm(query::<Activity>(session, ACTIVITY, input))
            .await;
    } else if offers(&session.catalog.peek(), OVERSIGHT) {
        let input = json!({"range":range});
        session
            .query(OVERSIGHT, input.clone())
            .warm(query::<OversightReport>(session, OVERSIGHT, input))
            .await;
    }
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

/// Results for a different filter must never carry over to the next range.
fn update<K: PartialEq, T>(slot: &mut Option<(K, Kept<T>)>, key: K, result: Result<T, ApiError>) {
    if slot.as_ref().is_none_or(|(old, _)| old != &key) {
        *slot = Some((key, Kept::default()));
    }
    if let Some((_, reading)) = slot {
        reading.update(result);
    }
}

#[component]
fn Dashboard(
    network: NetworkId,
    activity: bool,
    oversight: bool,
    names: bool,
    game_names: bool,
) -> Element {
    let session = use_context::<Session>();
    let mut numbers = use_signal(|| false);
    let Filters {
        mut period,
        mut group,
    } = use_context::<Filters>();
    let (directory_data, mut directory) = crate::live::use_listing(
        session.query(
            "group.list",
            json!({"network_id":network,"games":game_names,"names":names}),
        ),
        move || async move {
            if activity && names {
                directory(session, network, game_names).await
            } else {
                Ok(vec![])
            }
        },
    );
    let mut activity_data = use_signal(|| {
        activity.then(|| {
            let key = (period.peek().range, *group.peek());
            (
                key,
                session
                    .query(ACTIVITY, json!({"range":key.0,"group":key.1}))
                    .last(),
            )
        })
    });
    let mut counts = use_resource(move || async move {
        if activity {
            let key = (period().range, group());
            let input = json!({"range":key.0, "group":key.1});
            let result = session
                .query(ACTIVITY, input.clone())
                .run(query::<Activity>(session, ACTIVITY, input))
                .await;
            update(&mut activity_data.write(), key, result);
        }
    });
    let mut oversight_data = use_signal(|| {
        oversight.then(|| {
            let range = period.peek().range;
            (
                range,
                session.query(OVERSIGHT, json!({"range":range})).last(),
            )
        })
    });
    let mut review = use_resource(move || async move {
        if oversight {
            let range = period().range;
            let input = json!({"range":range});
            let result = session
                .query(OVERSIGHT, input.clone())
                .run(query::<OversightReport>(session, OVERSIGHT, input))
                .await;
            update(&mut oversight_data.write(), range, result);
        }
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
    let data = activity_data.read();
    let totals = oversight_data.read();
    let names = directory_data.read();
    let view = data
        .as_ref()
        .filter(|(k, _)| *k == (current.range, group()))
        .map(|(_, v)| v);
    let audit = totals
        .as_ref()
        .filter(|(r, _)| *r == current.range)
        .map(|(_, v)| v);
    let activity_data = view.and_then(|reading| reading.value.as_ref());
    let staff_data = audit.and_then(|reading| reading.value.as_ref());
    let [directory_age, activity_age, staff_age] = [
        names.stale_since(),
        view.and_then(Kept::stale_since),
        audit.and_then(Kept::stale_since),
    ];
    let stale = [directory_age, activity_age, staff_age]
        .into_iter()
        .flatten()
        .min();
    let history = activity_data.map_or(&[][..], |s| s.groups.as_slice());
    let options = group_choices(names.value.as_deref().unwrap_or_default(), history, group());
    let selected = group().map_or_else(|| "network".to_owned(), |id| id.to_string());
    let filter = options
        .iter()
        .find(|item| item.id == selected && selected != "network")
        .map(|item| item.label.clone());
    let summary = activity_data.map(|data| rsx! { "{board::summary(data)}" });
    let actions = (activity && options.len() > 1).then(|| {
        rsx! {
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
    });
    rsx! {
        PageHead { title: "Trends", summary, actions,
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
                if let Some(name) = filter {
                    span { class: "ui-caption", "Players and wait times for {name}" }
                }
                if activity_data.is_some() {
                    Button { id: "insights-numbers", variant: ButtonVariant::Quiet,
                        label: if numbers() { "Hide the numbers" } else { "Show the numbers" },
                        expanded: numbers(), controls: "insights-figures",
                        on_press: move |_| numbers.toggle() }
                }
            }
            if let Some(last_success) = stale {
                RefreshNotice { last_success, on_retry: move |_| {
                    if directory_age.is_some() { directory.restart(); }
                    if activity_age.is_some() { counts.restart(); }
                    if staff_age.is_some() { review.restart(); }
                } }
            }
            if names.value.is_none() && let Some(error) = &names.error {
                Trouble { title: "Server names unavailable", body: failure(error),
                    on_retry: move |_| directory.restart() }
            }
            if activity {
                div { class: "ui-stack studio-insights", id: "insights-figures",
                    if let Some(data) = activity_data {
                        {board::activity(data, current, numbers())}
                        if group().is_none() && let Some(directory) = &names.value {
                            {games::comparison(directory, data, current, numbers())}
                        }
                    } else if let Some(error) = view.and_then(|reading| reading.error.as_ref()) {
                        Trouble { title: "Activity unavailable", body: failure(error),
                            on_retry: move |_| counts.restart() }
                    } else {
                        Waiting { what: "player activity" }
                    }
                    if numbers() && let Some(data) = activity_data {
                        {board::notes(data, current)}
                    }
                }
            }
            if oversight && staff_data.is_none() {
                if let Some(error) = audit.and_then(|reading| reading.error.as_ref()) {
                    Trouble { title: "Staff decisions unavailable", body: failure(error),
                        on_retry: move |_| review.restart() }
                } else {
                    Waiting { what: "staff decisions" }
                }
            }
            {board::team(activity_data, staff_data, current)}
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
