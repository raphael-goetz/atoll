//! Staff-verified requests appear at the end of one player's panel. An
//! accepted job is still pending until the worker publishes its receipt.
use atoll_types::{ApiError, players::PlayerRef};
use atoll_ui::{Button, ButtonVariant, Choice, Select, page::Details};
use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Change, Workspace, offers, problem};
use crate::{
    instances::{Proposal, read},
    live,
};

#[component]
pub(crate) fn Privacy(
    reference: PlayerRef,
    name: String,
    mut job: Signal<Option<Value>>,
) -> Element {
    let workspace = use_context::<Workspace>();
    let can = |op| offers(&workspace.catalog.read(), op);
    let mut reason = use_signal(String::new);
    let mut change = use_signal(|| None::<Proposal>);
    use_effect(move || {
        let current = workspace.catalog.read();
        if change
            .peek()
            .as_ref()
            .is_some_and(|p| !offers(&current, p.operation))
        {
            change.set(None);
        }
    });
    if !can("privacy.export") && !can("privacy.erase") {
        return rsx! {};
    }
    let mut prepare = move |erase| {
        let mut scope = workspace.scope();
        scope.target.clone_from(&name);
        change.set(Some(Proposal {
            title: if erase {
                "Erase personal data"
            } else {
                "Export personal data"
            }
            .into(),
            operation: if erase {
                "privacy.erase"
            } else {
                "privacy.export"
            },
            input: json!({"reference":reference, "reason":reason()}),
            scope,
            destructive: erase,
        }));
    };
    rsx! {
        Details { label: "Personal data",
            div { class: "ui-stack",
                p { "Verify the request and the account before continuing." }
                Select { id: "player-privacy-reason", label: "Reason", value: reason(), options: vec![
                    Choice::new("", "Choose a reason"),
                    Choice::new("subject_request", "Verified request from the player"),
                    Choice::new("legal_obligation", "Legal obligation"),
                ], on_select: move |value| reason.set(value) }
                div { class: "ui-row",
                    if can("privacy.export") {
                        Button { label: "Export", disabled: reason().is_empty() || change.read().is_some() || job.read().is_some(),
                            variant: ButtonVariant::Secondary, on_press: { let mut prepare = prepare.clone(); move |_| prepare(false) } }
                    }
                    if can("privacy.erase") {
                        Button { label: "Erase", disabled: reason().is_empty() || change.read().is_some() || job.read().is_some(),
                            variant: ButtonVariant::Destructive, on_press: move |_| prepare(true) }
                    } else {
                        p { "Only an Owner can erase personal data in Studio." }
                    }
                }
                if let Some(receipt) = job() {
                    Progress { receipt, on_finish: move |_| { job.set(None); reason.set(String::new()); } }
                }
                if let Some(proposal) = change().filter(|proposal| can(proposal.operation)) {
                    Change { explanation: if proposal.destructive {
                        "Atoll will end sessions and erase eligible data. Retained evidence can remain. Erasure cannot be undone."
                    } else { "Atoll will prepare a private archive. Only you can download it before it expires." },
                        proposal, on_applied: move |receipt| job.set(Some(receipt)), on_close: move |_| change.set(None) }
                }
            }
        }
    }
}

#[derive(Clone, Deserialize)]
struct Job {
    state: String,
    operation: String,
    progress: u8,
}

#[derive(Deserialize)]
struct Archive {
    archive_base64: String,
}

// The archive should never remain in a page link or a signal after a
// download. The server checks authorization and expiry for every request.
fn download(archive: Archive) -> bool {
    #[cfg(target_arch = "wasm32")]
    {
        let Some(document) = web_sys::window().and_then(|w| w.document()) else {
            return false;
        };
        let Ok(link) = document.create_element("a") else {
            return false;
        };
        let href = format!("data:application/zip;base64,{}", archive.archive_base64);
        let Ok(click) = web_sys::MouseEvent::new("click") else {
            return false;
        };
        link.set_attribute("download", "player-data.zip").is_ok()
            && link.set_attribute("href", &href).is_ok()
            && link.dispatch_event(&click).unwrap_or(false)
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        drop(archive.archive_base64);
        false
    }
}

#[component]
fn Progress(receipt: Value, on_finish: EventHandler<()>) -> Element {
    let workspace = use_context::<Workspace>();
    let client = workspace.client;
    let mut status = use_signal(|| None::<Result<Job, ApiError>>);
    let mut downloaded = use_signal(|| None::<bool>);
    let mut loading = use_signal(|| false);
    let request = receipt.clone();
    let mut check = use_future(move || {
        let request = request.clone();
        async move {
            loop {
                live::wait_until_visible().await;
                let found = read::<Job>(&client(), "job.get", &request).await;
                let active =
                    matches!(&found, Ok(job) if matches!(job.state.as_str(), "queued" | "running"));
                status.set(Some(found));
                if !active {
                    break;
                }
                live::wait(2000).await;
            }
        }
    });
    rsx! {
        match status() {
            None => rsx! { p { role: "status", "Checking progress…" } },
            Some(Err(error)) => rsx! {
                p { role: "alert", "{problem(&error)}" }
                Button { label: "Check progress", on_press: move |_| check.restart() }
            },
            Some(Ok(job)) if matches!(job.state.as_str(), "queued" | "running") => rsx! {
                p { role: "status", "Working · {job.progress}%" }
            },
            Some(Ok(job)) => rsx! {
                if job.state != "committed" {
                    p { role: "alert", "This request did not finish. Check its details before starting another." }
                } else if job.operation == "privacy.export" {
                    if downloaded() == Some(false) {
                        p { role: "alert", "Couldn’t open the archive. Access may have expired." }
                    } else if downloaded() == Some(true) {
                        p { role: "status", "Download requested. Check your browser’s downloads." }
                    }
                    Button { label: "Download archive", pending: loading().then(|| "Loading".into()),
                        on_press: move |_| {
                            if *loading.peek() { return; }
                            let receipt = receipt.clone();
                            loading.set(true);
                            spawn(async move {
                                let result = read::<Archive>(&client(), "privacy.download", &receipt).await;
                                downloaded.set(Some(result.is_ok_and(download)));
                                loading.set(false);
                            });
                        } }
                } else { p { role: "status", "Erasure finished." } }
                Button { label: "Done", variant: ButtonVariant::Ghost, on_press: on_finish }
            },
        }
    }
}
