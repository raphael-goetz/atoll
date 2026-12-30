//! Deterministic input and presentation for the tick-by-tick test. The
//! separate server run checks vanilla physics, reach, equipment and terrain.

use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, PoisonError, RwLock},
};

use atoll_game_host::{
    Effect, GameMatch, MatchInput, PlayerAction as Action, Presentation as Cue, WorldView,
    play::PropChange,
};
use atoll_ops::games::{Act, MomentKind};
use uuid::Uuid;

use super::{Bot, Fault};

// The virtual world starts empty, like the space the bots walk through. Keep
// writes visible to later block and movement queries without growing forever.
const MAX_BLOCKS: usize = 65_536;

#[derive(Default)]
struct Blocks(RwLock<BTreeMap<[i32; 3], u16>>);

impl WorldView for Blocks {
    // The local scenario has no release. It can check the ID and audience,
    // while the network probe checks actual model availability.
    fn release_prop(&self, _id: atoll_types::ContentId) -> bool {
        true
    }

    fn kit_item(&self, name: &str) -> bool {
        atoll_pumpkin::game_kit_item(name) || name.parse::<atoll_types::ContentId>().is_ok()
    }

    fn state(&self, name: &str) -> Option<u16> {
        atoll_pumpkin::game_block_state(name)
    }

    fn block(&self, pos: [i32; 3]) -> Option<(u16, bool)> {
        let map = self.0.read().unwrap_or_else(PoisonError::into_inner);
        let id = map.get(&pos).copied().unwrap_or(0);
        Some((id, atoll_pumpkin::game_passable(id)))
    }

    fn sight_through(&self, state: u16, pos: [i32; 3], start: [f64; 3], delta: [f64; 3]) -> bool {
        atoll_pumpkin::game_sight_through(state, pos, start, delta)
    }
}

impl Blocks {
    fn set(&self, pos: [i32; 3], state: u16) -> Result<(), Fault> {
        let mut map = self.0.write().unwrap_or_else(PoisonError::into_inner);
        if state == 0 {
            map.remove(&pos);
        } else if map.len() >= MAX_BLOCKS && !map.contains_key(&pos) {
            return Err(Fault {
                detail: "the game changed too many blocks in the simulation".into(),
                limit: Some(format!("blocks: {MAX_BLOCKS}")),
            });
        } else {
            map.insert(pos, state);
        }
        Ok(())
    }
}

struct ReturnPoint {
    eliminated: bool,
    at: [f64; 3],
    look: [f64; 3],
}

pub(super) struct Body {
    pub(super) look: [f64; 3],
    health: f32,
    maximum: f32,
    side: u8,
    down: bool,
    watching: Option<ReturnPoint>,
    held: bool,
    hidden: bool,
    hidden_from: BTreeSet<Uuid>,
    selected: u8,
    weapon: Option<String>,
    bars: [Option<(String, Option<u64>)>; 4],
    cooldowns: BTreeMap<String, u64>,
}

impl Default for Body {
    fn default() -> Self {
        Self {
            look: [0.0, 0.0, 1.0],
            health: 20.0,
            maximum: 20.0,
            side: 0,
            down: false,
            watching: None,
            held: false,
            hidden: false,
            hidden_from: BTreeSet::new(),
            selected: 0,
            weapon: None,
            bars: Default::default(),
            cooldowns: BTreeMap::new(),
        }
    }
}

impl Bot {
    pub(super) fn join(&self, game: &mut GameMatch) {
        game.player_joined_at(
            self.uuid,
            &self.name,
            self.at,
            self.body.look,
            [self.body.health, self.body.maximum],
        );
    }

    pub(super) fn snapshot(&self, game: &mut GameMatch) {
        game.set_position(self.uuid, self.at);
        let body = &self.body;
        game.set_condition(self.uuid, body.look, body.health, body.maximum);
        game.set_downed(self.uuid, body.down);
    }

    pub(super) fn held(&self) -> bool {
        self.body.held || self.body.down || self.body.health <= 0.
    }

    fn active(&self) -> bool {
        self.body.watching.is_none() && !self.body.down && self.body.health > 0.
    }

    // Let the hit and down callbacks see a real death before the scripted
    // client presses Respawn. An intercepted body is alive at one point.
    pub(super) fn auto_respawn(&mut self) {
        if self.body.health <= 0. {
            self.body.health = self.body.maximum;
            self.at = Self::SPAWN;
            self.body.look = Body::default().look;
            self.goal = None;
        }
    }

    fn watch(&mut self, enabled: bool) {
        let eliminated = std::mem::take(&mut self.body.down);
        if enabled {
            self.body.watching.get_or_insert(ReturnPoint {
                eliminated,
                at: if eliminated { Self::SPAWN } else { self.at },
                look: if eliminated {
                    Body::default().look
                } else {
                    self.body.look
                },
            });
        } else if let Some(point) = self.body.watching.take() {
            if point.eliminated {
                self.body.health = self.body.maximum;
            }
            self.at = point.at;
            self.body.look = point.look;
            self.goal = None;
        } else if eliminated {
            self.body.health = self.body.maximum;
            self.at = Self::SPAWN;
            self.body.look = Body::default().look;
            self.goal = None;
        }
    }
}

#[derive(Default)]
pub(super) struct Arena {
    blocks: Arc<Blocks>,
    denied: [[bool; 16]; 16],
    intercept: bool,
}

impl Arena {
    pub(super) fn attach(&self, game: &mut GameMatch) {
        game.set_world(self.blocks.clone());
    }

    pub(super) fn apply(
        &mut self,
        bots: &mut [Bot],
        tick: u64,
        effect: &Effect,
    ) -> Result<(), Fault> {
        match effect {
            Effect::SetBlock { pos, state } => self.blocks.set(*pos, *state)?,
            Effect::Present(cue) => {
                if matches!(cue, Cue::BossBar { .. }) {
                    for bot in bots.iter_mut() {
                        for bar in &mut bot.body.bars {
                            if matches!(bar, Some((_, Some(until))) if tick >= *until) {
                                *bar = None;
                            }
                        }
                    }
                }
                present(bots, cue);
            }
            Effect::Player(action) => self.update(bots, tick, action),
            Effect::Clear(_) | Effect::RoundEnded => {
                let only = if let Effect::Clear(only) = effect {
                    *only
                } else {
                    None
                };
                for bot in bots {
                    if let Some(viewer) = only {
                        bot.body.hidden_from.remove(&viewer);
                    }
                    if only.is_none_or(|id| id == bot.uuid) {
                        bot.ears.props.clear();
                        bot.auto_respawn();
                        bot.watch(false);
                        let mut bars = Default::default();
                        if matches!(effect, Effect::RoundEnded) {
                            bars = std::mem::take(&mut bot.body.bars);
                            for (_, deadline) in bars.iter_mut().flatten() {
                                deadline.get_or_insert(
                                    tick.saturating_add(atoll_types::play::ROUND_END_CUE_TICKS),
                                );
                            }
                        }
                        bot.body = Body {
                            look: bot.body.look,
                            bars,
                            ..Body::default()
                        };
                    }
                }
                if only.is_none() {
                    self.denied = [[false; 16]; 16];
                    self.intercept = false;
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn update(&mut self, bots: &mut [Bot], tick: u64, action: &Action) {
        match *action {
            Action::Allow { from, to, damage } => {
                self.denied[usize::from(from)][usize::from(to)] = !damage;
            }
            Action::Intercept { enabled } => self.intercept = enabled,
            _ => {}
        }
        for bot in bots {
            let body = &mut bot.body;
            match *action {
                Action::Side { player, team } if player == bot.uuid => body.side = team,
                Action::RequireWeapon { player, ref item } if player == bot.uuid => {
                    body.weapon.clone_from(item);
                }
                Action::Watch { player, enabled } if player == bot.uuid => bot.watch(enabled),
                Action::Revive { player, at } if player == bot.uuid => {
                    body.watching = None;
                    body.down = false;
                    body.health = body.maximum;
                    bot.at = at;
                    bot.goal = None;
                }
                Action::Hold { player, still } if player == bot.uuid => body.held = still,
                Action::Hide {
                    player,
                    viewer,
                    hidden,
                } if player == bot.uuid => match viewer {
                    None => body.hidden = hidden,
                    Some(viewer) if hidden => {
                        body.hidden_from.insert(viewer);
                    }
                    Some(viewer) => {
                        body.hidden_from.remove(&viewer);
                    }
                },
                Action::Health {
                    player,
                    current,
                    maximum,
                } if player == bot.uuid => {
                    body.health = current;
                    body.maximum = maximum;
                }
                Action::Heal { player, amount } if player == bot.uuid => {
                    body.health = (body.health + amount).min(body.maximum);
                }
                Action::Push { player, velocity } | Action::Leap { player, velocity }
                    if player == bot.uuid && !body.held && !body.down =>
                {
                    for (axis, by) in bot.at.iter_mut().zip(velocity) {
                        *axis += by;
                    }
                }
                Action::Cooldown {
                    player,
                    ref item,
                    ticks,
                } if player == bot.uuid => {
                    body.cooldowns.retain(|_, until| *until > tick);
                    if ticks == 0 {
                        body.cooldowns.remove(item);
                    } else {
                        body.cooldowns.insert(item.clone(), tick + u64::from(ticks));
                    }
                }
                _ => {}
            }
        }
    }

    /// The script selects a hand, never an item identity or a damage value.
    /// The server run checks the same attempts against the live inventory.
    pub(super) fn inputs(
        &self,
        game: &GameMatch,
        bots: &mut [Bot],
        act: &Act,
        settings: &BTreeMap<String, String>,
        tick: u64,
    ) -> Vec<MatchInput> {
        let mut inputs = Vec::new();
        let equipped = |player, slot| {
            game.loadout(player)
                .and_then(|kit| kit.slots.iter().find(|it| it.slot == slot))
        };
        if let Act::Hit { target } = act {
            if let Some(index) = usize::from(*target).checked_sub(1) {
                self.hits(bots, index, &mut inputs, |player, slot| {
                    equipped(player, slot).map(|stack| stack.item.as_str())
                });
            }
            return inputs;
        }
        for bot in bots.iter_mut().filter(|b| b.chosen && b.active()) {
            let player = bot.uuid;
            let slot = match act {
                Act::UseItem { slot } => {
                    if *slot != 40 {
                        bot.body.selected = *slot;
                    }
                    *slot
                }
                Act::UseBlock { at } => {
                    let Some(pos) = at.block(settings) else {
                        continue;
                    };
                    inputs.push(MatchInput::BlockUsed { player, pos });
                    bot.body.selected
                }
                _ => continue,
            };
            let Some(stack) = equipped(player, slot) else {
                continue;
            };
            if bot
                .body
                .cooldowns
                .get(&stack.item)
                .is_none_or(|until| tick >= *until)
            {
                inputs.push(MatchInput::ItemUsed {
                    player,
                    item: stack.item.clone(),
                    slot,
                });
            }
        }
        inputs
    }

    /// Each scripted hit deals one point. The real server calculates damage
    /// from the weapon, attack timing, armour and active effects.
    fn hits<'a>(
        &self,
        bots: &mut [Bot],
        index: usize,
        inputs: &mut Vec<MatchInput>,
        held: impl Fn(Uuid, u8) -> Option<&'a str>,
    ) {
        let Some((before, after)) = bots.split_at_mut_checked(index) else {
            return;
        };
        let Some((victim, rest)) = after
            .split_first_mut()
            .filter(|(bot, _)| bot.active() && !bot.body.hidden)
        else {
            return;
        };
        let player = victim.uuid;
        let side = usize::from(victim.body.side);
        for bot in before.iter().chain(rest.iter()) {
            if !bot.chosen
                || !bot.active()
                || bot
                    .body
                    .weapon
                    .as_deref()
                    .is_some_and(|required| held(bot.uuid, bot.body.selected) != Some(required))
                || victim.body.hidden_from.contains(&bot.uuid)
                || self.denied[usize::from(bot.body.side)][side]
            {
                continue;
            }
            let attacker = Some(bot.uuid);
            inputs.push(MatchInput::Hit {
                player,
                attacker,
                damage: 1.0,
            });
            let body = &mut victim.body;
            body.health -= 1.0;
            if body.health <= 0.0 {
                body.down = self.intercept;
                body.health = if self.intercept { 1.0 } else { 0.0 };
                inputs.push(MatchInput::Down { player, attacker });
                break;
            }
        }
    }
}

// The server expands the implicit vanilla namespace on the wire.
fn sound_name(name: &str) -> Cow<'_, str> {
    if name.contains(':') {
        Cow::Borrowed(name)
    } else {
        Cow::Owned(format!("minecraft:{name}"))
    }
}

/// Keep each bot's view of the cues addressed to that connection.
fn present(bots: &mut [Bot], cue: &Cue) {
    if let Cue::Prop {
        slot,
        change: PropChange::Show(_),
        ..
    } = cue
    {
        for bot in bots.iter_mut() {
            bot.ears.props.remove(slot);
        }
    }
    let viewer = match cue {
        Cue::Prop { viewer, .. }
        | Cue::Play { viewer, .. }
        | Cue::Title { viewer, .. }
        | Cue::Picture { viewer, .. }
        | Cue::ActionBar { viewer, .. }
        | Cue::BossBar { viewer, .. } => viewer,
        _ => return,
    };
    for bot in bots
        .iter_mut()
        .filter(|bot| viewer.is_none_or(|id| id == bot.uuid))
    {
        match cue {
            Cue::Prop { slot, change, .. } => match change {
                PropChange::Show(body) => {
                    bot.ears.props.insert(*slot, (body.item.clone(), body.at));
                }
                PropChange::Glide { to, .. } => {
                    if let Some((_, target)) = bot.ears.props.get_mut(slot) {
                        *target = *to;
                    }
                }
                PropChange::Remove => {
                    bot.ears.props.remove(slot);
                }
            },
            Cue::Play { name, .. } => bot.ears.push(&sound_name(name)),
            Cue::Title {
                card: Some(card), ..
            } => {
                bot.ears.push(&card.subtitle);
                bot.ears.push(&card.text);
            }
            Cue::Picture { fallback, .. } => bot.ears.push(fallback),
            Cue::ActionBar { text, .. } => bot.ears.push(text),
            Cue::BossBar { slot, value, .. } => {
                // Changing just the colour or progress sends no title.
                let old = &mut bot.body.bars[usize::from(*slot)];
                let text = value.as_ref().map(|bar| bar.text.as_str());
                if old.as_ref().map(|(name, _)| name.as_str()) != text
                    && let Some(text) = text
                {
                    bot.ears.push(text);
                }
                *old = text.map(|text| (text.to_owned(), None));
            }
            _ => {}
        }
    }
}

fn who(bots: &[Bot], id: Uuid) -> &str {
    bots.iter()
        .find(|bot| bot.uuid == id)
        .map_or("somebody", |bot| bot.name.as_str())
}

pub(super) fn describe_cue(bots: &[Bot], cue: &Cue) -> (MomentKind, String) {
    use MomentKind::{Particles, Rules, Screen, Sound};
    let to = |id: &Option<Uuid>| id.map_or("all", |id| who(bots, id));
    match cue {
        Cue::Prop {
            slot,
            viewer,
            change,
        } => (
            MomentKind::Figure,
            match change {
                PropChange::Show(body) => format!(
                    "prop {slot} to {}: {} at {:?}",
                    to(viewer),
                    body.item,
                    body.at
                ),
                PropChange::Glide {
                    to: target, ticks, ..
                } => format!(
                    "prop {slot} for {} moves to {target:?} in {ticks} ticks",
                    to(viewer)
                ),
                PropChange::Remove => format!("remove prop {slot}"),
            },
        ),
        Cue::Play {
            viewer,
            name,
            channel,
            ..
        } => (
            Sound,
            format!(
                "sound to {}: {} ({channel:?})",
                to(viewer),
                sound_name(name)
            ),
        ),
        Cue::Stop {
            viewer,
            name,
            channel,
        } => (
            Sound,
            format!(
                "stop {} for {} ({channel:?})",
                name.as_deref().unwrap_or("all sounds"),
                to(viewer)
            ),
        ),
        Cue::Title { viewer, card } => (
            Screen,
            match card {
                Some(card) => format!("title to {}: {} / {}", to(viewer), card.text, card.subtitle),
                None => format!("clear the title for {}", to(viewer)),
            },
        ),
        Cue::Picture {
            viewer,
            hud,
            fallback,
            ticks,
        } => (
            Screen,
            format!(
                "picture {hud} to {} for {ticks} ticks ({fallback})",
                to(viewer)
            ),
        ),
        Cue::ActionBar { viewer, text } => {
            (Screen, format!("action bar to {}: {text}", to(viewer)))
        }
        Cue::BossBar {
            viewer,
            slot,
            value,
        } => (
            Screen,
            match value {
                Some(bar) => format!(
                    "bar {slot} to {}: {} ({:.0}%, {:?})",
                    to(viewer),
                    bar.text,
                    bar.progress * 100.0,
                    bar.color
                ),
                None => format!("remove bar {slot} for {}", to(viewer)),
            },
        ),
        Cue::Dust {
            viewer,
            start,
            end,
            count,
            color,
            ..
        } => {
            let line = end.map_or_else(String::new, |to| format!(" to {to:?}"));
            (
                Particles,
                format!(
                    "{count} dust particles #{color:06x} for {} at {start:?}{line}",
                    to(viewer)
                ),
            )
        }
        Cue::Restrict(limits) => {
            let names: Vec<_> = [
                (limits.no_hunger, "hunger"),
                (limits.no_healing, "natural healing"),
                (limits.no_drops, "drops"),
                (limits.no_breaking, "breaking"),
                (limits.no_placing, "placing"),
            ]
            .into_iter()
            .filter_map(|(off, name)| off.then_some(name))
            .collect();
            (
                Rules,
                if names.is_empty() {
                    "standard match rules".into()
                } else {
                    format!("disabled {}", names.join(", "))
                },
            )
        }
        Cue::Sky { time, climate } => (Rules, format!("time {time}, weather {climate:?}")),
        Cue::Lightning { at } => (Rules, format!("lightning at {at:?}")),
    }
}

pub(super) fn describe_action(bots: &[Bot], action: &Action) -> (MomentKind, String) {
    let name = |id| who(bots, id);
    let change = |on| if on { "on" } else { "off" };
    let text = match *action {
        Action::Effect {
            player,
            kind,
            ticks: 0,
            ..
        } => format!("remove {kind:?} from {}", name(player)),
        Action::Effect {
            player,
            kind,
            ticks,
            level,
        } => format!(
            "{} gets {kind:?} level {level} for {ticks} ticks",
            name(player)
        ),
        Action::Health {
            player,
            current,
            maximum,
        } => format!("{} has {current}/{maximum} health", name(player)),
        Action::Heal { player, amount } => format!("{} heals {amount} points", name(player)),
        Action::Push { player, velocity } => format!("push {} by {velocity:?}", name(player)),
        Action::Leap { player, velocity } => format!("{} leaps by {velocity:?}", name(player)),
        Action::Hold { player, still } => format!("hold {} {}", name(player), change(still)),
        Action::Hide {
            player,
            viewer,
            hidden,
        } => format!(
            "{} hidden from {} {}",
            name(player),
            viewer.map_or("all", name),
            change(hidden)
        ),
        Action::Glow {
            player,
            viewer,
            glowing,
        } => format!(
            "{} glow for {} {}",
            name(player),
            name(viewer),
            change(glowing)
        ),
        Action::Side { player, team } => format!("{} joins side {team}", name(player)),
        Action::RequireWeapon { player, ref item } => match item {
            Some(item) => format!("{} must hold {item} to attack", name(player)),
            None => format!("{} can attack with any item", name(player)),
        },
        Action::Allow { from, to, damage } => {
            format!("damage from side {from} to {to} {}", change(damage))
        }
        Action::Intercept { enabled } => format!("intercept lethal hits {}", change(enabled)),
        Action::Watch { player, enabled } => {
            format!("{} watching {}", name(player), change(enabled))
        }
        Action::Revive { player, at } => format!("revive {} at {at:?}", name(player)),
        Action::Lock {
            player,
            slot,
            locked,
        } => format!("{} slot {slot} lock {}", name(player), change(locked)),
        Action::Cooldown {
            player,
            ref item,
            ticks: 0,
        } => format!("clear the cooldown on {item} for {}", name(player)),
        Action::Cooldown {
            player,
            ref item,
            ticks,
        } => format!("{} sees a {ticks} tick cooldown on {item}", name(player)),
    };
    (MomentKind::Player, text)
}

pub(super) fn describe_input(bots: &[Bot], input: &MatchInput) -> String {
    let name = |id| who(bots, id);
    match *input {
        MatchInput::ItemUsed {
            player,
            ref item,
            slot,
        } => format!("{} uses {item} from slot {slot}", name(player)),
        MatchInput::BlockUsed { player, pos } => {
            format!("{} uses the block at {pos:?}", name(player))
        }
        MatchInput::Hit {
            player,
            attacker,
            damage,
        } => format!(
            "{} hits {} for {damage}",
            attacker.map_or("world", name),
            name(player)
        ),
        MatchInput::Down { player, attacker } => format!(
            "{} downed by {}",
            name(player),
            attacker.map_or("world", name)
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use atoll_game_host::play::{Bar, BarColor, Category, TitleCard};

    #[test]
    fn simulated_sight_clears_the_top_of_a_bottom_slab() {
        let world = Blocks::default();
        let slab = world.state("minecraft:stone_slab[type=bottom]").unwrap();
        let pos = [0, 64, 0];
        let across = [2.0, 0.0, 0.0];
        assert!(world.sight_through(slab, pos, [-0.5, 64.75, 0.5], across));
        assert!(!world.sight_through(slab, pos, [-0.5, 64.25, 0.5], across));
    }

    #[test]
    fn only_eliminated_watchers_return_with_full_health() {
        for (down, seat) in [(true, true), (true, false), (false, true)] {
            let mut bot = Bot::new(0);
            bot.body.down = down;
            bot.body.health = 1.;
            if seat {
                bot.watch(true);
            }
            bot.watch(false);
            assert_eq!(bot.body.health, if down { 20. } else { 1. });
        }
    }

    #[test]
    fn virtual_eliminations_return_to_spawn_with_or_without_a_watcher_seat() {
        let mut bots = [Bot::new(0), Bot::new(1)];
        let mut arena = Arena::default();
        let player = bots[0].uuid;
        for bot in &mut bots {
            bot.at = [14.5, 70., 2.5];
            bot.body.down = true;
        }
        arena.update(
            &mut bots,
            0,
            &Action::Watch {
                player,
                enabled: true,
            },
        );
        arena.apply(&mut bots, 1, &Effect::RoundEnded).unwrap();
        for bot in bots {
            assert_eq!(bot.at, Bot::SPAWN);
            assert!(bot.active());
        }
    }

    #[test]
    fn returning_from_watch_restores_the_first_spot_unless_revived_elsewhere() {
        let mut bots = [Bot::new(0)];
        let mut arena = Arena::default();
        let player = bots[0].uuid;
        let place = (bots[0].at, bots[0].body.look);
        let watch = |enabled| Action::Watch { player, enabled };
        arena.update(&mut bots, 0, &watch(true));
        bots[0].goal = Some([6.5, 64.0, 0.5]);
        bots[0].walk();
        assert_ne!(bots[0].at, place.0);
        assert_ne!(bots[0].body.look, place.1);
        arena.update(&mut bots, 1, &watch(true));
        arena.update(&mut bots, 2, &watch(false));
        assert_eq!((bots[0].at, bots[0].body.look), place);
        assert!(bots[0].goal.is_none());

        arena.update(&mut bots, 3, &watch(true));
        let at = [5.0, 65.0, 3.0];
        arena.update(&mut bots, 4, &Action::Revive { player, at });
        arena.update(&mut bots, 5, &watch(false));
        assert_eq!(bots[0].at, at);
        arena.update(&mut bots, 6, &watch(true));
        bots[0].at = place.0;
        arena.apply(&mut bots, 7, &Effect::Clear(None)).unwrap();
        assert_eq!(bots[0].at, at);
        assert!(bots[0].active());
    }

    #[test]
    fn hear_tracks_boss_titles_per_viewer_and_resolves_short_sound_names() {
        let mut bots = [Bot::new(0), Bot::new(1)];
        let first = Some(bots[0].uuid);
        let bar = |viewer, value: Option<f32>| Cue::BossBar {
            viewer,
            slot: 2,
            value: value.map(|progress| Bar {
                text: "Time left".into(),
                progress,
                color: BarColor::Red,
            }),
        };
        present(&mut bots, &bar(first, Some(1.0)));
        assert!(bots[0].ears.hear("Time left"));
        assert!(!bots[1].ears.told("Time left"));
        present(&mut bots, &bar(None, Some(0.7)));
        assert!(!bots[0].ears.hear("Time left"));
        assert!(bots[1].ears.hear("Time left"));
        present(&mut bots, &bar(first, None));
        present(&mut bots, &bar(None, Some(0.5)));
        assert!(bots[0].ears.hear("Time left"));
        assert!(!bots[1].ears.hear("Time left"));

        let mut arena = Arena::default();
        arena.apply(&mut bots, 1, &Effect::RoundEnded).unwrap();
        let refresh = Effect::Present(bar(first, Some(0.8)));
        arena.apply(&mut bots, 2, &refresh).unwrap();
        assert!(!bots[0].ears.hear("Time left"));
        let after = 1 + atoll_types::play::ROUND_END_CUE_TICKS;
        arena
            .apply(&mut bots, after, &Effect::Present(bar(None, Some(0.8))))
            .unwrap();
        assert!(!bots[0].ears.hear("Time left"));
        assert!(bots[1].ears.hear("Time left"));

        let cue = Cue::Play {
            viewer: first,
            name: "block.note_block.pling".into(),
            at: None,
            volume: 1.0,
            pitch: 1.0,
            channel: Category::Ambient,
        };
        present(&mut bots, &cue);
        assert!(bots[0].ears.hear("minecraft:block.note_block.pling"));
        assert!(!bots[1].ears.told("pling"));
    }

    #[test]
    fn a_bot_must_select_its_weapon_before_the_hit() {
        let mut bots = [Bot::new(0), Bot::new(1)];
        bots[1].chosen = true;
        let player = bots[1].uuid;
        let mut arena = Arena::default();
        arena.update(
            &mut bots,
            0,
            &Action::RequireWeapon {
                player,
                item: Some("minecraft:stick".into()),
            },
        );
        let mut inputs = Vec::new();
        let held = |id, slot| (id == player && slot == 1).then_some("minecraft:stick");
        arena.hits(&mut bots, 0, &mut inputs, held);
        assert!(inputs.is_empty());
        bots[1].body.selected = 1;
        arena.hits(&mut bots, 0, &mut inputs, held);
        assert_eq!(inputs.len(), 1);
    }

    #[test]
    fn a_scripted_hit_needs_a_visible_target_for_that_attacker() {
        let mut bots = [Bot::new(0), Bot::new(1), Bot::new(2)];
        let [player, first, second] = bots.each_ref().map(|bot| bot.uuid);
        bots[1].chosen = true;
        bots[2].chosen = true;
        let hide = |viewer, hidden| Action::Hide {
            player,
            viewer,
            hidden,
        };
        let mut arena = Arena::default();
        let mut inputs = Vec::new();
        arena.update(&mut bots, 0, &hide(Some(first), true));
        arena.hits(&mut bots, 0, &mut inputs, |_, _| None);
        assert_eq!(
            inputs,
            [MatchInput::Hit {
                player,
                attacker: Some(second),
                damage: 1.
            }]
        );
        inputs.clear();
        arena.update(&mut bots, 1, &hide(None, true));
        arena.hits(&mut bots, 0, &mut inputs, |_, _| None);
        assert!(inputs.is_empty());
        arena.update(&mut bots, 2, &hide(None, false));
        arena
            .apply(&mut bots, 2, &Effect::Clear(Some(first)))
            .unwrap();
        arena.hits(&mut bots, 0, &mut inputs, |_, _| None);
        assert_eq!(inputs.len(), 2);
    }

    #[test]
    fn a_real_down_stays_dead_through_input_delivery_then_the_bot_respawns() {
        let mut bots = [Bot::new(0), Bot::new(1)];
        bots[0].at = [8., 65., 4.];
        bots[0].body.health = 1.;
        bots[0].body.maximum = 12.;
        bots[1].chosen = true;
        let mut inputs = Vec::new();
        let arena = Arena::default();
        arena.hits(&mut bots, 0, &mut inputs, |_, _| None);
        assert_eq!(bots[0].body.health, 0.);
        assert!(!bots[0].active() && !bots[0].body.down);
        arena.hits(&mut bots, 0, &mut inputs, |_, _| None);
        assert!(matches!(
            inputs.as_slice(),
            [MatchInput::Hit { .. }, MatchInput::Down { .. }]
        ));
        bots[0].auto_respawn();
        assert_eq!(bots[0].body.health, 12.);
        assert_eq!(bots[0].at, Bot::SPAWN);
        assert!(bots[0].active());
    }

    #[test]
    fn only_a_chosen_active_opponent_can_down_the_target() {
        let mut bots = [Bot::new(0), Bot::new(1), Bot::new(2)];
        let player = bots[0].uuid;
        let attacker = bots[1].uuid;
        let watcher = bots[2].uuid;
        let mut arena = Arena::default();
        for bot in &mut bots {
            bot.chosen = true;
        }
        let mut inputs = Vec::new();
        arena.update(
            &mut bots,
            0,
            &Action::Health {
                player,
                current: 1.0,
                maximum: 10.0,
            },
        );
        arena.update(
            &mut bots,
            0,
            &Action::Side {
                player: attacker,
                team: 1,
            },
        );
        arena.update(
            &mut bots,
            0,
            &Action::Watch {
                player: watcher,
                enabled: true,
            },
        );
        arena.update(
            &mut bots,
            0,
            &Action::Allow {
                from: 1,
                to: 0,
                damage: false,
            },
        );
        arena.update(&mut bots, 0, &Action::Intercept { enabled: true });
        arena.hits(&mut bots, 0, &mut inputs, |_, _| None);
        assert!(inputs.is_empty());
        arena.update(
            &mut bots,
            1,
            &Action::Allow {
                from: 1,
                to: 0,
                damage: true,
            },
        );
        arena.hits(&mut bots, 0, &mut inputs, |_, _| None);
        arena.hits(&mut bots, 0, &mut inputs, |_, _| None);
        assert_eq!(
            inputs,
            [
                MatchInput::Hit {
                    player,
                    attacker: Some(attacker),
                    damage: 1.0
                },
                MatchInput::Down {
                    player,
                    attacker: Some(attacker)
                },
            ]
        );
        assert!(!bots[0].active());
        bots[0].auto_respawn();
        assert!(bots[0].body.down);
        assert_eq!(bots[0].body.health, 1.);
        arena.update(
            &mut bots,
            2,
            &Action::Revive {
                player,
                at: [3.0, 64.0, 2.0],
            },
        );
        assert!(bots[0].active());
        assert_eq!(bots[0].body.health, 10.0);
        assert_eq!(bots[0].at, [3.0, 64.0, 2.0]);
    }

    #[test]
    fn virtual_props_belong_to_one_viewer_and_follow_the_glide_target() {
        use atoll_game_host::play::{PropBody, PropTransform};
        let mut bots = [Bot::new(0), Bot::new(1)];
        let mut arena = Arena::default();
        let viewer = Some(bots[1].uuid);
        let item = "minecraft:lantern";
        let target = [4.5, 65., 0.5];
        let show = Cue::Prop {
            slot: 3,
            viewer,
            change: PropChange::Show(PropBody {
                item: item.into(),
                at: [0., 65., 0.],
                yaw: 0.,
                pitch: 0.,
                scale: 1.,
                full_bright: false,
                transform: PropTransform::Fixed,
            }),
        };
        let mut public = show.clone();
        if let Cue::Prop { viewer, .. } = &mut public {
            *viewer = None;
        }
        present(&mut bots, &public);
        assert!(bots[0].ears.sees_prop(3, Some(item), None));
        present(&mut bots, &show);
        assert!(bots[0].ears.sees_prop(3, None, None));
        assert!(!bots[1].ears.sees_prop(3, Some(item), Some(target)));
        present(
            &mut bots,
            &Cue::Prop {
                slot: 3,
                viewer,
                change: PropChange::Glide {
                    to: target,
                    yaw: 0.,
                    pitch: 0.,
                    ticks: 59,
                },
            },
        );
        assert!(bots[1].ears.sees_prop(3, Some(item), Some(target)));
        assert!(bots[0].ears.sees_prop(3, None, None));
        present(
            &mut bots,
            &Cue::Prop {
                slot: 3,
                viewer: None,
                change: PropChange::Remove,
            },
        );
        assert!(bots[1].ears.sees_prop(3, None, None));
        for cleanup in [
            Effect::RoundEnded,
            Effect::Clear(viewer),
            Effect::Clear(None),
        ] {
            present(&mut bots, &show);
            arena.apply(&mut bots, 1, &cleanup).unwrap();
            assert!(bots[1].ears.sees_prop(3, None, None));
        }
    }

    #[test]
    fn a_private_title_only_advances_its_own_bot() {
        let mut bots = [Bot::new(0), Bot::new(1)];
        let cue = Cue::Title {
            viewer: Some(bots[1].uuid),
            card: Some(TitleCard {
                text: "Ready".into(),
                subtitle: "Use the wand".into(),
                fade_in: 3,
                stay: 60,
                fade_out: 3,
            }),
        };
        present(&mut bots, &cue);
        assert!(!bots[0].ears.told("Ready"));
        assert!(bots[1].ears.hear("Ready"));
        assert!(bots[1].ears.told("Use the wand"));
        assert_eq!(
            describe_cue(&bots, &cue),
            (
                MomentKind::Screen,
                "title to Bot2: Ready / Use the wand".into()
            )
        );
    }

    #[test]
    fn virtual_block_queries_read_only_their_own_rounds_writes() {
        let world = Blocks::default();
        let other = Blocks::default();
        let stone = world.state("minecraft:stone").unwrap();
        let pos = [-1, 65, 2];
        world.set(pos, stone).unwrap();
        assert_eq!(world.block(pos), Some((stone, false)));
        assert_eq!(other.block(pos), Some((0, true)));
        world.set(pos, 0).unwrap();
        assert_eq!(world.block(pos), Some((0, true)));
        assert!(
            world
                .state("minecraft:candle[candles=3,lit=true]")
                .is_some()
        );
    }
}
