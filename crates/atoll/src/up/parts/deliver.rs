//! Source adapters. Only these paths can submit a subscribed event to the
//! engine. Revalidate live evidence in the same writer as the receipt.
use std::{
    collections::BTreeMap,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::atomic::{AtomicUsize, Ordering},
    thread,
    time::{Duration, Instant},
};

use atoll_auth::players::{Subject, console::reference};
use atoll_control::{
    ConfirmedRound, ListView, ROUND_CONFIRMED, RoundNotice, round_deliveries,
    settlement::{
        Answer, Caller, DeliveryRequest, Pins, Trigger, clock,
        failures::{self, Missing},
        interaction::{Interaction, Interactions, Reading},
        publication::History,
        receipts, records,
    },
    verify_round,
};
use atoll_part::{ActiveSet, KeyKind, Kind};
use atoll_store::{BlobId, Error, Event, ReadTransaction, Result, Storage, WriteTx, parts::SETS};
use atoll_types::{ApiError, ErrorCode, PlayerId, players::PlayerRef};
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

/// Let a panic be the failure of its own delivery and of nothing else.
pub(super) fn guarded<T>(deliver: impl FnOnce() -> Result<T>) -> Result<T> {
    catch_unwind(AssertUnwindSafe(deliver)).unwrap_or_else(|_| Err(unavailable()))
}

/// Everybody an event is for. One player who cannot be served must not cost
/// the others their event, and waits alone for the next try.
struct Everyone<'a> {
    /// Who an earlier try left out. Nobody else has a claim to the event.
    open: Option<&'a Missing>,
    missing: Missing,
    busy: bool,
    /// Somebody could not even be named, so the event stays as a whole.
    unknown: Option<Error>,
}

impl<'a> Everyone<'a> {
    fn new(open: Option<&'a Missing>) -> Self {
        Self {
            open,
            missing: Missing::default(),
            busy: false,
            unknown: None,
        }
    }

    fn serve(&mut self, recipe: &str, id: BlobId, deliver: impl FnOnce() -> Result<()>) {
        if self.open.is_some_and(|open| !open.names.contains(&id)) {
            return;
        }
        // Without a free place none of the others gets one either, so do not
        // let each of them wait for it.
        if !self.busy {
            match guarded(deliver) {
                Ok(()) => return,
                Err(error) => self.busy = gate::busy(&error),
            }
        }
        self.missing.names.insert(id);
        self.missing.recipes.insert(recipe.to_owned());
    }

    fn named<T>(&mut self, found: Result<T>) -> Option<T> {
        match found {
            Ok(found) => Some(found),
            Err(error) => {
                self.unknown.get_or_insert(error);
                None
            }
        }
    }

    fn left(self) -> Result<Missing> {
        self.unknown.map_or(Ok(self.missing), Err)
    }
}

/// A recipe that hears an event, with the family of entries it is about.
struct Listener {
    recipe: String,
    family: Option<String>,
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
    /// Send the messages of a saved delivery. Best effort while connected.
    /// Never replay a payment or roll back a receipt because the player moved.
    pub(super) fn show(&self, active: &ActiveSet, player: PlayerId, messages: &[String]) {
        for key in messages {
            if let Some((id, name)) = key.split_once(':')
                && let Some(owner) = active.part(id)
                && let Ok(text) = effects::message(owner, name)
            {
                self.switches.tell(player.0, text);
            }
        }
    }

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
                        self.show(active, player, &answer.messages);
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
        let event = &click.event;
        let word = event.body["action"].as_str();
        let clicked = word.map(|word| (word, pins.family.as_str()));
        for consumer in recipe::listeners(&active, &event.kind, event.version, clicked) {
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
        failures::clicked(&self.store, self.network, active.generation(), &outcomes)?;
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
        for id in recipe::listeners(&active, &event.kind, event.version, None) {
            let (owner, _) = active.contribution(&id).ok_or_else(invalid)?;
            if owner.manifest.id == alarm.part {
                plans.push(self.prepare_in(&active, &input.request(self, &active, &id))?);
            }
        }
        if plans.is_empty() {
            return self.unheard(&active, alarm);
        }
        self.store.write(|tx| {
            clock::ack(tx, alarm)?;
            for plan in plans {
                plan.commit(tx)?;
            }
            Ok(())
        })
    }

    // A part that is off or broken can hear its alarm when it is back. One that
    // runs has lost the recipe in an update, so nobody will ever hear it.
    fn unheard(&self, active: &ActiveSet, alarm: &clock::Alarm) -> Result<()> {
        if !active.parts().any(|part| part.manifest.id == alarm.part) {
            return Err(unavailable());
        }
        self.store.write(|tx| {
            let set = tx.get(SETS, &self.network)?;
            if set.is_none_or(|set| set.value.generation != active.generation()) {
                return Err(denied());
            }
            clock::ack(tx, alarm)?;
            failures::lose(tx, &(self.network, alarm.part.clone()))
        })
    }

    // One recipe and one player of a round. Only entries that the player took
    // up before the round count, however late it arrives here.
    fn participant(
        &self,
        active: &ActiveSet,
        listener: &Listener,
        round: &ConfirmedRound,
        position: u64,
        all: &mut Everyone<'_>,
    ) -> Result<()> {
        let identity = Subject {
            network: self.network,
            player: round.player,
        };
        let found = self.store.read(|tx| match reference(tx, identity) {
            Ok(player) => {
                let entries = records::enrolled(tx, self.network, player, position)?;
                Ok(Some((player, entries)))
            }
            // Everything of this player was erased since the round.
            Err(error) if error.code == ErrorCode::Conflict => Ok(None),
            Err(error) => Err(error.into()),
        })?;
        let Some((subject, enrolled)) = found else {
            return Ok(());
        };
        let entries: Vec<_> = match &listener.family {
            Some(kind) => {
                let entries = enrolled.iter().filter(|pins| pins.family == *kind);
                entries.map(Some).collect()
            }
            None => vec![None],
        };
        for pins in entries {
            let occurrence = Occurrence {
                event: &round.event,
                caller: Caller::Part("atoll.round".into()),
                subject: Some(subject),
                pins,
            };
            let request = occurrence.request(self, active, &listener.recipe);
            let verify = |tx: &WriteTx| -> Result<()> {
                verify_round(tx, round)?;
                if reference(tx, identity)? != subject {
                    return Err(denied());
                }
                if let Some(pins) = pins {
                    let now = records::enrolled(tx, self.network, subject, position)?;
                    if !now.contains(pins) {
                        return Err(denied());
                    }
                }
                Ok(())
            };
            let history = History::default();
            all.serve(&listener.recipe, receipts::id(&request)?, || {
                self.settle_once(active, &request, Some(round.player), &history, verify)
            });
        }
        Ok(())
    }

    // An event is repeated as a whole after a restart. Whoever has its
    // receipt needs no other answer, so this costs no commit.
    fn settle_once(
        &self,
        active: &ActiveSet,
        request: &DeliveryRequest,
        recipient: Option<PlayerId>,
        history: &History,
        verify: impl Fn(&WriteTx) -> Result<()>,
    ) -> Result<()> {
        let id = receipts::id(request)?;
        let network = self.network;
        if self.store.read(|tx| receipts::served(tx, network, id))? {
            return Ok(());
        }
        let turn = Turn::of(&request.caller);
        self.settle(active, request, recipient, history, turn, verify)
            .map(drop)
    }

    /// Deliver an event to everybody it is for, or to those whom an earlier
    /// try left out. The answer names whoever still misses it. An error says
    /// that not everybody could be found.
    pub(super) fn dispatch(
        &self,
        active: &ActiveSet,
        part: &str,
        event: &Event,
        open: Option<&Missing>,
    ) -> Result<Missing> {
        let owner = active.part(part).ok_or_else(denied)?;
        let mut all = Everyone::new(open);
        let listeners = |kind: &str, version: u32, all: &mut Everyone<'_>| -> Vec<Listener> {
            recipe::listeners(active, kind, version, None)
                .into_iter()
                .filter(|id| owner.documents.recipes.contains_key(id))
                .filter_map(|recipe| {
                    let family = all.named(family(active, &recipe))?;
                    Some(Listener { recipe, family })
                })
                .collect()
        };
        // Neither of these events names a player.
        let deliver = |listeners: &[Listener],
                       trigger: &Trigger,
                       pins: Option<&Pins>,
                       history: &History,
                       all: &mut Everyone<'_>|
         -> Result<()> {
            for Listener { recipe, family } in listeners {
                if family
                    .as_ref()
                    .is_some_and(|kind| pins.is_none_or(|p| p.family != *kind))
                {
                    continue;
                }
                let occurrence = Occurrence {
                    event: trigger,
                    caller: Caller::Part(trigger.source.clone()),
                    subject: None,
                    pins,
                };
                let request = occurrence.request(self, active, recipe);
                all.serve(recipe, receipts::id(&request)?, || {
                    self.settle_once(active, &request, None, history, |_| Ok(()))
                });
            }
            Ok(())
        };
        match event.topic.as_str() {
            ROUND_CONFIRMED => {
                let notice: RoundNotice = serde_json::from_value(event.payload.clone())?;
                if notice.network != self.network {
                    return Ok(Missing::default());
                }
                let subscribers = listeners("atoll.round.confirmed", 1, &mut all);
                if subscribers.is_empty() {
                    return all.left();
                }
                for round in &round_deliveries(&self.store, notice)? {
                    for listener in &subscribers {
                        let found = self.participant(active, listener, round, event.seq, &mut all);
                        all.named(found);
                    }
                }
            }
            entries::TOPIC => {
                let released = listeners("atoll.entry.released", 1, &mut all);
                let retired = listeners("atoll.entry.retired", 1, &mut all);
                if released.is_empty() && retired.is_empty() {
                    return all.left();
                }
                let history = History::default();
                for (change, pins) in &entries::deliveries(&self.store, self.network, event)? {
                    let listeners = match change.kind.as_str() {
                        "atoll.entry.released" => &released,
                        _ => &retired,
                    };
                    deliver(listeners, change, Some(pins), &history, &mut all)?;
                }
            }
            effects::PUBLISHED => {
                let published: Published = serde_json::from_value(event.payload.clone())?;
                if published.network != self.network {
                    return Ok(Missing::default());
                }
                let listeners = listeners(&published.kind, published.version, &mut all);
                if listeners.is_empty() {
                    return all.left();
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
                deliver(&listeners, &trigger, None, &published.history, &mut all)?;
            }
            _ => {}
        }
        all.left()
    }
}

impl Interactions for Host {
    fn read(&self, reading: &Reading) -> std::result::Result<ListView, ApiError> {
        self.list(reading).map_err(Into::into)
    }

    fn handle(&self, interaction: &Interaction) -> std::result::Result<Vec<String>, ApiError> {
        self.interaction(interaction).map_err(Into::into)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Mutex, mpsc};

    #[test]
    fn a_player_who_cannot_be_served_waits_alone_for_the_next_try() {
        let id = |player: u8| BlobId::digest(&[player]);
        let left = |players: &[u8]| Missing {
            names: players.iter().map(|player| id(*player)).collect(),
            recipes: ["trail.after".to_owned()].into(),
        };
        let round = |players: &[u8], open: Option<&Missing>, fails: &dyn Fn(u8) -> Result<()>| {
            let mut asked = Vec::new();
            let mut all = Everyone::new(open);
            for &player in players {
                all.serve("trail.after", id(player), || {
                    asked.push(player);
                    fails(player)
                });
            }
            (asked, all.left().unwrap())
        };
        let (asked, missing) = round(&[1, 2, 3, 4], None, &|player| match player {
            1 => Err(denied()),
            3 => panic!("this delivery does not end well"),
            _ => Ok(()),
        });
        assert_eq!(asked, [1, 2, 3, 4]);
        assert_eq!(missing, left(&[1, 3]));

        // Number 5 came later, and 1 has left. Neither of them is asked.
        let (asked, missing) = round(&[2, 3, 4, 5], Some(&missing), &|_| Ok(()));
        assert_eq!(asked, [3]);
        assert_eq!(missing, Missing::default());

        // Without a free place the rest waits for the next try unasked.
        let busy = |player| match player {
            2 => Err(gate::crowded()),
            _ => Ok(()),
        };
        let (asked, missing) = round(&[1, 2, 3, 4], None, &busy);
        assert_eq!(asked, [1, 2]);
        assert_eq!(missing, left(&[2, 3, 4]));

        // Nobody knows who else was meant, so the event stays as a whole.
        let mut all = Everyone::new(None);
        assert!(all.named(Err::<(), _>(denied())).is_none());
        all.serve("trail.after", id(1), || Ok(()));
        assert!(all.left().is_err());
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
