//! Final public-chat gate for direct Java logins. A forwarding listener
//! delegates chat to its proxy and never starts a second pipeline.

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::Duration,
};

use atoll_chat::{Audience, Enforcement, Pipeline, Preference, evidence::History};
use atoll_types::{
    NetworkId, Timestamp,
    chat::{
        Configuration, Message, Origin, Outcome, Rejection, Route, Window,
        filter::{FilterSet, Rule},
        limits::RateLimits,
    },
    moderation::{Check, CheckContext},
    players::PlayerRef,
};
use pumpkin_core::{
    entity::player::{ChatMode, Player},
    plugin::{BoxFuture, EventPriority, EventRwHandler, player::PlayerChatEvent},
    server::Server,
};
use pumpkin_util::text::TextComponent;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{EngineConfig, EngineError, RunningEngine};

/// Standalone public chat policy, loaded once per engine.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ChatConfig {
    /// Ordered filter rules. The first matching rule wins.
    pub rules: Vec<Rule>,
    /// Sender and channel quotas, flood and duplicate limits.
    pub limits: RateLimits,
    /// Age and byte limits for this engine's rolling public evidence.
    pub public_window: Window,
}

pub(crate) struct Chat {
    network: NetworkId,
    pipeline: Mutex<Pipeline>,
    history: History,
}

impl Chat {
    pub(crate) fn prepare(config: &EngineConfig) -> Result<Option<Arc<Self>>, EngineError> {
        if config.forwarding.is_some() {
            if config.chat.is_some() {
                return Err(EngineError::InvalidConfig(
                    "configure chat on the proxy when forwarding is enabled",
                ));
            }
            return Ok(None);
        }
        let chat = config.chat.clone().unwrap_or_default();
        let revision = config.revision.get();
        let mut policy = Configuration {
            revision,
            public_window: chat.public_window,
            filters: vec![FilterSet {
                name: "default".into(),
                revision,
                rules: chat.rules,
            }],
            ..Default::default()
        };
        for channel in &mut policy.channels {
            channel.limits = chat.limits;
        }
        let network = NetworkId::generate();
        let pipeline = Pipeline::new(network, policy)
            .map_err(|_| EngineError::InvalidConfig("invalid standalone chat policy"))?;
        Ok(Some(Arc::new(Self {
            network,
            history: pipeline.history(),
            pipeline: Mutex::new(pipeline),
        })))
    }

    pub(crate) fn install(self: &Arc<Self>, server: &Arc<Server>) {
        server
            .plugin_manager
            .register_blocking(self.clone(), EventPriority::Highest, None);
        let stopped = server.stop_token.clone();
        let history = self.history.clone();
        drop(server.spawn_task(async move {
            loop {
                tokio::select! {
                    () = stopped.cancelled() => break,
                    () = tokio::time::sleep(Duration::from_secs(1)) => {
                        if history.expire(Timestamp::now()).is_err() {
                            tracing::error!("Standalone chat evidence unavailable");
                            break;
                        }
                    }
                }
            }
        }));
    }

    // One opaque reference per account and engine lifetime. Reconnects retain
    // quota debt without an unbounded identifier map or UUIDs in evidence.
    fn reference(&self, id: Uuid) -> PlayerRef {
        let mut hash = blake3::Hasher::new_derive_key("atoll standalone chat player v1");
        hash.update(&self.network.into_ulid().to_bytes());
        hash.update(id.as_bytes());
        let mut bytes = [0; 16];
        hash.finalize_xof().fill(&mut bytes);
        PlayerRef::from_ulid(bytes.into())
    }

    fn dispatch(&self, server: &Server, event: &mut PlayerChatEvent) {
        // Pumpkin has validated the packet and run its spam guard. Suppress its
        // default log and broadcast even on failure. Never relay a signature.
        let cancelled = std::mem::replace(&mut event.cancelled, true);
        let Ok(mut pipeline) = self.pipeline.lock() else {
            return;
        };
        let author = &event.player;
        let sender = self.reference(author.gameprofile.id);
        let view = View::new(self, server, event);
        let mut context = CheckContext::new(
            sender,
            Check::Chat {
                channel: "public".into(),
            },
        );
        context.locale = author.config.load().locale.clone();
        let message = Message {
            sender,
            route: Route::Public,
            raw: event.message.clone(),
            origin: if cancelled {
                Origin::Cancelled
            } else {
                Origin::Unsigned
            },
            client_timestamp: None,
        };
        // Direct servers have no network sanctions authority. Proxied sessions
        // use the authenticated edge's enforcement snapshot instead.
        let dispatch = pipeline.dispatch(
            &message,
            &context,
            Enforcement::Snapshot(&[]),
            &view,
            Timestamp::now(),
            |delivery| {
                let Some(recipient) = view.players.get(&delivery.recipient) else {
                    return false;
                };
                let Some(client) = recipient.client.java() else {
                    return false;
                };
                let text = format!("<{}> {}", author.gameprofile.name, delivery.display.text);
                atoll_wire::chat::deliver(&text)
                    .is_ok_and(|bytes| client.try_enqueue_packet_data_unobserved(bytes.into()))
            },
        );
        drop(pipeline);
        if cancelled {
            return;
        }
        for outcome in dispatch.record.outcomes {
            let notice = match outcome {
                Outcome::Rejected(Rejection::Filtered(reason)) => reason,
                Outcome::Rejected(Rejection::Limited(_)) => {
                    "You are sending messages too quickly.".into()
                }
                Outcome::Rejected(_) => "Message not delivered.".into(),
                Outcome::Held => "Your message is waiting for review.".into(),
                _ => continue,
            };
            author.send_system_message(&TextComponent::text(notice));
        }
    }
}

impl EventRwHandler<PlayerChatEvent> for Chat {
    fn handle<'a>(
        &'a self,
        server: &'a Arc<Server>,
        event: &'a mut PlayerChatEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move { self.dispatch(server, event) })
    }
}

struct View {
    players: BTreeMap<PlayerRef, Arc<Player>>,
    candidates: Vec<PlayerRef>,
}

impl View {
    fn new(chat: &Chat, server: &Server, event: &PlayerChatEvent) -> Self {
        let world = server.worlds_isolated().then(|| event.player.world().uuid);
        let mut players = BTreeMap::new();
        let mut candidates = Vec::new();
        for player in server.get_all_players() {
            if player.client.closed()
                || world.is_some_and(|id| player.world().uuid != id)
                || (player.gameprofile.id == event.player.gameprofile.id
                    && !Arc::ptr_eq(&player, &event.player))
            {
                continue;
            }
            let id = chat.reference(player.gameprofile.id);
            if event.recipients.is_empty()
                || event.recipients.iter().any(|p| Arc::ptr_eq(p, &player))
            {
                candidates.push(id);
            }
            players.insert(id, player);
        }
        Self {
            players,
            candidates,
        }
    }
}

impl Audience for View {
    fn candidates(&self, _: &Route) -> &[PlayerRef] {
        &self.candidates
    }
    fn reply_target(&self, _: PlayerRef) -> Option<PlayerRef> {
        None
    }
    fn member(&self, player: PlayerRef, route: &Route) -> bool {
        matches!(route, Route::Public) && self.players.contains_key(&player)
    }
    fn muted(&self, _: PlayerRef, _: &Route) -> bool {
        false
    }
    fn blocked(&self, _: PlayerRef, _: PlayerRef) -> bool {
        false
    }
    fn visible(&self, viewer: PlayerRef, other: PlayerRef) -> bool {
        self.players
            .get(&viewer)
            .zip(self.players.get(&other))
            .is_some_and(|(viewer, other)| viewer.can_see(&other.gameprofile.id))
    }
    fn preference(&self, player: PlayerRef, _: &Route) -> Preference {
        match self.players.get(&player) {
            Some(p) if matches!(p.config.load().chat_mode, ChatMode::Enabled) => {
                if p.is_text_filtering_enabled() {
                    Preference::Mask
                } else {
                    Preference::Receive
                }
            }
            _ => Preference::Hide,
        }
    }
}

impl RunningEngine {
    /// The direct listener's network and rolling history for the trusted host.
    /// User-facing reads must use the audited registry. Forwarded servers have none.
    pub fn chat_history(&self) -> Option<(NetworkId, History)> {
        self.chat
            .as_ref()
            .map(|chat| (chat.network, chat.history.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ForwardingConfig;

    #[test]
    fn forwarding_never_uses_local_chat_and_invalid_limits_fail_closed() {
        let mut config = EngineConfig {
            forwarding: Some(ForwardingConfig {
                secret_file: "unused".into(),
                trusted_proxies: Vec::new(),
            }),
            ..Default::default()
        };
        assert!(matches!(Chat::prepare(&config), Ok(None)));
        config.chat = Some(ChatConfig::default());
        assert!(Chat::prepare(&config).is_err());
        config.forwarding = None;
        let mut invalid = ChatConfig::default();
        invalid.limits.player.burst = 0;
        config.chat = Some(invalid);
        assert!(Chat::prepare(&config).is_err());
    }
}
