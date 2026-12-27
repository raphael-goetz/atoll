//! The recovery key is made here and handed to the person. Plan only the
//! public recipient and the schedule, including any storage limit already set
//! on the host.
use super::super::{
    change::{Change, Save},
    private,
};
use super::key::{FILE, NewKey, RECIPIENT};
use super::{Config, Retention};
use crate::workspace::Session;
use atoll_client::Client;
use atoll_ui::{
    Button, ButtonVariant, Checkbox, NumberField, TextField, TextKind,
    page::{CopyField, Details, Steps},
};
use dioxus::prelude::*;
use serde_json::json;

const FOLDER: &str = "Enter the full path, for example /mnt/backups/atoll.";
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
            return Err(FOLDER);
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

/// Which key opens the backups.
#[derive(Clone, Copy, PartialEq)]
enum Source {
    /// Made in this dialog.
    New,
    /// The one that is already set up.
    Kept,
    /// Made elsewhere. The person enters its public half.
    Own,
}

/// What became of the new key.
#[derive(Clone, Copy, PartialEq)]
enum Taken {
    No,
    Saved,
    Copied,
}

/// The new key lives in `key` and nowhere else. It is dropped, and thereby
/// wiped, on every way out of its step and with the dialog.
#[derive(Clone, Copy, PartialEq)]
struct Fresh {
    key: Signal<Option<NewKey>>,
    failed: Signal<bool>,
    taken: Signal<Taken>,
    found: Signal<bool>,
    problem: Signal<Option<&'static str>>,
}

impl Fresh {
    fn make(mut self) {
        self.taken.set(Taken::No);
        self.found.set(false);
        let made = NewKey::make();
        self.failed.set(made.is_none());
        self.key.set(made);
    }

    fn forget(mut self) {
        self.key.set(None);
    }

    fn ready(self) -> bool {
        self.key.read().is_some() && (self.taken)() != Taken::No && (self.found)()
    }

    fn save(mut self) {
        let saved = self
            .key
            .peek()
            .as_ref()
            .is_some_and(|key| private::save(FILE, &key.text()));
        if saved {
            self.taken.set(Taken::Saved);
            self.problem.set(None);
        } else {
            self.problem.set(Some(
                "This browser didn’t save the file. Use “Copy instead”.",
            ));
        }
    }

    fn copy(mut self) {
        let Some(text) = self.key.peek().as_ref().map(NewKey::text) else {
            return;
        };
        spawn(async move {
            if private::copy(text).await {
                self.taken.set(Taken::Copied);
                self.problem.set(None);
            } else {
                self.problem.set(Some(
                    "This browser didn’t allow copying. Save the file instead.",
                ));
            }
        });
    }
}

#[component]
pub(super) fn Setup(
    client: Signal<Client>,
    current: Option<Config>,
    suspended: bool,
    on_close: EventHandler<()>,
    on_saved: EventHandler<()>,
) -> Element {
    let session = use_context::<Session>();
    let editing = current.is_some();
    let original = use_hook(|| current);
    let known = original
        .as_ref()
        .map(|config| config.recipient.clone())
        .filter(|recipient| public_key(recipient));
    let mut draft = use_signal(|| Draft::from(original.clone().unwrap_or_default()));
    let mut step = use_signal(|| 1usize);
    let mut problem = use_signal(|| None::<&'static str>);
    let mut request = use_signal(|| None::<Change>);
    let mut source = use_signal(|| {
        if known.is_some() {
            Source::Kept
        } else {
            Source::New
        }
    });
    let fresh = Fresh {
        key: use_signal(|| None),
        failed: use_signal(|| false),
        taken: use_signal(|| Taken::No),
        found: use_signal(|| false),
        problem,
    };
    if request.read().is_some() {
        return rsx! { Save { client, request, expected_backup:json!(original), on_saved:move |_| on_saved.call(()) } };
    }
    // Backups in one folder all belong to one key.
    let folder_in_use = original.as_ref().map(|config| config.repository.clone());
    let same_folder =
        use_callback(move |()| folder_in_use.as_deref() == Some(draft.peek().repository.trim()));
    let kept = known.clone();
    let choose = use_callback(move |next: Source| {
        problem.set(None);
        fresh.forget();
        source.set(next);
        draft.write().recipient = match next {
            Source::Kept => kept.clone().unwrap_or_default(),
            Source::New | Source::Own => String::new(),
        };
        if next == Source::New && !same_folder(()) {
            fresh.make();
        }
    });
    let mut advance = move || -> Result<(), &'static str> {
        match step() {
            1 => {
                if !folder(&draft.peek().repository) {
                    return Err(FOLDER);
                }
                if source() == Source::New {
                    choose(Source::New);
                }
                step.set(2);
            }
            2 => {
                if source() == Source::New {
                    if !fresh.ready() {
                        return Err("Save the recovery key first.");
                    }
                    let recipient = fresh.key.peek().as_ref().map(|k| k.recipient().to_owned());
                    draft.write().recipient = recipient.unwrap_or_default();
                }
                let recipient = draft.peek().recipient.trim().to_owned();
                if !public_key(&recipient) {
                    return Err("Paste the public recipient, starting with atoll-recipient-v1-.");
                }
                if same_folder(()) && known.as_ref() != Some(&recipient) {
                    return Err("A new key needs a new, empty folder. Go back to choose one.");
                }
                // From here on only the public half is needed.
                fresh.forget();
                step.set(3);
            }
            _ => {
                let config = draft.peek().settings()?;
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
                        "Back up this installation to {} every {}. Only your recovery key opens the backups.",
                        config.repository,
                        atoll_ui::format_quantity(
                            config.interval_minutes as usize,
                            "minute",
                            "minutes"
                        ),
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
            on_cancel:move |()| { fresh.forget(); on_close.call(()); },
            disabled:match step() {
                2 => source()==Source::New && !fresh.ready(),
                3 => !session.connected(),
                _ => false,
            },
            on_back:move |_| {
                problem.set(None);
                fresh.forget();
                let previous = step().saturating_sub(1).max(1);
                step.set(previous);
                // A new visit makes a new key.
                if previous==2 && source()==Source::New { choose(Source::New); }
            },
            on_next:move |_|problem.set(advance().err()),
            if step()==1 {
                h3 { "Where?" }
                p { "Choose a folder on another disk so a broken disk won’t take the backups with it." }
                TextField { id:"backup-folder", label:"Folder on the host", required:true,
                    placeholder:"/mnt/backups/atoll", value:value.repository.clone(),
                    hint:"Use an empty, writable folder outside the data folder or an existing Atoll backup folder.",
                    on_edit:move |v|{draft.write().repository = v; problem.set(None);} }
                if suspended { p { "Keep the original copies safe. Choose a different folder to start a new collection." } }
            } else if step()==2 {
                h3 { "Your recovery key" }
                match source() {
                    Source::New if same_folder(()) => rsx! {
                        p { "A new key needs a new, empty folder. Go back to choose one." }
                    },
                    Source::New => rsx! { MakeKey { fresh } },
                    Source::Kept => rsx! {
                        p { "It stays the same. The key you already have opens the new backups too." }
                    },
                    Source::Own => rsx! {
                        p { "Atoll needs only the public half of your key, the recipient." }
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
                        p { "To make a key on the host instead, mount removable storage at /media/offline and run this once." }
                        CopyField { label:"Create a recovery key", value:KEYGEN, compact:false }
                        p { "For a custom data folder, add " code { "--data-dir" } " and its full path. Keep two copies of the key file offline, away from the backups. Without it nobody can open them." }
                    },
                }
                Details { label:"More options",
                    div { class:"ui-row",
                        if source()!=Source::Own {
                            Button { id:"recovery-own", label:if source()==Source::Kept { "Use another key" } else { "I already have a key" },
                                on_press:move |_|choose(Source::Own) }
                        }
                        if source()!=Source::New {
                            Button { id:"recovery-new", label:"Make a new key", on_press:move |_|choose(Source::New) }
                        }
                        if editing && source()!=Source::Kept {
                            Button { id:"recovery-kept", label:"Keep the current key", on_press:move |_|choose(Source::Kept) }
                        }
                    }
                }
            } else {
                NumberField { id:"backup-interval", label:"Back up every", min:1, unit:"minutes", value:value.interval.clone(),
                    on_edit:move |v|{ draft.write().interval=v; problem.set(None); } }
                p { "Keep one backup per hour, day and week for these periods." }
                div { class:"settings-counts",
                    NumberField { id:"backup-hourly", label:"Hours", value:value.hourly.clone(), on_edit:move |v|{draft.write().hourly=v;problem.set(None);} }
                    NumberField { id:"backup-daily", label:"Days", value:value.daily.clone(), on_edit:move |v|{draft.write().daily=v;problem.set(None);} }
                    NumberField { id:"backup-weekly", label:"Weeks", value:value.weekly.clone(), on_edit:move |v|{draft.write().weekly=v;problem.set(None);} }
                }
                Details { label:"Storage limit", open:!value.limit.is_empty(),
                    TextField {id:"backup-limit",label:"Maximum storage",unit:"bytes",kind:TextKind::Number, value:value.limit.clone(),
                        hint:"Leave this empty for no limit.", on_edit:move |v|{draft.write().limit=v;problem.set(None);} }
                }
            }
            if let Some(message)=problem() { p {role:"alert","{message}"} }
            if step()==3 { p { class:"ui-caption", "Changes are saved after review." } }
        }
    }
}

/// Shows that there is a key, never the key.
#[component]
fn MakeKey(fresh: Fresh) -> Element {
    let taken = (fresh.taken)();
    let status = match taken {
        Taken::No => "",
        Taken::Saved => {
            "Look for atoll-recovery.key in your downloads and move it to a safe place."
        }
        Taken::Copied => "Copied. Paste it into your password manager now.",
    };
    let mut found = fresh.found;
    if (fresh.failed)() {
        return rsx! {
            p { role:"alert", "This browser couldn’t make a safe key, so there is none. Try another browser, or use a key you already have under “More options”." }
            Button { label:"Try again", on_press:move |_|fresh.make() }
        };
    }
    rsx! {
        p { "Backups are locked, and only this file opens them. Keep it somewhere else than this computer, for example on a USB stick or in your password manager. Atoll can’t make it again." }
        div { class:"ui-row",
            Button { id:"recovery-save", label:"Save the recovery key",
                variant:if taken==Taken::No {ButtonVariant::Game} else {ButtonVariant::Secondary},
                on_press:move |_|fresh.save() }
            Button { id:"recovery-copy", label:"Copy instead", on_press:move |_|fresh.copy() }
        }
        p { role:"status", "{status}" }
        Checkbox { id:"recovery-found", label:"I can find it again", checked:found(), required:true,
            on_toggle:move |on|found.set(on) }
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
