#[allow(clippy::wildcard_imports)]
use super::*;
use std::collections::VecDeque;

// Several dialogs can be in flight while the client reports a busy screen.
// Keep only recent requests and consume each answer (including cancel) once.
#[derive(Default)]
pub(in crate::net::bedrock) struct PendingForms(std::sync::Mutex<VecDeque<u32>>);

impl PendingForms {
    fn record(&self, id: u32) {
        let mut pending = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        pending.retain(|&old| old != id);
        if pending.len() == 64 {
            pending.pop_front();
        }
        pending.push_back(id);
    }

    fn take(&self, id: u32) -> bool {
        let mut pending = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(index) = pending.iter().position(|&old| old == id) else {
            return false;
        };
        pending.remove(index);
        true
    }
}

impl BedrockClient {
    // Called on the primary writer after outgoing hooks and translation.
    pub(in crate::net::bedrock) fn record_form(
        &self,
        packet: &crate::net::bedrock::OutgoingPacket,
        id: u32,
    ) {
        if !packet.target_sub_client.is_sub_client() {
            self.pending_forms.record(id);
            return;
        }
        let subs = self
            .sub_clients
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(sub) = subs.get(&packet.target_sub_client)
            && sub.id == packet.sender_client_id
        {
            sub.pending_forms.record(id);
        }
    }

    pub fn handle_modal_form_response(
        &self,
        player: &Arc<Player>,
        server: &Arc<Server>,
        packet: pumpkin_protocol::bedrock::server::modal_form_response::SModalFormResponse<'_>,
    ) {
        if !self.pending_forms.take(packet.form_id.0) {
            self.try_kick(
                DisconnectReason::BadPacket,
                "Unexpected form response".into(),
            );
            return;
        }
        let event =
            crate::plugin::api::events::player::bedrock_form_response::BedrockFormResponseEvent::new(
                player.clone(),
                packet.form_id.0,
                packet
                    .json_response
                    .filter(|data| data != "null")
                    .map(std::borrow::Cow::into_owned),
            );
        server.plugin_manager.fire_blocking(server, event);
    }
}

#[cfg(test)]
mod tests {
    use super::PendingForms;

    #[test]
    fn a_form_reply_belongs_to_one_visit_and_can_only_be_used_once() {
        let first = PendingForms::default();
        let second = PendingForms::default();
        first.record(7);
        first.record(8);
        first.record(7);
        assert!(!second.take(7));
        assert!(!first.take(9));
        assert!(first.take(8));
        assert!(first.take(7));
        assert!(!first.take(7));
    }
}
