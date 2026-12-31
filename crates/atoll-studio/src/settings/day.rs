//! When a new day begins in this network. Quests and everything else that a
//! player can do once a day or once a week start over then.

use atoll_types::{OperationDescriptor, Timestamp, calendar::TimeZoneView};
use atoll_ui::{Button, Choice, Select, page::Waiting};
use dioxus::prelude::*;
use serde_json::json;

use super::{
    joining::apply,
    kept::{RefreshNotice, use_kept},
    offers,
};
use crate::{
    instances::{failure, read},
    staff::history::moment,
    workspace::Session,
};

const GET: &str = "network.time_zone.get";
const SET: &str = "network.time_zone.set";

pub(super) fn available(catalog: &[OperationDescriptor]) -> bool {
    offers(catalog, GET) && offers(catalog, SET)
}

/// The city first, because that is what somebody looks for.
fn place(zone: &str) -> String {
    let zone = zone.replace('_', " ");
    match zone.rsplit_once('/') {
        Some((region, city)) => format!("{city} ({})", region.replace('/', ", ")),
        None => zone,
    }
}

fn places(view: &TimeZoneView) -> Vec<Choice> {
    let mut places: Vec<_> = view.choices.iter().map(|id| (place(id), id)).collect();
    places.sort();
    let places = places.into_iter();
    places.map(|(name, id)| Choice::new(id, &name)).collect()
}

#[component]
pub(super) fn NewDay() -> Element {
    let session = use_context::<Session>();
    let client = session.client;
    let (mut current, since) =
        use_kept(move || async move { read::<TimeZoneView>(&client(), GET, &json!({})).await });
    let mut chosen = use_signal(|| None::<String>);
    let mut pending = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let view = match &*current.read() {
        Some(Ok(view)) => view.clone(),
        None => return rsx! { Waiting { what: "The time of a new day" } },
        Some(Err(problem)) => {
            return rsx! {
                p { role: "alert", {failure(problem)} }
                Button { label: "Try again", on_press: move |_| current.restart() }
            };
        }
    };
    let zone = chosen().unwrap_or_else(|| view.zone.clone());
    let changed = zone != view.zone;
    let next = moment(view.next_day, Timestamp::now());
    let hint = if changed {
        "What a player has begun already keeps its end.".into()
    } else {
        format!("Daily and weekly quests start over then. The next time is {next} on your clock.")
    };
    let save = move |_| {
        let input = json!({"zone": zone.clone()});
        let scoped = client();
        pending.set(true);
        error.set(None);
        spawn(async move {
            match apply(scoped, SET, &input).await {
                Ok(_) => chosen.set(None),
                Err(problem) => error.set(Some(failure(&problem))),
            }
            pending.set(false);
            current.restart();
        });
    };
    rsx! {
        section { class: "ui-stack", aria_label: "New day",
            Select { id: "new-day", label: "A new day begins at midnight in",
                value: chosen().unwrap_or(view.zone.clone()), options: places(&view),
                disabled: pending() || !session.connected(), hint, error: error(),
                on_select: move |zone| chosen.set(Some(zone)) }
            if changed {
                div { class: "ui-row",
                    Button { label: "Save", loading: pending(), disabled: !session.connected(), on_press: save }
                    Button { label: "Cancel", disabled: pending(), on_press: move |_| chosen.set(None) }
                }
            }
            RefreshNotice { since }
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn a_city_is_found_by_its_first_letters() {
        let view = TimeZoneView {
            zone: "UTC".into(),
            next_day: Timestamp::now(),
            choices: [
                "UTC",
                "America/New_York",
                "America/Argentina/Salta",
                "Europe/Berlin",
            ]
            .map(str::to_owned)
            .into(),
        };
        let places = places(&view);
        let names: Vec<_> = places.iter().map(|place| place.label.as_str()).collect();
        assert_eq!(
            names,
            [
                "Berlin (Europe)",
                "New York (America)",
                "Salta (America, Argentina)",
                "UTC"
            ]
        );
        assert_eq!(places[0].id, "Europe/Berlin");
    }
}
