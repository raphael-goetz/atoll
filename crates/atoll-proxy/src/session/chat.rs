//! Hooks between one connection and the listener's chat dispatch.

use atoll_types::chat::{ChatGroupId, Route};
use atoll_wire::{WireError, chat::Incoming, limbo, switch::ClientPacket};

use super::Play;
use crate::{
    Profile, ProxyError,
    chat::{Parsed, parse},
    control::Registration,
};

impl Play<'_> {
    pub(super) fn join_chat(
        &mut self,
        registration: &Registration,
        profile: &Profile,
    ) -> Result<(), ProxyError> {
        let Some(hub) = &self.proxy.chat else {
            return Ok(());
        };
        let reference = registration
            .identity
            .as_ref()
            .and_then(|identity| identity.member().ok())
            .and_then(|member| member.reference)
            .ok_or(ProxyError::Denied)?;
        let staff = self.proxy.config.switch_staff.contains(&profile.id);
        self.chat = Some(
            hub.join(reference, &profile.name, staff)
                .ok_or(ProxyError::Cache)?,
        );
        self.client.owned_chat = true;
        Ok(())
    }

    pub(super) fn located(&self) {
        if let Some(seat) = &self.chat {
            seat.settings(self.client.state.chat_settings());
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
        input: Option<Incoming<'_>>,
    ) -> Result<bool, ProxyError> {
        let Some(seat) = &self.chat else {
            return Ok(false);
        };
        let gate = &self.target.gate;
        let reply = match kind {
            ClientPacket::Chat => {
                let chat = input.ok_or(WireError::Invalid("missing chat input"))?;
                seat.say(gate, Route::Public, chat.body).await
            }
            ClientPacket::Command(command) | ClientPacket::ChatCommand(command) => {
                let parsed = parse(command);
                if matches!(parsed, Some(Parsed::Report(..) | Parsed::Usage(_)))
                    && let Some(reason) = gate.blocked(kind, self.client.state.locale()).await?
                {
                    self.client.link.send(limbo::status(&reason)?).await?;
                    return Ok(true);
                }
                match parsed {
                    None => return Ok(false),
                    Some(Parsed::Usage(text)) => Some(text.into()),
                    Some(Parsed::Say(route, text)) => seat.say(gate, route, text).await,
                    Some(Parsed::Emote(text)) => seat.emote(gate, text).await,
                    Some(Parsed::Direct(name, text)) => {
                        seat.say(gate, seat.direct(gate, name).await, text).await
                    }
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
