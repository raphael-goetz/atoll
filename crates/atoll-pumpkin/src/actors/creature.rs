//! A reaction temporarily takes over the same animation clock that poses the
//! hitboxes. Keep accepting locomotion changes while a one-shot plays.

use super::{
    Actor, ActorError, ActorId, ActorSpec, Actors, BTreeMap, Bytes, DisplayChange, Parameter,
    Program, Queue, Session, Uuid, ViewerId, bedrock, driver, lock, wire,
};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Reaction {
    Attack,
    Hurt,
    Death,
}

impl Reaction {
    pub(super) fn clip(self) -> &'static str {
        match self {
            Self::Attack => "attack",
            Self::Hurt => "hurt",
            Self::Death => "death",
        }
    }
}

pub(super) struct Creature {
    label: i32,
    uuid: Uuid,
    pub(super) height: f64,
    pub(super) text: String,
    cue: Option<Reaction>,
    until: u64,
    pub(super) dying: bool,
}

impl Actors {
    pub(crate) fn spawn_creature(
        &self,
        spec: ActorSpec,
        text: String,
        body_height: f32,
    ) -> Result<ActorId, ActorError> {
        let height = spec
            .hitboxes
            .iter()
            .map(|b| b.max[1])
            .fold(f64::from(body_height), f64::max);
        let creature = Creature {
            label: pumpkin_core::entity::Entity::reserve_ids(1),
            uuid: Uuid::new_v4(),
            height,
            text,
            cue: None,
            until: 0,
            dying: false,
        };
        self.spawn_inner(spec, None, Some(Box::new(creature)))
    }

    pub(crate) fn react(&self, id: ActorId, cue: Reaction, text: Option<String>) {
        let mut state = lock(&self.inner.state);
        let Some(creature) = state.actors.get_mut(&id).and_then(|a| a.creature.as_mut()) else {
            return;
        };
        if creature.dying {
            return;
        }
        if let Some(text) = text {
            creature.text = text;
        }
        // A fatal hit wins over a wound, a wound over a simultaneous swing.
        creature.cue = creature.cue.max(Some(cue));
        creature.dying = cue == Reaction::Death;
    }
}

impl Actor {
    pub(super) fn input(&mut self, tick: u64) -> Option<(String, Parameter)> {
        if let Some(creature) = &mut self.creature {
            if let Some(cue) = creature.cue {
                if let Some(ticks) = self.program.clip_ticks(cue.clip()) {
                    if self.pending.is_none() {
                        self.pending = Some(Program::input(
                            (self.state != driver::REST).then_some(self.state.as_str()),
                        ));
                    }
                    // Bound the lifetime of a corpse even for a looping clip.
                    creature.until = tick + ticks.clamp(1, 100);
                    return Some(Program::input(Some(cue.clip())));
                }
                if creature.dying {
                    creature.until = tick + 10;
                }
            }
            if tick < creature.until {
                return None;
            }
        }
        self.pending.take()
    }

    pub(super) fn react(
        &mut self,
        sessions: &BTreeMap<ViewerId, Session>,
        queues: &mut BTreeMap<ViewerId, Queue>,
    ) {
        let Some(cue) = self.creature.as_mut().and_then(|c| c.cue.take()) else {
            return;
        };
        let Some(creature) = &self.creature else {
            return;
        };
        let label = std::cell::OnceCell::new();
        for viewer in self.instance.paired() {
            let Some(session) = sessions.get(&viewer) else {
                continue;
            };
            if let Some(tables) = &session.native {
                let Some((id, _)) = self.model else { continue };
                let Some(entity) = self.bedrock_entity() else {
                    continue;
                };
                let clip = tables
                    .actor(id)
                    .and_then(|a| a.animations.get(cue.clip()))
                    .map(String::as_str);
                bedrock::reaction(
                    &mut queues.entry(viewer).or_default().packets,
                    entity,
                    cue,
                    clip,
                    &creature.text,
                );
            } else if cue != Reaction::Attack {
                let packet = label.get_or_init(|| wire::caption(creature.label, &creature.text));
                queues
                    .entry(viewer)
                    .or_default()
                    .packets
                    .extend(packet.iter().cloned());
            }
        }
    }
}

impl Creature {
    pub(super) fn expired(&self, tick: u64) -> bool {
        self.dying && self.cue.is_none() && tick >= self.until
    }

    pub(super) fn label(
        &self,
        actor: &Actor,
        tick: u64,
        change: Option<&DisplayChange>,
        packets: &mut Vec<Bytes>,
        removed: &mut Vec<i32>,
    ) {
        let mut at = actor.instance.transform.translation;
        at[1] += self.height + 0.2;
        match change {
            Some(DisplayChange::Spawn(_)) => {
                packets.extend(wire::label(self.label, self.uuid, at));
                packets.extend(wire::caption(self.label, &self.text));
            }
            Some(DisplayChange::Update { .. }) if tick <= actor.travel_until => {
                packets.extend(wire::position(self.label, at))
            }
            Some(DisplayChange::Remove(_)) => removed.push(self.label),
            _ => {}
        }
    }
}
