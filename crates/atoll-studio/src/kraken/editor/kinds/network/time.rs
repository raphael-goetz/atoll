//! Dates are instants on the wire and wall-clock readings only in the input.
//! Resolve the offset at the chosen date, including summer time.

use std::time::Duration;

use atoll_types::Timestamp;
use atoll_ui::{Button, ButtonVariant, ControlSize};
use dioxus::prelude::*;
use serde_json::{Value, json};

use crate::kraken::editor::{
    controls::{at, problem},
    fields::Form,
};

#[cfg(target_arch = "wasm32")]
fn local(instant: Timestamp) -> String {
    let date = js_sys::Date::new(&(instant.into_jiff().as_millisecond() as f64).into());
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
        date.get_full_year(),
        date.get_month() + 1,
        date.get_date(),
        date.get_hours(),
        date.get_minutes(),
        date.get_seconds()
    )
}

#[cfg(not(target_arch = "wasm32"))]
fn local(instant: Timestamp) -> String {
    instant
        .into_jiff()
        .strftime("%Y-%m-%dT%H:%M:%S")
        .to_string()
}

fn instant(value: &str) -> Option<Timestamp> {
    let full = if value.len() == 16 {
        format!("{value}:00")
    } else {
        value.to_owned()
    };
    #[cfg(target_arch = "wasm32")]
    let utc = {
        let millis = js_sys::Date::parse(&full);
        if !millis.is_finite() {
            return None;
        }
        String::from(js_sys::Date::new(&millis.into()).to_iso_string())
    };
    #[cfg(not(target_arch = "wasm32"))]
    let utc = format!("{full}Z");
    let result = utc.parse().ok()?;
    // Refuse a missing hour in spring rather than scheduling an hour later.
    (local(result) == full).then_some(result)
}

pub(super) fn read(value: &Value) -> Option<Timestamp> {
    value.as_str()?.parse().ok()
}

pub(super) fn hour_after(start: Timestamp) -> Timestamp {
    start
        .checked_add(Duration::from_secs(3600))
        .unwrap_or(start)
}

pub(super) fn summary(window: &Value, now: Timestamp) -> String {
    let Some(start) = read(&window["starts_at"]) else {
        return "Choose a start time".into();
    };
    let end = read(&window["ends_at"]);
    if end.is_some_and(|end| end <= start) {
        return "Choose a later end time".into();
    }
    let display = |at| local(at).replace('T', " ");
    if start > now {
        format!("Starts {}", display(start))
    } else if let Some(end) = end {
        if end <= now {
            format!("Ended {}", display(end))
        } else {
            format!("In progress until {}", display(end))
        }
    } else {
        "In progress".into()
    }
}

#[component]
fn When(form: Form, path: String, label: String) -> Element {
    let mut body = form.body;
    let id = form.id(&path);
    let value = at(&form, &path);
    let current = read(&value).map(local).unwrap_or_default();
    let issue = problem(&form, &path);
    rsx! {
        div {class:"ui-field",
            label {r#for:id.clone(), "{label}"}
            div {class:"ui-field-box",
                input {id:id.clone(),r#type:"datetime-local",step:"1",value:current,
                    aria_invalid:issue.is_some().to_string(),aria_describedby:issue.as_ref().map(|_|format!("{id}-error")),
                    oninput:move |event| {
                        let time=instant(&event.value()).map_or_else(||json!(""),|at|json!(at));
                        body.write().set(&path,time);
                    }}
            }
            if let Some(error)=&issue {span {id:"{id}-error",class:"ui-field-error","{error}"}}
        }
    }
}

#[component]
pub(super) fn Window(form: Form, path: String, #[props(default)] perpetual: bool) -> Element {
    let mut body = form.body;
    let window = at(&form, &path);
    let end = format!("{path}/ends_at");
    let id = form.id(&end);
    rsx! {
        div {class:"kr-stack",
            p {class:"ui-field-help","Dates and times are in your time zone."}
            div {class:"k-grid",
                When {form:form.clone(),path:format!("{path}/starts_at"),label:"From"}
                if !perpetual || !window["ends_at"].is_null() {
                    When {form:form.clone(),path:end.clone(),label:"Until"}
                }
            }
            if perpetual {
                div {class:"ui-row",
                    if window["ends_at"].is_null() {
                        Button {id:"{id}-add",label:"Set an end time",size:ControlSize::Small,variant:ButtonVariant::Quiet,
                            on_press:move |_|{
                                let start=read(&window["starts_at"]).unwrap_or_else(Timestamp::now);
                                body.write().set(&end,json!(hour_after(start)));
                            }}
                    } else {
                        Button {id:"{id}-remove",label:"Keep going until turned off",size:ControlSize::Small,variant:ButtonVariant::Quiet,
                            on_press:move |_|body.write().remove(&path,"ends_at")}
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn local_times_round_trip_and_windows_exclude_the_end() {
        let start = instant("2027-04-04T10:30").unwrap();
        assert_eq!(instant(&local(start)), Some(start));
        assert_eq!(instant("2027-02-29T01:00"), None);
        let end = hour_after(start);
        let window = json!({"starts_at":start,"ends_at":end});
        assert!(summary(&window, start).starts_with("In progress"));
        assert!(summary(&window, end).starts_with("Ended"));
    }
}
