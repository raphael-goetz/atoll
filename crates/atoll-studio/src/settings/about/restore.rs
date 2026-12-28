//! Offline recovery commands are copy-only. A repository is a host path,
//! so quote it as a single shell argument even when it contains spaces.
use super::super::kept::{RefreshNotice, use_kept};
use super::{Client, when};
use crate::instances::{failure, read};
use atoll_ui::{
    Button,
    page::{Ago, CopyField, Waiting},
};
use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::json;

#[derive(Clone, Deserialize)]
struct Generation {
    id: String,
    created_at: u64,
    unreadable: Option<String>,
}

fn command(repository: &str, id: &str) -> String {
    let quote = |arg: &str| format!("'{}'", arg.replace('\'', "'\\''"));
    format!(
        "atoll restore --repository {} --generation {} --recovery-key /media/offline/atoll-recovery.key",
        quote(repository),
        quote(id)
    )
}

#[component]
fn Instructions(repository: String, generation: String) -> Element {
    let base = command(&repository, &generation);
    rsx! {
        div { class:"ui-stack",
            p { "Put your atoll-recovery.key file where the host can read it and stop Atoll. If you kept the key in a password manager, paste it into a file with that name. Change the key path in the commands to match." }
            CopyField { label:"Check the backup", value:format!("{base} --verify-only") }
            p { "If the check passes, restore into a new folder. Keep the original data until you’ve checked the restored worlds." }
            CopyField { label:"Restore to a new folder", value:format!("{base} --target \"$HOME/.atoll/control-restored\"") }
            p { "Take the key file away from the host again. For a service installation, follow “Restore” in the guide before restarting the service." }
            CopyField { label:"Start a standalone host", value:"atoll up --data-dir \"$HOME/.atoll/control-restored\"" }
        }
    }
}

#[component]
pub(super) fn Copies(client: Signal<Client>, repository: String) -> Element {
    let (mut copies, since) = use_kept(move || async move {
        let mut rows = read::<Vec<Generation>>(&client(), "backup.list", &json!({})).await?;
        rows.sort_by_key(|row| std::cmp::Reverse(row.created_at));
        Ok(rows)
    });
    let mut selected = use_signal(|| None::<String>);
    let result = copies.read();
    rsx! {
        RefreshNotice { since }
        match result.as_ref() {
            None => rsx! { Waiting {what:"Kept backups"} },
            Some(Err(error)) => rsx! {
                p {role:"alert",{failure(error)}}
                Button { label:"Try again", on_press:move |_|copies.restart() }
            },
            Some(Ok(rows)) if rows.is_empty() => rsx! { p { "The first backup hasn’t finished yet." } },
            Some(Ok(rows)) => rsx! {
                for row in rows {
                    {
                        let id = row.id.clone();
                        let show = selected.read().as_ref() == Some(&id);
                        rsx! {
                            div { key:"{id}", class:"settings-person ui-stack",
                                div { class:"ui-row settings-heading",
                                    if let Some(at) = when(row.created_at).filter(|_|row.created_at>0) { Ago { at } }
                                    else { span { "Unknown date" } }
                                    if row.unreadable.is_some() {
                                        p { role:"alert", "This backup can’t be read. Check the disk before restoring." }
                                    } else {
                                        Button {label:if show { "Hide instructions" } else { "How to restore" },
                                            on_press:move |_| selected.set((!show).then(||id.clone())) }
                                    }
                                }
                                if show && row.unreadable.is_none() {
                                    Instructions { repository:repository.clone(), generation:row.id.clone() }
                                }
                            }
                        }
                    }
                }
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn offline_restore_uses_the_selected_copy_and_quotes_the_folder() {
        let command = command("/mnt/owners' copies", "123-ab");
        assert_eq!(
            command,
            "atoll restore --repository '/mnt/owners'\\'' copies' --generation '123-ab' --recovery-key /media/offline/atoll-recovery.key"
        );
    }
}
