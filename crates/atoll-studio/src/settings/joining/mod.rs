//! How people get into this network. Each section has a file of its own.
mod access;

use dioxus::prelude::*;

pub(crate) use access::door;
pub(super) use access::words;

#[component]
pub(super) fn Joining() -> Element {
    rsx! { access::WhoCanJoin {} }
}
