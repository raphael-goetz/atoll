//! Exercise the final host boundary with a synthetic social snapshot.
#![cfg(test)]

use std::{error::Error, time::Duration};

use atoll_chat::{Audience, Enforcement, Pipeline, Preference, evidence::Investigation};
use atoll_types::{
    AccountId, CaseId, NetworkId, Timestamp,
    chat::{
        AudienceRule, Channel, ChatGroupId, Configuration, Dispatch, Message, Origin, Outcome,
        Presentation, Rejection, Retention, Route, Window,
        filter::{Action, Matcher, Rule},
    },
    moderation::{
        Check, CheckContext, EVERY_CHANNEL, Explanation, Restriction, SanctionId, SanctionKind,
        SanctionScope,
    },
    players::{PlayerRef, SessionEpoch},
};

type Result<T = ()> = std::result::Result<T, Box<dyn Error>>;

struct World {
    network: NetworkId,
    facts: CheckContext,
    now: Timestamp,
    candidates: Vec<PlayerRef>,
    reply: Option<PlayerRef>,
    removed: Option<PlayerRef>,
    muted: Option<(PlayerRef, Route)>,
    blocked: Option<(PlayerRef, PlayerRef)>,
    hidden: Option<(PlayerRef, PlayerRef)>,
    hide: Option<PlayerRef>,
}

impl Audience for World {
    fn candidates(&self, _: &Route) -> &[PlayerRef] {
        &self.candidates
    }

    fn reply_target(&self, _: PlayerRef) -> Option<PlayerRef> {
        self.reply
    }

    fn member(&self, player: PlayerRef, _: &Route) -> bool {
        self.removed != Some(player)
    }

    fn muted(&self, player: PlayerRef, route: &Route) -> bool {
        self.muted
            .as_ref()
            .is_some_and(|(who, group)| *who == player && group == route)
    }

    fn blocked(&self, player: PlayerRef, other: PlayerRef) -> bool {
        self.blocked == Some((player, other))
    }

    fn visible(&self, viewer: PlayerRef, other: PlayerRef) -> bool {
        self.hidden != Some((viewer, other))
    }

    fn preference(&self, player: PlayerRef, _: &Route) -> Preference {
        if self.hide == Some(player) {
            Preference::Hide
        } else {
            Preference::Receive
        }
    }
}

fn config() -> Configuration {
    let mut config = Configuration::default();
    config.channels.push(Channel {
        name: "game:team".into(),
        audience: AudienceRule::Members,
        retention: Retention::Private(None),
        filter: "default".into(),
        limits: Default::default(),
    });
    config
}

impl World {
    fn new() -> Self {
        let target = PlayerRef::generate();
        // An earlier caller's check must never exempt a final chat dispatch.
        let mut facts = CheckContext::new(PlayerRef::generate(), Check::Help);
        facts.epoch = Some(SessionEpoch::generate());
        Self {
            network: NetworkId::generate(),
            facts,
            now: Timestamp::now(),
            candidates: vec![target],
            reply: Some(target),
            removed: None,
            muted: None,
            blocked: None,
            hidden: None,
            hide: None,
        }
    }

    fn routes(&self) -> [Route; 6] {
        [
            Route::Public,
            Route::Direct(self.candidates[0]),
            Route::Reply,
            Route::Party(ChatGroupId::generate()),
            Route::Clan(ChatGroupId::generate()),
            Route::Custom("game:team".into()),
        ]
    }

    fn message(&self, route: Route, raw: &str) -> Message {
        Message {
            sender: self.facts.subject,
            route,
            raw: raw.into(),
            origin: Origin::Unsigned,
            client_timestamp: Some(self.now),
        }
    }

    fn mute(&self, channel: &str) -> Restriction {
        Restriction {
            id: SanctionId::generate(),
            subject: self.facts.subject,
            address: None,
            address_exemptions: Default::default(),
            kind: SanctionKind::Mute {
                channels: [channel.into()].into(),
            },
            scope: SanctionScope::Network,
            starts_at: self.now,
            expires_at: None,
            explanation: Explanation::plain("Muted"),
        }
    }

    fn run(&self, pipe: &mut Pipeline, msg: &Message, terms: &[Restriction]) -> Dispatch {
        let mut sent = Vec::new();
        let result = pipe.dispatch(
            msg,
            &self.facts,
            Enforcement::Snapshot(terms),
            self,
            self.now,
            |d| {
                sent.push(d.clone());
                true
            },
        );
        assert_eq!(sent.len(), result.record.delivered as usize);
        for delivery in sent {
            assert_eq!(delivery.id, result.record.id);
            assert!(result.displayed.iter().any(
                |d| d.recipients.contains(&delivery.recipient) && d.display == delivery.display
            ));
        }
        result
    }

    fn once(&self, route: Route, terms: &[Restriction]) -> Result<Dispatch> {
        let mut pipe = Pipeline::new(self.network, config())?;
        Ok(self.run(&mut pipe, &self.message(route, "sample"), terms))
    }
}

fn rejected(result: &Dispatch, reason: Rejection) {
    assert_eq!(
        result.record.outcomes,
        [Outcome::Attempted, Outcome::Rejected(reason)]
    );
    assert_eq!(result.record.delivered, 0);
    assert!(result.displayed.is_empty());
}

#[test]
fn every_route_enforces_the_final_canonical_sanction_before_dispatch() -> Result {
    let w = World::new();
    for route in w.routes() {
        let terms = [w.mute(route.channel())];
        rejected(&w.once(route.clone(), &terms)?, Rejection::Restricted);
        let mut pipe = Pipeline::new(w.network, config())?;
        // Policy must win even over an input that would fail evaluation.
        let oversized = w.message(route.clone(), &"x".repeat(4097));
        rejected(&w.run(&mut pipe, &oversized, &terms), Rejection::Restricted);
        let allowed = w.once(route.clone(), &[])?;
        assert_eq!(allowed.record.channel, route.channel());
        assert_eq!(
            allowed.record.outcomes,
            [Outcome::Attempted, Outcome::Delivered]
        );
        assert_eq!(allowed.record.delivered, 1);
    }
    Ok(())
}

#[test]
fn a_mute_of_every_chat_reaches_groups_and_the_channel_of_an_owner() -> Result {
    let w = World::new();
    let every = [w.mute(EVERY_CHANNEL)];
    for route in w.routes() {
        rejected(&w.once(route.clone(), &every)?, Rejection::Restricted);
        // An older mute still covers only the channel it names.
        let older = w.once(route.clone(), &[w.mute("public")])?;
        assert_eq!(older.record.delivered, u32::from(route != Route::Public));
    }
    Ok(())
}

#[test]
fn group_membership_and_local_mutes_cannot_override_network_policy() -> Result {
    let mut w = World::new();
    for group in [
        Route::Party(ChatGroupId::generate()),
        Route::Clan(ChatGroupId::generate()),
    ] {
        w.muted = Some((w.facts.subject, group.clone()));
        assert_eq!(w.once(group.clone(), &[])?.record.delivered, 0);
        assert_eq!(w.once(Route::Public, &[])?.record.delivered, 1);
        w.muted = None;
        rejected(
            &w.once(group.clone(), &[w.mute(group.channel())])?,
            Rejection::Restricted,
        );
        for player in [w.candidates[0], w.facts.subject] {
            w.removed = Some(player);
            assert_eq!(w.once(group.clone(), &[])?.record.delivered, 0);
        }
        w.removed = None;
    }
    Ok(())
}

#[test]
fn both_directions_of_blocks_and_visibility_exclude_recipients_without_identifying_them() -> Result
{
    let mut w = World::new();
    let sender = w.facts.subject;
    let other = w.candidates[0];
    for pair in [(sender, other), (other, sender)] {
        for hidden in [false, true] {
            w.blocked = (!hidden).then_some(pair);
            w.hidden = hidden.then_some(pair);
            for route in w.routes() {
                let result = w.once(route, &[])?;
                rejected(&result, Rejection::Unavailable);
                assert!(!serde_json::to_string(&result)?.contains(&other.to_string()));
            }
        }
    }
    w.hidden = None;
    w.hide = Some(other);
    rejected(&w.once(Route::Direct(other), &[])?, Rejection::Unavailable);
    w.hide = None;
    w.reply = None;
    rejected(&w.once(Route::Reply, &[])?, Rejection::Unavailable);
    Ok(())
}

#[test]
fn direct_and_reply_never_broadcast_and_custom_cannot_impersonate_builtins() -> Result {
    let mut w = World::new();
    let target = w.candidates[0];
    w.candidates.push(PlayerRef::generate());
    for route in [Route::Direct(target), Route::Reply] {
        let mut pipe = Pipeline::new(w.network, config())?;
        let result = w.run(&mut pipe, &w.message(route, "sample"), &[]);
        assert_eq!(result.record.delivered, 1);
        assert_eq!(result.displayed[0].recipients, [target]);
        assert!(
            pipe.history()
                .participant(w.network, target, result.record.id, w.now)
                .is_err()
        );
    }
    for forged in ["public", "direct", "party", "clan", "unregistered"] {
        assert_eq!(
            w.once(Route::Custom(forged.into()), &[])?.record.delivered,
            0
        );
    }
    Ok(())
}

#[test]
fn filter_errors_on_every_route_never_reach_the_host_or_evidence_as_text() -> Result {
    let w = World::new();
    let mut config = config();
    for channel in &mut config.channels {
        if channel.retention != Retention::Public {
            channel.retention = Retention::Private(Some(Window {
                bytes: 65536,
                seconds: 60,
            }));
        }
    }
    // Exceeds the overlap budget even though every partial hit says allow.
    config.filters[0].rules = (1..=4)
        .map(|n| Rule {
            matcher: Matcher::Pattern("a".repeat(n)),
            action: Action::Allow,
        })
        .collect();
    for route in w.routes() {
        let mut pipe = Pipeline::new(w.network, config.clone())?;
        for size in [3000, 4097] {
            let msg = w.message(route.clone(), &format!("probe{}", "a".repeat(size)));
            let result = w.run(&mut pipe, &msg, &[]);
            rejected(&result, Rejection::EvaluationFailed);
            assert!(!serde_json::to_string(&result)?.contains("probe"));
            let history = pipe.history();
            let captured = if route == Route::Public {
                history.public(w.network, result.record.id, w.now)?
            } else {
                assert!(history.records(w.network, 1, w.now)?.is_empty());
                let grant = Investigation {
                    network: w.network,
                    investigator: AccountId::generate(),
                    case_id: CaseId::generate(),
                    id: result.record.id,
                    expires_at: w.now.checked_add(Duration::from_secs(60)).ok_or("time")?,
                };
                history.investigate(
                    w.network,
                    grant.investigator,
                    grant.case_id,
                    grant.id,
                    &grant,
                    w.now,
                )?
            };
            assert!(!serde_json::to_string(&captured)?.contains("probe"));
            assert!(captured.held_text.is_none() && captured.dispatch.displayed.is_empty());
        }
    }
    Ok(())
}

#[test]
fn installed_rules_hold_mask_and_reject_without_reusing_unchecked_text() -> Result {
    let w = World::new();
    let mut pipe = Pipeline::new(w.network, config())?;
    let mut next = Configuration {
        revision: 1,
        ..config()
    };
    next.filters[0].revision = 2;
    next.filters[0].rules = [
        ("pending", Action::Hold),
        ("mask", Action::Mask),
        (
            "stop",
            Action::Reject {
                reason: "Filtered".into(),
            },
        ),
    ]
    .into_iter()
    .map(|(text, action)| Rule {
        matcher: Matcher::Exact(text.into()),
        action,
    })
    .collect();
    pipe.install(next)?;
    let held = w.run(&mut pipe, &w.message(Route::Public, "pending"), &[]);
    assert_eq!(held.record.outcomes, [Outcome::Attempted, Outcome::Held]);
    assert_eq!(held.record.delivered, 0);
    assert_eq!(held.record.filter_revision, 2);
    let captured = pipe.history().public(w.network, held.record.id, w.now)?;
    assert_eq!(captured.held_text.as_deref(), Some("pending"));
    let masked = w.run(&mut pipe, &w.message(Route::Public, "m.а.s.k"), &[]);
    assert_eq!(masked.displayed[0].display.text, "***");
    assert_eq!(
        masked.displayed[0].display.presentation,
        Presentation::Modified
    );
    let denied = w.run(&mut pipe, &w.message(Route::Public, "stop"), &[]);
    rejected(&denied, Rejection::Filtered("Filtered".into()));
    Ok(())
}

#[test]
fn evidence_names_only_acknowledged_recipients_and_preserves_signed_original() -> Result {
    let mut w = World::new();
    let plain = w.candidates[0];
    let second = PlayerRef::generate();
    let failed = PlayerRef::generate();
    w.candidates.extend([second, failed]);
    let mut pipe = Pipeline::new(w.network, config())?;
    let mut msg = w.message(Route::Public, "original");
    msg.origin = Origin::Verified {
        epoch: w.facts.epoch.ok_or("missing epoch")?,
        index: 1,
        body_digest: *blake3::hash(msg.raw.as_bytes()).as_bytes(),
        signature_digest: [4; 32],
    };
    let mut attempted = Vec::new();
    let result = pipe.dispatch(&msg, &w.facts, Enforcement::Snapshot(&[]), &w, w.now, |d| {
        attempted.push(d.clone());
        d.recipient != failed
    });
    assert_eq!(attempted.len(), 3);
    assert_eq!(result.record.delivered, 2);
    for outcome in [
        Outcome::Attempted,
        Outcome::DeliveryFailed,
        Outcome::Delivered,
    ] {
        assert!(result.record.outcomes.contains(&outcome));
    }
    assert!(!result.record.outcomes.contains(&Outcome::Transformed));
    let history = pipe.history();
    assert_eq!(history.records(w.network, 1, w.now)?[0], result.record);
    let evidence = history.public(w.network, result.record.id, w.now)?;
    assert!(evidence.dispatch.displayed == result.displayed);
    // Everybody gets the message as written, with its signature intact.
    let [shown] = result.displayed.as_slice() else {
        return Err("expected one variant".into());
    };
    assert_eq!(shown.recipients, [plain, second]);
    assert_eq!(shown.display.text, "original");
    assert_eq!(shown.display.presentation, Presentation::PreserveOriginal);
    assert!(attempted.iter().all(|d| d.display == shown.display));
    msg.raw = "edited".into();
    let edited = w.run(&mut pipe, &msg, &[]);
    assert_eq!(edited.record.delivered, 3);
    assert!(
        edited
            .displayed
            .iter()
            .all(|d| d.display.presentation == Presentation::Modified)
    );
    msg.client_timestamp = None;
    rejected(&w.run(&mut pipe, &msg, &[]), Rejection::Invalid);
    Ok(())
}

#[test]
fn invalid_cancelled_or_stale_messages_never_dispatch() -> Result {
    let w = World::new();
    let mut pipe = Pipeline::new(w.network, config())?;
    let mut msg = w.message(Route::Public, "sample");
    for origin in [
        Origin::Invalid,
        Origin::Cancelled,
        Origin::Verified {
            epoch: SessionEpoch::generate(),
            index: 1,
            body_digest: *blake3::hash(msg.raw.as_bytes()).as_bytes(),
            signature_digest: [4; 32],
        },
    ] {
        msg.origin = origin;
        rejected(&w.run(&mut pipe, &msg, &[]), Rejection::Invalid);
    }
    msg.origin = Origin::Unsigned;
    msg.sender = PlayerRef::generate();
    rejected(&w.run(&mut pipe, &msg, &[]), Rejection::Invalid);
    Ok(())
}

#[test]
fn edge_checks_the_live_projection_and_refuses_a_stale_or_missing_view() -> Result {
    use atoll_moderation::{
        edge::EdgeCache,
        feed::{Projection, Snapshot},
    };
    let mut w = World::new();
    let dir = tempfile::tempdir()?;
    let mut edge = EdgeCache::open(
        atoll_store::Store::open(dir.path())?,
        w.network,
        Duration::from_secs(30),
    )?;
    let mut pipe = Pipeline::new(w.network, config())?;
    let probe = |w: &World, edge: &mut EdgeCache, pipe: &mut Pipeline| {
        pipe.dispatch(
            &w.message(Route::Reply, "test"),
            &w.facts,
            Enforcement::Edge(edge),
            w,
            w.now,
            |_| true,
        )
    };
    rejected(&probe(&w, &mut edge, &mut pipe), Rejection::Restricted);
    for (revision, restrictions) in [(1, vec![w.mute("direct")]), (2, vec![])] {
        edge.install(Snapshot {
            network: w.network,
            head: revision,
            retired: 0,
            as_of: w.now,
            policies: [(
                w.facts.subject,
                Projection {
                    revision,
                    restrictions,
                    ban_partner: None,
                },
            )]
            .into(),
        })?;
        let sent = probe(&w, &mut edge, &mut pipe);
        assert_eq!(sent.record.delivered, u32::from(revision == 2));
    }
    edge.disconnect();
    w.now = w.now.checked_add(Duration::from_secs(30)).ok_or("time")?;
    rejected(&probe(&w, &mut edge, &mut pipe), Rejection::Restricted);
    Ok(())
}

#[test]
fn aliases_and_policy_reload_preserve_duplicate_and_quota_debt() -> Result {
    use atoll_types::chat::limits::LimitReason;
    let w = World::new();
    let mut initial = config();
    for channel in &mut initial.channels {
        channel.limits.player.burst = 2;
    }
    let mut pipe = Pipeline::new(w.network, initial.clone())?;
    let direct = w.message(Route::Direct(w.candidates[0]), "café");
    assert_eq!(w.run(&mut pipe, &direct, &[]).record.delivered, 1);
    initial.revision = 1;
    pipe.install(initial)?;
    rejected(
        &w.run(&mut pipe, &w.message(Route::Reply, "C.а.F.E"), &[]),
        Rejection::Limited(LimitReason::Duplicate),
    );
    rejected(
        &w.run(&mut pipe, &w.message(Route::Public, "different"), &[]),
        Rejection::Limited(LimitReason::Player),
    );
    Ok(())
}

#[test]
fn a_mask_rule_reaches_every_recipient_alike_even_if_one_send_fails() -> Result {
    let mut w = World::new();
    let reached = w.candidates[0];
    let failed = PlayerRef::generate();
    w.candidates.push(failed);
    let mut config = config();
    config.filters[0].rules.push(Rule {
        matcher: Matcher::Exact("sample".into()),
        action: Action::Mask,
    });
    let mut pipe = Pipeline::new(w.network, config)?;
    let mut attempted = Vec::new();
    let result = pipe.dispatch(
        &w.message(Route::Public, "sample"),
        &w.facts,
        Enforcement::Snapshot(&[]),
        &w,
        w.now,
        |send| {
            attempted.push(send.display.text.clone());
            send.recipient != failed
        },
    );
    assert_eq!(attempted, ["***", "***"]);
    assert_eq!(
        result.record.outcomes,
        [
            Outcome::Attempted,
            Outcome::Transformed,
            Outcome::DeliveryFailed,
            Outcome::Delivered
        ]
    );
    assert_eq!(result.displayed.len(), 1);
    assert_eq!(result.displayed[0].recipients, [reached]);
    Ok(())
}

#[test]
fn hidden_reply_targets_have_the_same_feedback_as_absent_ones_even_on_repeats() -> Result {
    let mut w = World::new();
    w.hidden = Some((w.facts.subject, w.candidates[0]));
    let mut config = config();
    config.filters[0].rules.push(Rule {
        matcher: Matcher::Exact("sample".into()),
        action: Action::Hold,
    });
    let mut pipe = Pipeline::new(w.network, config)?;
    let message = w.message(Route::Reply, "sample");
    for target in [w.reply, w.reply, None] {
        w.reply = target;
        rejected(&w.run(&mut pipe, &message, &[]), Rejection::Unavailable);
    }
    Ok(())
}

#[test]
fn a_player_learns_about_their_own_mutes_and_never_about_a_neighbours() -> Result {
    use atoll_moderation::{
        edge::EdgeCache,
        feed::{Projection, Snapshot},
        policy,
    };
    let mut w = World::new();
    let address = "192.0.2.7".parse()?;
    w.facts.addresses = policy::address_tokens(&[7; 32], w.network, address);
    let dir = tempfile::tempdir()?;
    let mut edge = EdgeCache::open(
        atoll_store::Store::open(dir.path())?,
        w.network,
        Duration::from_secs(30),
    )?;
    let end = w.now.checked_add(Duration::from_secs(600)).ok_or("time")?;
    let own = Restriction {
        expires_at: Some(end),
        ..w.mute("public")
    };
    let neighbour = PlayerRef::generate();
    let shared = Restriction {
        subject: neighbour,
        address: Some(policy::address_range(&[7; 32], w.network, address, 32)?),
        ..w.mute("party")
    };
    let projection = |term: &Restriction| Projection {
        revision: 1,
        restrictions: vec![term.clone()],
        ban_partner: None,
    };
    edge.install(Snapshot {
        network: w.network,
        head: 2,
        retired: 0,
        as_of: w.now,
        policies: [
            (w.facts.subject, projection(&own)),
            (neighbour, projection(&shared)),
        ]
        .into(),
    })?;

    let known = edge.mutes(&w.facts, w.now);
    assert_eq!(known.len(), 1);
    assert_eq!((known[0].id, known[0].until), (own.id, Some(end)));
    assert_eq!(known[0].message, "Muted");
    // The neighbour's mute is enforced all the same.
    let mut party = w.facts.clone();
    party.check = Check::Chat {
        channel: "party".into(),
    };
    assert!(!edge.check(&party, w.now)?.policy.allowed);
    assert!(edge.mutes(&w.facts, end).is_empty());
    Ok(())
}
