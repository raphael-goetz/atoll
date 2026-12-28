//! Installation facts come from the control process, never the Studio bundle.
pub(crate) mod key;
mod restore;
mod setup;
use super::change::{Change, Save};
use super::kept::{RefreshNotice, use_kept};
use crate::{
    instances::{failure, read},
    workspace::Session,
};
use atoll_client::Client;
use atoll_types::Timestamp;
use atoll_ui::{
    Button, ButtonVariant,
    page::{Ago, CopyField, Details, Waiting},
};
use dioxus::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::time::Duration;

#[derive(Clone, Deserialize)]
struct Report {
    config: Option<Config>,
    last_success: Option<Success>,
    last_failure: Option<Failure>,
    pending: bool,
    suspended: bool,
    unsatisfied: Vec<String>,
    /// A folder that would do, from hosts that look for one.
    #[serde(default)]
    suggested_folder: Option<Suggested>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct Suggested {
    path: String,
    #[serde(default)]
    other_disk: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
struct Config {
    repository: String,
    recipient: String,
    enabled: bool,
    interval_minutes: u32,
    retention: Retention,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
struct Retention {
    hourly: u32,
    daily: u32,
    weekly: u32,
    max_bytes: Option<u64>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            repository: String::new(),
            recipient: String::new(),
            enabled: true,
            interval_minutes: 15,
            retention: Retention {
                hourly: 24,
                daily: 7,
                weekly: 4,
                max_bytes: None,
            },
        }
    }
}

#[derive(Clone, Deserialize)]
struct Failure {
    at: u64,
    message: String,
}

#[derive(Clone, Deserialize)]
struct Success {
    id: String,
    created_at: u64,
}

fn when(seconds: u64) -> Option<String> {
    let epoch = "1970-01-01T00:00:00Z".parse::<Timestamp>().ok()?;
    Some(epoch.checked_add(Duration::from_secs(seconds))?.to_string())
}

impl Report {
    fn enabled(&self) -> bool {
        !self.suspended && self.config.as_ref().is_some_and(|c| c.enabled)
    }

    fn unresolved_failure(&self) -> Option<&Failure> {
        self.last_failure.as_ref().filter(|failure| {
            self.last_success
                .as_ref()
                .is_none_or(|copy| failure.at >= copy.created_at)
        })
    }

    fn issues(&self) -> impl Iterator<Item = &str> {
        self.unsatisfied.iter().map(String::as_str).filter(|issue| {
            !self.suspended
                && !matches!(
                    *issue,
                    "Backups are not configured"
                        | "Backups are disabled"
                        | "No backup has completed yet"
                )
                && !(self.last_failure.is_some() && issue.starts_with("The latest backup failed:"))
        })
    }
}

#[component]
pub(super) fn Installation(
    client: Signal<Client>,
    catalog: Signal<Vec<atoll_types::OperationDescriptor>>,
    system: bool,
    backups: bool,
    create: bool,
    set_up: bool,
) -> Element {
    let parent = use_context::<Session>();
    use_context_provider(|| Session {
        client,
        catalog,
        network: None,
        ..parent
    });
    rsx! {
        if backups { Backups { client, create, set_up } }
        if system { crate::overview::AboutInstallation {} }
    }
}

#[component]
fn Backups(client: Signal<Client>, create: bool, set_up: bool) -> Element {
    let session = use_context::<Session>();
    let can_configure = super::offers(&session.catalog.read(), "backup.configure");
    let can_list = super::offers(&session.catalog.read(), "backup.list");
    let (mut data, since) =
        use_kept(
            move || async move { read::<Report>(&client(), "backup.status", &json!({})).await },
        );
    let mut request = use_signal(|| None::<Change>);
    let mut setup = use_signal(|| false);
    let mut copies = use_signal(|| false);
    // An address may ask for the dialog. Wait until it is known that somebody
    // may set backups up and that nobody has. Closing it drops the request, so
    // that a reload or a later refresh doesn't open it again.
    use_effect(use_reactive(
        (&set_up, &can_configure),
        move |(wanted, allowed)| {
            if wanted
                && allowed
                && matches!(&*data.read(), Some(Ok(report)) if !report.enabled() && !report.suspended)
            {
                setup.set(true);
            }
        },
    ));
    let nav = use_navigator();
    let route = use_route::<crate::Route>();
    let close = use_callback(move |()| {
        setup.set(false);
        // An answer may have been lost on the way, or somebody else was
        // faster. Only the host knows what is in force now.
        data.restart();
        if let crate::Route::NetworkSettings {
            network,
            open: Some(_),
        } = &route
        {
            nav.replace(crate::Route::NetworkSettings {
                network: network.clone(),
                open: None,
            });
        }
    });
    let check = use_callback(move |()| data.restart());
    crate::actions::use_actions(vec![crate::actions::Action::callback(
        "Refresh backup status",
        "last successful backup",
        atoll_ui::Glyph::Retry,
        check,
    )]);
    let view = data.read();
    let report = match view.as_ref() {
        Some(Ok(report)) => report,
        Some(Err(e)) => {
            return rsx! {
                p { role: "alert", "Couldn’t load backups. " {failure(e)} }
                Button { label: "Try again", on_press: move |_|data.restart() }
            };
        }
        None => return rsx! { Waiting { what:"Backups" } },
    };
    let enabled = report.enabled();
    let ready =
        session.connected() && !report.pending && request.read().is_none() && since().is_none();
    let waiting = enabled
        && (report.pending || (report.last_success.is_none() && report.last_failure.is_none()));
    let action = if report.suspended {
        "Reconnect backups"
    } else if enabled {
        "Change settings"
    } else if report.config.is_some() {
        "Turn backups on"
    } else {
        "Set up backups"
    };
    rsx! {
        section { class:"settings-block ui-stack", h2 { "Backups" }
            RefreshNotice { since }
            if report.suspended {
                p { "Backups are paused after a restore. Save a separate recovery copy before reconnecting." }
            } else if !enabled && !can_configure {
                p { "Ask an owner to turn on backups for this installation." }
            } else if let Some(config) = &report.config {
                if enabled {
                    p { "Every " {atoll_ui::format_quantity(config.interval_minutes as usize,"minute","minutes")} " to " code { "{config.repository}" } }
                }
                if key::is_recipient(&config.recipient) {
                    p { "Only the recovery key {key::mark(&config.recipient)} opens these backups." }
                    Details { label:"Recovery key",
                        p { "Choose your key file to see whether it is the right one. The file stays in this browser." }
                        key::CheckFile { id:"backup-key-file", expected:config.recipient.clone() }
                        CopyField { label:"Public recipient", value:config.recipient.clone(), compact:false }
                        p { "Anybody may see the recipient. To go on with this folder on a new installation, choose “I already have a key” there." }
                    }
                }
            }
            if let Some(issue) = report.unresolved_failure() {
                p { role:"alert", "The last backup failed" if let Some(at) = when(issue.at) { " " Ago { at } } ". " "{issue.message}" }
            }
            if let Some(at) = report.last_success.as_ref().and_then(|s| when(s.created_at)) {
                p { "Last backup " Ago { at } }
            }
            if waiting { p { role:"status", if report.pending { "Backup requested." } else { "Waiting for the first backup." } } }
            if waiting || since().is_some() { Pending { on_check:check } }
            for issue in report.issues() { p { role: "alert", "{issue}" } }
            div { class:"ui-row",
                if create && enabled {
                    Button { id:"settings-backup", label:"Back up now", variant:ButtonVariant::Game,
                        disabled: !ready,
                        on_press:move |_|request.set(Some(Change { op:"backup.create", action:"Request backup".into(),
                            summary:"Atoll will back up this installation on the next scheduled check.".into(),
                            input:json!({}), destructive:false })) }
                }
                if can_configure {
                    Button { id:"backup-settings", label:action, disabled:!session.connected() || since().is_some() || request.read().is_some(),
                        variant:if enabled {ButtonVariant::Secondary} else {ButtonVariant::Game},
                        on_press:move |_|setup.set(true) }
                }
                if can_list && !report.suspended && report.config.is_some() {
                    Button {label:if copies() { "Hide backups" } else { "Kept backups" }, id:"backup-list",
                        on_press:move |_|copies.toggle() }
                }
            }
            if copies() && can_list && !report.suspended {
                if let Some(config) = &report.config {
                    {
                        let head = report.last_success.as_ref().map_or("",|s|&s.id);
                        rsx! { restore::Copies { key:"{config.repository}/{head}", client, repository:config.repository.clone(), recipient:config.recipient.clone() } }
                    }
                }
            }
            if can_configure && setup() {
                setup::Setup { client, current:report.config.clone(), suggested:report.suggested_folder.clone(), suspended:report.suspended,
                    on_close:close, on_saved:move |_| {
                        close(());
                        copies.set(false);
                    } }
            }
            if request.read().is_some() {
                Save { client, request, on_saved:move |_| data.restart() }
            }
        }
    }
}

#[component]
fn Pending(on_check: EventHandler<()>) -> Element {
    use_future(move || async move {
        loop {
            crate::live::interval().await;
            on_check.call(());
        }
    });
    rsx! {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_recovered_backup_is_no_longer_reported_as_failed() {
        let mut report: Report = serde_json::from_value(json!({
            "pending":false, "suspended":false, "unsatisfied":[],
            "config":Config::default(),
            "last_failure":{"at":100,"message":"Storage full"},
            "last_success":{"id":"first","created_at":90}
        }))
        .unwrap();
        assert_eq!(report.unresolved_failure().unwrap().message, "Storage full");
        report.last_success = Some(Success {
            id: "newest".into(),
            created_at: 101,
        });
        assert!(report.unresolved_failure().is_none());
        assert!(when(0).unwrap().starts_with("1970-01-01"));
        assert!(when(u64::MAX).is_none());
    }
}
