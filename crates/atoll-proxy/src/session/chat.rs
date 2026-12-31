//! Hooks between one connection and the listener's chat dispatch.

use atoll_types::chat::{ChatGroupId, Route};
use atoll_wire::{WireError, bedrock::world, switch::ClientPacket};

use super::Play;
use crate::{
    Profile, ProxyError,
    chat::{Line, Parsed, parse},
    control::Registration,
    transport::Peer,
};

impl Play<'_> {
    pub(super) async fn deliver_chat(&mut self, line: Line) -> Result<(), ProxyError> {
        let (prefix, sender, xuid, emote, body) = match line {
            Line::Notice(text) => return self.client.link.status(&text).await,
            Line::Player {
                prefix,
                sender,
                xuid,
                emote,
                body,
            } => (prefix, sender, xuid, emote, body),
        };
        if let Peer::Bedrock(client) = &self.client.link {
            let marker = if emote { "* " } else { "" };
            let author = format!("{prefix}{marker}{sender}");
            return client
                .send(&world::player_chat(&author, &body, xuid)?)
                .await;
        }
        let text = if emote {
            format!("{prefix}* {sender} {body}")
        } else {
            format!("{prefix}<{sender}> {body}")
        };
        self.client
            .link
            .send(atoll_wire::chat::deliver(&text)?)
            .await
    }

    pub(super) async fn command_palette(&mut self) -> Result<(), ProxyError> {
        use world::Arguments::{Choices, Empty, Optional, Party, PlayerText, Text};

        let Peer::Bedrock(client) = &self.client.link else {
            return Ok(());
        };
        let games = self.games.suggestions();
        let invitations = self.notices.invitations();
        let parts = self.proxy.switches().commands();
        let mut commands = Vec::new();
        if self.proxy.answers_players() {
            let play = if games.is_empty() {
                Optional("game")
            } else {
                Choices("game", &games, None)
            };
            commands.extend([("lobby", Empty), ("hub", Empty), ("play", play)]);
        }
        if self.waiting.is_some() {
            commands.push(("cancel", Empty));
        }
        if self.target.server.is_some() {
            commands.extend(parts.iter().map(|name| (name.as_str(), Empty)));
        }
        if self.proxy.sanctions.is_some() {
            commands.extend([
                (
                    "friend",
                    Choices(
                        "action",
                        &[
                            "list", "request", "accept", "refuse", "remove", "block", "unblock",
                            "lookup",
                        ],
                        Some("player"),
                    ),
                ),
                (
                    "party",
                    Party {
                        actions: &[
                            "list", "create", "leave", "disband", "invite", "kick", "transfer",
                            "mute", "unmute", "accept", "decline", "revoke", "chat",
                        ],
                        invitations: &invitations,
                    },
                ),
                (
                    "privacy",
                    Choices(
                        "setting",
                        &["presence", "requests", "invites", "messages", "follow"],
                        Some("visibility"),
                    ),
                ),
                ("link", Optional("message")),
                ("support", Optional("message")),
                ("appeal", Optional("message")),
            ]);
        }
        if self.chat.is_some() {
            for name in ["msg", "tell", "w", "dm", "whisper"] {
                commands.push((name, PlayerText("message")));
            }
            for name in ["reply", "r", "me", "global", "g", "partychat", "pc"] {
                commands.push((name, Text("message")));
            }
            commands.push(("report", PlayerText("reason")));
            if self.proxy.config.switch_staff.contains(&self.id) {
                commands.extend([("sc", Text("message")), ("staffchat", Text("message"))]);
            }
        }
        client.send(&world::command_list(&commands)?).await
    }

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
            hub.join(
                reference,
                &profile.name,
                staff,
                match &self.client.link {
                    Peer::Bedrock(client) => client.verified_xuid(),
                    _ => None,
                },
            )
            .ok_or(ProxyError::Cache)?,
        );
        self.client.owned_chat = true;
        Ok(())
    }

    pub(super) fn located(&self) {
        if let Some(seat) = &self.chat {
            // Bedrock applies its visibility controls locally to player text.
            seat.settings(match self.client.link {
                Peer::Bedrock(_) => Some(true),
                _ => self.client.state.full_chat(),
            });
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
        input: Option<&str>,
    ) -> Result<bool, ProxyError> {
        let Some(seat) = &self.chat else {
            return Ok(false);
        };
        let gate = &self.target.gate;
        let reply = match kind {
            ClientPacket::Chat => {
                let chat = input.ok_or(WireError::Invalid("missing chat input"))?;
                seat.say(gate, Route::Public, chat).await
            }
            ClientPacket::Command(command) | ClientPacket::ChatCommand(command) => {
                let parsed = parse(command);
                if matches!(parsed, Some(Parsed::Report(..) | Parsed::Usage(_)))
                    && let Some(reason) = gate
                        .blocked(kind, self.client.link.locale(self.client.state.locale()))
                        .await?
                {
                    self.client.link.status(&reason).await?;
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
            self.client.link.status(&text).await?;
        }
        Ok(true)
    }
}
