//! The recovery key is made here and handed to the person. Plan only the
//! public recipient and the schedule, including any storage limit already set
//! on the host.
use super::super::{
    change::{Change, Save, refusal},
    host::DataFolder,
    private,
};
use super::key::{CheckFile, NewKey, RECIPIENT, file_name, is_recipient, mark};
use super::{Config, Retention, Suggested};
use crate::{instances::read, workspace::Session};
use atoll_client::Client;
use atoll_types::{ApiError, ErrorCode};
use atoll_ui::{
    Button, ButtonVariant, Checkbox, NumberField, TextField, TextKind,
    page::{CopyField, Details, Steps},
};
use dioxus::prelude::*;
use serde_json::json;

const FOLDER: &str = "Enter the full path, for example /mnt/backups/atoll.";

/// The part of `system.info` that a command on the host needs.
#[derive(serde::Deserialize)]
struct Host {
    #[serde(default)]
    data_folder: Option<DataFolder>,
}

const KEYGEN: &str = "atoll backup keygen --out /media/offline/atoll-recovery.key";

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
        if !is_recipient(self.recipient.trim()) {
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

/// A message, and whether it is about the folder.
#[derive(Clone, PartialEq)]
struct Problem {
    folder: bool,
    text: String,
}

impl From<&str> for Problem {
    fn from(text: &str) -> Self {
        Self {
            folder: false,
            text: text.into(),
        }
    }
}

/// The secret of the new key lives in `key` and nowhere else. It is dropped,
/// and thereby wiped, once the person goes on with it, for another key and
/// with the dialog. Its public half stays in `recipient`, so that coming back
/// finds the same key and never quietly makes another one.
#[derive(Clone, Copy, PartialEq)]
struct Fresh {
    key: Signal<Option<NewKey>>,
    recipient: Signal<Option<String>>,
    failed: Signal<bool>,
    taken: Signal<Taken>,
    found: Signal<bool>,
    /// A key was taken from this dialog that no longer counts.
    replaced: Signal<bool>,
    /// An answer was lost, so that a key from this dialog may be in force.
    unsure: Signal<bool>,
    problem: Signal<Option<Problem>>,
}

impl Fresh {
    fn make(mut self) {
        self.discard();
        let made = NewKey::make();
        self.failed.set(made.is_none());
        self.recipient
            .set(made.as_ref().map(|key| key.recipient().to_owned()));
        self.key.set(made);
    }

    /// Only the public half is needed from here on.
    fn forget_secret(mut self) {
        self.key.set(None);
    }

    /// This key will not open the backups.
    fn discard(mut self) {
        if *self.taken.peek() != Taken::No {
            self.replaced.set(true);
        }
        self.forget_secret();
        self.recipient.set(None);
        self.taken.set(Taken::No);
        self.found.set(false);
    }

    fn ready(self) -> bool {
        self.recipient.read().is_some() && (self.taken)() != Taken::No && (self.found)()
    }

    fn save(mut self) {
        let saved = self
            .key
            .peek()
            .as_ref()
            .is_some_and(|key| private::save(&file_name(key.recipient()), &key.text()));
        if saved {
            self.taken.set(Taken::Saved);
            self.problem.set(None);
        } else {
            self.problem.set(Some(
                "This browser didn’t save the file. Use “Copy instead”.".into(),
            ));
        }
    }

    fn copy(mut self) {
        let Some((text, recipient)) = self
            .key
            .peek()
            .as_ref()
            .map(|key| (key.text(), key.recipient().to_owned()))
        else {
            return;
        };
        spawn(async move {
            let copied = private::copy(text).await;
            // Another key may have been made while the browser asked.
            if self.recipient.peek().as_ref() != Some(&recipient) {
                return;
            }
            if copied {
                self.taken.set(Taken::Copied);
                self.problem.set(None);
            } else {
                self.problem.set(Some(
                    "This browser didn’t allow copying. Save the file instead.".into(),
                ));
            }
        });
    }
}

/// Ask the host about the folder and the key before anybody saves a key for a
/// folder that will be refused. Nothing is written and only the public half of
/// the key is sent. Takes the schedule in force, not the unfinished draft.
async fn ask(
    client: &Client,
    original: Option<&Config>,
    repository: String,
    recipient: String,
) -> Result<(), ApiError> {
    let config = Config {
        repository,
        recipient,
        enabled: true,
        ..original.cloned().unwrap_or_default()
    };
    client.dry_run("backup.configure", &config).await.map(drop)
}

#[component]
pub(super) fn Setup(
    client: Signal<Client>,
    current: Option<Config>,
    suggested: Option<Suggested>,
    suspended: bool,
    on_close: EventHandler<()>,
    on_saved: EventHandler<()>,
) -> Element {
    let session = use_context::<Session>();
    let editing = current.is_some();
    let original = use_hook(|| current);
    let suggested = use_hook(|| suggested);
    let known = original
        .as_ref()
        .map(|config| config.recipient.clone())
        .filter(|recipient| is_recipient(recipient));
    let mut draft = use_signal(|| {
        let mut draft = Draft::from(original.clone().unwrap_or_default());
        // After a restore the old folder keeps the original copies.
        if let Some(folder) = &suggested
            && (suspended || draft.repository.is_empty())
        {
            draft.repository.clone_from(&folder.path);
        }
        draft
    });
    let host = use_resource(move || async move {
        read::<Host>(&client(), "system.info", &json!({}))
            .await
            .ok()?
            .data_folder
    });
    let data_folder = host.read().clone().flatten();
    let mut step = use_signal(|| 1usize);
    let mut problem = use_signal(|| None::<Problem>);
    let mut busy = use_signal(|| false);
    let mut request = use_signal(|| None::<Change>);
    let unsure = use_signal(|| false);
    let mut warned = use_signal(|| false);
    // The folder holds backups of a key that the person has to name.
    let mut occupied = use_signal(|| false);
    let mut source = use_signal(|| {
        if known.is_some() {
            Source::Kept
        } else {
            Source::New
        }
    });
    let fresh = Fresh {
        key: use_signal(|| None),
        recipient: use_signal(|| None),
        failed: use_signal(|| false),
        taken: use_signal(|| Taken::No),
        found: use_signal(|| false),
        replaced: use_signal(|| false),
        unsure,
        problem,
    };
    crate::kraken::use_edits((fresh.taken)() != Taken::No || (fresh.replaced)(), false);
    // Backups in one folder all belong to one key.
    let folder_in_use = original.as_ref().map(|config| config.repository.clone());
    let same_folder = use_callback(move |()| {
        occupied() || folder_in_use.as_deref() == Some(draft.peek().repository.trim())
    });
    let kept = known.clone();
    let choose = use_callback(move |next: Source| {
        problem.set(None);
        fresh.discard();
        source.set(next);
        draft.write().recipient = match next {
            Source::Kept => kept.clone().unwrap_or_default(),
            Source::New | Source::Own => String::new(),
        };
        if next == Source::New && !same_folder(()) {
            fresh.make();
        }
    });
    let before = original.clone();
    // Go on from step 1 or 2 when the host accepts the folder with this key.
    let check = use_callback(move |(recipient, next): (String, usize)| {
        let before = before.clone();
        busy.set(true);
        spawn(async move {
            let client = client.peek().clone();
            let folder = draft.peek().repository.trim().to_owned();
            let answer = ask(&client, before.as_ref(), folder, recipient).await;
            busy.set(false);
            match answer {
                Ok(()) => step.set(next),
                Err(error) if error.code == ErrorCode::Unauthorized => session.expired.call(()),
                Err(error) if error.details["reason"] == "other_key" && *step.peek() == 1 => {
                    if *source.peek() != Source::Kept {
                        choose(Source::Own);
                        occupied.set(true);
                        step.set(2);
                    } else {
                        problem.set(Some(Problem {
                            folder: true,
                            text: refusal(&error),
                        }));
                    }
                }
                Err(error) => problem.set(Some(Problem {
                    folder: error.details["path"] == "/repository" && *step.peek() == 1,
                    text: refusal(&error),
                })),
            }
        });
    });
    let make_new = move |()| {
        choose(Source::New);
        let recipient = fresh.recipient.peek().clone();
        if let Some(recipient) = recipient {
            check((recipient, 2));
        }
    };
    if request.read().is_some() {
        return rsx! { Save { client, request, expected_backup:json!(original), unsure, on_saved:move |_| on_saved.call(()) } };
    }
    let mut advance = move || -> Result<(), Problem> {
        match step() {
            1 => {
                if !folder(&draft.peek().repository) {
                    return Err(Problem {
                        folder: true,
                        text: FOLDER.into(),
                    });
                }
                // Without the key of those backups, another folder starts with
                // a new one.
                if occupied.replace(false)
                    && source() == Source::Own
                    && !is_recipient(&draft.peek().recipient)
                {
                    choose(Source::New);
                }
                let recipient = match source() {
                    // The next step says that this folder needs its own key.
                    Source::New if same_folder(()) => None,
                    Source::New => {
                        if fresh.recipient.peek().is_none() {
                            fresh.make();
                        }
                        fresh.recipient.peek().clone()
                    }
                    Source::Kept | Source::Own => {
                        Some(draft.peek().recipient.clone()).filter(|r| is_recipient(r))
                    }
                };
                match recipient {
                    Some(recipient) => check((recipient, 2)),
                    None => step.set(2),
                }
            }
            2 => {
                if source() == Source::New {
                    if !fresh.ready() {
                        return Err("Save the recovery key first.".into());
                    }
                    let recipient = fresh.recipient.peek().clone();
                    draft.write().recipient = recipient.unwrap_or_default();
                }
                let recipient = draft.peek().recipient.trim().to_owned();
                if !is_recipient(&recipient) {
                    return Err(
                        "Paste the public recipient, starting with atoll-recipient-v1-.".into(),
                    );
                }
                if !occupied() && same_folder(()) && known.as_ref() != Some(&recipient) {
                    return Err(
                        "A new key needs a new, empty folder. Go back to choose one.".into(),
                    );
                }
                if source() == Source::Own {
                    check((recipient, 3));
                    return Ok(());
                }
                fresh.forget_secret();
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
                        "Back up this installation to {} every {}. Only the recovery key {} opens the backups.",
                        config.repository,
                        atoll_ui::format_quantity(
                            config.interval_minutes as usize,
                            "minute",
                            "minutes"
                        ),
                        mark(&config.recipient),
                    ),
                    input: json!(config),
                    destructive: false,
                }));
            }
        }
        Ok(())
    };
    let close = move |()| {
        let took = *fresh.taken.peek() != Taken::No;
        if (took || *fresh.replaced.peek()) && !*warned.peek() {
            problem.set(None);
            warned.set(true);
            return;
        }
        fresh.forget_secret();
        on_close.call(());
    };
    let leaving = warned().then(|| {
        let key = fresh.recipient.read().as_deref().map(mark);
        match key.filter(|_| (fresh.taken)() != Taken::No) {
            _ if unsure() => "Backups may have started already. Keep every recovery key you saved until the page behind this shows which one opens them. Close this again to look.".into(),
            Some(key) => format!("Nothing is set up yet. If you leave now, the recovery key {key} opens nothing. Close this again to leave, and delete that key."),
            None => "The recovery key you took from here opens nothing. Close this again to leave, and delete that key.".into(),
        }
    });
    let message = problem().filter(|p| !p.folder).map(|p| p.text).or(leaving);
    let refused = problem().filter(|p| p.folder).map(|p| p.text);
    let value = draft.read();
    let same_disk = suggested
        .as_ref()
        .is_some_and(|s| !s.other_disk && s.path == value.repository.trim());
    rsx! {
        Steps { title:if editing { "Backup settings" } else { "Set up backups" }, step:step(), of:3,
            next:if step()==3 { "Review settings" } else { "Next" },
            pending:busy().then(||"Checking".to_owned()),
            problem:message,
            on_cancel:close,
            disabled:match step() {
                2 => source()==Source::New && !fresh.ready(),
                3 => !session.connected(),
                _ => false,
            },
            on_back:move |_| {
                problem.set(None);
                warned.set(false);
                step.set(step().saturating_sub(1).max(1));
            },
            on_next:move |_| {
                problem.set(None);
                warned.set(false);
                if let Err(found) = advance() { problem.set(Some(found)); }
            },
            if step()==1 {
                h3 { "Where?" }
                p { "Choose a folder on another disk so a broken disk won’t take the backups with it." }
                TextField { id:"backup-folder", label:"Folder on the host", required:true,
                    placeholder:"/mnt/backups/atoll", value:value.repository.clone(), error:refused,
                    hint:"Atoll makes the folder if it is missing. The user that runs Atoll must be allowed to write there.",
                    on_edit:move |v|{draft.write().repository = v; problem.set(None);} }
                if same_disk { p { "This folder is on the same disk as Atoll. Another disk is safer." } }
                if suspended { p { "Keep the original copies safe. Choose a different folder to start a new collection." } }
            } else if step()==2 {
                h3 { "Your recovery key" }
                if (fresh.replaced)() {
                    p { role:"alert",
                        if source()==Source::New && fresh.recipient.read().is_some() { "This is a new key. " }
                        if (fresh.unsure)() { "Keep the one you saved before, because backups may have started with it. Close this to see which key counts." }
                        else { "The one you saved before opens nothing. Delete it." }
                    }
                }
                match source() {
                    Source::New if same_folder(()) => rsx! {
                        p { "A new key needs a new, empty folder. Go back to choose one." }
                    },
                    Source::New => rsx! { MakeKey { fresh, on_retry:make_new } },
                    Source::Kept => rsx! {
                        p { "It stays the same. The key {mark(&value.recipient)} opens the new backups too." }
                        CheckFile { id:"recovery-file", expected:value.recipient.clone() }
                    },
                    Source::Own => rsx! {
                        if occupied() {
                            p { "This folder already holds backups. Atoll goes on with them when you name their key. To start with a new key instead, go back and choose another folder." }
                        }
                        p { "Atoll needs only the public half of your key, the recipient. Choose the key file and this browser works it out. The file stays here." }
                        CheckFile { id:"recovery-file", label:"Choose the key file",
                            on_key:move |recipient|{ draft.write().recipient = recipient; problem.set(None); } }
                        TextField { id:"backup-recipient", label:"Public recipient", required:true, autocomplete:"off",
                            value:value.recipient.clone(), hint:"Or paste the recipient. Never paste the key file.",
                            on_edit:move |v:String|{
                                let key = v.trim();
                                if RECIPIENT.starts_with(key) || key.strip_prefix(RECIPIENT)
                                    .is_some_and(|s|s.len()<=64 && s.bytes().all(|b|b.is_ascii_hexdigit())) {
                                    draft.write().recipient=key.into();
                                    problem.set(None);
                                } else {
                                    draft.write().recipient.clear();
                                    problem.set(Some("Use only the public recipient, never the key itself.".into()));
                                }
                            } }
                        p { "To make a key on the host instead, mount removable storage at /media/offline and run this once." }
                        CopyField { label:"Create a recovery key", value:format!("{KEYGEN}{}", data_folder.as_ref().map(DataFolder::option).unwrap_or_default()), compact:false }
                        if data_folder.is_none() { p { "For a custom data folder, add " code { "--data-dir" } " and its full path." } }
                        p { "Keep two copies of the key file offline, away from the backups. Without it nobody can open them." }
                    },
                }
                Details { label:"More options",
                    div { class:"ui-row",
                        if source()!=Source::Own {
                            Button { id:"recovery-own", label:if source()==Source::Kept { "Use another key" } else { "I already have a key" },
                                on_press:move |_|choose(Source::Own) }
                        }
                        Button { id:"recovery-new", label:"Make a new key", disabled:busy(), on_press:make_new }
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
                if session.connected() { p { class:"ui-caption", "Changes are saved after review." } }
                else { p { role:"status", "Not connected to Atoll. You can go on when the connection is back." } }
            }
        }
    }
}

/// Shows that there is a key and its mark, never the key.
#[component]
fn MakeKey(fresh: Fresh, on_retry: EventHandler<()>) -> Element {
    let taken = (fresh.taken)();
    if (fresh.failed)() {
        return rsx! {
            p { role:"alert", "This browser couldn’t make a safe key, so there is none. Try another browser, or use a key you already have under “More options”." }
            Button { label:"Try again", on_press:move |_|on_retry.call(()) }
        };
    }
    let Some(recipient) = (fresh.recipient)() else {
        return rsx! {};
    };
    let key = mark(&recipient);
    let mut found = fresh.found;
    if fresh.key.read().is_none() {
        // The person has gone on with this key before. It cannot be saved
        // again, because this browser has forgotten the secret half.
        return rsx! {
            p { role:"status", "Your recovery key {key} is saved." }
            p { "Can’t find it any more? Choose “Make a new key” under “More options”." }
            CheckFile { id:"recovery-file", expected:recipient.clone() }
        };
    }
    rsx! {
        p { "Backups are locked, and only this key opens them. Keep it away from the server, for example on a USB stick or in your password manager. Keep two copies. Atoll can’t make it again." }
        div { class:"ui-row",
            Button { id:"recovery-save", label:"Save the recovery key",
                variant:if taken==Taken::No {ButtonVariant::Game} else {ButtonVariant::Secondary},
                on_press:move |_|fresh.save() }
            Button { id:"recovery-copy", label:"Copy instead", on_press:move |_|fresh.copy() }
        }
        p { role:"status",
            match taken {
                Taken::No => rsx! { "This is the recovery key {key}." },
                Taken::Saved => rsx! { "Look for {file_name(&recipient)} in your downloads and move it to a safe place. Not there? Save it again." },
                Taken::Copied => rsx! { "Copied. Paste it into your password manager and call it Atoll recovery key {key}." },
            }
        }
        Checkbox { id:"recovery-found", label:"I can find it again", checked:found(), required:true,
            on_toggle:move |on|found.set(on) }
        CheckFile { id:"recovery-file", expected:recipient.clone(),
            on_key:move |key:String| {
                if fresh.recipient.peek().as_ref() != Some(&key) { return; }
                // The file is there, whatever became of the button above.
                let mut taken = fresh.taken;
                if taken() == Taken::No { taken.set(Taken::Saved); }
                found.set(true);
            } }
        if !fresh.ready() { p { class:"ui-caption", "To go on, save or copy the key and tick the box." } }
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
