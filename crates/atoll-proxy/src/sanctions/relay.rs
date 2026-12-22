//! Listener side of the cross-proxy chat relay. Uses the same authenticated
//! authority link as every other session call.

use super::{Edge, Outgoing, Receipt, RelayPage, Request};

impl Edge {
    /// Post approved messages in order. An error means none was accepted.
    pub(crate) async fn relay(&self, messages: Vec<Outgoing>) -> Option<Receipt> {
        self.shared
            .remote
            .request(Request::ChatRelay { messages })
            .await
            .ok()
    }

    /// Acknowledge `after` and wait briefly for this listener's next page.
    pub(crate) async fn relay_inbox(&self, after: Option<u64>) -> Option<RelayPage> {
        self.shared
            .remote
            .request(Request::ChatInbox {
                after,
                wait: after.is_some(),
            })
            .await
            .ok()
    }
}
