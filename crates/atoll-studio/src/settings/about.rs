//! Installation facts come from the control process, never the Studio bundle.
use super::change::{Change, Save};
use crate::{
    instances::{failure, read},
    workspace::Session,
};
use atoll_client::Client;
use atoll_types::Timestamp;
use atoll_ui::{
    Button, ButtonVariant,
    page::{Ago, Details, Waiting},
};
use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::json;
use std::time::Duration;

#[derive(Deserialize)]
struct Info {
    version: String,
    build: String,
    uptime_seconds: u64,
}

#[derive(Deserialize)]
struct Report {
    config: Option<Config>,
    last_success: Option<Success>,
    last_failure: Option<Failure>,
    pending: bool,
    suspended: bool,
    unsatisfied: Vec<String>,
}

#[derive(Deserialize)]
struct Config {
    enabled: bool,
    interval_minutes: u32,
}

#[derive(Deserialize)]
struct Failure {
    at: u64,
    message: String,
}

#[derive(Deserialize)]
struct Success {
    created_at: u64,
}

fn when(seconds: u64) -> Option<String> {
    let epoch = "1970-01-01T00:00:00Z".parse::<Timestamp>().ok()?;
    Some(epoch.checked_add(Duration::from_secs(seconds))?.to_string())
}

impl Report {
    fn unresolved_failure(&self) -> Option<&Failure> {
        self.last_failure.as_ref().filter(|failure| {
            self.last_success
                .as_ref()
                .is_none_or(|copy| failure.at >= copy.created_at)
        })
    }
}

#[component]
pub(super) fn Installation(
    client: Signal<Client>,
    system: bool,
    backups: bool,
    create: bool,
) -> Element {
    rsx! {
        if system {
            System { client }
            Details { label: "Data folder",
                p { "Studio can’t read the host’s data folder path. Check " code { "--data-dir" }
                    " in the startup command. The default is " code { "~/.atoll/control" } "." }
            }
        }
        if backups { Backups { client, create } }
    }
}

#[component]
fn System(client: Signal<Client>) -> Element {
    let mut data =
        use_resource(
            move || async move { read::<Info>(&client(), "system.info", &json!({})).await },
        );
    let view = data.read();
    match view.as_ref() {
        Some(Ok(info)) => rsx! {
            p { strong { "Atoll {info.version}" } }
            p { "Running for " {crate::overview::duration(info.uptime_seconds)} }
            Details { label: "Technical details", p { "{info.build}" } }
        },
        Some(Err(e)) => rsx! {
            p { role:"alert", {failure(e)} }
            Button { label:"Try again", on_press:move |_|data.restart() }
        },
        None => rsx! { Waiting { what:"Installation" } },
    }
}

#[component]
fn Backups(client: Signal<Client>, create: bool) -> Element {
    let session = use_context::<Session>();
    let mut data = use_resource(move || async move {
        read::<Report>(&client(), "backup.status", &json!({})).await
    });
    let mut request = use_signal(|| None::<Change>);
    let mut sent = use_signal(|| false);
    let view = data.read();
    let report = match view.as_ref() {
        Some(Ok(report)) => report,
        Some(Err(e)) => {
            return rsx! {
                p { role: "alert", "Couldn’t load backups. " {failure(e)} }
                Button { label: "Try again", on_press:move |_|data.restart() }
            };
        }
        None => return rsx! { Waiting { what:"Backups" } },
    };
    let enabled = report.config.as_ref().is_some_and(|c| c.enabled);
    rsx! {
        section { class:"settings-block ui-stack", h3 { "Backups" }
            if report.suspended { p { "Backups are paused after a restore. Reconnect the backup folder first." } }
            else if !enabled { p { "Backups are off." } }
            else if report.pending { p { role:"status", "Atoll has a pending backup task." } }
            else if let Some(config) = &report.config {
                p { "Backups are scheduled every " {atoll_ui::format_quantity(config.interval_minutes as usize,"minute","minutes")} "." }
            }
            if let Some(issue) = report.unresolved_failure() {
                p { role:"alert", "The last backup failed" if let Some(at) = when(issue.at) { " " Ago { at } } ". " "{issue.message}" }
            }
            if let Some(at) = report.last_success.as_ref().and_then(|s| when(s.created_at)) {
                p { "Last successful backup " Ago { at } }
            } else if enabled { p { "No successful backup recorded." } }
            for issue in &report.unsatisfied { p { role: "alert", "{issue}" } }
            if sent() { p { role:"status", "Backup requested. Refresh to check the result." } }
            div { class:"ui-row",
                if create && enabled && !report.suspended {
                    Button { id:"settings-backup", label:"Back up now", variant:ButtonVariant::Game,
                        disabled: !session.connected() || report.pending || request.read().is_some(),
                        on_press:move |_|request.set(Some(Change { op:"backup.create", action:"Back up now".into(),
                            summary:"Atoll will back up this installation on the next scheduled check.".into(),
                            input:json!({}), destructive:false })) }
                }
                Button { label:"Refresh", on_press:move |_| {sent.set(false);data.restart();} }
            }
            if request.read().is_some() {
                Save { client, request, on_saved:move |_| { sent.set(true); data.restart(); } }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_recovered_backup_is_no_longer_reported_as_failed() {
        let mut report: Report = serde_json::from_value(json!({
            "pending":false, "suspended":false, "unsatisfied":[],
            "config":{"enabled":true, "interval_minutes":60},
            "last_failure":{"at":100,"message":"Storage full"},
            "last_success":{"created_at":90}
        }))
        .unwrap();
        assert_eq!(report.unresolved_failure().unwrap().message, "Storage full");
        report.last_success = Some(Success { created_at: 101 });
        assert!(report.unresolved_failure().is_none());
        assert!(when(0).unwrap().starts_with("1970-01-01"));
        assert!(when(u64::MAX).is_none());
    }
}
