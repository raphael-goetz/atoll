//! The private recovery key stays offline. Plan only the public recipient
//! and the schedule, including any storage limit already set on the host.
use super::super::change::{Change, Save};
use super::super::host::{DataFolder, Suggestion};
use super::{Config, Retention};
use crate::{instances::read, workspace::Session};
use atoll_client::Client;
use atoll_ui::{
    NumberField, TextField, TextKind,
    page::{CopyField, Steps},
};
use dioxus::prelude::*;
use serde_json::json;

const RECIPIENT: &str = "atoll-recipient-v1-";

/// The part of `system.info` that a command on the host needs.
#[derive(serde::Deserialize)]
struct Host {
    #[serde(default)]
    data_folder: Option<DataFolder>,
}

const KEYGEN: &str = "atoll backup keygen --out /media/offline/atoll-recovery.key";

fn public_key(value: &str) -> bool {
    value
        .strip_prefix(RECIPIENT)
        .is_some_and(|key| key.len() == 64 && key.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn folder(value: &str) -> bool {
    let path = value.trim();
    let windows = path.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
        && path.get(1..3).is_some_and(|s| matches!(s, ":\\" | ":/"));
    (path.starts_with('/') || path.starts_with("\\\\") || windows)
        && !path.chars().any(char::is_control)
        && !path.split(['/', '\\']).any(|s| s == "..")
}

// Keep incomplete number fields as strings until the owner reviews the change.
#[derive(Clone)]
struct Draft {
    repository: String,
    recipient: String,
    interval: String,
    hourly: String,
    daily: String,
    weekly: String,
    limit: String,
}

impl From<Config> for Draft {
    fn from(config: Config) -> Self {
        Self {
            repository: config.repository,
            recipient: config.recipient,
            interval: config.interval_minutes.to_string(),
            hourly: config.retention.hourly.to_string(),
            daily: config.retention.daily.to_string(),
            weekly: config.retention.weekly.to_string(),
            limit: config
                .retention
                .max_bytes
                .map(|n| n.to_string())
                .unwrap_or_default(),
        }
    }
}

impl Draft {
    fn settings(&self) -> Result<Config, &'static str> {
        if !folder(&self.repository) {
            return Err("Enter the full folder path on the host, without ..");
        }
        if !public_key(self.recipient.trim()) {
            return Err(
                "Paste only the recipient printed by the command. Keep the key file offline.",
            );
        }
        let interval_minutes = self
            .interval
            .parse::<u32>()
            .ok()
            .filter(|n| *n > 0)
            .ok_or("Choose at least one minute between backups.")?;
        let count = |n: &str| {
            n.parse::<u32>()
                .map_err(|_| "Use whole numbers of hours, days and weeks.")
        };
        let retention = Retention {
            hourly: count(&self.hourly)?,
            daily: count(&self.daily)?,
            weekly: count(&self.weekly)?,
            max_bytes: if self.limit.is_empty() {
                None
            } else {
                Some(
                    self.limit
                        .parse::<u64>()
                        .map_err(|_| "Use a whole number of bytes, or leave the limit empty.")?,
                )
            },
        };
        if retention.hourly == 0 && retention.daily == 0 && retention.weekly == 0 {
            return Err("Keep at least one hourly, daily or weekly backup.");
        }
        Ok(Config {
            repository: self.repository.trim().into(),
            recipient: self.recipient.trim().into(),
            interval_minutes,
            retention,
            enabled: true,
        })
    }
}

#[component]
pub(super) fn Setup(
    client: Signal<Client>,
    current: Option<Config>,
    suspended: bool,
    suggested: Option<Suggestion>,
    on_close: EventHandler<()>,
    on_saved: EventHandler<()>,
) -> Element {
    let session = use_context::<Session>();
    let editing = current.is_some();
    let original = use_hook(|| current);
    let same_disk = suggested
        .as_ref()
        .filter(|folder| !folder.other_disk)
        .map(|folder| folder.path.clone());
    let mut draft = use_signal(|| {
        Draft::from(original.clone().unwrap_or_else(|| Config {
            repository: suggested.map(|folder| folder.path).unwrap_or_default(),
            ..Config::default()
        }))
    });
    let host = use_resource(move || async move {
        read::<Host>(&client(), "system.info", &json!({}))
            .await
            .ok()?
            .data_folder
    });
    let data_folder = host.read().clone().flatten();
    let mut step = use_signal(|| 1usize);
    let mut problem = use_signal(|| None::<&'static str>);
    let mut request = use_signal(|| None::<Change>);
    if request.read().is_some() {
        return rsx! { Save { client, request, expected_backup:json!(original), on_saved:move |_| on_saved.call(()) } };
    }
    let mut advance = move || -> Result<(), &'static str> {
        let fields = draft.peek();
        match step() {
            1 if !folder(&fields.repository) => {
                return Err("Enter the full folder path on the host, without ..");
            }
            2 if !public_key(fields.recipient.trim()) => {
                return Err("Paste the public recipient, starting with atoll-recipient-v1-.");
            }
            1 | 2 => step += 1,
            _ => {
                let config = fields.settings()?;
                request.set(Some(Change {
                    op: "backup.configure",
                    action: if suspended {
                        "Resume backups"
                    } else if editing {
                        "Save backup settings"
                    } else {
                        "Start backups"
                    }
                    .into(),
                    summary: format!(
                        "Back up this installation to {} every {}. Encrypt new backups for {}.",
                        config.repository,
                        atoll_ui::format_quantity(
                            config.interval_minutes as usize,
                            "minute",
                            "minutes"
                        ),
                        config.recipient
                    ),
                    input: json!(config),
                    destructive: false,
                }));
            }
        }
        Ok(())
    };
    let value = draft.read();
    rsx! {
        Steps { title:if editing { "Backup settings" } else { "Set up backups" }, step:step(), of:3,
            next:if step()==3 { "Review settings" } else { "Next" },
            on_cancel:on_close, disabled:step()==3 && !session.connected(),
            on_back:move |_| { problem.set(None); step.set(step().saturating_sub(1).max(1)); },
            on_next:move |_|problem.set(advance().err()),
            if step()==1 {
                p { "Choose a folder on another disk so a broken disk won’t take the backups with it." }
                TextField { id:"backup-folder", label:"Folder on the host", required:true,
                    placeholder:"/mnt/backups/atoll", value:value.repository.clone(),
                    hint:"Use an empty, writable folder outside the data folder or an existing Atoll backup folder.",
                    on_edit:move |v|{draft.write().repository = v; problem.set(None);} }
                if same_disk.as_deref() == Some(value.repository.trim()) { p { "This folder is on the same disk as Atoll, because no other disk was found." } }
                if suspended { p { "Keep the original copies safe. Choose a different folder to start a new collection." } }
            } else if step()==2 {
                if editing { p { "Keep the existing recipient to use the same recovery key. A new key needs a new folder." } }
                p { "To make a key, mount removable storage at /media/offline on the host and run this once." }
                CopyField { label:"Create a recovery key", value:format!("{KEYGEN}{}", data_folder.as_ref().map(DataFolder::option).unwrap_or_default()), compact:false }
                if data_folder.is_none() { p { "For a custom data folder, add " code { "--data-dir" } " and its full path." } }
                p { "Keep two copies of the key file offline, away from the backups. Without it nobody can open them." }
                TextField { id:"backup-recipient", label:"Public recipient", required:true, autocomplete:"off",
                    value:value.recipient.clone(), hint:"Paste the recipient printed by the command. Never paste the key file.",
                    on_edit:move |v:String|{
                        let key = v.trim();
                        if RECIPIENT.starts_with(key) || key.strip_prefix(RECIPIENT)
                            .is_some_and(|s|s.len()<=64 && s.bytes().all(|b|b.is_ascii_hexdigit())) {
                            draft.write().recipient=key.into();
                            problem.set(None);
                        } else {
                            draft.write().recipient.clear();
                            problem.set(Some("Use only the public recipient printed by the command."));
                        }
                    } }
            } else {
                NumberField { id:"backup-interval", label:"Back up every", min:1, unit:"minutes", value:value.interval.clone(),
                    on_edit:move |v|{ draft.write().interval=v; problem.set(None); } }
                p { "Keep one backup per hour, day and week for these periods." }
                div { class:"settings-counts",
                    NumberField { id:"backup-hourly", label:"Hours", value:value.hourly.clone(), on_edit:move |v|{draft.write().hourly=v;problem.set(None);} }
                    NumberField { id:"backup-daily", label:"Days", value:value.daily.clone(), on_edit:move |v|{draft.write().daily=v;problem.set(None);} }
                    NumberField { id:"backup-weekly", label:"Weeks", value:value.weekly.clone(), on_edit:move |v|{draft.write().weekly=v;problem.set(None);} }
                }
                atoll_ui::page::Details { label:"Storage limit", open:!value.limit.is_empty(),
                    TextField {id:"backup-limit",label:"Maximum storage",unit:"bytes",kind:TextKind::Number, value:value.limit.clone(),
                        hint:"Leave this empty for no limit.", on_edit:move |v|{draft.write().limit=v;problem.set(None);} }
                }
            }
            if let Some(message)=problem() { p {role:"alert","{message}"} }
            p { class:"ui-caption", "Changes are saved after review." }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_a_public_recipient_and_a_valid_schedule_can_reach_review() {
        let mut draft = Draft::from(Config::default());
        draft.repository = "/backup/worlds".into();
        draft.recipient = "contents of a private file".into();
        assert!(draft.settings().is_err());
        draft.recipient = format!("{RECIPIENT}{}", "01".repeat(32));
        let config = draft.settings().unwrap();
        assert_eq!(config.interval_minutes, 15);
        assert_eq!(
            (
                config.retention.hourly,
                config.retention.daily,
                config.retention.weekly
            ),
            (24, 7, 4)
        );
        assert!(config.enabled);
        draft.interval = "0".into();
        assert!(draft.settings().is_err());
        draft.interval = "120".into();
        draft.hourly = "0".into();
        draft.daily = "0".into();
        draft.weekly = "0".into();
        assert!(draft.settings().is_err());
        draft.weekly = "1".into();
        draft.limit = "50000000000".into();
        let original = draft.settings().unwrap();
        assert_eq!(Draft::from(original.clone()).settings().unwrap(), original);
        assert!(folder("C:\\backup"));
        assert!(!folder("relative"));
        assert!(!folder("/store/../backup"));
    }
}
