//! Who gets into the network and how. Each section is a file of its own.
mod friends;

use atoll_types::OperationDescriptor;
use dioxus::prelude::*;

pub(super) use friends::state;

/// At least one section has something to show.
pub(crate) fn available(catalog: &[OperationDescriptor]) -> bool {
    friends::available(catalog)
}

#[component]
pub(super) fn Joining() -> Element {
    rsx! { friends::LetFriendsJoin {} }
}
