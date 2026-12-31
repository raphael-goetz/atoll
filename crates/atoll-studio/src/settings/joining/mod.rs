//! How people find and enter the network. Each section has a file of its own
//! and draws nothing if the account may not read it.
mod access;
mod bedrock;
mod friends;
mod listing;

use atoll_types::{NetworkId, OperationDescriptor};
use dioxus::prelude::*;

pub(crate) use access::door;
pub(super) use access::{apply, words};
pub(super) use friends::state;
pub(crate) use listing::{example as listing_example, target as listing_target};

use crate::workspace::Session;

/// Keep work that outlives the page in the workspace of the network.
pub(crate) fn provide() {
    listing::provide();
}

/// Whether the page has at least one section for this account.
pub(crate) fn available(network: Option<NetworkId>, catalog: &[OperationDescriptor]) -> bool {
    network.is_some()
        && (access::available(catalog)
            || bedrock::available(catalog)
            || friends::available(catalog)
            || listing::available(catalog))
}

#[component]
pub(super) fn Joining() -> Element {
    let session = use_context::<Session>();
    let catalog = session.catalog.read();
    rsx! {
        if access::available(&catalog) { access::WhoCanJoin {} }
        if bedrock::available(&catalog) { bedrock::Bedrock {} }
        if friends::available(&catalog) { friends::LetFriendsJoin {} }
        if listing::available(&catalog) { listing::Listing {} }
    }
}
