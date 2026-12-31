#[allow(clippy::wildcard_imports)]
use super::*;
use std::collections::VecDeque;

const MENU_ID: u32 = 1 << 30;

// A proxy can keep the phone connected across backend changes. Never restart
// the menu sequence at zero on each login. Independent processes start at
// independent offsets. Each client still accepts only its own pending IDs.
fn allocate_menu_id() -> u32 {
    use std::sync::{LazyLock, atomic::AtomicU32};
    static NEXT: LazyLock<AtomicU32> = LazyLock::new(|| AtomicU32::new(rand::random()));
    MENU_ID | (NEXT.fetch_add(1, Ordering::Relaxed) & (MENU_ID - 1))
}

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
    /// A separate range lets a late reply to a retired menu be ignored
    /// without forwarding it to a plugin or invalidating the connection.
    pub fn next_menu_form(&self) -> u32 {
        allocate_menu_id()
    }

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
        let id = packet.form_id.0;
        if id & MENU_ID != 0 {
            if !self.pending_forms.take(id) {
                return;
            }
            let current = player
                .current_screen_handler
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            let mut handler = current
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let sync_id = handler.sync_id();
            let answer = packet.json_response.as_deref().filter(|s| *s != "null");
            if let Some(menu) = handler.bedrock_menu()
                && menu.answer(id, answer, packet.form_cancel_reason == Some(1))
            {
                drop(handler);
                player.on_window_closed(i32::from(sync_id));
            }
            return;
        }
        if !self.pending_forms.take(id) {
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
    use super::{MENU_ID, PendingForms, allocate_menu_id};

    #[test]
    fn a_replacement_connection_does_not_restart_the_menu_sequence() {
        let old = allocate_menu_id();
        let current = allocate_menu_id();
        assert_ne!(old, current);
        assert_eq!(current & MENU_ID, MENU_ID);
        let pending = PendingForms::default();
        pending.record(current);
        assert!(!pending.take(old));
        assert!(pending.take(current));
    }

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
