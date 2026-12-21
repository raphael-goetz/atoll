//! Hooks between one connection and the listener's chat dispatch.

use atoll_types::chat::{ChatGroupId, Route};
use atoll_wire::{limbo, serverbound, switch::ClientPacket};

use super::Play;
use crate::{
    Profile, ProxyError,
    chat::{Parsed, parse},
    control::Registration,
};

impl Play<'_> {
    pub(super) fn join_chat(&mut self, registration: &Registration, profile: &Profile) {
        let Some(hub) = &self.proxy.chat else {
            return;
        };
        let Some(reference) = registration
            .identity
            .as_ref()
            .and_then(|identity| identity.member().ok())
            .and_then(|member| member.reference)
        else {
            return;
        };
        let staff = self.proxy.config.switch_staff.contains(&profile.id);
        self.chat = hub.join(reference, &profile.name, staff);
        self.client.owned_chat = self.chat.is_some();
    }

    pub(super) fn located(&self) {
        if let Some(seat) = &self.chat {
            seat.located(
                self.target
                    .server
                    .as_ref()
                    .map(|s| s.assignment.backend.replica.as_str()),
            );
        }
    }

    /// Consume chat the listener owns. True means the backend never sees it.
    pub(super) async fn chat_input(
        &mut self,
        kind: ClientPacket<'_>,
        packet: &[u8],
    ) -> Result<bool, ProxyError> {
        let Some(seat) = &self.chat else {
            return Ok(false);
        };
        let gate = &self.target.gate;
        let reply = match kind {
            ClientPacket::Chat => {
                let chat = atoll_wire::chat::incoming(packet)?;
                // The signature is dropped. Relay only the acknowledgement so
                // the backend's last-seen window stays in step with the client.
                if chat.offset > 0
                    && let Some(server) = &mut self.target.server
                {
                    server.send(serverbound::chat_ack(chat.offset)?).await?;
                }
                seat.say(gate, Route::Public, chat.body).await
            }
            ClientPacket::Command(command) | ClientPacket::ChatCommand(command) => {
                match parse(command) {
                    None => return Ok(false),
                    Some(Parsed::Usage(text)) => Some(text.into()),
                    Some(Parsed::Say(route, text)) => seat.say(gate, route, text).await,
                    // The authority supplies the actual party.
                    Some(Parsed::Party(text)) => {
                        let placeholder = Route::Party(ChatGroupId::generate());
                        seat.say(gate, placeholder, text).await
                    }
                    Some(Parsed::Report(name, reason)) => {
                        Some(seat.report(gate, name, reason).await)
                    }
                }
            }
            _ => return Ok(false),
        };
        if let Some(text) = reply {
            self.client.link.send(limbo::status(&text)?).await?;
        }
        Ok(true)
    }
}
