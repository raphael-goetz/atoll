//! Proxy chat dispatch. One pipeline per listener owns quotas, filters and
//! evidence across backend switches. The proxy terminates secure chat: it
//! consumes every public chat packet, relays the client's acknowledgement
//! offset to the current backend, never forwards a signature and delivers
//! approved text as unsigned chat. See `docs/architecture/chat.md`.

use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::{Arc, Mutex},
    time::Duration,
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

mod relay;

/// Network-wide custom channel for every player on this listener.
pub const GLOBAL: &str = "global";
/// Staff channel. Members are the listener's configured staff.
pub const STAFF: &str = "staff";
const RECORDS: usize = 256;
const RECORD_LIFETIME: Duration = Duration::from_secs(24 * 3600);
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
    xuid: Option<u64>,
    staff: bool,
    server: Option<String>,
    reply: Option<PlayerRef>,
    preference: Preference,
    outbox: mpsc::Sender<Line>,
}

struct State {
    pipeline: Pipeline,
    synchronized: bool,
    members: BTreeMap<PlayerRef, Member>,
    records: VecDeque<DeliveryRecord>,
    notices: BTreeSet<PlayerRef>,
    relay: relay::Links,
}

fn recent(record: &DeliveryRecord, now: Timestamp) -> bool {
    record
        .at
        .checked_add(RECORD_LIFETIME)
        .is_some_and(|end| now < end)
}

impl State {
    fn forget(&mut self, erased: BTreeSet<PlayerRef>, now: Timestamp) {
        let new: BTreeSet<_> = erased.difference(&self.notices).copied().collect();
        self.pipeline.prune_limits(now, &new);
        if !new.is_empty() {
            for (sender, member) in &mut self.members {
                if new.contains(sender) || member.reply.is_some_and(|id| new.contains(&id)) {
                    member.reply = None;
                }
            }
        }
        self.records
            .retain(|r| recent(r, now) && !erased.contains(&r.sender));
        self.notices = erased;
    }
}

pub(crate) struct Hub {
    network: NetworkId,
    history: History,
    state: Mutex<State>,
    outbound: relay::Outbound,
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
        let (outbound, links) = relay::Outbound::new();
        Ok(Self(Arc::new(Hub {
            network,
            history: pipeline.history(),
            state: Mutex::new(State {
                pipeline,
                synchronized: false,
                members: BTreeMap::new(),
                records: VecDeque::new(),
                notices: BTreeSet::new(),
                relay: links,
            }),
            outbound,
        })))
    }

    /// Current policy revision, or none while dispatch is suspended.
    pub fn revision(&self) -> Option<u64> {
        let state = self.0.state.lock().ok()?;
        state.synchronized.then(|| state.pipeline.revision())
    }

    /// Newest delivery records on this listener, across all channels.
    pub fn records(&self) -> Vec<DeliveryRecord> {
        let now = Timestamp::now();
        self.0
            .state
            .lock()
            .map(|s| {
                s.records
                    .iter()
                    .rev()
                    .filter(|r| recent(r, now))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Other proxies of this network that the relay reaches, as last reported
    /// by the shared authority. Zero disables the relay.
    pub fn relay_peers(&self) -> usize {
        self.0.state.lock().map_or(0, |s| s.relay.peers())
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
        let erased = edge.chat_erasures().await;
        let hub = hub.clone();
        tokio::task::spawn_blocking(move || {
            let mut state = hub.state.lock().map_err(|_| ProxyError::Cache)?;
            state.synchronized = false;
            hub.history
                .expire(Timestamp::now())
                .map_err(|_| ProxyError::Cache)?;
            let erased = erased?;
            hub.history
                .forget(hub.network, &erased)
                .map_err(|_| ProxyError::Cache)?;
            state.forget(erased, Timestamp::now());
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
        tokio::join!(self.watch_policy(), self.watch_relay());
    }

    async fn watch_policy(&self) {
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
    inbox: mpsc::Receiver<Line>,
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
    Emote(&'a str),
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
        "me" => Some(if rest.is_empty() {
            Parsed::Usage("Add a message after the command")
        } else {
            Parsed::Emote(rest)
        }),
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
    // A direct target on another proxy. The relay delivers to it.
    remote: Option<PlayerRef>,
    // Relayed public chat: the authority already selected the sender's backend.
    relayed: bool,
}

impl View<'_> {
    fn eligible(&self, player: PlayerRef, route: &Route) -> bool {
        if Some(player) == self.remote {
            return matches!(route, Route::Direct(_));
        }
        let Some(member) = self.members.get(&player) else {
            return false;
        };
        match route {
            Route::Public if self.relayed => true,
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
        if Some(player) == self.remote {
            // The receiving proxy applies the recipient's own settings.
            return Preference::Receive;
        }
        self.members
            .get(&player)
            .map_or(Preference::Hide, |member| member.preference)
    }
    fn remote(&self, player: PlayerRef) -> bool {
        Some(player) == self.remote
    }
}

/// Keep the sender separate from the approved display. Each connection
/// chooses its own player-chat encoding, including for relayed messages.
pub(crate) enum Line {
    Notice(String),
    Player {
        prefix: &'static str,
        sender: String,
        xuid: Option<u64>,
        emote: bool,
        body: String,
    },
}

impl Member {
    fn deliver(
        &self,
        prefix: &'static str,
        sender: &str,
        xuid: Option<u64>,
        emote: bool,
        body: &str,
    ) -> bool {
        self.outbox
            .try_send(Line::Player {
                prefix,
                sender: sender.into(),
                xuid,
                emote,
                body: body.into(),
            })
            .is_ok()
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

/// What a sender reads whose own mute is not the reason.
pub(crate) const UNAVAILABLE: &str = "Chat is unavailable.";

/// Sender feedback. It never names a recipient or a hidden cause. A
/// restriction is [`UNAVAILABLE`] here, only the gate knows whether the
/// player may read why.
fn feedback(record: &DeliveryRecord) -> Option<String> {
    record.outcomes.iter().find_map(|outcome| match outcome {
        Outcome::Held => Some("Your message is waiting for review.".into()),
        Outcome::Rejected(Rejection::Filtered(reason)) => Some(reason.clone()),
        Outcome::Rejected(Rejection::Limited(_)) => {
            Some("You are sending messages too quickly.".into())
        }
        Outcome::Rejected(Rejection::Restricted) => Some(UNAVAILABLE.into()),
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
        xuid: Option<u64>,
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
                xuid,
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

    /// Show a local player one private line. Dropped if they left.
    pub(crate) fn tell(&self, player: PlayerRef, text: &str) {
        if let Ok(state) = self.state.lock()
            && let Some(member) = state.members.get(&player)
            && member.outbox.try_send(Line::Notice(text.into())).is_err()
        {
            tracing::debug!("Staff notice dropped");
        }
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
    #[allow(clippy::too_many_arguments)]
    fn dispatch(
        &self,
        sender: PlayerRef,
        route: Route,
        body: &str,
        context: &CheckContext,
        enforcement: Enforcement<'_>,
        access: &Access,
        proof: Option<(atoll_types::PlayerId, atoll_types::players::SessionEpoch)>,
        emote: bool,
    ) -> Option<String> {
        let mut guard = self.state.lock().ok()?;
        let State {
            pipeline,
            synchronized,
            members,
            records,
            relay: links,
            ..
        } = &mut *guard;
        if !*synchronized {
            return Some(UNAVAILABLE.into());
        }
        let author = members.get(&sender)?;
        let (name, server) = (author.name.clone(), author.server.clone());
        let xuid = author.xuid;
        let remote = match &route {
            Route::Direct(target) if !members.contains_key(target) && *target != sender => {
                Some(*target)
            }
            _ => None,
        };
        let mut view = View {
            members,
            server: server.as_deref(),
            access,
            candidates: vec![],
            remote,
            relayed: false,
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
        let outbound = &self.outbound;
        let dispatch = pipeline.dispatch_relaying(
            &message,
            context,
            enforcement,
            &view,
            Timestamp::now(),
            |delivery| {
                members.get(&delivery.recipient).is_some_and(|member| {
                    member.deliver(prefix, &name, xuid, emote, &delivery.display.text)
                })
            },
            |approved| outbound.offer(links, proof, remote, &name, emote, approved),
        );
        if let Route::Direct(target) = route
            && (dispatch.record.delivered > 0
                || dispatch.record.outcomes.contains(&Outcome::Relayed))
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
    pub(crate) async fn recv(seat: &mut Option<Self>) -> Option<Line> {
        match seat {
            Some(seat) => seat.inbox.recv().await,
            None => std::future::pending().await,
        }
    }

    /// Apply the client's chat visibility. "Commands only", "hidden" and
    /// settings that have not arrived yet all receive no player chat.
    pub(crate) fn settings(&self, full_chat: Option<bool>) {
        if let Ok(mut state) = self.hub.state.lock()
            && let Some(member) = state.members.get_mut(&self.reference)
        {
            member.preference = match full_chat {
                Some(true) => Preference::Receive,
                _ => Preference::Hide,
            };
        }
    }

    /// Resolve a direct target on this listener, then on other proxies.
    pub(crate) async fn direct(&self, gate: &crate::sanctions::Gate, name: &str) -> Route {
        // An unresolved name and a self-address both fail the same gate.
        Route::Direct(self.find_any(gate, name).await.unwrap_or(self.reference))
    }

    async fn find_any(&self, gate: &crate::sanctions::Gate, name: &str) -> Option<PlayerRef> {
        match self.hub.find(name) {
            Some(found) => Some(found),
            None => gate.lookup(name).await,
        }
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
        self.send(gate, route, body, false).await
    }

    /// `/me`: public chat on the sender's server, shown as an emote. The
    /// backend never sees the command, so the body passes this pipeline once.
    pub(crate) async fn emote(&self, gate: &crate::sanctions::Gate, body: &str) -> Option<String> {
        self.send(gate, Route::Public, body, true).await
    }

    async fn send(
        &self,
        gate: &crate::sanctions::Gate,
        route: Route,
        body: &str,
        emote: bool,
    ) -> Option<String> {
        let (mut route, action, candidates) = {
            let Ok(state) = self.hub.state.lock() else {
                return Some(UNAVAILABLE.into());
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
        let proof = gate.relay_identity();
        let channel = route.channel().to_owned();
        let reply = gate
            .with_enforcement(|context, enforcement| {
                self.hub.dispatch(
                    self.reference,
                    route,
                    body,
                    context,
                    enforcement,
                    &access,
                    proof,
                    emote,
                )
            })
            .await
            .unwrap_or_else(|| Some(UNAVAILABLE.into()));
        if reply.as_deref() == Some(UNAVAILABLE)
            && let Some(why) = gate.muted(&channel).await
        {
            return Some(why);
        }
        reply
    }

    /// File an in-game report with any preserved public context.
    pub(crate) async fn report(
        &self,
        gate: &crate::sanctions::Gate,
        name: &str,
        reason: &str,
    ) -> String {
        const NOT_FOUND: &str = "Player not found on this server network.";
        let Some(subject) = self
            .find_any(gate, name)
            .await
            .filter(|s| *s != self.reference)
        else {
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
    fn erasure_forgets_delivery_metadata_and_reply_targets_only_once() {
        let chat = ChatHandle::new(NetworkId::generate(), Configuration::default()).unwrap();
        let me = PlayerRef::generate();
        let other = PlayerRef::generate();
        let _seat = chat.0.join(me, "Example", false, None).unwrap();
        let now = Timestamp::now();
        let mut state = chat.0.state.lock().unwrap();
        state.members.get_mut(&me).unwrap().reply = Some(other);
        for (sender, at) in [
            (other, now),
            (me, now.checked_sub(RECORD_LIFETIME).unwrap()),
            (me, now),
        ] {
            state.records.push_back(DeliveryRecord {
                id: atoll_types::chat::MessageId::generate(),
                at,
                sender,
                channel: "direct".into(),
                configuration_revision: 0,
                filter: "default".into(),
                filter_revision: 1,
                outcomes: vec![Outcome::Delivered],
                delivered: 1,
            });
        }
        state.forget(BTreeSet::from([other]), now);
        assert!(state.members[&me].reply.is_none());
        assert_eq!(state.records.len(), 1);
        assert_eq!(state.records[0].sender, me);
        state.members.get_mut(&me).unwrap().reply = Some(other);
        state.forget(BTreeSet::from([other]), now);
        assert_eq!(state.members[&me].reply, Some(other));
    }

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
        assert!(matches!(parse("me waves"), Some(Parsed::Emote("waves"))));
        assert!(matches!(
            parse("minecraft:me waves"),
            Some(Parsed::Emote("waves"))
        ));
        assert!(matches!(parse("me"), Some(Parsed::Usage(_))));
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
