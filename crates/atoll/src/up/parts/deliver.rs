//! Source adapters. Only these paths can submit a subscribed event to the
//! engine. Revalidate live evidence in the same writer as the receipt.
use std::{
    collections::BTreeMap,
    sync::atomic::{AtomicUsize, Ordering},
    thread,
    time::{Duration, Instant},
};

use atoll_auth::players::{Subject, console::reference};
use atoll_control::{
    ConfirmedRound, ROUND_CONFIRMED, RoundNotice, round_deliveries,
    settlement::{
        Answer, Caller, DeliveryRequest, Pins, Trigger, clock, failures,
        interaction::{Interaction, Interactions},
        publication::History,
        receipts, records,
    },
    verify_round,
};
use atoll_part::{ActiveSet, KeyKind, Kind};
use atoll_store::{Error, Event, Result, Storage, WriteTx};
use atoll_types::{ApiError, PlayerId, players::PlayerRef};
use serde_json::json;

use super::{
    Host, Turn, access, denied,
    effects::{self, Published},
    entries, gate, invalid, recipe, unavailable,
};

/// Only recipes addressing an enrolment fan out across entries. Others see
/// a participant once, including a player with no enrolled entries.
fn family(active: &ActiveSet, consumer: &str) -> Result<Option<String>> {
    let mut selected: Option<String> = None;
    let (owner, _) = active.contribution(consumer).ok_or_else(invalid)?;
    let recipe = owner.documents.recipes.get(consumer).ok_or_else(invalid)?;
    for ty in recipe.inputs.values() {
        if active
            .contribution(ty)
            .is_some_and(|(_, item)| matches!(item.kind, Kind::Type {}))
        {
            if selected.as_ref().is_some_and(|old| old != ty) {
                return Err(invalid());
            }
            selected = Some(ty.clone());
        }
    }
    for step in recipe::steps(active, consumer)? {
        if step == "atoll.notify"
            || active
                .contribution(&step)
                .is_some_and(|(_, item)| matches!(item.kind, Kind::Fact {}))
        {
            continue;
        }
        let (_, _, function) = access::function(active, &step)?;
        let mut bind = |state: &str, bindings: &BTreeMap<String, String>| -> Result<()> {
            let (_, item) = active.contribution(state).ok_or_else(invalid)?;
            let Kind::State { key, .. } = &item.kind else {
                return Err(invalid());
            };
            for field in key.iter().filter(|k| {
                k.kind == KeyKind::Entry
                    && bindings.get(&k.name).is_some_and(|v| v == "event.entry")
            }) {
                let family = field.definition.as_ref().ok_or_else(invalid)?;
                if selected.as_ref().is_some_and(|old| old != family) {
                    return Err(invalid());
                }
                selected = Some(family.clone());
            }
            Ok(())
        };
        for read in function.reads.values() {
            bind(&read.state, &read.key)?;
        }
        for usage in function.facts.values() {
            let (owner, _) = active.contribution(&usage.fact).ok_or_else(invalid)?;
            let fact = owner.documents.facts.get(&usage.fact).ok_or_else(invalid)?;
            bind(&fact.state, &usage.key)?;
        }
    }
    Ok(selected)
}

struct Occurrence<'a> {
    event: &'a Trigger,
    caller: Caller,
    subject: Option<PlayerRef>,
    pins: Option<&'a Pins>,
}

/// Deliver to everybody and report the first error at the end. One player who
/// cannot be served must not cost the others their event. The receipts make
/// the next try reach only those who are missing. Without a free place none
/// of the others gets one either, so do not let each of them wait for it.
fn everyone<T>(
    all: impl IntoIterator<Item = T>,
    mut deliver: impl FnMut(T) -> Result<()>,
) -> Result<()> {
    let mut first = Ok(());
    for one in all {
        match deliver(one) {
            Err(error) if gate::busy(&error) => return Err(error),
            result => first = first.and(result),
        }
    }
    first
}

// Keep the order within each provider. A blocked guest must not use up a
// different provider's visit deadline. Use the existing blocking worker for
// a single provider, and at most three additional workers for a shared click.
fn fan_out<T: Sync, R: Send>(jobs: &[T], run: impl Fn(&T) -> R + Sync) -> Result<Vec<R>> {
    let next = AtomicUsize::new(0);
    let drain = || {
        let mut results = Vec::new();
        loop {
            let i = next.fetch_add(1, Ordering::Relaxed);
            let Some(job) = jobs.get(i) else { break };
            results.push((i, run(job)));
        }
        results
    };
    thread::scope(|scope| {
        let mut workers = Vec::new();
        for _ in 1..jobs.len().min(4) {
            if let Ok(worker) = thread::Builder::new().spawn_scoped(scope, drain) {
                workers.push(worker);
            }
        }
        let mut results = drain();
        for worker in workers {
            results.extend(worker.join().map_err(|_| unavailable())?);
        }
        results.sort_unstable_by_key(|(i, _)| *i);
        Ok(results.into_iter().map(|(_, result)| result).collect())
    })
}

impl Occurrence<'_> {
    fn request(&self, host: &Host, active: &ActiveSet, consumer: &str) -> DeliveryRequest {
        DeliveryRequest {
            network: host.network,
            generation: active.generation(),
            consumer: consumer.to_owned(),
            trigger: self.event.clone(),
            caller: self.caller.clone(),
            subject: self.subject,
            pins: self.pins.cloned(),
            arguments: json!({}),
        }
    }
}

impl Host {
    fn settle(
        &self,
        active: &ActiveSet,
        request: &DeliveryRequest,
        recipient: Option<PlayerId>,
        history: &History,
        turn: Turn,
        verify: impl Fn(&WriteTx) -> Result<()>,
    ) -> Result<Answer> {
        let until = Instant::now() + Duration::from_secs(5);
        loop {
            let prepared = self.prepare_after(active, request, history, turn)?;
            let result = self.store.write(|tx| {
                verify(tx)?;
                let first = receipts::replay(tx, request)?.is_none();
                Ok((prepared.commit(tx)?, first))
            });
            match result {
                Err(Error::Conflict { .. }) if Instant::now() < until => continue,
                Err(error) => return Err(error),
                Ok((answer, first)) => {
                    if first && let Some(player) = recipient {
                        for key in &answer.messages {
                            if let Some((id, name)) = key.split_once(':')
                                && let Some(owner) = active.part(id)
                                && let Ok(text) = effects::message(owner, name)
                            {
                                // Best effort while connected. Never replay a payment
                                // or roll back a receipt because the player moved.
                                self.switches.tell(player.0, text);
                            }
                        }
                    }
                    return Ok(answer);
                }
            }
        }
    }

    fn interaction(&self, click: &Interaction) -> Result<Vec<String>> {
        if click.network != self.network {
            return Err(denied());
        }
        let active = self.active()?;
        let original = self.store.read(|tx| {
            Ok(records::enrolments(tx, self.network, click.player)?
                .into_iter()
                .find(|p| p.root.id == click.pins.root.id))
        })?;
        let pins = original.as_ref().unwrap_or(&click.pins);
        if pins.family != click.pins.family {
            return Err(denied());
        }
        let input = Occurrence {
            event: &click.event,
            caller: Caller::Player(click.player),
            subject: Some(click.player),
            pins: Some(pins),
        };
        let mut groups = BTreeMap::<String, Vec<String>>::new();
        for consumer in recipe::listeners(&active, &click.event.kind, click.event.version) {
            let (owner, _) = active.contribution(&consumer).ok_or_else(invalid)?;
            groups
                .entry(owner.manifest.id.clone())
                .or_default()
                .push(consumer);
        }
        let groups: Vec<_> = groups.into_iter().collect();
        // The player waits once, however many recipes hear this click.
        let turn = Turn::of(&input.caller);
        let answers = fan_out(&groups, |(_, consumers)| {
            let mut messages = Vec::new();
            let mut matched = false;
            let mut failure = None;
            for consumer in consumers {
                match family(&active, consumer) {
                    Ok(Some(name)) if name != pins.family => continue,
                    Err(error) => {
                        failure = Some(error);
                        continue;
                    }
                    _ => {}
                }
                matched = true;
                let request = input.request(self, &active, consumer);
                match self.settle(
                    &active,
                    &request,
                    Some(click.recipient),
                    &History::default(),
                    turn,
                    |tx| click.recheck(tx).map_err(Into::into),
                ) {
                    Ok(answer) => messages.extend(answer.messages),
                    Err(error) => failure = Some(error),
                }
            }
            failure.map_or(Ok(matched.then_some(messages)), Err)
        })?;
        let mut messages = Vec::new();
        let mut failure = None;
        let mut outcomes = Vec::new();
        for ((id, _), result) in groups.into_iter().zip(answers) {
            let success = result.is_ok();
            match result {
                Ok(None) => continue,
                Ok(Some(keys)) => messages.extend(keys),
                Err(error) => {
                    // A crowd is no fault of the part. The player reads it.
                    let busy = gate::busy(&error);
                    failure = Some(error);
                    if busy {
                        continue;
                    }
                }
            }
            outcomes.push((id, success));
        }
        if outcomes.is_empty() {
            return Err(failure.unwrap_or_else(unavailable));
        }
        self.store.write(|tx| {
            for (id, success) in outcomes {
                if success {
                    failures::clear(tx, self.network, &id, active.generation(), None)?
                } else {
                    failures::record(tx, self.network, &id, active.generation(), None)?
                }
            }
            Ok(())
        })?;
        failure.map_or(Ok(messages), Err)
    }

    pub(super) fn wake(&self, alarm: &clock::Alarm) -> Result<()> {
        let active = self.active()?;
        let event = Trigger {
            id: alarm.id.clone(),
            kind: clock::EVENT.into(),
            version: 1,
            source: "atoll.clock".into(),
            occurred_at: alarm.at,
            body: alarm.event_body(),
            proof: None,
        };
        let input = Occurrence {
            event: &event,
            caller: Caller::Clock,
            subject: None,
            pins: alarm.pins.as_ref(),
        };
        let mut plans = Vec::new();
        for id in recipe::listeners(&active, &event.kind, event.version) {
            let (owner, _) = active.contribution(&id).ok_or_else(invalid)?;
            if owner.manifest.id == alarm.part {
                plans.push(self.prepare_in(&active, &input.request(self, &active, &id))?);
            }
        }
        if plans.is_empty() {
            return Err(unavailable());
        }
        self.store.write(|tx| {
            clock::ack(tx, alarm)?;
            for plan in plans {
                plan.commit(tx)?;
            }
            Ok(())
        })
    }

    fn participant(
        &self,
        active: &ActiveSet,
        consumer: &str,
        round: &ConfirmedRound,
    ) -> Result<()> {
        let identity = Subject {
            network: self.network,
            player: round.player,
        };
        let (subject, enrolled) = self.store.read(|tx| {
            let player = reference(tx, identity)?;
            Ok((player, records::enrolments(tx, self.network, player)?))
        })?;
        let deliver = |pins: Option<&Pins>| {
            let occurrence = Occurrence {
                event: &round.event,
                caller: Caller::Part("atoll.round".into()),
                subject: Some(subject),
                pins,
            };
            self.settle(
                active,
                &occurrence.request(self, active, consumer),
                Some(round.player),
                &History::default(),
                Turn::of(&occurrence.caller),
                |tx| {
                    verify_round(tx, round)?;
                    if reference(tx, identity)? != subject {
                        return Err(denied());
                    }
                    if let Some(pins) = pins
                        && !records::enrolments(tx, self.network, subject)?.contains(pins)
                    {
                        return Err(denied());
                    }
                    Ok(())
                },
            )
            .map(drop)
        };
        if let Some(kind) = family(active, consumer)? {
            let enrolled = enrolled.iter().filter(|pins| pins.family == kind);
            everyone(enrolled, |pins| deliver(Some(pins)))
        } else {
            deliver(None)
        }
    }

    pub(super) fn dispatch(&self, active: &ActiveSet, part: &str, event: &Event) -> Result<()> {
        let owner = active.part(part).ok_or_else(denied)?;
        let listeners = |kind: &str, version: u32| {
            recipe::listeners(active, kind, version)
                .into_iter()
                .filter(|id| owner.documents.recipes.contains_key(id))
                .collect::<Vec<_>>()
        };
        let deliver = |trigger: &Trigger, pins: Option<&Pins>, history: &History| -> Result<()> {
            everyone(listeners(&trigger.kind, trigger.version), |consumer| {
                if let Some(kind) = family(active, &consumer)?
                    && pins.is_none_or(|p| p.family != kind)
                {
                    return Ok(());
                }
                let occurrence = Occurrence {
                    event: trigger,
                    caller: Caller::Part(trigger.source.clone()),
                    subject: None,
                    pins,
                };
                self.settle(
                    active,
                    &occurrence.request(self, active, &consumer),
                    None,
                    history,
                    Turn::of(&occurrence.caller),
                    |_| Ok(()),
                )
                .map(drop)
            })
        };
        match event.topic.as_str() {
            ROUND_CONFIRMED => {
                let notice: RoundNotice = serde_json::from_value(event.payload.clone())?;
                if notice.network != self.network {
                    return Ok(());
                }
                let subscribers = listeners("atoll.round.confirmed", 1);
                if subscribers.is_empty() {
                    return Ok(());
                }
                let rounds = round_deliveries(&self.store, notice)?;
                return everyone(&rounds, |round| {
                    everyone(&subscribers, |consumer| {
                        self.participant(active, consumer, round)
                    })
                });
            }
            entries::TOPIC => {
                if listeners("atoll.entry.released", 1).is_empty()
                    && listeners("atoll.entry.retired", 1).is_empty()
                {
                    return Ok(());
                }
                let changes = entries::deliveries(&self.store, self.network, event)?;
                return everyone(&changes, |(event, pins)| {
                    deliver(event, Some(pins), &History::default())
                });
            }
            effects::PUBLISHED => {
                let published: Published = serde_json::from_value(event.payload.clone())?;
                if published.network != self.network
                    || listeners(&published.kind, published.version).is_empty()
                {
                    return Ok(());
                }
                let (provider, _) = active.contribution(&published.kind).ok_or_else(denied)?;
                let definition = provider
                    .documents
                    .definitions
                    .get(&published.kind)
                    .ok_or_else(invalid)?;
                if definition.version != published.version
                    || provider.manifest.id != published.source
                {
                    return Err(denied());
                }
                effects::validate(&definition.json_schema, &published.body)?;
                let trigger = Trigger {
                    id: published.id.to_string(),
                    kind: published.kind,
                    version: published.version,
                    source: published.source,
                    occurred_at: published.occurred_at,
                    body: published.body,
                    proof: None,
                };
                deliver(&trigger, None, &published.history)?;
            }
            _ => {}
        }
        Ok(())
    }
}

impl Interactions for Host {
    fn handle(&self, interaction: &Interaction) -> std::result::Result<Vec<String>, ApiError> {
        self.interaction(interaction).map_err(Into::into)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Mutex, mpsc};

    #[test]
    fn a_player_who_cannot_be_served_costs_the_others_nothing() {
        let mut served = Vec::new();
        let result = everyone([1, 2, 3, 4], |player| match player {
            1 => Err(denied()),
            3 => Err(unavailable()),
            _ => {
                served.push(player);
                Ok(())
            }
        });
        assert_eq!(served, [2, 4]);
        let Err(Error::Rejected(first)) = result else {
            panic!("the event has to stay on the list");
        };
        assert_eq!(first.code, atoll_types::ErrorCode::Forbidden);
    }

    #[test]
    fn one_listener_can_finish_while_another_is_still_waiting() -> Result<()> {
        let (send, receive) = mpsc::sync_channel(1);
        let receive = Mutex::new(receive);
        let results = fan_out(&["waiting", "ready"], |&name| {
            if name == "waiting" {
                receive
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(10))
                    .unwrap();
            } else {
                send.send(()).unwrap();
            }
            name
        })?;
        assert_eq!(results, ["waiting", "ready"]);
        Ok(())
    }
}
