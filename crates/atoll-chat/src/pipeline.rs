use std::collections::BTreeSet;

use atoll_moderation::{
    edge::{EdgeCache, Status},
    policy,
};
use atoll_types::{
    ApiError, ErrorCode, NetworkId, Timestamp,
    chat::{
        AudienceRule, Configuration, Delivery, DeliveryRecord, Dispatch, Displayed, Evidence,
        Message, MessageId, Origin, Outcome, Presentation, Rejection, Relayed, Representation,
        Route, filter::Action,
    },
    moderation::{Check, CheckContext, Restriction},
    players::PlayerRef,
};

use crate::{
    config::Policy,
    evidence::History,
    filter::{FilterError, MAX_BYTES},
    limits::Limiter,
};

/// A trusted, consistent view of this network's current social state. Treat
/// unknown membership or visibility as false. Route checks include the exact
/// party, clan or custom channel. Never use a player-submitted candidate list.
pub trait Audience {
    /// Live candidates for a non-direct route. Membership is checked separately.
    fn candidates(&self, route: &Route) -> &[PlayerRef];
    /// Last successfully delivered direct conversation in the current session.
    fn reply_target(&self, sender: PlayerRef) -> Option<PlayerRef>;
    /// Active and authorized to participate in this exact route.
    fn member(&self, player: PlayerRef, route: &Route) -> bool;
    /// Local speaking restriction. Never overrides a network denial.
    fn muted(&self, player: PlayerRef, route: &Route) -> bool;
    /// Directional block. The pipeline checks both directions.
    fn blocked(&self, player: PlayerRef, other: PlayerRef) -> bool;
    /// True only when the viewer may see this identity.
    fn visible(&self, viewer: PlayerRef, other: PlayerRef) -> bool;
    /// Recipient's effective settings, including any sender-specific preferences.
    fn preference(&self, player: PlayerRef, route: &Route) -> Preference;
    /// True for a recipient on another proxy. The relay delivers to it, so
    /// the local send skips it. Defaults to false for single-host audiences.
    fn remote(&self, _player: PlayerRef) -> bool {
        false
    }
}

/// Whether a recipient takes part in a route. The network filter has already
/// run and decides the text for everybody, so no preference changes it.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Preference {
    /// Receive the approved representation.
    Receive,
    /// Suppress delivery.
    Hide,
}

/// Moderation authority for this network and instant. Supply a complete,
/// authenticated snapshot including secondary address selectors or the edge
/// cache for the same network. Never accept these facts from a client.
pub enum Enforcement<'a> {
    /// Current unrevoked, unconsumed authority projection.
    Snapshot(&'a [Restriction]),
    /// Replicated edge state.
    Edge(&'a mut EdgeCache),
}

impl Enforcement<'_> {
    fn permitted(self, context: &CheckContext, channel: &str, now: Timestamp) -> bool {
        let mut final_check = context.clone();
        final_check.check = Check::Chat {
            channel: channel.into(),
        };
        match self {
            Self::Snapshot(terms) => policy::evaluate(terms, &final_check, now).allowed,
            Self::Edge(cache) => cache.check(&final_check, now).is_ok_and(|decision| {
                decision.policy.allowed
                    && matches!(decision.status, Status::Synchronized | Status::Disconnected)
            }),
        }
    }
}

/// One serial dispatch owner per network. Keep it across sender transfers and
/// configuration updates so that quota debt and evidence outlive a backend.
pub struct Pipeline {
    policy: Policy,
    limiter: Limiter,
    history: History,
}

impl Pipeline {
    /// Validate and compile a committed configuration before accepting traffic.
    pub fn new(network: NetworkId, config: Configuration) -> Result<Self, ApiError> {
        Ok(Self {
            policy: Policy::compile(&config)?,
            limiter: Limiter::default(),
            history: History::new(network, &config),
        })
    }

    /// The last successfully installed configuration revision.
    pub fn revision(&self) -> u64 {
        self.policy.revision
    }

    /// Install a strictly newer, committed policy. A revision gap discards old
    /// captures because an intervening revision could have disabled collection.
    pub fn install(&mut self, config: Configuration) -> Result<(), ApiError> {
        if config.revision <= self.policy.revision {
            return Err(ApiError::new(
                ErrorCode::Conflict,
                "Stale chat configuration",
            ));
        }
        let policy = Policy::compile(&config)?;
        self.history
            .install(&config, config.revision - self.policy.revision > 1)?;
        self.policy = policy;
        Ok(())
    }

    /// Install this network-specific handle in staff and participant request contexts.
    pub fn history(&self) -> History {
        self.history.clone()
    }

    /// Remove expired sender quotas on idle listeners. Pass only newly
    /// received erasures so a returning sender cannot repeatedly reset a limit.
    pub fn prune_limits(&mut self, now: Timestamp, forgotten: &BTreeSet<PlayerRef>) {
        self.limiter.prune(now, forgotten);
    }

    /// Final gate after all mutable handlers. The host must enqueue exactly the
    /// supplied display to the current session and return true only on success.
    /// No later hook may change the body, sender, channel or approved recipients.
    pub fn dispatch(
        &mut self,
        message: &Message,
        context: &CheckContext,
        enforcement: Enforcement<'_>,
        audience: &impl Audience,
        now: Timestamp,
        deliver: impl FnMut(&Delivery) -> bool,
    ) -> Dispatch {
        self.dispatch_relaying(
            message,
            context,
            enforcement,
            audience,
            now,
            deliver,
            |_| None,
        )
    }

    /// [`Self::dispatch`] that also offers each approved message to a relay.
    /// The relay runs only after every restriction, filter and rate limit
    /// approved the body, and never for a held or rejected attempt. It returns
    /// `None` when the route has no remote audience, otherwise whether it
    /// accepted the message. Acceptance counts as a successful send.
    #[allow(clippy::too_many_arguments)]
    pub fn dispatch_relaying(
        &mut self,
        message: &Message,
        context: &CheckContext,
        enforcement: Enforcement<'_>,
        audience: &impl Audience,
        now: Timestamp,
        deliver: impl FnMut(&Delivery) -> bool,
        relay: impl FnOnce(&Relayed) -> Option<bool>,
    ) -> Dispatch {
        let channel = self
            .policy
            .channels
            .get(message.route.channel())
            .filter(|channel| {
                matches!(
                    (&message.route, channel.audience),
                    (Route::Public, AudienceRule::Public)
                        | (Route::Direct(_) | Route::Reply, AudienceRule::Direct)
                        | (Route::Party(_), AudienceRule::Party)
                        | (Route::Clan(_), AudienceRule::Clan)
                        | (Route::Custom(_), AudienceRule::Members)
                )
            });
        let filter = channel.and_then(|c| self.policy.filters.get(&c.filter));
        let record = DeliveryRecord {
            id: MessageId::generate(),
            at: now,
            sender: context.subject,
            channel: channel.map(|c| c.name.clone()).unwrap_or_default(),
            configuration_revision: self.policy.revision,
            filter: channel.map(|c| c.filter.clone()).unwrap_or_default(),
            filter_revision: filter.map_or(0, |(revision, _)| *revision),
            outcomes: vec![Outcome::Attempted],
            delivered: 0,
        };
        let mut result = Dispatch {
            record,
            displayed: vec![],
        };
        let (Some(channel), Some((_, filter))) = (channel, filter) else {
            result
                .record
                .outcomes
                .push(Outcome::Rejected(Rejection::Unavailable));
            return result;
        };

        // No audience lookup, text processing or dispatch precedes sanctions.
        let decision = (|| {
            if message.sender != context.subject {
                return Err(Rejection::Invalid);
            }
            if !enforcement.permitted(context, &channel.name, now) {
                return Err(Rejection::Restricted);
            }
            self.limiter
                .charge(message.sender, &channel.name, &channel.limits, now)
                .map_err(Rejection::Limited)?;
            let fault = |error: FilterError| {
                tracing::warn!(
                    ?error,
                    revision = result.record.filter_revision,
                    "Chat evaluation failed"
                );
                Rejection::EvaluationFailed
            };
            if message.raw.len() > MAX_BYTES {
                return Err(fault(FilterError::TooLong));
            }
            let presentation = presentation(message, context)?;
            let route = resolve(message, audience)?;
            if !audience.member(message.sender, &route) || audience.muted(message.sender, &route) {
                return Err(Rejection::Unavailable);
            }
            // A hidden partner and an absent reply must also behave identically
            // for held, filtered and repeated text.
            if let Route::Direct(target) = route
                && preference(audience, message.sender, target, &route) == Preference::Hide
            {
                return Err(Rejection::Unavailable);
            }
            let evaluated = filter.evaluate(&message.raw).map_err(fault)?;
            let key = if evaluated.folded.is_empty() {
                &message.raw
            } else {
                &evaluated.folded
            };
            self.limiter
                .duplicate(message.sender, &channel.name, &channel.limits, key, now)
                .map_err(Rejection::Limited)?;
            match evaluated.action {
                Action::Hold => {
                    result.record.outcomes.push(Outcome::Held);
                    Ok(Some(message.raw.clone()))
                }
                Action::Reject { reason } => Err(Rejection::Filtered(reason)),
                action => {
                    let display = if action == Action::Mask {
                        masked()
                    } else {
                        Representation {
                            text: message.raw.clone(),
                            presentation,
                        }
                    };
                    let local = send(&mut result, &route, display.clone(), audience, deliver);
                    let relayed = relay(&Relayed {
                        id: result.record.id,
                        sender: message.sender,
                        name: String::new(),
                        route: route.clone(),
                        display,
                    });
                    match relayed {
                        Some(true) => result.record.outcomes.push(Outcome::Relayed),
                        Some(false) => result.record.outcomes.push(Outcome::RelayUnavailable),
                        None => {}
                    }
                    match local {
                        Err(_) if relayed == Some(true) => {}
                        other => other?,
                    }
                    Ok(None)
                }
            }
        })();
        let held_text = match decision {
            Ok(held) => held,
            Err(reason) => {
                result.record.outcomes.push(Outcome::Rejected(reason));
                None
            }
        };
        let evidence = Evidence {
            dispatch: result,
            held_text,
        };
        if self.history.capture(channel.retention, &evidence).is_err() {
            // An enqueue may already have succeeded. Do not retry the message.
            tracing::error!("Chat capture unavailable");
        }
        evidence.dispatch
    }
}

fn presentation(message: &Message, context: &CheckContext) -> Result<Presentation, Rejection> {
    match message.origin {
        Origin::Invalid | Origin::Cancelled => Err(Rejection::Invalid),
        Origin::Unsigned => Ok(Presentation::Unsigned),
        Origin::Verified {
            epoch, body_digest, ..
        } => {
            if context.epoch != Some(epoch) || message.client_timestamp.is_none() {
                return Err(Rejection::Invalid);
            }
            if blake3::hash(message.raw.as_bytes()).as_bytes() == &body_digest {
                Ok(Presentation::PreserveOriginal)
            } else {
                Ok(Presentation::Modified)
            }
        }
    }
}

fn resolve(message: &Message, audience: &impl Audience) -> Result<Route, Rejection> {
    match message.route {
        Route::Reply => audience
            .reply_target(message.sender)
            .map(Route::Direct)
            .ok_or(Rejection::Unavailable),
        _ => Ok(message.route.clone()),
    }
}

fn masked() -> Representation {
    Representation {
        text: "***".into(),
        presentation: Presentation::Modified,
    }
}

fn preference(
    audience: &impl Audience,
    sender: PlayerRef,
    recipient: PlayerRef,
    route: &Route,
) -> Preference {
    if !audience.member(recipient, route)
        || audience.blocked(recipient, sender)
        || audience.blocked(sender, recipient)
        || !audience.visible(sender, recipient)
        || !audience.visible(recipient, sender)
    {
        return Preference::Hide;
    }
    audience.preference(recipient, route)
}

fn send(
    result: &mut Dispatch,
    route: &Route,
    display: Representation,
    audience: &impl Audience,
    mut deliver: impl FnMut(&Delivery) -> bool,
) -> Result<(), Rejection> {
    let sender = result.record.sender;
    let candidates = match route {
        Route::Direct(target) => std::slice::from_ref(target),
        _ => audience.candidates(route),
    };
    let mut seen = BTreeSet::new();
    let mut failed = false;
    let mut transformed = false;
    for &recipient in candidates {
        if !seen.insert(recipient) {
            continue;
        }
        if preference(audience, sender, recipient, route) == Preference::Hide
            || audience.remote(recipient)
        {
            continue;
        }
        let delivery = Delivery {
            id: result.record.id,
            recipient,
            display: display.clone(),
        };
        if !deliver(&delivery) {
            failed = true;
            continue;
        }
        transformed |= delivery.display.presentation == Presentation::Modified;
        result.record.delivered += 1;
        if let Some(variant) = result
            .displayed
            .iter_mut()
            .find(|v| v.display == delivery.display)
        {
            variant.recipients.push(recipient);
        } else {
            result.displayed.push(Displayed {
                display: delivery.display,
                recipients: vec![recipient],
            });
        }
    }
    if transformed {
        result.record.outcomes.push(Outcome::Transformed);
    }
    if failed {
        result.record.outcomes.push(Outcome::DeliveryFailed);
    }
    if result.record.delivered > 0 {
        result.record.outcomes.push(Outcome::Delivered);
    } else if !failed {
        return Err(Rejection::Unavailable);
    }
    Ok(())
}

impl Pipeline {
    /// Deliver a message another proxy of this network already approved.
    /// Restrictions, filters and rate limits ran once at the origin and are
    /// not repeated. The audience is selected here with the same rules as a
    /// local send, and the result is captured as local evidence under the
    /// original message ID.
    pub fn receive(
        &mut self,
        relayed: &Relayed,
        audience: &impl Audience,
        now: Timestamp,
        deliver: impl FnMut(&Delivery) -> bool,
    ) -> Dispatch {
        let channel = self.policy.channels.get(relayed.route.channel());
        let filter = channel.and_then(|c| self.policy.filters.get(&c.filter));
        let mut result = Dispatch {
            record: DeliveryRecord {
                id: relayed.id,
                at: now,
                sender: relayed.sender,
                channel: channel.map(|c| c.name.clone()).unwrap_or_default(),
                configuration_revision: self.policy.revision,
                filter: channel.map(|c| c.filter.clone()).unwrap_or_default(),
                filter_revision: filter.map_or(0, |(revision, _)| *revision),
                outcomes: vec![Outcome::Received],
                delivered: 0,
            },
            displayed: vec![],
        };
        let Some(channel) = channel else {
            result
                .record
                .outcomes
                .push(Outcome::Rejected(Rejection::Unavailable));
            return result;
        };
        let retention = channel.retention;
        if matches!(relayed.route, Route::Reply)
            || send(
                &mut result,
                &relayed.route,
                relayed.display.clone(),
                audience,
                deliver,
            )
            .is_err()
        {
            result
                .record
                .outcomes
                .push(Outcome::Rejected(Rejection::Unavailable));
        }
        let evidence = Evidence {
            dispatch: result,
            held_text: None,
        };
        if self.history.capture(retention, &evidence).is_err() {
            tracing::error!("Chat capture unavailable");
        }
        evidence.dispatch
    }
}
