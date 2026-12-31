//! Presentations of one match world. Never look up a recipient on the server
//! by account ID. A later socket or another world must not inherit cleanup.

mod audio;
mod dust;
mod environment;
mod pictures;
mod props;
mod screen;

pub use props::game_prop_slot;

use std::{
    collections::{HashMap, hash_map::Entry},
    sync::{Arc, Mutex, Weak},
};

use atoll_types::play::Presentation;
use pumpkin_core::{entity::player::Player, world::World};
use uuid::Uuid;

use super::lock;
use crate::{Huds, Sounds, hud, scenes::connected, sounds};
use audio::{Audio, Clip};
use dust::Dust;
use environment::{Bolt, Environment, MatchRules};
use screen::Screen;

/// Games and scenes use the same release, even if installed after the world.
/// Hooks hold only weak references to the running services.
#[derive(Clone, Default)]
pub(crate) struct Services(Arc<Mutex<Installed>>);

#[derive(Default)]
struct Installed {
    pictures: pictures::Preference,
    items: Weak<crate::items::ItemRuntime>,
    sounds: Option<Arc<sounds::Hooks>>,
    huds: Option<Arc<hud::Hooks>>,
}

struct Active {
    sounds: Option<Sounds>,
    huds: Option<Huds>,
}

impl Services {
    pub(crate) fn set_items(&self, items: Weak<crate::items::ItemRuntime>) {
        lock(&self.0).items = items;
    }

    pub(crate) fn items(&self) -> Option<Arc<crate::items::Installed>> {
        let runtime = lock(&self.0).items.upgrade()?;
        runtime.current()
    }

    pub(crate) fn set_sounds(&self, hooks: Arc<sounds::Hooks>) {
        lock(&self.0).sounds = Some(hooks);
    }

    pub(crate) fn set_huds(&self, hooks: Arc<hud::Hooks>) {
        lock(&self.0).huds = Some(hooks);
    }

    fn active(&self) -> Active {
        let installed = lock(&self.0);
        Active {
            sounds: installed.sounds.as_ref().and_then(|hooks| hooks.sounds()),
            huds: installed.huds.as_ref().and_then(|hooks| hooks.huds()),
        }
    }
}

#[derive(Default)]
pub(super) struct GamePresentation {
    pub(super) services: Services,
    pub(super) rules: MatchRules,
    state: Mutex<State>,
}

// Guest writes and automatic display catch-up share the same boundary.
// Cleanup is unconditional: exhausting a budget must never strand a viewer.
const DELIVERY_LIMIT: usize = 1024;

#[derive(Default)]
struct Delivery {
    tick: u64,
    used: usize,
    figures: usize,
}

impl Delivery {
    fn reserve(&mut self, cost: usize) -> bool {
        if cost > DELIVERY_LIMIT - self.used {
            return false;
        }
        self.used += cost;
        true
    }
}

#[derive(Default)]
struct State {
    delivery: Delivery,
    retired: bool,
    tick: u64,
    viewers: HashMap<Uuid, Viewer>,
    environment: Environment,
    props: props::Props,
}

#[derive(Default)]
struct Viewer {
    connection: Weak<Player>,
    audio: Audio,
    screen: Screen,
    bolt: Bolt,
}

impl Viewer {
    fn clear(&mut self, active: &Active) {
        if let Some(player) = self.connection.upgrade() {
            self.audio.stop(&player, active.sounds.as_ref(), None, None);
            self.screen.clear(&player, active.huds.as_ref());
            self.bolt.clear(&player);
        }
    }
}

impl State {
    fn clear_all(&mut self, world: &World, rules: &MatchRules, active: &Active) {
        for (_, mut viewer) in self.viewers.drain() {
            viewer.clear(active);
        }
        self.props.clear();
        self.environment.clear(world, rules);
    }

    fn send(
        &mut self,
        world: &super::Audience<'_>,
        viewer: Option<Uuid>,
        active: &Active,
        cost: impl Fn(&Player, Option<&Viewer>) -> usize,
        mut deliver: impl FnMut(&mut Viewer, &Player, u64) -> bool,
    ) -> bool {
        let recipients: Vec<_> = if let Some(id) = viewer {
            world.member(id).into_iter().collect()
        } else {
            world.public()
        };
        let work = recipients
            .iter()
            .map(|player| cost(player, self.viewers.get(&player.gameprofile.id)))
            .sum();
        if !self.delivery.reserve(work) {
            return false;
        }
        let mut send = |player: &Arc<Player>| {
            if player.is_observing() || player.world().uuid != world.uuid || !connected(player) {
                return false;
            }
            let state = self.viewers.entry(player.gameprofile.id).or_default();
            let connection = Arc::downgrade(player);
            if !state.connection.ptr_eq(&connection) {
                state.clear(active);
                *state = Viewer {
                    connection,
                    ..Default::default()
                };
            }
            deliver(state, player, self.tick)
        };
        let mut sent = false;
        for player in &recipients {
            sent |= send(player);
        }
        sent
    }
}

impl GamePresentation {
    pub(super) fn items(&self) -> Option<Arc<crate::items::Installed>> {
        self.services.items()
    }

    pub(super) fn new(services: &Services) -> Self {
        Self {
            services: services.clone(),
            ..Default::default()
        }
    }

    pub(super) fn props(&self) -> std::collections::BTreeMap<u8, Option<Uuid>> {
        lock(&self.state).props.audiences()
    }

    pub(super) fn begin_tick(&self, tick: u64) {
        let mut state = lock(&self.state);
        if state.delivery.tick != tick {
            state.delivery = Delivery {
                tick,
                ..Default::default()
            };
        }
    }

    pub(super) fn reserve(&self, cost: usize) -> bool {
        let mut state = lock(&self.state);
        !state.retired && state.delivery.reserve(cost)
    }

    // Keep room for a full tick of condition changes. Deferred body changes
    // can use the remainder after the batch, before display catch-up.
    pub(super) fn reserve_visibility(&self, cost: usize) -> bool {
        const PLAYER_RESERVE: usize = 128;
        let mut state = lock(&self.state);
        !state.retired
            && cost.saturating_add(PLAYER_RESERVE) <= DELIVERY_LIMIT - state.delivery.used
            && state.delivery.reserve(cost)
    }

    pub(super) fn figure(&self, viewers: usize) -> bool {
        let mut state = lock(&self.state);
        if state.retired || state.delivery.figures >= 64 || !state.delivery.reserve(viewers) {
            return false;
        }
        state.delivery.figures += 1;
        true
    }

    pub(super) fn apply<'a>(
        &self,
        world: impl Into<super::Audience<'a>>,
        action: Presentation,
    ) -> bool {
        let world: &super::Audience<'_> = &world.into();
        let mut state = lock(&self.state);
        if state.retired {
            return false;
        }
        let active = self.services.active();
        let huds = active.huds.as_ref();
        let sounds = active.sounds.as_ref();
        match action {
            Presentation::Prop {
                slot,
                viewer,
                change,
            } => {
                let State {
                    props, delivery, ..
                } = &mut *state;
                props.apply(world, &self.services, slot, viewer, change, delivery)
            }
            Presentation::Play {
                viewer,
                name,
                at,
                volume,
                pitch,
                channel,
            } => {
                let Some(event) = audio::key(&name) else {
                    return false;
                };
                let clip = Clip {
                    event,
                    channel,
                    at,
                    volume,
                    pitch,
                };
                state.send(
                    world,
                    viewer,
                    &active,
                    |_, _| 1,
                    |v, p, _| v.audio.play(p, sounds, &clip),
                )
            }
            Presentation::Stop {
                viewer,
                name,
                channel,
            } => {
                let key = name.as_deref().and_then(audio::key);
                if name.is_some() && key.is_none() {
                    return false;
                }
                state.send(
                    world,
                    viewer,
                    &active,
                    |_, v| v.map_or(0, |v| v.audio.stop_count(key.as_ref(), channel)),
                    |v, p, _| {
                        v.audio.stop(p, sounds, key.as_ref(), channel);
                        true
                    },
                )
            }
            Presentation::Title { viewer, card } => state.send(
                world,
                viewer,
                &active,
                |_, _| if card.is_some() { 3 } else { 1 },
                |v, p, now| v.screen.title(p, huds, now, card.as_ref()),
            ),
            Presentation::Picture {
                viewer,
                hud,
                fallback,
                ticks,
            } => state.send(
                world,
                viewer,
                &active,
                |_, _| 3,
                |v, p, now| {
                    v.screen.picture(p, huds, now, ticks, &fallback, || {
                        if !self.services.pictures_enabled(p) {
                            return None;
                        }
                        huds?.picture(p, &hud)
                    })
                },
            ),
            Presentation::ActionBar { viewer, text } => state.send(
                world,
                viewer,
                &active,
                |_, _| 1,
                |v, p, now| {
                    v.screen.action(p, huds, now, &text);
                    true
                },
            ),
            Presentation::BossBar {
                viewer,
                slot,
                value,
            } => state.send(
                world,
                viewer,
                &active,
                |_, _| if value.is_some() { 3 } else { 1 },
                |v, p, _| v.screen.bar(p, slot, value.as_ref()),
            ),
            Presentation::Dust {
                viewer,
                start,
                end,
                count,
                spread,
                color,
            } => {
                let dust = Dust {
                    start,
                    end,
                    count,
                    spread,
                    color,
                };
                state.send(
                    world,
                    viewer,
                    &active,
                    |player, _| dust.cost(player),
                    |_, p, _| {
                        dust.show(p);
                        true
                    },
                )
            }
            Presentation::Restrict(limits) => {
                state.environment.restrict(world, &self.rules, limits);
                true
            }
            Presentation::Sky { time, climate } => {
                if !state
                    .delivery
                    .reserve(world.public().len().saturating_mul(4))
                {
                    return false;
                }
                state.environment.sky(world, time, climate);
                true
            }
            Presentation::Lightning { at } => state.send(
                world,
                None,
                &active,
                |_, _| 2,
                |v, p, now| {
                    if self.services.pictures_enabled(p) {
                        v.bolt.flash(p, now, at);
                    }
                    true
                },
            ),
        }
    }

    pub(super) fn end_round(&self, world: &World) {
        let mut state = lock(&self.state);
        state.props.clear();
        state.environment.clear(world, &self.rules);
        let until = state
            .tick
            .saturating_add(atoll_types::play::ROUND_END_CUE_TICKS);
        for viewer in state.viewers.values_mut() {
            viewer.screen.end_round(until);
            viewer.audio.end_round(until);
        }
    }

    pub(super) fn tick(&self, world: &Arc<World>) {
        let mut state = lock(&self.state);
        state.tick = state.tick.saturating_add(1);
        let now = state.tick;
        let State {
            props, delivery, ..
        } = &mut *state;
        props.tick(world, &self.services, delivery);
        if state.viewers.is_empty() {
            return;
        }
        let active = self.services.active();
        state.viewers.retain(|_, viewer| {
            let Some(player) = viewer.connection.upgrade() else {
                return false;
            };
            if player.world().uuid != world.uuid || !connected(&player) || player.is_observing() {
                viewer.clear(&active);
                return false;
            }
            viewer.screen.tick(&player, active.huds.as_ref(), now);
            viewer.audio.tick(&player, active.sounds.as_ref(), now);
            viewer.bolt.tick(&player, now);
            true
        });
    }

    /// A world switch keeps its socket. Release claims before a new world
    /// can write to the same client, even between two game ticks.
    pub(super) fn departed(&self, player: &Arc<Player>) {
        let mut state = lock(&self.state);
        let id = player.gameprofile.id;
        state.props.departed(id, Some(player));
        if let Entry::Occupied(entry) = state.viewers.entry(id)
            && entry.get().connection.ptr_eq(&Arc::downgrade(player))
        {
            entry.remove().clear(&self.services.active());
        }
    }

    pub(super) fn clear(&self, world: &Arc<World>, player: Option<Uuid>) {
        let mut state = lock(&self.state);
        let active = self.services.active();
        if let Some(id) = player {
            state.props.departed(id, None);
            if let Some(mut viewer) = state.viewers.remove(&id) {
                viewer.clear(&active);
            }
        } else {
            state.clear_all(world, &self.rules, &active);
        }
    }

    /// A tick already in flight can outlive removal from the arena's map.
    /// Close dispatch and remove existing cues under the same lock.
    pub(super) fn retire(&self, world: &Arc<World>) {
        let mut state = lock(&self.state);
        state.retired = true;
        state.clear_all(world, &self.rules, &self.services.active());
    }
}

#[cfg(test)]
mod tests;
