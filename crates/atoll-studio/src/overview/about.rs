//! Installation facts are loaded on demand in Settings.

use atoll_types::{OperationDescriptor, Timestamp};
use atoll_ui::{
    Reading, format_number,
    page::{Ago, Details, Trouble, Waiting},
};
use dioxus::prelude::*;
use serde::Deserialize;

use crate::{
    console,
    instances::read,
    integrations::settings::{
        host::DataFolder,
        kept::{RefreshNotice, use_kept},
    },
    workspace::Session,
};

#[derive(Clone, Deserialize, PartialEq)]
struct Info {
    version: String,
    build: String,
    uptime_seconds: u64,
    operation_count: usize,
    #[serde(default)]
    data_folder: Option<DataFolder>,
}

#[component]
pub(crate) fn AboutInstallation() -> Element {
    let Session {
        catalog, client, ..
    } = use_context::<Session>();
    // The parent gates this component on system.info. Replacing the list
    // of operations must not restart the information request.
    let (mut information, since) = use_kept(move || async move {
        read::<Info>(&client(), "system.info", &serde_json::json!({})).await
    });
    let view = information.read();
    rsx! {
        section { class: "ui-stack settings-block", aria_label:"Installation details",
            RefreshNotice { since }
            match view.as_ref() {
                None => rsx! { Waiting { what: "installation details" } },
                Some(Ok(info)) => rsx! {
                    InstallationMetrics { info: info.clone(), operations: listing(&catalog.read()) }
                },
                Some(Err(error)) => rsx! {
                    Trouble { title: "Can’t read installation details",
                        body: crate::words::error(error.code), on_retry: move |_| information.restart() }
                },
            }
        }
    }
}

pub(crate) fn duration(seconds: u64) -> String {
    if seconds >= 86_400 {
        format!(
            "{}d {}h",
            format_number(seconds / 86_400),
            seconds / 3600 % 24
        )
    } else if seconds >= 3600 {
        format!("{}h {}m", seconds / 3600, seconds / 60 % 60)
    } else if seconds >= 60 {
        format!("{}m {}s", seconds / 60, seconds % 60)
    } else {
        format!("{seconds}s")
    }
}

// The console omits operations that have their own controls. Count the same
// catalog so both views agree, and name what the authorized total adds.
fn listing(catalog: &[OperationDescriptor]) -> Option<String> {
    if catalog.is_empty() {
        return None;
    }
    let listed = catalog.iter().filter(|op| console::available(op)).count();
    let mut separate: Vec<_> = catalog
        .iter()
        .filter_map(|op| console::unlisted(&op.name))
        .collect();
    separate.sort_unstable();
    separate.dedup();
    let listed = format!("{} in the console", format_number(listed));
    Some(match separate.as_slice() {
        [] => listed,
        [one] => format!("{listed}, plus {one}"),
        [rest @ .., last] => format!("{listed}, plus {} and {last}", rest.join(", ")),
    })
}

pub(crate) fn reading(value: String, comparison: &str) -> Reading {
    Reading::Available {
        value,
        unit: String::new(),
        comparison: comparison.into(),
        samples: vec![],
    }
}

/// A build that was never released has no version anybody can compare.
fn version(value: &str) -> &str {
    if value == "0.0.0" {
        "Development build"
    } else {
        value
    }
}

#[component]
fn InstallationMetrics(info: Info, operations: Option<String>) -> Element {
    let operations = operations.as_deref().unwrap_or("Visible in this scope");
    let started = use_hook(|| {
        Timestamp::now().checked_sub(std::time::Duration::from_secs(info.uptime_seconds))
    });
    rsx! {
        dl { class:"settings-facts",
            dt { "Version" } dd { {version(&info.version)} }
            if let Some(at) = started {
                dt { "Running since" } dd { Ago { at:at.to_string() } }
            }
            dt { "Updates" }
            dd { "Make a backup first. The steps are in the guide “Upgrades”." }
            dt { "Data folder" }
            dd {
                if let Some(folder) = &info.data_folder {
                    code { "{folder.path}" }
                } else {
                    code { "~/.atoll/control" } " unless the startup command sets " code { "--data-dir" } "."
                }
            }
        }
        Details {label:"Technical details",
            p { "Build " code { "{info.build}" } }
            p { "Control uptime at last check " {duration(info.uptime_seconds)} }
            p { "Authorized operations " {format_number(info.operation_count)} " · {operations}" }
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    fn op(name: &str) -> OperationDescriptor {
        OperationDescriptor {
            name: name.into(),
            version: 1,
            risk: atoll_types::Risk::Read,
            summary: String::new(),
            description: String::new(),
            capability: name.into(),
            idempotent: true,
            supports_plan: false,
            input_schema: serde_json::json!({}),
            output_schema: serde_json::json!({}),
        }
    }

    // The console catalog and this total come from the same authorized list.
    // Sign-out has its own control, so the two counts differ by its entry.
    #[test]
    fn operation_total_names_what_the_console_does_not_list() {
        let scoped = [op("system.info"), op("group.list"), op("auth.logout")];
        let note = listing(&scoped);
        assert_eq!(note.as_deref(), Some("2 in the console, plus sign-out"));
        let installation = [op("system.info"), op("account.create"), op("auth.logout")];
        assert_eq!(
            listing(&installation).as_deref(),
            Some("1 in the console, plus account creation and sign-out")
        );
        assert_eq!(listing(&scoped[..2]).as_deref(), Some("2 in the console"));
        assert_eq!(listing(&[]), None);
        let info = Info {
            version: "1.2.3".into(),
            build: "test".into(),
            uptime_seconds: 1,
            operation_count: 3,
            data_folder: None,
        };
        let html =
            dioxus::ssr::render_element(rsx! { InstallationMetrics { info, operations: note } });
        for label in [
            "Version",
            "Running since",
            "Updates",
            "Data folder",
            "1.2.3",
        ] {
            assert!(html.contains(label));
        }
        assert!(!html.contains("Authorized operations") && !html.contains("<details"));
        assert_eq!(version("0.0.0"), "Development build");
    }
}
