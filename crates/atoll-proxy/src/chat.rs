//! Proxy chat dispatch. One pipeline per listener owns quotas, filters and
//! evidence across backend switches. The proxy terminates secure chat: it
//! consumes every public chat packet, relays the client's acknowledgement
//! offset to the current backend, never forwards a signature and delivers
//! approved text as unsigned chat. See `docs/architecture/chat.md`.

use std::{
    collections::{BTreeMap, VecDeque},
    sync::{Arc, Mutex},
};

use atoll_chat::{Audience, Enforcement, Pipeline, Preference, evidence::History};
use atoll_moderation::cases::{EvidenceStatus, Filed};
use atoll_types::{
    CaseId, NetworkId, Timestamp,
    chat::{
        AudienceRule, CaseSnapshot, Channel, ChatGroupId, Configuration, DeliveryRecord, Message,
        Origin, Outcome, Rejection, Retention, Route, limits::RateLimits,
    },
    moderation::CheckContext,
    players::PlayerRef,
};
use tokio::sync::mpsc;

use crate::{Proxy, ProxyError};

/// Network-wide custom channel for every player on this listener.
pub const GLOBAL: &str = "global";
/// Staff channel. Members are the listener's configured staff.
pub const STAFF: &str = "staff";
const RECORDS: usize = 256;
const OUTBOX: usize = 64;
const MAX_EVIDENCE: usize = 8;

/// Register the global and staff channels when a configuration lacks them.
/// Custom channels use private retention, whose capture is off by default.
pub fn with_network_channels(mut config: Configuration) -> Configuration {
    for name in [GLOBAL, STAFF] {
        if !config.channels.iter().any(|c| c.name == name) {
            config.channels.push(Channel {
                name: name.into(),
                audience: AudienceRule::Members,
                retention: Retention::Private(None),
                filter: "default".into(),
                limits: RateLimits::default(),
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
    outbox: mpsc::Sender<Vec<u8>>,
}

struct State {
    pipeline: Pipeline,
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
    pub fn with_chat(
        mut self,
        network: NetworkId,
        config: Configuration,
    ) -> Result<Self, ProxyError> {
        if self.sanctions.is_none() {
            return Err(ProxyError::Config(
                "chat dispatch requires the sanctions edge",
            ));
        }
        let pipeline = Pipeline::new(network, with_network_channels(config))
            .map_err(|_| ProxyError::Config("invalid chat configuration"))?;
        self.chat = Some(Arc::new(Hub {
            network,
            history: pipeline.history(),
            state: Mutex::new(State {
                pipeline,
                members: BTreeMap::new(),
                records: VecDeque::new(),
            }),
        }));
        Ok(self)
    }

    /// The chat inspection handle, if dispatch is enabled.
    pub fn chat(&self) -> Option<ChatHandle> {
        self.chat.clone().map(ChatHandle)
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
    Party(&'a str),
    Report(&'a str, &'a str),
    Usage(&'static str),
}

/// Recognize proxy chat commands. Other commands go to the backend.
pub(crate) fn parse(command: &str) -> Option<Parsed<'_>> {
    let (verb, rest) = command.split_once(' ').unwrap_or((command, ""));
    let rest = rest.trim();
    let say = |route| {
        Some(if rest.is_empty() {
            Parsed::Usage("Add a message after the command")
        } else {
            Parsed::Say(route, rest)
        })
    };
    match verb.to_ascii_lowercase().as_str() {
        "g" | "global" => say(Route::Custom(GLOBAL.into())),
        "sc" | "staffchat" => say(Route::Custom(STAFF.into())),
        "pc" | "partychat" => Some(if rest.is_empty() {
            Parsed::Usage("Add a message after the command")
        } else {
            Parsed::Party(rest)
        }),
        "party" => rest
            .strip_prefix("chat ")
            .map(|text| Parsed::Party(text.trim())),
        "report" => Some(match rest.split_once(' ') {
            Some((name, reason)) if !reason.trim().is_empty() => {
                Parsed::Report(name, reason.trim())
            }
            _ => Parsed::Usage("Use /report <player> <reason>"),
        }),
        _ => None,
    }
}

struct View<'a> {
    members: &'a BTreeMap<PlayerRef, Member>,
    server: Option<&'a str>,
    roster: &'a [PlayerRef],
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
            Route::Party(_) => self.roster.contains(&player),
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
    // Blocks, party mutes and disguises live in the social authority and are
    // not replicated to the listener yet. See the crate README.
    fn muted(&self, _: PlayerRef, _: &Route) -> bool {
        false
    }
    fn blocked(&self, _: PlayerRef, _: PlayerRef) -> bool {
        false
    }
    fn visible(&self, _: PlayerRef, _: PlayerRef) -> bool {
        true
    }
    fn preference(&self, _: PlayerRef, _: &Route) -> Preference {
        Preference::Receive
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
        state.members.insert(
            reference,
            Member {
                name: name.into(),
                staff,
                server: None,
                reply: None,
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
        roster: &[PlayerRef],
    ) -> Option<String> {
        let mut guard = self.state.lock().ok()?;
        let State {
            pipeline,
            members,
            records,
        } = &mut *guard;
        let author = members.get(&sender)?;
        let (name, server) = (author.name.clone(), author.server.clone());
        let mut view = View {
            members,
            server: server.as_deref(),
            roster,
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
            && let Some(member) = members.get_mut(&sender)
        {
            member.reply = Some(target);
        }
        if records.len() == RECORDS {
            records.pop_front();
        }
        records.push_back(dispatch.record.clone());
        feedback(&dispatch.record)
    }

    /// Freeze recent public messages from `subject` delivered to the reporter.
    fn preserve(
        &self,
        reporter: PlayerRef,
        subject: PlayerRef,
        statement: CaseId,
    ) -> Vec<CaseSnapshot> {
        let now = Timestamp::now();
        let Ok(records) = self.history.records(self.network, 100, now) else {
            return vec![];
        };
        records
            .into_iter()
            .filter(|record| record.sender == subject)
            .filter_map(|record| {
                self.history
                    .freeze_public(self.network, reporter, statement, record.id, now)
                    .ok()
            })
            .take(MAX_EVIDENCE)
            .collect()
    }
}

impl Seat {
    pub(crate) async fn recv(seat: &mut Option<Self>) -> Option<Vec<u8>> {
        match seat {
            Some(seat) => seat.inbox.recv().await,
            None => std::future::pending().await,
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
        let (route, roster) = match route {
            Route::Party(_) => {
                let Some((party, roster)) = gate.party().await else {
                    return Some("You are not in a party.".into());
                };
                (
                    Route::Party(ChatGroupId::from_ulid(party.into_ulid())),
                    roster,
                )
            }
            route => (route, vec![]),
        };
        gate.with_enforcement(|context, enforcement| {
            self.hub
                .dispatch(self.reference, route, body, context, enforcement, &roster)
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
        let Some(subject) = self.hub.find(name).filter(|s| *s != self.reference) else {
            return "Player not found on this server network.".into();
        };
        let statement = CaseId::generate();
        let evidence = self.hub.preserve(self.reference, subject, statement);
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
        assert!(parse("msg Name hi").is_none());
    }
}
