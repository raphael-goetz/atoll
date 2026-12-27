//! Installation facts are loaded on demand in Settings.

use atoll_types::{ErrorCode, OperationDescriptor};
use atoll_ui::{
    Reading, StatTile, format_number,
    page::{Trouble, Waiting},
};
use dioxus::prelude::*;
use serde::Deserialize;

use crate::{console, instances::read, workspace::Session};

#[derive(Clone, Deserialize, PartialEq)]
struct Info {
    version: String,
    build: String,
    uptime_seconds: u64,
    operation_count: usize,
}

#[component]
pub(crate) fn AboutInstallation() -> Element {
    let Session {
        catalog,
        client,
        expired,
        ..
    } = use_context::<Session>();
    let allowed = use_memo(move || crate::insights::offers(&catalog.read(), "system.info"));
    let mut information = use_resource(move || async move {
        if !allowed() {
            return None;
        }
        let result = read::<Info>(&client(), "system.info", &serde_json::json!({})).await;
        if matches!(&result, Err(error) if error.code == ErrorCode::Unauthorized) {
            expired.call(());
        }
        Some(result)
    });
    let view = information.read();
    rsx! {
        section { class: "ui-stack",
            h2 { "About this installation" }
            match view.as_ref() {
                None => rsx! { Waiting { what: "installation details" } },
                Some(None) => rsx! { p { "You don’t have access to installation details." } },
                Some(Some(Ok(info))) => rsx! {
                    InstallationMetrics { info: info.clone(), operations: listing(&catalog.read()) }
                },
                Some(Some(Err(error))) => rsx! {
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
#[allow(
    dead_code,
    reason = "The Settings worktree mounts AboutInstallation at integration"
)]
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

#[component]
fn InstallationMetrics(info: Info, operations: Option<String>) -> Element {
    let operations = operations.as_deref().unwrap_or("Visible in this scope");
    rsx! {
        div { class: "studio-metrics",
            StatTile { label: "Control uptime", reading: reading(duration(info.uptime_seconds), "Since the current process started") }
            StatTile { label: "Authorized operations", reading: reading(format_number(info.operation_count), operations) }
            StatTile { label: "Atoll version", reading: reading(info.version, &info.build) }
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
        };
        let html =
            dioxus::ssr::render_element(rsx! { InstallationMetrics { info, operations: note } });
        let tile = html.split_once(">Authorized operations<").unwrap().1;
        assert!(tile.contains(">3<") && tile.contains("2 in the console, plus sign-out"));
    }
}
