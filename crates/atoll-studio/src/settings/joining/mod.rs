//! Everything about how players find and enter the network. Each part of the
//! page has its own file and draws nothing if the account may not read it.
mod listing;

use atoll_types::{NetworkId, OperationDescriptor};
use dioxus::prelude::*;

/// Keep work that outlives the page in the workspace of the network.
pub(crate) fn provide() {
    listing::provide();
}

/// Whether the page has at least one part for this account.
pub(crate) fn available(network: Option<NetworkId>, catalog: &[OperationDescriptor]) -> bool {
    network.is_some() && listing::available(catalog)
}

#[component]
pub(super) fn Joining() -> Element {
    rsx! { listing::Listing {} }
}
