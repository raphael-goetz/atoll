//! Presentational network views. Callers own authorization, snapshots, time
//! windows and operation handling. An observed player flow is not a seat count.

mod history;
mod instances;
mod layout;
mod meters;
mod topology;

#[cfg(feature = "gallery")]
mod gallery;

#[cfg(feature = "gallery")]
pub use gallery::NetworkGallery;
pub use history::*;
pub use instances::*;
pub use meters::*;
pub use topology::*;

use crate::{
    Alert, AlertTone, Button, EmptyKind, EmptyState, ReadState, Skeleton, Status, StatusPill,
    TagTone,
};
use dioxus::prelude::*;

/// Stable role order shared by the graph and instance groups.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum InstanceRole {
    /// Entry point.
    Proxy,
    /// Waiting or transfer hub.
    Lobby,
    /// Admission or match queue.
    Queue,
    /// Live game replica.
    Game,
    /// Development workspace.
    Dev,
    /// Building workspace.
    Build,
}

impl InstanceRole {
    /// Visible category and accessible name.
    pub fn label(self) -> &'static str {
        match self {
            Self::Proxy => "Proxy",
            Self::Lobby => "Lobby",
            Self::Queue => "Queue",
            Self::Game => "Game",
            Self::Dev => "Dev",
            Self::Build => "Build",
        }
    }

    /// The role chip identifies the workload independently of health.
    pub fn tone(self) -> TagTone {
        match self {
            Self::Proxy => TagTone::Pink,
            Self::Lobby => TagTone::Blue,
            Self::Queue => TagTone::Yellow,
            Self::Game => TagTone::Green,
            Self::Dev => TagTone::Red,
            Self::Build => TagTone::Amber,
        }
    }
}

fn count(value: u64) -> String {
    let mut digits = value.to_string();
    for index in (1..digits.len()).rev().skip(2).step_by(3) {
        digits.insert(index, ',');
    }
    digits
}

// Keep the two largest adjacent units. The underlying times stay in seconds.
fn duration(seconds: u64) -> String {
    let (major, suffix, minor, next) = match seconds {
        0..60 => return format!("{seconds}s"),
        60..3600 => (seconds / 60, "m", seconds % 60, "s"),
        3600..86400 => (seconds / 3600, "h", seconds / 60 % 60, "m"),
        _ => (seconds / 86400, "d", seconds / 3600 % 24, "h"),
    };
    if minor == 0 {
        format!("{}{suffix}", count(major))
    } else {
        format!("{}{suffix} {minor}{next}", count(major))
    }
}

/// Apply a shared read state to any network view. Supply the last confirmed
/// view as children for both Ready and Stale. Use a safe user-facing failure
/// message and provide a retry callback when the caller can fetch again.
#[component]
pub fn NetworkPanel(
    title: String,
    #[props(default = ReadState::Ready(()))] state: ReadState<()>,
    on_retry: Option<EventHandler<()>>,
    children: Element,
) -> Element {
    rsx! {
        section { class: "ui-stack ui-network-panel", aria_label: "{title}",
            match state {
                ReadState::Loading => rsx! {
                    span { role: "status", "Loading {title}" }
                    div { class: "ui-stack", aria_busy: "true",
                        for _ in 0..3 { Skeleton {} }
                    }
                },
                ReadState::Failed { message } => rsx! {
                    Alert { tone: AlertTone::Danger, title: "{title} unavailable", body: message,
                        actions: on_retry.map(|retry| rsx! { Button { label: "Retry", on_press: retry } })
                    }
                },
                ReadState::Empty => rsx! {
                    EmptyState { kind: EmptyKind::NoMatches, compact: true, title: "No {title}",
                        guidance: "Check the selected network and time range." }
                },
                _ => rsx! {
                    if let ReadState::Stale { last_updated, .. } = state {
                        div { class: "ui-row", role: "status",
                            StatusPill { status: Status::Stale }
                            "Last updated {last_updated}"
                        }
                    }
                    {children}
                },
            }
        }
    }
}

// Use the chart family's native disclosure and named, bounded scroll region.
// The graph supplies interactive row headers, other views supply plain values.
#[component]
fn SampleRegion(
    caption: String,
    headers: Vec<String>,
    show_data: bool,
    children: Element,
) -> Element {
    rsx! {
        details { class: "ui-chart-data", open: show_data,
            summary { "View data" span { class: "ui-sr-only", " for {caption}" } }
            div { class: "ui-data-scroll", role: "region", aria_label: "{caption} samples", tabindex: "0",
                table { class: "ui-samples",
                    caption { "{caption}" }
                    thead { tr {
                        for heading in headers { th { scope: "col", "{heading}" } }
                    } }
                    tbody { {children} }
                }
            }
        }
    }
}

#[component]
fn SampleTable(
    caption: String,
    headers: Vec<String>,
    rows: Vec<Vec<String>>,
    #[props(default)] show_data: bool,
) -> Element {
    rsx! {
        SampleRegion { caption, headers, show_data,
            for row in rows {
                tr {
                    if let Some((label, cells)) = row.split_first() {
                        th { scope: "row", "{label}" }
                        for cell in cells { td { "{cell}" } }
                    }
                }
            }
        }
    }
}

pub(crate) fn stylesheet() -> String {
    [
        CSS,
        topology::CSS,
        instances::CSS,
        history::CSS,
        meters::CSS,
    ]
    .join("\n")
}

const CSS: &str = r#"
.ui-network-pair {
    display:grid; grid-template-columns:repeat(auto-fit,minmax(min(100%,26rem),1fr));
    align-items:start; gap:var(--space-4)
}
.ui-network-panel > [aria-busy=true] { min-block-size:8rem }
.ui-network-panel > [aria-busy=true] .ui-skeleton { flex:1 }
"#;

#[cfg(all(test, not(target_arch = "wasm32")))]
fn render<F: FnOnce() -> Element + Clone + 'static>(app: F) -> String {
    let mut dom = VirtualDom::new_with_props(|root: F| root(), app);
    dom.rebuild_in_place();
    dioxus::ssr::render(&dom)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn amounts_preserve_precision_and_times_use_adjacent_units() {
        for (number, expected) in [
            (0, "0"),
            (999, "999"),
            (1000, "1,000"),
            (123456, "123,456"),
            (1_000_001, "1,000,001"),
            (u64::MAX, "18,446,744,073,709,551,615"),
        ] {
            assert_eq!(count(number), expected);
        }
        for (seconds, expected) in [
            (0, "0s"),
            (59, "59s"),
            (60, "1m"),
            (61, "1m 1s"),
            (3599, "59m 59s"),
            (3600, "1h"),
            (3720, "1h 2m"),
            (86400, "1d"),
            (90000, "1d 1h"),
        ] {
            assert_eq!(duration(seconds), expected);
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn stale_keeps_the_view_and_failed_reads_do_not_show_a_value() {
        let html = dioxus::ssr::render_element(rsx! {
            NetworkPanel { title: "Players", state: ReadState::Stale { data: (), last_updated:"08:12 UTC".into() }, "1,200 players" }
            NetworkPanel { title: "Memory", state: ReadState::Failed { message: "Check the connection.".into() }, "0 GB" }
            NetworkPanel { title: "Queues", state: ReadState::Loading, "0 queues" }
        });
        for part in [
            "Last updated 08:12 UTC",
            "1,200 players",
            "Memory unavailable",
            "role=\"alert\"",
            "aria-busy=\"true\"",
        ] {
            assert!(html.contains(part), "{part}");
        }
        assert!(!html.contains("0 GB"));
        assert!(!html.contains("0 queues"));
    }
}
