//! Shared Studio components. Mount [`UiRoot`] once around the app, or serve
//! [`stylesheet`] yourself and give the application root class `ui`.
//! Owners supply authorized data, route destinations and operation handlers.
//! Prefer stable, document-unique IDs and keep drafts keyed by [`Scope`].

#![allow(
    clippy::useless_format,
    reason = "Dioxus generates format! for interpolated RSX text and attributes"
)]

mod controls;
mod data;
mod icons;
mod overlay;
mod palette;
mod panes;
mod shell;
mod state;
mod theme;
mod toast;

pub(crate) use controls::focus as focus_id;
pub use controls::*;
pub use data::*;
pub use icons::*;
pub use overlay::*;
pub use palette::*;
pub use panes::*;
pub use shell::*;
pub use state::*;
pub use theme::*;
pub use toast::*;

use dioxus::prelude::*;

/// Current connection and last confirmed time, announced independently of telemetry.
#[component]
pub fn ConnectionStatus(connection: Connection) -> Element {
    let (status, label, time) = match connection {
        Connection::Connected => (Status::Healthy, "Connected", None),
        Connection::Reconnecting { last_updated } => {
            (Status::Stale, "Reconnecting", Some(last_updated))
        }
        Connection::Offline { last_updated } => (Status::Offline, "Offline", Some(last_updated)),
    };
    rsx! {
        span { class: "ui-row ui-connection", role: "status", aria_atomic: "true",
            StatusPill { status, label }
            if let Some(time) = time { span { class: "ui-caption", "Last updated {time}" } }
        }
    }
}

/// Generated tokens and shared component rules. No network or font service required.
pub fn stylesheet() -> String {
    [
        include_str!("../../../design/tokens.css"),
        theme::CSS,
        toast::CSS,
        overlay::CSS,
        palette::CSS,
        shell::CSS,
        shell::pagination::CSS,
        shell::progress::CSS,
        shell::switching::CSS,
        controls::CSS,
        data::CSS,
        panes::CSS,
    ]
    .join("\n")
}
