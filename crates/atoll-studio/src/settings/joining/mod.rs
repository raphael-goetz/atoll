//! How people find and enter the network. Each section has a file of its own
//! and draws nothing if the account may not read it.
mod access;
mod friends;

use atoll_types::{NetworkId, OperationDescriptor};
use dioxus::prelude::*;

pub(crate) use access::door;
pub(super) use access::words;
pub(super) use friends::state;

use crate::workspace::Session;

/// Whether the page has at least one section for this account.
pub(crate) fn available(network: Option<NetworkId>, catalog: &[OperationDescriptor]) -> bool {
    network.is_some() && (access::available(catalog) || friends::available(catalog))
}

#[component]
pub(super) fn Joining() -> Element {
    let session = use_context::<Session>();
    let catalog = session.catalog.read();
    rsx! {
        if access::available(&catalog) { access::WhoCanJoin {} }
        if friends::available(&catalog) { friends::LetFriendsJoin {} }
    }
}
