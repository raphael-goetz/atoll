//! A round without a server: the bots walk through empty space, tick by tick,
//! so equal input gives equal effects.

mod interaction;

use std::collections::BTreeMap;

use atoll_game_host::{Effect, EndReason, GameHost, GameMatch, MatchError, MatchStatus};
use atoll_ops::games::{Act, Moment, MomentKind, Part, Scenario, Step, clip};
use interaction::{Arena, Body, describe_action, describe_cue, describe_input};
use uuid::Uuid;

/// Longest simulated round.
pub(super) const TICKS: u64 = 250_000;
/// Blocks per tick, as fast as the bots on a server.
pub(super) const PACE: f64 = 0.25;
/// Most messages a bot remembers.
const MESSAGES: usize = 20_000;

/// The round could not be played to its end.
#[derive(Debug)]
pub(super) struct Fault {
    pub(super) detail: String,
    pub(super) limit: Option<String>,
}

impl Fault {
    pub(super) fn ended(reason: &EndReason) -> Self {
        let limited = matches!(
            reason,
            EndReason::FuelExhausted { .. } | EndReason::MemoryLimit { .. }
        );
        Self {
            detail: reason.to_string(),
            limit: limited.then(|| reason.to_string()),
        }
    }

    pub(super) fn start(error: MatchError) -> Self {
        match error {
            MatchError::Ended(reason) => Self::ended(&reason),
            other => Self {
                detail: other.to_string(),
                limit: None,
            },
        }
    }
}

/// A round that ended by itself.
#[derive(Debug, Eq, PartialEq)]
pub(super) struct Round {
    pub(super) winner: Option<String>,
    pub(super) ticks: u64,
    /// The step the bots were stuck at, if they did not get through.
    pub(super) stuck: Option<usize>,
    /// Timers that outlived the round.
    pub(super) timers: usize,
    /// Digest of every effect with its tick, and of the result.
    pub(super) digest: blake3::Hash,
}

/// The messages and current display targets of one bot.
#[derive(Default)]
pub(super) struct Ears {
    pub(super) props: BTreeMap<u8, (String, [f64; 3])>,
    messages: Vec<String>,
    read: usize,
}

impl Ears {
    /// Compare target poses, not the current frame of a client interpolation.
    pub(super) fn sees_prop(&self, slot: u8, item: Option<&str>, at: Option<[f64; 3]>) -> bool {
        match (self.props.get(&slot), item) {
            (None, None) => at.is_none(),
            (Some((seen, target)), Some(expected)) => {
                seen == expected
                    && at.is_none_or(|point| {
                        target
                            .iter()
                            .zip(point)
                            .all(|(a, b)| (a - b).abs() <= 0.001)
                    })
            }
            _ => false,
        }
    }

    pub(super) fn push(&mut self, text: &str) {
        if self.messages.len() < MESSAGES {
            self.messages.push(clip(text));
        }
    }

    /// Whether any message so far had this text.
    pub(super) fn told(&self, text: &str) -> bool {
        self.messages.iter().any(|message| message.contains(text))
    }

    /// Read on up to a message with this text.
    pub(super) fn hear(&mut self, text: &str) -> bool {
        let found = self.messages[self.read..]
            .iter()
            .position(|message| message.contains(text));
        self.read = found.map_or(self.messages.len(), |at| self.read + at + 1);
        found.is_some()
    }
}

struct Bot {
    uuid: Uuid,
    name: String,
    at: [f64; 3],
    body: Body,
    ears: Ears,
    chosen: bool,
    /// Where it walks to.
    goal: Option<[f64; 3]>,
    /// It waits for a message.
    listens: bool,
}

struct Script<'a> {
    steps: &'a [Step],
    settings: &'a BTreeMap<String, String>,
    at: usize,
    begun: bool,
    left: u32,
}

impl<'a> Script<'a> {
    /// Whether the next step only checks output already on the client.
    fn listens(&self) -> bool {
        let next = self.steps.get(self.at);
        next.is_some_and(|step| matches!(step.act, Act::Hear { .. } | Act::SeeProp { .. }))
    }

    /// Go on for one tick.
    fn advance(&mut self, bots: &mut [Bot], active: bool) -> Option<&'a Act> {
        while let Some(step) = self.steps.get(self.at) {
            if !self.begun {
                self.begun = true;
                for (index, bot) in bots.iter_mut().enumerate() {
                    let is_target =
                        matches!(step.act, Act::Hit { target } if usize::from(target) == index + 1);
                    bot.chosen =
                        !is_target && step.told.as_ref().is_none_or(|text| bot.ears.told(text));
                    if let Act::Walk { to } = &step.act {
                        bot.goal = to.position(self.settings).filter(|_| bot.chosen);
                    }
                    bot.listens = bot.chosen && matches!(step.act, Act::Hear { .. });
                }
                // The live driver has no work to await on an empty selection.
                if !bots.iter().any(|bot| bot.chosen) {
                    self.at += 1;
                    self.begun = false;
                    continue;
                }
                if let Act::Wait { ticks } = step.act {
                    self.left = ticks;
                }
            }
            let done = match &step.act {
                Act::Walk { .. } => {
                    for bot in &mut *bots {
                        bot.walk();
                    }
                    bots.iter().all(|bot| bot.goal.is_none())
                }
                Act::Hear { text } => {
                    for bot in &mut *bots {
                        if bot.listens && bot.ears.hear(text) {
                            bot.listens = false;
                        }
                    }
                    bots.iter().all(|bot| !bot.listens)
                }
                Act::SeeProp { slot, item, at } => {
                    let destination = at.as_ref().and_then(|p| p.position(self.settings));
                    bots.iter()
                        .filter(|bot| bot.chosen)
                        .all(|bot| bot.ears.sees_prop(*slot, item.as_deref(), destination))
                }
                Act::Wait { .. } => {
                    self.left = self.left.saturating_sub(1);
                    self.left == 0
                }
                Act::UseItem { .. } | Act::UseBlock { .. } | Act::Hit { .. } => {
                    if !active {
                        return None;
                    }
                    self.at += 1;
                    self.begun = false;
                    return Some(&step.act);
                }
            };
            if done {
                self.at += 1;
                self.begun = false;
            }
            // Walking and waiting take the tick.
            if !done || !matches!(step.act, Act::Hear { .. } | Act::SeeProp { .. }) {
                return None;
            }
        }
        None
    }
}

impl Bot {
    const SPAWN: [f64; 3] = [0.5, 64.0, 0.5];

    fn new(index: usize) -> Self {
        let name = name(index);
        Self {
            uuid: offline_uuid(&name),
            name,
            at: Self::SPAWN,
            body: Body::default(),
            ears: Ears::default(),
            chosen: false,
            goal: None,
            listens: false,
        }
    }

    fn walk(&mut self) {
        if self.held() {
            return;
        }
        let Some(goal) = self.goal else { return };
        let way: [f64; 3] = std::array::from_fn(|i| goal[i] - self.at[i]);
        let distance = way[0].hypot(way[1]).hypot(way[2]);
        if distance > 0.0 {
            self.body.look = way.map(|axis| axis / distance);
        }
        if distance <= PACE {
            self.at = goal;
            self.goal = None;
        } else {
            for (at, way) in self.at.iter_mut().zip(way) {
                *at += way * PACE / distance;
            }
        }
    }
}

/// Entries of a timeline, with room for the end of a long round.
pub(super) struct Timeline {
    pub(super) part: Part,
    pub(super) moments: Vec<Moment>,
    pub(super) room: usize,
    diagnostics: std::collections::VecDeque<usize>,
}

impl Timeline {
    pub(super) fn new(part: Part, room: usize) -> Self {
        Self {
            part,
            moments: Vec::new(),
            diagnostics: Default::default(),
            room,
        }
    }

    fn diagnostic_slots(&self) -> usize {
        self.room.saturating_sub(16).min(8)
    }

    /// Keep a rolling tail even if ordinary observations and transitions
    /// have already filled their own parts of the report.
    pub(super) fn diagnostic(&mut self, tick: u64, line: &str) {
        let reserve = self.diagnostic_slots();
        if reserve == 0 {
            return;
        }
        if self.diagnostics.len() == reserve
            && let Some(old) = self.diagnostics.pop_front()
        {
            self.moments.remove(old);
            for index in &mut self.diagnostics {
                *index -= 1;
            }
        }
        if self.moments.len() < self.room {
            self.diagnostics.push_back(self.moments.len());
            self.moments.push(Moment {
                part: self.part,
                tick,
                kind: MomentKind::Message,
                text: clip(format!("Game log: {line}")),
            });
        }
    }

    pub(super) fn note(&mut self, tick: u64, kind: MomentKind, text: impl Into<String>) {
        let full = if kind == MomentKind::Transition {
            self.room
        } else {
            self.room.saturating_sub(8)
        };
        let full = full.saturating_sub(self.diagnostic_slots() - self.diagnostics.len());
        if self.moments.len() < full {
            self.moments.push(Moment {
                part: self.part,
                tick,
                kind,
                text: clip(text),
            });
        }
    }
}

pub(super) fn name(index: usize) -> String {
    format!("Bot{}", index + 1)
}

pub(super) fn offline_uuid(name: &str) -> Uuid {
    uuid::Builder::from_md5_bytes(md5::compute(format!("OfflinePlayer:{name}")).0).into_uuid()
}

fn describe(bots: &[Bot], effect: &Effect) -> (MomentKind, String) {
    let who = |uuid: &Uuid| {
        bots.iter()
            .find(|bot| bot.uuid == *uuid)
            .map_or("somebody", |bot| bot.name.as_str())
    };
    match effect {
        Effect::Present(cue) => describe_cue(bots, cue),
        Effect::Player(action) => describe_action(bots, action),
        Effect::RoundEnded => (
            MomentKind::Player,
            "restored controls and world rules".into(),
        ),
        Effect::Clear(player) => (
            MomentKind::Player,
            format!("cleared effects for {}", player.as_ref().map_or("all", who)),
        ),
        Effect::Broadcast { text } => (MomentKind::Message, format!("to all: {text}")),
        Effect::Message { player, text } => {
            (MomentKind::Message, format!("to {}: {text}", who(player)))
        }
        Effect::Teleport { player, to } => (
            MomentKind::Teleport,
            format!("{} to {} {} {}", who(player), to[0], to[1], to[2]),
        ),
        Effect::SetBlock { pos, state } => (
            MomentKind::Block,
            format!("state {state} at {} {} {}", pos[0], pos[1], pos[2]),
        ),
        Effect::Equip { player, kit, .. } => {
            (MomentKind::Kit, format!("{} gets {kit}", who(player)))
        }
        Effect::Figure { entry, shown } => (
            MomentKind::Figure,
            format!("{} {entry}", if *shown { "shows" } else { "removes" }),
        ),
        Effect::Score {
            objective,
            player,
            value,
        } => (
            MomentKind::Score,
            format!("{objective} of {} is {value}", who(player)),
        ),
    }
}

/// Take in what the game did during the last callback.
fn receive(
    game: &mut GameMatch,
    bots: &mut [Bot],
    arena: &mut Arena,
    tick: u64,
    digest: &mut blake3::Hasher,
    timeline: &mut Timeline,
) -> Result<(), Fault> {
    for line in game.take_log() {
        timeline.diagnostic(tick, &line);
    }
    for effect in game.take_effects() {
        digest.update(format!("{tick} {effect:?}\n").as_bytes());
        // The lab runs without a release sound registry. Do not let a bot
        // satisfy a hear step with an event a stock client will never play.
        if let Effect::Present(atoll_game_host::Presentation::Play { name, .. }) = &effect
            && !atoll_pumpkin::game_sound(name)
        {
            timeline.diagnostic(tick, &format!("Dropped sound {name}"));
            continue;
        }
        let (kind, text) = describe(bots, &effect);
        timeline.note(tick, kind, text);
        match &effect {
            Effect::Broadcast { text } => {
                for bot in &mut *bots {
                    bot.ears.push(text);
                }
            }
            Effect::Message { player, text } => {
                if let Some(bot) = bots.iter_mut().find(|bot| bot.uuid == *player) {
                    bot.ears.push(text);
                }
            }
            Effect::Teleport { player, to } => {
                if let Some(bot) = bots.iter_mut().find(|bot| bot.uuid == *player) {
                    bot.at = *to;
                    bot.goal = None;
                }
            }
            _ => arena.apply(bots, tick, &effect)?,
        }
    }
    Ok(())
}

/// Play one round of `game` with the bots of `scenario` doing `steps`.
pub(super) fn play(
    host: &GameHost,
    game: &str,
    seed: u64,
    scenario: &Scenario,
    steps: &[Step],
    settings: &BTreeMap<String, String>,
    timeline: &mut Timeline,
) -> Result<Round, Fault> {
    let mut game = host.create_match(1, seed, game).map_err(Fault::start)?;
    let mut arena = Arena::default();
    arena.attach(&mut game);
    let mut bots: Vec<Bot> = (0..usize::from(scenario.players)).map(Bot::new).collect();
    let mut script = Script {
        steps,
        settings,
        at: 0,
        begun: false,
        left: 0,
    };
    let mut digest = blake3::Hasher::new();
    for bot in &bots {
        bot.join(&mut game);
    }
    game.tick();
    receive(&mut game, &mut bots, &mut arena, 0, &mut digest, timeline)?;
    timeline.note(0, MomentKind::Transition, "round started");
    game.start_round();
    let mut tick = 0;
    loop {
        receive(
            &mut game,
            &mut bots,
            &mut arena,
            tick,
            &mut digest,
            timeline,
        )?;
        if let MatchStatus::Ended(reason) = game.status() {
            timeline.note(tick, MomentKind::Transition, reason.to_string());
            return Err(Fault::ended(reason));
        }
        let step = script.at;
        if game.ready_for_input_batch()
            && let Some(act) = script.advance(&mut bots, game.round_active())
        {
            let inputs = arena.inputs(&game, &mut bots, act, settings, tick);
            for bot in &bots {
                bot.snapshot(&mut game);
            }
            for input in game.inputs(inputs) {
                timeline.note(tick, MomentKind::Input, describe_input(&bots, &input));
            }
            // An input can finish the round or trap before the following tick.
            receive(
                &mut game,
                &mut bots,
                &mut arena,
                tick,
                &mut digest,
                timeline,
            )?;
            if let MatchStatus::Ended(reason) = game.status() {
                timeline.note(tick, MomentKind::Transition, reason.to_string());
                return Err(Fault::ended(reason));
            }
        }
        // A walk that ends the round takes the tick in which it is announced.
        if !game.round_active() && script.listens() {
            let _ = script.advance(&mut bots, false);
        }
        if script.at != step {
            let text = format!("bots finished step {} of {}", script.at, steps.len());
            timeline.note(tick, MomentKind::Transition, text);
        }
        if !game.round_active() {
            break;
        }
        if tick >= TICKS {
            return Err(Fault {
                detail: "the round never ended".into(),
                limit: Some(format!("ticks: {TICKS}")),
            });
        }
        for bot in &mut bots {
            bot.auto_respawn();
            bot.snapshot(&mut game);
        }
        game.tick();
        tick += 1;
    }
    let mut records = game.take_unsettled();
    // These clocks protect stored results against delayed delivery. Equal
    // gameplay must compare equal even when the simulations ran at different
    // times. Keep all session boundaries, scores and player identities.
    for record in &mut records {
        record.sealed_at = None;
        record.result_at = None;
        for session in &mut record.sessions {
            session.since = std::time::UNIX_EPOCH;
        }
    }
    digest.update(format!("{records:?}").as_bytes());
    let winner = records
        .first()
        .filter(|record| record.outcome == atoll_game_host::RoundOutcome::Finished)
        .and_then(|record| record.result.as_ref())
        .and_then(|result| result.winner.clone());
    let text = match &winner {
        Some(winner) => format!("round ended, {winner} won"),
        None => "round ended without a winner".to_owned(),
    };
    timeline.note(tick, MomentKind::Transition, text);
    let round = Round {
        winner,
        ticks: tick,
        stuck: (script.at < steps.len()).then_some(script.at),
        timers: game.pending_timers(),
        digest: digest.finalize(),
    };
    game.close();
    Ok(round)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_without_an_actor_do_not_spend_a_virtual_tick() {
        let steps = [
            Step {
                told: Some("guard".into()),
                act: Act::Wait { ticks: 200 },
            },
            Step {
                told: Some("runner".into()),
                act: Act::Hit { target: 1 },
            },
            Step {
                told: Some("runner".into()),
                act: Act::UseItem { slot: 2 },
            },
        ];
        let mut script = Script {
            steps: &steps,
            settings: &BTreeMap::new(),
            at: 0,
            begun: false,
            left: 0,
        };
        let mut bots = [Bot::new(0), Bot::new(1)];
        bots[0].ears.push("runner");
        assert_eq!(script.advance(&mut bots, true), Some(&steps[2].act));
        assert!(bots[0].chosen);
        assert!(!bots[1].chosen);
    }

    #[test]
    fn a_message_is_heard_once_and_in_order() {
        let mut ears = Ears::default();
        ears.push("team red");
        ears.push("go");
        assert!(ears.hear("go"));
        assert!(!ears.hear("go"));
        assert!(ears.told("team red"));
        ears.push("go");
        assert!(ears.hear("go"));
    }

    #[test]
    fn a_long_round_keeps_room_for_its_end() {
        let mut timeline = Timeline::new(Part::Objective, 10);
        for tick in 0..50 {
            timeline.note(tick, MomentKind::Message, "point");
        }
        timeline.note(50, MomentKind::Transition, "round ended");
        assert_eq!(timeline.moments.len(), 3);
        assert_eq!(timeline.moments[2].text, "round ended");
    }
}
