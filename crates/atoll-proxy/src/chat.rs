//! Proxy chat dispatch. One pipeline per listener owns quotas, filters and
//! evidence across backend switches. The proxy terminates secure chat: it
//! consumes every public chat packet, relays the client's acknowledgement
//! offset to the current backend, never forwards a signature and delivers
//! approved text as unsigned chat. See `docs/architecture/chat.md`.

use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::{Arc, Mutex},
};

use atoll_chat::{Audience, Enforcement, Pipeline, Preference, evidence::History};
use atoll_moderation::cases::{EvidenceStatus, Filed};
use atoll_types::{
    CaseId, NetworkId, Timestamp,
    chat::{
        AudienceRule, Channel, ChatGroupId, Configuration, DeliveryRecord, Message, Origin,
        Outcome, Rejection, Retention, Route,
    },
    moderation::CheckContext,
    players::PlayerRef,
    social::{AudienceAction, PartyId},
};
use tokio::sync::mpsc;

use crate::{Proxy, ProxyError};

/// Network-wide custom channel for every player on this listener.
pub const GLOBAL: &str = "global";
/// Staff channel. Members are the listener's configured staff.
pub const STAFF: &str = "staff";
const RECORDS: usize = 256;
const OUTBOX: usize = 64;

/// Register the global and staff channels when a configuration lacks them.
/// Custom channels use private retention, whose capture is off by default.
pub fn with_network_channels(mut config: Configuration) -> Configuration {
    let Some(public) = config.channels.iter().find(|c| c.name == "public").cloned() else {
        // The pipeline rejects configurations missing a built-in channel.
        return config;
    };
    for name in [GLOBAL, STAFF] {
        if !config.channels.iter().any(|c| c.name == name) {
            config.channels.push(Channel {
                name: name.into(),
                audience: AudienceRule::Members,
                retention: Retention::Private(None),
                filter: public.filter.clone(),
                limits: public.limits,
            });
        }
    }
    config
}

struct Member {
    name: String,
    staff: bool,
    server: Option<String>,
    reply: Option<PlayerRef>,
    preference: Preference,
    outbox: mpsc::Sender<Vec<u8>>,
}

struct State {
    pipeline: Pipeline,
    synchronized: bool,
    members: BTreeMap<PlayerRef, Member>,
    records: VecDeque<DeliveryRecord>,
}

pub(crate) struct Hub {
    network: NetworkId,
    history: History,
    state: Mutex<State>,
}

/// Inspection handle for tests and the trusted host. Records carry no text.
#[derive(Clone)]
pub struct ChatHandle(Arc<Hub>);

impl ChatHandle {
    /// Initialize a listener before binding its evidence buffers to the API.
    /// The listener reconciles this snapshot before accepting connections.
    pub fn new(network: NetworkId, config: Configuration) -> Result<Self, ProxyError> {
        let pipeline = Pipeline::new(network, with_network_channels(config))
            .map_err(|_| ProxyError::Config("invalid chat configuration"))?;
        Ok(Self(Arc::new(Hub {
            network,
            history: pipeline.history(),
            state: Mutex::new(State {
                pipeline,
                synchronized: false,
                members: BTreeMap::new(),
                records: VecDeque::new(),
            }),
        })))
    }

    /// Current policy revision, or none while dispatch is suspended.
    pub fn revision(&self) -> Option<u64> {
        let state = self.0.state.lock().ok()?;
        state.synchronized.then(|| state.pipeline.revision())
    }

    /// Newest delivery records on this listener, across all channels.
    pub fn records(&self) -> Vec<DeliveryRecord> {
        self.0
            .state
            .lock()
            .map(|s| s.records.iter().rev().cloned().collect())
            .unwrap_or_default()
    }

    /// Evidence buffers for the audited registry, see `chat.evidence.public`.
    pub fn history(&self) -> History {
        self.0.history.clone()
    }
}

impl Proxy {
    /// Dispatch all chat on this listener through one pipeline. Requires the
    /// sanctions edge, whose synchronized cache supplies final enforcement.
    pub fn with_chat(self, network: NetworkId, config: Configuration) -> Result<Self, ProxyError> {
        self.with_chat_handle(ChatHandle::new(network, config)?)
    }

    /// Bind one preconfigured listener to its network's enforcement edge.
    pub fn with_chat_handle(mut self, chat: ChatHandle) -> Result<Self, ProxyError> {
        if self
            .sanctions
            .as_ref()
            .is_none_or(|edge| edge.network() != chat.0.network)
        {
            return Err(ProxyError::Config(
                "chat dispatch requires the same network's sanctions edge",
            ));
        }
        self.chat = Some(chat.0);
        Ok(self)
    }

    /// The chat inspection handle, if dispatch is enabled.
    pub fn chat(&self) -> Option<ChatHandle> {
        self.chat.clone().map(ChatHandle)
    }

    pub(crate) async fn refresh_chat(&self, wait: bool) -> Result<(), ProxyError> {
        let Some(hub) = &self.chat else { return Ok(()) };
        let edge = self.sanctions.as_ref().ok_or(ProxyError::Cache)?;
        let revision = hub
            .state
            .lock()
            .map_err(|_| ProxyError::Cache)?
            .pipeline
            .revision();
        let next = edge.chat_config(revision, wait).await;
        let hub = hub.clone();
        tokio::task::spawn_blocking(move || {
            let mut state = hub.state.lock().map_err(|_| ProxyError::Cache)?;
            state.synchronized = false;
            hub.history
                .expire(Timestamp::now())
                .map_err(|_| ProxyError::Cache)?;
            if let Some(config) = next? {
                state
                    .pipeline
                    .install(with_network_channels(config))
                    .map_err(|_| ProxyError::Config("invalid chat configuration update"))?;
            }
            state.synchronized = true;
            Ok(())
        })
        .await
        .map_err(|_| ProxyError::Cache)?
    }

    pub(crate) async fn watch_chat(&self) {
        if self.chat.is_none() {
            return std::future::pending().await;
        }
        let mut wait = true;
        loop {
            let result = self.refresh_chat(wait).await;
            if result.is_err() {
                if wait {
                    tracing::warn!("Chat policy unavailable, dispatch suspended");
                }
                tokio::time::sleep(std::time::Duration::from_millis(250)).await;
            }
            wait = result.is_ok();
        }
    }
}

/// One connected player's membership. Leaves the audience on drop.
pub(crate) struct Seat {
    hub: Arc<Hub>,
    reference: PlayerRef,
    inbox: mpsc::Receiver<Vec<u8>>,
}

impl Drop for Seat {
    fn drop(&mut self) {
        if let Ok(mut state) = self.hub.state.lock() {
            state.members.remove(&self.reference);
        }
    }
}

/// A chat command the proxy owns.
pub(crate) enum Parsed<'a> {
    Say(Route, &'a str),
    Direct(&'a str, &'a str),
    Party(&'a str),
    Report(&'a str, &'a str),
    Usage(&'static str),
}

/// Recognize proxy chat commands. Other commands go to the backend.
pub(crate) fn parse(command: &str) -> Option<Parsed<'_>> {
    let command = command.trim_start().trim_start_matches('/');
    let (verb, rest) = command
        .split_once(char::is_whitespace)
        .unwrap_or((command, ""));
    let verb = verb.rsplit(':').next()?;
    let rest = rest.trim();
    let say = |route| {
        Some(if rest.is_empty() {
            Parsed::Usage("Add a message after the command")
        } else {
            Parsed::Say(route, rest)
        })
    };
    match verb.to_ascii_lowercase().as_str() {
        "msg" | "tell" | "w" | "dm" | "whisper" => {
            Some(match rest.split_once(char::is_whitespace) {
                Some((name, body)) if !body.trim().is_empty() => Parsed::Direct(name, body.trim()),
                _ => Parsed::Usage("Use /msg <player> <message>"),
            })
        }
        "reply" | "r" => say(Route::Reply),
        "g" | "global" => say(Route::Custom(GLOBAL.into())),
        "sc" | "staffchat" => say(Route::Custom(STAFF.into())),
        "pc" | "partychat" => Some(if rest.is_empty() {
            Parsed::Usage("Add a message after the command")
        } else {
            Parsed::Party(rest)
        }),
        "party" => {
            let (action, text) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
            action.eq_ignore_ascii_case("chat").then(|| {
                if text.trim().is_empty() {
                    Parsed::Usage("Use /party chat <message>")
                } else {
                    Parsed::Party(text.trim())
                }
            })
        }
        "report" => Some(match rest.split_once(' ') {
            Some((name, reason)) if !reason.trim().is_empty() => {
                Parsed::Report(name, reason.trim())
            }
            _ => Parsed::Usage("Use /report <player> <reason>"),
        }),
        _ => None,
    }
}

/// A point-in-time social decision scoped to a single authenticated sender.
#[derive(Default, serde::Serialize, serde::Deserialize)]
pub(crate) struct Access {
    pub party: Option<PartyId>,
    pub allowed: BTreeSet<PlayerRef>,
}

struct View<'a> {
    members: &'a BTreeMap<PlayerRef, Member>,
    server: Option<&'a str>,
    access: &'a Access,
    candidates: Vec<PlayerRef>,
}

impl View<'_> {
    fn eligible(&self, player: PlayerRef, route: &Route) -> bool {
        let Some(member) = self.members.get(&player) else {
            return false;
        };
        match route {
            Route::Public => member.server.is_some() && member.server.as_deref() == self.server,
            Route::Direct(_) => true,
            Route::Party(group) => self
                .access
                .party
                .is_some_and(|id| id.into_ulid() == group.into_ulid()),
            Route::Custom(name) if name == GLOBAL => true,
            Route::Custom(name) if name == STAFF => member.staff,
            _ => false,
        }
    }
}

impl Audience for View<'_> {
    fn candidates(&self, _: &Route) -> &[PlayerRef] {
        &self.candidates
    }
    fn reply_target(&self, sender: PlayerRef) -> Option<PlayerRef> {
        self.members.get(&sender)?.reply
    }
    fn member(&self, player: PlayerRef, route: &Route) -> bool {
        self.eligible(player, route)
    }
    // The authority combines blocks, speaking mutes and both visibility
    // directions. No individual relationship is disclosed to the listener.
    fn muted(&self, player: PlayerRef, _: &Route) -> bool {
        !self.access.allowed.contains(&player)
    }
    fn blocked(&self, player: PlayerRef, other: PlayerRef) -> bool {
        !self.visible(player, other)
    }
    fn visible(&self, player: PlayerRef, other: PlayerRef) -> bool {
        self.access.allowed.contains(&player) && self.access.allowed.contains(&other)
    }
    fn preference(&self, player: PlayerRef, _: &Route) -> Preference {
        self.members
            .get(&player)
            .map_or(Preference::Hide, |member| member.preference)
    }
}

fn label(route: &Route) -> &'static str {
    match route {
        Route::Public => "",
        Route::Party(_) => "[Party] ",
        Route::Custom(name) if name == STAFF => "[Staff] ",
        Route::Custom(_) => "[Global] ",
        Route::Direct(_) | Route::Reply | Route::Clan(_) => "[Private] ",
    }
}

/// Sender feedback. It never names a recipient or a hidden cause.
fn feedback(record: &DeliveryRecord) -> Option<String> {
    record.outcomes.iter().find_map(|outcome| match outcome {
        Outcome::Held => Some("Your message is waiting for review.".into()),
        Outcome::Rejected(Rejection::Filtered(reason)) => Some(reason.clone()),
        Outcome::Rejected(Rejection::Limited(_)) => {
            Some("You are sending messages too quickly.".into())
        }
        Outcome::Rejected(Rejection::Restricted) => Some("Chat is unavailable.".into()),
        Outcome::Rejected(_) => Some("Message not delivered.".into()),
        _ => None,
    })
}

impl Hub {
    pub(crate) fn join(
        self: &Arc<Self>,
        reference: PlayerRef,
        name: &str,
        staff: bool,
    ) -> Option<Seat> {
        let (outbox, inbox) = mpsc::channel(OUTBOX);
        let mut state = self.state.lock().ok()?;
        if state.members.contains_key(&reference) {
            return None;
        }
        state.members.insert(
            reference,
            Member {
                name: name.into(),
                staff,
                server: None,
                reply: None,
                preference: Preference::Hide,
                outbox,
            },
        );
        Some(Seat {
            hub: self.clone(),
            reference,
            inbox,
        })
    }

    fn find(&self, name: &str) -> Option<PlayerRef> {
        let state = self.state.lock().ok()?;
        state
            .members
            .iter()
            .find(|(_, m)| m.name.eq_ignore_ascii_case(name))
            .map(|(r, _)| *r)
    }

    /// Final dispatch for one message. Returns sender feedback, if any.
    fn dispatch(
        &self,
        sender: PlayerRef,
        route: Route,
        body: &str,
        context: &CheckContext,
        enforcement: Enforcement<'_>,
        access: &Access,
    ) -> Option<String> {
        let mut guard = self.state.lock().ok()?;
        let State {
            pipeline,
            synchronized,
            members,
            records,
        } = &mut *guard;
        if !*synchronized {
            return Some("Chat is unavailable.".into());
        }
        let author = members.get(&sender)?;
        let (name, server) = (author.name.clone(), author.server.clone());
        let mut view = View {
            members,
            server: server.as_deref(),
            access,
            candidates: vec![],
        };
        view.candidates = members
            .keys()
            .copied()
            .filter(|player| view.eligible(*player, &route))
            .collect();
        let message = Message {
            sender,
            route: route.clone(),
            raw: body.into(),
            // The listener never verifies or forwards a signature.
            origin: Origin::Unsigned,
            client_timestamp: None,
        };
        let prefix = label(&route);
        let dispatch = pipeline.dispatch(
            &message,
            context,
            enforcement,
            &view,
            Timestamp::now(),
            |delivery| {
                let text = format!("{prefix}<{name}> {}", delivery.display.text);
                members.get(&delivery.recipient).is_some_and(|member| {
                    atoll_wire::chat::deliver(&text)
                        .is_ok_and(|packet| member.outbox.try_send(packet).is_ok())
                })
            },
        );
        if let Route::Direct(target) = route
            && dispatch.record.delivered > 0
        {
            if let Some(member) = members.get_mut(&sender) {
                member.reply = Some(target);
            }
            if let Some(member) = members.get_mut(&target) {
                member.reply = Some(sender);
            }
        }
        if records.len() == RECORDS {
            records.pop_front();
        }
        records.push_back(dispatch.record.clone());
        feedback(&dispatch.record)
    }
}

impl Seat {
    pub(crate) async fn recv(seat: &mut Option<Self>) -> Option<Vec<u8>> {
        match seat {
            Some(seat) => seat.inbox.recv().await,
            None => std::future::pending().await,
        }
    }

    pub(crate) fn settings(&self, settings: Option<(bool, bool)>) {
        if let Ok(mut state) = self.hub.state.lock()
            && let Some(member) = state.members.get_mut(&self.reference)
        {
            member.preference = match settings {
                Some((true, false)) => Preference::Receive,
                Some((true, true)) => Preference::Mask,
                _ => Preference::Hide,
            };
        }
    }

    pub(crate) fn direct(&self, name: &str) -> Route {
        // An unresolved name and a self-address both fail the same gate.
        Route::Direct(self.hub.find(name).unwrap_or(self.reference))
    }

    /// Record the confirmed backend for the server channel.
    pub(crate) fn located(&self, server: Option<&str>) {
        if let Ok(mut state) = self.hub.state.lock()
            && let Some(member) = state.members.get_mut(&self.reference)
        {
            member.server = server.map(str::to_owned);
        }
    }

    /// Dispatch one message under the gate's synchronized edge cache.
    pub(crate) async fn say(
        &self,
        gate: &crate::sanctions::Gate,
        route: Route,
        body: &str,
    ) -> Option<String> {
        let (mut route, action, candidates) = {
            let Ok(state) = self.hub.state.lock() else {
                return Some("Chat is unavailable.".into());
            };
            let author = state.members.get(&self.reference)?;
            let route = match route {
                Route::Reply => author.reply.map_or(Route::Reply, Route::Direct),
                route => route,
            };
            let (action, candidates) = match &route {
                Route::Direct(target) => (AudienceAction::DirectMessage, BTreeSet::from([*target])),
                Route::Reply => (AudienceAction::DirectMessage, BTreeSet::new()),
                Route::Party(_) => (
                    AudienceAction::PartyMessage,
                    state.members.keys().copied().collect(),
                ),
                _ => (
                    AudienceAction::Lookup,
                    state
                        .members
                        .iter()
                        .filter_map(|(id, member)| match &route {
                            Route::Public if member.server != author.server => None,
                            Route::Custom(name) if name == STAFF && !member.staff => None,
                            _ => Some(*id),
                        })
                        .collect(),
                ),
            };
            (route, action, candidates)
        };
        let access = if matches!(route, Route::Direct(target) if target == self.reference) {
            Access::default()
        } else {
            gate.chat_audience(action, candidates)
                .await
                .unwrap_or_default()
        };
        if let Some(party) = access.party {
            route = Route::Party(ChatGroupId::from_ulid(party.into_ulid()));
        }
        gate.with_enforcement(|context, enforcement| {
            self.hub
                .dispatch(self.reference, route, body, context, enforcement, &access)
        })
        .await
        .unwrap_or_else(|| Some("Chat is unavailable.".into()))
    }

    /// File an in-game report with any preserved public context.
    pub(crate) async fn report(
        &self,
        gate: &crate::sanctions::Gate,
        name: &str,
        reason: &str,
    ) -> String {
        const NOT_FOUND: &str = "Player not found on this server network.";
        let Some(subject) = self.hub.find(name).filter(|s| *s != self.reference) else {
            return NOT_FOUND.into();
        };
        let statement = CaseId::generate();
        let Ok(evidence) = self.hub.history.freeze_recent_public(
            self.hub.network,
            self.reference,
            subject,
            statement,
            Timestamp::now(),
        ) else {
            return "Report not accepted. Try again later.".into();
        };
        // A delivered message remains reportable after a block. Without a
        // prior delivery, a guessed name must not reveal a hidden session.
        if evidence.is_empty()
            && !gate
                .chat_audience(AudienceAction::Lookup, BTreeSet::from([subject]))
                .await
                .is_some_and(|access| access.allowed.contains(&subject))
        {
            return NOT_FOUND.into();
        }
        match gate.report(subject, reason, statement, evidence).await {
            Some(Filed {
                case_id, evidence, ..
            }) => match evidence {
                EvidenceStatus::Preserved => format!("Report received. Case {case_id}."),
                EvidenceStatus::Unavailable => format!(
                    "Report received. Case {case_id}. No recent messages were available as evidence."
                ),
            },
            None => "Report not accepted. Try again later.".into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn network_channels_compile_into_a_pipeline() {
        let config = with_network_channels(Configuration::default());
        assert!(Pipeline::new(NetworkId::generate(), config).is_ok());
    }

    #[test]
    fn proxy_commands_select_channels_and_reports() {
        assert!(
            matches!(parse("g hello"), Some(Parsed::Say(Route::Custom(c), "hello")) if c == GLOBAL)
        );
        assert!(
            matches!(parse("SC hi there"), Some(Parsed::Say(Route::Custom(c), "hi there")) if c == STAFF)
        );
        assert!(matches!(parse("pc hey"), Some(Parsed::Party("hey"))));
        assert!(matches!(
            parse("party chat hey"),
            Some(Parsed::Party("hey"))
        ));
        assert!(parse("party list").is_none());
        assert!(matches!(
            parse("report Name spam bot"),
            Some(Parsed::Report("Name", "spam bot"))
        ));
        assert!(matches!(parse("report Name"), Some(Parsed::Usage(_))));
        assert!(matches!(parse("g"), Some(Parsed::Usage(_))));
        assert!(matches!(
            parse("minecraft:msg Name hi"),
            Some(Parsed::Direct("Name", "hi"))
        ));
        assert!(matches!(
            parse("r hello"),
            Some(Parsed::Say(Route::Reply, "hello"))
        ));
    }
}
