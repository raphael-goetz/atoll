//! Interactive imports. Resolve *both* subject and viewer before enqueueing.
//! The counters are part of the match, across timers, inputs and reload replay.

use super::{
    Arc, BTreeMap, BTreeSet, BlockPos, Capability, Effect, HostError, MatchData, MatchState, Uuid,
    Vec3, identifier,
};
use crate::{
    PlayerAction as Action, Presentation as Cue, WorldView,
    bindings::atoll::game::{
        combat, condition, items, particles, props, rules, screen, sounds, visibility, watching,
        world_view,
    },
    play::{
        Bar, BarColor, Category, PropBody, PropChange, PropTransform, Restrictions, Status,
        TitleCard, Weather,
    },
};

type Checked<T = ()> = Result<T, HostError>;

#[derive(Clone, Default)]
pub(crate) struct Play {
    pub(super) owned: bool,
    displays: bool,
    pub(crate) watching: BTreeSet<Uuid>,
    pub(crate) confirm_returns: bool,
    pub(crate) returns: BTreeMap<Uuid, Action>,
    pub(crate) eliminated_watchers: BTreeSet<Uuid>,
    pub(crate) down_deadlines: BTreeMap<Uuid, u64>,
    pub(crate) view: Option<Arc<dyn WorldView>>,
    pub(crate) health: BTreeMap<Uuid, [f32; 2]>,
    pub(crate) look: BTreeMap<Uuid, [f64; 3]>,
    pub(crate) props: BTreeMap<u8, Option<Uuid>>,
    cooldowns: BTreeMap<Uuid, BTreeMap<String, u64>>,
    tick: u64,
    callback_work: BTreeMap<Capability, u32>,
    tick_work: BTreeMap<Capability, u32>,
    recipients: usize,
    last_lightning: Option<u64>,
    pub(crate) inputs: usize,
    pub(crate) deferred: std::collections::VecDeque<crate::MatchInput>,
    pub(crate) fuel_spent: u64,
}

impl Play {
    pub(super) fn begin_callback(&mut self, tick: u64) {
        self.callback_work.clear();
        if self.tick != tick {
            self.tick = tick;
            self.reset_work();
        }
    }

    pub(crate) fn reset_work(&mut self) {
        self.tick_work.clear();
        self.recipients = 0;
        self.inputs = 0;
    }

    // The original interfaces already share the callback's 64-effect cap.
    // Bound a tick containing many joins, timers and inputs as well.
    pub(super) fn charge_effect(&mut self, effect: &Effect, players: usize) -> Checked {
        let (group, cost, limit) = match effect {
            Effect::Broadcast { .. } => (
                Capability::Messages,
                u32::try_from(players.max(1)).unwrap_or(u32::MAX),
                4096,
            ),
            Effect::Message { .. } => (Capability::Messages, 1, 4096),
            Effect::Teleport { .. } => (Capability::Teleport, 1, 256),
            Effect::SetBlock { .. } => (Capability::Blocks, 1, 256),
            Effect::Figure { .. } => (Capability::Figures, 1, 64),
            Effect::Equip { .. } => (Capability::Kits, 1, 256),
            _ => return Ok(()),
        };
        let work = self.tick_work.entry(group).or_default();
        if cost > limit - *work {
            return Err(HostError::LimitExceeded);
        }
        *work += cost;
        Ok(())
    }

    fn charge(&mut self, group: Capability, units: u32) -> Checked {
        let limit = match group {
            Capability::Rules => 8,
            Capability::Particles => 128,
            _ => 64,
        };
        let callback = self.callback_work.entry(group).or_default();
        let tick = self.tick_work.entry(group).or_default();
        if *callback + units > limit || *tick + units > limit * 2 {
            return Err(HostError::LimitExceeded);
        }
        *callback += units;
        *tick += units;
        Ok(())
    }
}

impl MatchData {
    /// A cue from the final callback must survive the very batch that sent it.
    /// Keep ownership for a subsequent leave, trap, reload or close.
    pub(crate) fn release_round(&mut self) {
        if !self.play.displays {
            self.release(None);
            return;
        }
        self.clear_projection(None);
        if std::mem::take(&mut self.play.owned) {
            self.effects.push(Effect::RoundEnded);
        }
    }

    /// Cleanup is host-owned. A guest cannot consume its budget or suppress it.
    pub(crate) fn release(&mut self, player: Option<Uuid>) {
        self.clear_projection(player);
        if self.play.owned || self.play.displays {
            self.effects.push(Effect::Clear(player));
            if player.is_none() {
                self.play.owned = false;
                self.play.displays = false;
            }
        }
    }

    // Each pending return occupies one roster slot. A newer watch command
    // supersedes it, including signals between delivery and this sample.
    pub(crate) fn confirm_returns(&mut self, delivered: &BTreeMap<Uuid, Action>) {
        for (player, action) in delivered {
            if self.play.returns.get(player) == Some(action) && !self.has_role_change(*player) {
                self.play.returns.remove(player);
                self.play.watching.remove(player);
                self.play.eliminated_watchers.remove(player);
            }
        }
    }

    // A watch request can pass host checks and still be refused by the
    // arena. Preserve newer commands and exits waiting for their receipt.
    pub(crate) fn rollback_watch(&mut self, player: Uuid) {
        if self.play.watching.contains(&player)
            && !self.play.returns.contains_key(&player)
            && !self.has_role_change(player)
        {
            self.play.watching.remove(&player);
            self.play.eliminated_watchers.remove(&player);
        }
    }

    fn has_role_change(&self, id: Uuid) -> bool {
        self.effects.iter().any(|e| {
            matches!(
                e,
                Effect::Player(Action::Watch { player, .. } | Action::Revive { player, .. })
                    if *player == id
            )
        })
    }

    pub(crate) fn retry_returns(&mut self, closing: usize) {
        if self.play.returns.is_empty() {
            return;
        }
        // Keep the previous round and its cleanup ahead of the new role.
        // Coalesce even a freshly changed destination into the priority slot.
        let mut ordinary = Vec::new();
        for effect in self.effects.split_off(closing) {
            match &effect {
                Effect::Clear(_) | Effect::RoundEnded => self.effects.push(effect),
                Effect::Player(Action::Watch { player, .. } | Action::Revive { player, .. })
                    if self.play.returns.contains_key(player) => {}
                _ => ordinary.push(effect),
            }
        }
        self.effects
            .extend(self.play.returns.values().cloned().map(Effect::Player));
        self.effects.append(&mut ordinary);
    }

    fn clear_projection(&mut self, player: Option<Uuid>) {
        if let Some(uuid) = player {
            self.play.deferred.retain_mut(|input| {
                use crate::MatchInput::*;
                match input {
                    ItemUsed { player, .. } | BlockUsed { player, .. } => *player != uuid,
                    Hit {
                        player, attacker, ..
                    }
                    | Down { player, attacker } => {
                        if *attacker == Some(uuid) {
                            *attacker = None;
                        }
                        *player != uuid
                    }
                }
            });
            self.play.props.retain(|_, viewer| *viewer != Some(uuid));
            self.play.health.remove(&uuid);
            self.play.look.remove(&uuid);
            self.play.watching.remove(&uuid);
            self.play.returns.remove(&uuid);
            self.play.eliminated_watchers.remove(&uuid);
            self.play.down_deadlines.remove(&uuid);
            self.play.cooldowns.remove(&uuid);
        } else {
            self.play.props.clear();
            self.play.deferred.clear();
            self.play.watching.clear();
            self.play.returns.clear();
            self.play.eliminated_watchers.clear();
            self.play.down_deadlines.clear();
            // A round boundary can be followed by a new guest callback
            // before the next engine sample. It cannot acknowledge a death.
            self.play.health.retain(|_, hp| hp[0] <= 0.);
            self.play.cooldowns.clear();
        }
    }
}

fn valid(ok: bool) -> Checked {
    ok.then_some(()).ok_or(HostError::InvalidArgument)
}

fn point(v: Vec3) -> Checked<[f64; 3]> {
    valid(v.x.abs() <= 29_999_984.0 && v.z.abs() <= 29_999_984.0 && (-64.0..320.0).contains(&v.y))?;
    Ok([v.x, v.y, v.z])
}

fn vector([x, y, z]: [f64; 3]) -> Vec3 {
    Vec3 { x, y, z }
}

fn block_pos(p: BlockPos) -> Checked<[i32; 3]> {
    valid(
        p.x.unsigned_abs() <= 29_999_984
            && p.z.unsigned_abs() <= 29_999_984
            && (-64..320).contains(&p.y),
    )?;
    Ok([p.x, p.y, p.z])
}

impl MatchState {
    /// A guest cannot use up the budget for returning control of a body.
    pub(crate) fn watch_unanswered(&mut self) {
        let tick = self.data.tick;
        let due: Vec<_> = self
            .data
            .play
            .down_deadlines
            .extract_if(.., |_, deadline| *deadline <= tick)
            .map(|(player, _)| player)
            .collect();
        for player in due {
            self.data.play.owned = true;
            self.data.play.watching.insert(player);
            self.data.play.eliminated_watchers.insert(player);
            self.data.effects.push(Effect::Player(Action::Watch {
                player,
                enabled: true,
            }));
            self.push_log(
                "No answer to a down after 100 ticks. The player is now watching.".into(),
            );
        }
    }

    fn group(&mut self, group: Capability) -> Checked {
        self.call(Some(group))?;
        self.data.play.charge(group, 1)
    }

    fn viewer(&mut self, viewer: Option<u32>, packets: usize) -> Checked<Option<Uuid>> {
        let viewer = viewer.map(|id| self.member(id)).transpose()?;
        let recipients = viewer.map_or(self.data.roster.len().max(1), |_| 1);
        self.spend_viewers(recipients, packets)?;
        Ok(viewer)
    }

    fn spend_viewers(&mut self, recipients: usize, packets: usize) -> Checked {
        let work = recipients.saturating_mul(packets);
        if work > 1024 - self.data.play.recipients {
            return Err(HostError::LimitExceeded);
        }
        self.data.play.recipients += work;
        Ok(())
    }

    fn resource(&self, name: &str, namespaced: bool) -> Checked {
        let (namespace, path) = name.split_once(':').unwrap_or(("minecraft", name));
        // Match the release Key grammar. Dots within a segment are allowed.
        let segment = |text: &str| text.bytes().any(|b| b != b'.');
        valid(
            identifier(name, namespaced)
                && !namespace.contains('/')
                && segment(namespace)
                && path.split('/').all(segment)
                && !self.contains_secret(name),
        )
    }

    fn kit_item(&self, item: &str) -> Checked {
        if item.parse::<atoll_types::ContentId>().is_ok() {
            valid(!self.contains_secret(item))?;
        } else {
            self.resource(item, true)?;
            valid(item.starts_with("minecraft:"))?;
        }
        valid(
            self.data
                .play
                .view
                .as_ref()
                .is_none_or(|view| view.kit_item(item)),
        )
    }

    fn player_action(&mut self, action: Action) -> Checked {
        self.effect(Effect::Player(action))
    }

    fn living_member(&self, handle: u32) -> Checked<Uuid> {
        let player = self.member(handle)?;
        valid(
            self.data
                .play
                .health
                .get(&player)
                .is_none_or(|hp| hp[0] > 0.0),
        )?;
        Ok(player)
    }

    // Reserve room for the entire change before charging any of its packets.
    fn prop_work(&mut self, packets: usize) -> Checked {
        if self.effects >= self.budget.effects_per_callback {
            return Err(HostError::LimitExceeded);
        }
        self.spend_viewers(packets, 1)
    }

    fn present(&mut self, cue: Cue) -> Checked {
        let display = !matches!(cue, Cue::Restrict(_) | Cue::Sky { .. } | Cue::Dust { .. });
        self.effect(Effect::Present(cue))?;
        self.data.play.displays |= display;
        Ok(())
    }
}

fn channel(category: sounds::Category) -> Category {
    match category {
        sounds::Category::Master => Category::Master,
        sounds::Category::Music => Category::Music,
        sounds::Category::Record => Category::Record,
        sounds::Category::Weather => Category::Weather,
        sounds::Category::Block => Category::Block,
        sounds::Category::Hostile => Category::Hostile,
        sounds::Category::Neutral => Category::Neutral,
        sounds::Category::Player => Category::Player,
        sounds::Category::Ambient => Category::Ambient,
        sounds::Category::Voice => Category::Voice,
    }
}

impl sounds::Host for MatchState {
    fn play(&mut self, viewer: Option<u32>, clip: sounds::Sound) -> Checked {
        self.group(Capability::Sounds)?;
        self.resource(&clip.name, false)?;
        valid((0.0..=4.0).contains(&clip.volume) && (0.5..=2.0).contains(&clip.pitch))?;
        let at = clip.at.map(point).transpose()?;
        let viewer = self.viewer(viewer, 1)?;
        self.present(Cue::Play {
            viewer,
            name: clip.name,
            at,
            volume: clip.volume,
            pitch: clip.pitch,
            channel: channel(clip.channel),
        })
    }

    fn stop(
        &mut self,
        viewer: Option<u32>,
        name: Option<String>,
        category: Option<sounds::Category>,
    ) -> Checked {
        self.group(Capability::Sounds)?;
        if let Some(name) = &name {
            self.resource(name, false)?;
        }
        let viewer = self.viewer(viewer, 1)?;
        self.present(Cue::Stop {
            viewer,
            name,
            channel: category.map(channel),
        })
    }
}

impl screen::Host for MatchState {
    fn picture(
        &mut self,
        viewer: Option<u32>,
        hud: String,
        fallback: String,
        ticks: u32,
    ) -> Checked {
        self.group(Capability::Screen)?;
        self.resource(&hud, true)?;
        valid((1..=200).contains(&ticks) && !fallback.trim().is_empty())?;
        let fallback = self.text(fallback)?;
        let viewer = self.viewer(viewer, 3)?;
        self.present(Cue::Picture {
            viewer,
            hud,
            fallback,
            ticks,
        })
    }

    fn title(&mut self, viewer: Option<u32>, card: Option<screen::TitleCard>) -> Checked {
        self.group(Capability::Screen)?;
        let card = card
            .map(|v| -> Checked<_> {
                valid(v.fade_in <= 1200 && v.stay <= 12_000 && v.fade_out <= 1200)?;
                Ok(TitleCard {
                    text: self.text(v.text)?,
                    subtitle: self.text(v.subtitle)?,
                    fade_in: v.fade_in,
                    stay: v.stay,
                    fade_out: v.fade_out,
                })
            })
            .transpose()?;
        let viewer = self.viewer(viewer, 3)?;
        self.present(Cue::Title { viewer, card })
    }

    fn action_bar(&mut self, viewer: Option<u32>, text: String) -> Checked {
        self.group(Capability::Screen)?;
        let text = self.text(text)?;
        let viewer = self.viewer(viewer, 1)?;
        self.present(Cue::ActionBar { viewer, text })
    }

    fn boss_bar(&mut self, viewer: Option<u32>, slot: u8, value: Option<screen::Bar>) -> Checked {
        self.group(Capability::Screen)?;
        valid(slot < 4)?;
        let value = value
            .map(|v| -> Checked<_> {
                valid((0.0..=1.0).contains(&v.progress))?;
                let color = match v.color {
                    screen::BarColor::Pink => BarColor::Pink,
                    screen::BarColor::Blue => BarColor::Blue,
                    screen::BarColor::Red => BarColor::Red,
                    screen::BarColor::Green => BarColor::Green,
                    screen::BarColor::Yellow => BarColor::Yellow,
                    screen::BarColor::Purple => BarColor::Purple,
                    screen::BarColor::White => BarColor::White,
                };
                Ok(Bar {
                    text: self.text(v.text)?,
                    color,
                    progress: v.progress,
                })
            })
            .transpose()?;
        let viewer = self.viewer(viewer, 2)?;
        self.present(Cue::BossBar {
            viewer,
            slot,
            value,
        })
    }
}

impl particles::Host for MatchState {
    fn show(&mut self, viewer: Option<u32>, cloud: particles::Dust) -> Checked {
        self.group(Capability::Particles)?;
        valid(
            (1..=32).contains(&cloud.count)
                && (0.0..=8.0).contains(&cloud.spread)
                && cloud.color <= 0xff_ffff,
        )?;
        let start = point(cloud.start)?;
        let end = cloud.end.map(point).transpose()?;
        if let Some(to) = end {
            valid((0..3).map(|i| (start[i] - to[i]).powi(2)).sum::<f64>() <= 128.0_f64.powi(2))?;
        }
        self.data
            .play
            .charge(Capability::Particles, u32::from(cloud.count) - 1)?;
        let viewer = self.viewer(
            viewer,
            if end.is_some() {
                usize::from(cloud.count)
            } else {
                1
            },
        )?;
        self.present(Cue::Dust {
            viewer,
            start,
            end,
            count: cloud.count,
            spread: cloud.spread,
            color: cloud.color,
        })
    }
}

impl condition::Host for MatchState {
    fn effect(&mut self, player: u32, kind: condition::Status, ticks: u32, level: u8) -> Checked {
        self.group(Capability::Condition)?;
        let player = self.member(player)?;
        valid(ticks <= 72_000 && (1..=10).contains(&level))?;
        let kind = match kind {
            condition::Status::Darkness => Status::Darkness,
            condition::Status::Blindness => Status::Blindness,
            condition::Status::Slowness => Status::Slowness,
            condition::Status::Speed => Status::Speed,
            condition::Status::Invisibility => Status::Invisibility,
            condition::Status::Strength => Status::Strength,
            condition::Status::Weakness => Status::Weakness,
            condition::Status::Regeneration => Status::Regeneration,
            condition::Status::JumpBoost => Status::JumpBoost,
            condition::Status::Resistance => Status::Resistance,
            condition::Status::NightVision => Status::NightVision,
        };
        self.player_action(Action::Effect {
            player,
            kind,
            ticks,
            level,
        })
    }

    fn health(&mut self, player: u32) -> Checked<condition::Vitality> {
        self.group(Capability::Condition)?;
        let player = self.member(player)?;
        let [current, maximum] = self
            .data
            .play
            .health
            .get(&player)
            .copied()
            .unwrap_or([20.0, 20.0]);
        Ok(condition::Vitality { current, maximum })
    }

    fn set_health(&mut self, player: u32, value: condition::Vitality) -> Checked {
        self.group(Capability::Condition)?;
        let player = self.living_member(player)?;
        let condition::Vitality { current, maximum } = value;
        valid((1.0..=1024.0).contains(&maximum) && current > 0.0 && current <= maximum)?;
        self.player_action(Action::Health {
            player,
            current,
            maximum,
        })?;
        self.data.play.health.insert(player, [current, maximum]);
        Ok(())
    }

    fn heal(&mut self, player: u32, amount: f32) -> Checked {
        self.group(Capability::Condition)?;
        let player = self.living_member(player)?;
        valid(amount > 0.0 && amount <= 1024.0)?;
        self.player_action(Action::Heal { player, amount })?;
        let hp = self.data.play.health.entry(player).or_insert([20.0, 20.0]);
        hp[0] = (hp[0] + amount).min(hp[1]);
        Ok(())
    }

    fn push(&mut self, player: u32, velocity: Vec3) -> Checked {
        self.group(Capability::Condition)?;
        let player = self.member(player)?;
        let velocity = [velocity.x, velocity.y, velocity.z];
        valid(velocity.iter().all(|v| v.abs() <= 3.9))?;
        self.player_action(Action::Push { player, velocity })
    }

    fn leap(&mut self, player: u32, velocity: Vec3) -> Checked {
        self.group(Capability::Condition)?;
        let player = self.living_member(player)?;
        let velocity = [velocity.x, velocity.y, velocity.z];
        valid(velocity[1] > 0. && velocity.iter().all(|v| v.abs() <= 3.9))?;
        self.player_action(Action::Leap { player, velocity })
    }

    fn hold(&mut self, player: u32, still: bool) -> Checked {
        self.group(Capability::Condition)?;
        let player = self.member(player)?;
        self.player_action(Action::Hold { player, still })
    }
}

impl visibility::Host for MatchState {
    fn hide(&mut self, player: u32, viewer: Option<u32>, hidden: bool) -> Checked {
        self.group(Capability::Visibility)?;
        let player = self.member(player)?;
        let viewer = self.viewer(viewer, 8)?;
        valid(viewer != Some(player))?;
        self.player_action(Action::Hide {
            player,
            viewer,
            hidden,
        })
    }

    fn glow(&mut self, player: u32, viewer: u32, glowing: bool) -> Checked {
        self.group(Capability::Visibility)?;
        let player = self.member(player)?;
        let viewer = self.member(viewer)?;
        valid(viewer != player)?;
        self.spend_viewers(1, 8)?;
        self.player_action(Action::Glow {
            player,
            viewer,
            glowing,
        })
    }
}

impl combat::Host for MatchState {
    fn side(&mut self, player: u32, team: u8) -> Checked {
        self.group(Capability::Combat)?;
        let player = self.member(player)?;
        valid(team < 16)?;
        self.player_action(Action::Side { player, team })
    }

    fn allow(&mut self, from: u8, to: u8, damage: bool) -> Checked {
        self.group(Capability::Combat)?;
        valid(from < 16 && to < 16)?;
        self.player_action(Action::Allow { from, to, damage })
    }

    fn require_weapon(&mut self, player: u32, item: Option<String>) -> Checked {
        self.group(Capability::Combat)?;
        let player = self.member(player)?;
        if let Some(item) = &item {
            self.kit_item(item)?;
            valid(item != "minecraft:air")?;
        }
        self.player_action(Action::RequireWeapon { player, item })
    }

    fn intercept(&mut self, enabled: bool) -> Checked {
        self.group(Capability::Combat)?;
        if enabled && self.input.is_none() {
            return Err(self.refuse(Capability::Events));
        }
        if enabled && !self.granted.contains(&Capability::Watching) {
            return Err(self.refuse(Capability::Watching));
        }
        self.player_action(Action::Intercept { enabled })
    }
}

impl watching::Host for MatchState {
    fn watch(&mut self, player: u32, enabled: bool) -> Checked {
        self.group(Capability::Watching)?;
        let player = self.living_member(player)?;
        self.viewer(None, 8)?;
        if self.data.play.returns.get(&player) == Some(&Action::Watch { player, enabled }) {
            return Ok(());
        }
        self.player_action(Action::Watch { player, enabled })?;
        let play = &mut self.data.play;
        let down = play.down_deadlines.remove(&player).is_some();
        if enabled {
            play.returns.remove(&player);
            play.watching.insert(player);
            if down {
                play.eliminated_watchers.insert(player);
            }
        } else if play.confirm_returns && play.watching.contains(&player) {
            play.returns
                .insert(player, Action::Watch { player, enabled });
        } else {
            play.watching.remove(&player);
            if (play.eliminated_watchers.remove(&player) || down)
                && let Some(hp) = play.health.get_mut(&player)
            {
                hp[0] = hp[1];
            }
        }
        Ok(())
    }

    fn revive(&mut self, player: u32, at: Vec3) -> Checked {
        self.group(Capability::Watching)?;
        let player = self.living_member(player)?;
        let at = point(at)?;
        self.viewer(None, 8)?;
        if self.data.play.returns.get(&player) == Some(&Action::Revive { player, at }) {
            return Ok(());
        }
        self.player_action(Action::Revive { player, at })?;
        self.data.play.down_deadlines.remove(&player);
        if self.data.play.confirm_returns && self.data.play.watching.contains(&player) {
            self.data
                .play
                .returns
                .insert(player, Action::Revive { player, at });
            return Ok(());
        }
        self.data.play.watching.remove(&player);
        self.data.play.eliminated_watchers.remove(&player);
        if let Some(hp) = self.data.play.health.get_mut(&player) {
            hp[0] = hp[1];
        }
        Ok(())
    }
}

impl items::Host for MatchState {
    fn lock(&mut self, player: u32, slot: u8, locked: bool) -> Checked {
        self.group(Capability::Items)?;
        let player = self.member(player)?;
        valid(slot <= 40)?;
        self.player_action(Action::Lock {
            player,
            slot,
            locked,
        })
    }

    fn cooldown(&mut self, player: u32, item: String, ticks: u32) -> Checked {
        self.group(Capability::Items)?;
        let player = self.member(player)?;
        self.kit_item(&item)?;
        valid(ticks <= 72_000)?;
        let tick = self.data.tick;
        let active = self.data.play.cooldowns.entry(player).or_default();
        active.retain(|_, until| *until > tick);
        if ticks > 0 && active.len() >= 41 && !active.contains_key(&item) {
            return Err(HostError::LimitExceeded);
        }
        self.player_action(Action::Cooldown {
            player,
            item: item.clone(),
            ticks,
        })?;
        let active = self.data.play.cooldowns.entry(player).or_default();
        if ticks == 0 {
            active.remove(&item);
        } else {
            active.insert(item, tick.saturating_add(u64::from(ticks)));
        }
        Ok(())
    }
}

fn angles(yaw: f32, pitch: f32) -> Checked {
    valid(yaw.abs() <= 360. && pitch.abs() <= 90.)
}

impl props::Host for MatchState {
    fn show(&mut self, slot: u8, viewer: Option<u32>, value: props::Body) -> Checked {
        self.group(Capability::Props)?;
        valid(slot < 32 && (0.1..=8.).contains(&value.scale))?;
        let viewer = viewer.map(|id| self.member(id)).transpose()?;
        let at = point(value.at)?;
        angles(value.yaw, value.pitch)?;
        let item = value.item;
        if item.starts_with("minecraft:") {
            self.resource(&item, true)?;
            valid(
                item != "minecraft:air"
                    && self
                        .data
                        .play
                        .view
                        .as_ref()
                        .is_none_or(|v| v.kit_item(&item)),
            )?;
        } else {
            valid(
                item.len() <= 64
                    && !self.contains_secret(&item)
                    && item.parse::<atoll_types::ContentId>().is_ok_and(|id| {
                        self.data
                            .play
                            .view
                            .as_ref()
                            .is_none_or(|v| v.release_prop(id))
                    }),
            )?;
        }
        let body = PropBody {
            item,
            at,
            yaw: value.yaw,
            pitch: value.pitch,
            scale: value.scale,
            full_bright: value.full_bright,
            transform: match value.transform {
                props::Transform::Head => PropTransform::Head,
                props::Transform::Fixed => PropTransform::Fixed,
            },
        };
        let old = self.data.play.props.get(&slot).copied();
        let everyone = self.data.roster.len().max(1);
        let count = |viewer: Option<Uuid>| viewer.map_or(everyone, |_| 1);
        // The engine prepares the new stack before removing the old display.
        self.prop_work(2 * count(viewer) + old.map_or(0, count))?;
        self.present(Cue::Prop {
            slot,
            viewer,
            change: PropChange::Show(body),
        })?;
        self.data.play.props.insert(slot, viewer);
        Ok(())
    }

    fn glide(&mut self, slot: u8, to: Vec3, yaw: f32, pitch: f32, ticks: u8) -> Checked {
        self.group(Capability::Props)?;
        valid(slot < 32 && ticks <= 59)?;
        let to = point(to)?;
        angles(yaw, pitch)?;
        let viewer = *self
            .data
            .play
            .props
            .get(&slot)
            .ok_or(HostError::InvalidHandle)?;
        self.prop_work(viewer.map_or(self.data.roster.len().max(1), |_| 1))?;
        self.present(Cue::Prop {
            slot,
            viewer,
            change: PropChange::Glide {
                to,
                yaw,
                pitch,
                ticks,
            },
        })
    }

    fn remove(&mut self, slot: u8) -> Checked {
        self.group(Capability::Props)?;
        valid(slot < 32)?;
        let Some(&viewer) = self.data.play.props.get(&slot) else {
            return Ok(());
        };
        self.prop_work(viewer.map_or(self.data.roster.len().max(1), |_| 1))?;
        self.present(Cue::Prop {
            slot,
            viewer: None,
            change: PropChange::Remove,
        })?;
        self.data.play.props.remove(&slot);
        Ok(())
    }
}

impl rules::Host for MatchState {
    fn restrict(&mut self, v: rules::Restrictions) -> Checked {
        self.group(Capability::Rules)?;
        self.present(Cue::Restrict(Restrictions {
            no_hunger: v.no_hunger,
            no_healing: v.no_healing,
            no_drops: v.no_drops,
            no_breaking: v.no_breaking,
            no_placing: v.no_placing,
        }))
    }

    fn sky(&mut self, time: u32, climate: rules::Weather) -> Checked {
        self.group(Capability::Rules)?;
        valid(time < 24_000)?;
        let climate = match climate {
            rules::Weather::Clear => Weather::Clear,
            rules::Weather::Rain => Weather::Rain,
            rules::Weather::Thunder => Weather::Thunder,
        };
        self.present(Cue::Sky { time, climate })
    }

    fn lightning(&mut self, at: Vec3) -> Checked {
        self.group(Capability::Rules)?;
        let at = point(at)?;
        let tick = self.data.tick;
        if self
            .data
            .play
            .last_lightning
            .is_some_and(|last| tick.saturating_sub(last) < 20)
        {
            return Err(HostError::LimitExceeded);
        }
        self.present(Cue::Lightning { at })?;
        self.data.play.last_lightning = Some(tick);
        Ok(())
    }
}

impl world_view::Host for MatchState {
    fn state(&mut self, name: String) -> Checked<u32> {
        self.group(Capability::WorldView)?;
        valid(
            !name.is_empty()
                && name.len() <= 256
                && name.bytes().all(|c| {
                    c.is_ascii_lowercase() || c.is_ascii_digit() || b"_:/.-[]=,".contains(&c)
                })
                && !self.contains_secret(&name),
        )?;
        self.data
            .play
            .view
            .as_ref()
            .map_or_else(
                || self.block_states.and_then(|resolve| resolve(&name)),
                |view| view.state(&name),
            )
            .map(u32::from)
            .ok_or(HostError::InvalidArgument)
    }

    fn block(&mut self, pos: BlockPos) -> Checked<u32> {
        self.group(Capability::WorldView)?;
        let pos = block_pos(pos)?;
        self.data
            .play
            .view
            .as_ref()
            .and_then(|view| view.block(pos))
            .map(|(id, _)| u32::from(id))
            .ok_or(HostError::InvalidArgument)
    }

    fn can_stand(&mut self, at: Vec3) -> Checked<bool> {
        self.group(Capability::WorldView)?;
        let at = point(at)?;
        Ok(self
            .data
            .play
            .view
            .as_ref()
            .is_some_and(|view| view.can_stand(at)))
    }

    fn look(&mut self, player: u32) -> Checked<Vec3> {
        self.group(Capability::WorldView)?;
        let player = self.member(player)?;
        self.data
            .play
            .look
            .get(&player)
            .copied()
            .map(vector)
            .ok_or(HostError::InvalidHandle)
    }

    fn motion(&mut self, player: u32) -> Checked<Option<(bool, bool, u32)>> {
        self.group(Capability::WorldView)?;
        let uuid = self.member(player)?;
        Ok(self
            .data
            .play
            .view
            .as_ref()
            .and_then(|view| view.motion(uuid)))
    }

    fn arrow_crossed(&mut self, centre: Vec3, radius: f64) -> Checked<bool> {
        self.group(Capability::WorldView)?;
        let centre = point(centre)?;
        valid((0.0..=2.0).contains(&radius))?;
        Ok(self
            .data
            .play
            .view
            .as_ref()
            .is_some_and(|view| view.arrow_crossed(centre, radius)))
    }

    fn line_clear(&mut self, start: Vec3, end: Vec3) -> Checked<bool> {
        self.group(Capability::WorldView)?;
        let (a, b) = (point(start)?, point(end)?);
        // Resolve simultaneous face crossings in the same order from either end.
        let (a, b) = if a <= b { (a, b) } else { (b, a) };
        let d: [f64; 3] = std::array::from_fn(|i| b[i] - a[i]);
        let length = d[0].hypot(d[1]).hypot(d[2]);
        valid(length <= 32.0)?;
        self.data
            .play
            .charge(Capability::WorldView, (length / 8.0).ceil() as u32)?;
        let world = self
            .data
            .play
            .view
            .as_ref()
            .ok_or(HostError::InvalidArgument)?;
        Ok(ray(world.as_ref(), a, b, d))
    }

    fn free_way(&mut self, start: Vec3, direction: Vec3, distance: f64) -> Checked<Vec3> {
        self.group(Capability::WorldView)?;
        let start = point(start)?;
        let length = direction.x.hypot(direction.y).hypot(direction.z);
        valid((0.0..=32.0).contains(&distance) && length.is_finite() && length > 0.0)?;
        self.data.play.charge(Capability::WorldView, 7)?;
        let world = self
            .data
            .play
            .view
            .as_ref()
            .ok_or(HostError::InvalidArgument)?;
        let unit = [
            direction.x / length,
            direction.y / length,
            direction.z / length,
        ];
        let mut previous = start;
        let mut checked = None;
        // Test the whole swept player box, including both ends of each
        // quarter-block interval. Even clipping a diagonal corner stops us.
        for step in 1..=128 {
            let d = (f64::from(step) / 4.0).min(distance);
            let next = std::array::from_fn(|i| start[i] + d * unit[i]);
            if !clear(world.as_ref(), previous, next, &mut checked) {
                break;
            }
            previous = next;
            if d >= distance {
                break;
            }
        }
        Ok(vector(previous))
    }
}

// Traverse every cell between the endpoints, including short intersections
// at diagonal corners. Each iteration moves one coordinate towards the end.
fn ray(world: &dyn WorldView, a: [f64; 3], b: [f64; 3], delta: [f64; 3]) -> bool {
    let mut tile = a.map(|v| v.floor() as i32);
    let goal = b.map(|v| v.floor() as i32);
    loop {
        let Some((state, open)) = world.block(tile) else {
            return false;
        };
        if !open && !world.sight_through(state, tile, a, delta) {
            return false;
        }
        let mut next = f64::INFINITY;
        let mut axis = None;
        for i in 0..3 {
            if tile[i] != goal[i] {
                let edge = tile[i] + i32::from(delta[i] > 0.0);
                let crossing = (f64::from(edge) - a[i]) / delta[i];
                if crossing < next {
                    next = crossing;
                    axis = Some(i);
                }
            }
        }
        let Some(i) = axis else { return tile == goal };
        tile[i] += (goal[i] - tile[i]).signum();
    }
}

fn clear(
    world: &dyn WorldView,
    a: [f64; 3],
    b: [f64; 3],
    checked: &mut Option<[std::ops::Range<i32>; 3]>,
) -> bool {
    let span = |i: usize, below: f64, above: f64| {
        let low = (a[i].min(b[i]) - below).floor() as i32;
        // An exact face touching the next block does not intersect it.
        let high = (a[i].max(b[i]) + above).ceil() as i32;
        low..high
    };
    let bounds = [span(0, 0.3, 0.3), span(1, 0.0, 1.8), span(2, 0.3, 0.3)];
    for x in bounds[0].clone() {
        for y in bounds[1].clone() {
            for z in bounds[2].clone() {
                // A straight sweep is monotone on every axis. The overlap
                // with the last box has already been checked on this call.
                if checked.as_ref().is_some_and(|[xs, ys, zs]| {
                    xs.contains(&x) && ys.contains(&y) && zs.contains(&z)
                }) {
                    continue;
                }
                if !(-64..320).contains(&y)
                    || x.unsigned_abs() > 29_999_984
                    || z.unsigned_abs() > 29_999_984
                    || !matches!(world.block([x, y, z]), Some((_, true)))
                {
                    return false;
                }
            }
        }
    }
    *checked = Some(bounds);
    true
}

#[cfg(test)]
mod tests {
    use super::super::{scores, tests::state};
    use super::*;
    use crate::bindings::atoll::game::types::HostError::*;

    fn interactive() -> MatchState {
        let mut game = state(2);
        game.granted.extend(Capability::ALL);
        game
    }

    #[test]
    fn a_leap_is_one_condition_effect_bound_to_the_living_player() {
        let mut game = state(1);
        let launch = |game: &mut MatchState| condition::Host::leap(game, 1, vector([0.3, 1., 0.]));
        assert!(matches!(launch(&mut game), Err(Denied)));
        game.granted.insert(Capability::Condition);
        launch(&mut game).unwrap();
        let [effect @ Effect::Player(Action::Leap { player, velocity })] =
            game.data.effects.as_slice()
        else {
            panic!("expected one launch")
        };
        assert_eq!(*velocity, [0.3, 1., 0.]);
        assert!(effect.targets_current(|id| id == *player));
        assert!(!effect.targets_current(|_| false));
        game.data.play.health.insert(*player, [0., 20.]);
        assert!(matches!(launch(&mut game), Err(InvalidArgument)));
        assert_eq!(game.data.effects.len(), 1);
    }

    #[test]
    fn a_required_weapon_must_belong_to_the_match_and_name_a_player() {
        let mut game = state(1);
        let require = |g: &mut MatchState, player, item: Option<&str>| {
            combat::Host::require_weapon(g, player, item.map(str::to_owned))
        };
        assert!(matches!(require(&mut game, 1, None), Err(Denied)));
        game.granted.insert(Capability::Combat);
        game.data.play.view = Some(Arc::new(Hall));
        assert!(require(&mut game, 99, Some("minecraft:stick")).is_err());
        for item in ["minecraft:air", "minecraft:unknown", "bad id"] {
            assert!(matches!(
                require(&mut game, 1, Some(item)),
                Err(InvalidArgument)
            ));
        }
        assert!(game.data.effects.is_empty());
        assert!(require(&mut game, 1, Some("minecraft:stick")).is_ok());
        assert!(require(&mut game, 1, Some("cnt_01J00000000000000000000002")).is_ok());
        assert!(require(&mut game, 1, None).is_ok());
    }

    #[test]
    fn pictures_require_screen_a_live_viewer_a_short_duration_and_alternative_text() {
        let mut game = state(1);
        let show = |game: &mut MatchState, viewer, text: &str, ticks| {
            screen::Host::picture(game, viewer, "hall:panel".into(), text.into(), ticks)
        };
        assert!(matches!(show(&mut game, None, "Caught", 20), Err(Denied)));
        game.granted.insert(Capability::Screen);
        assert!(show(&mut game, Some(99), "Caught", 20).is_err());
        assert!(show(&mut game, None, "", 20).is_err());
        assert!(show(&mut game, None, "Caught", 201).is_err());
        assert!(game.data.effects.is_empty());
        assert!(show(&mut game, Some(1), "Caught", 20).is_ok());
        assert_eq!(game.data.play.recipients, 3);
    }

    #[test]
    fn each_interface_checks_its_own_grant_before_resolving_handles() {
        let mut game = state(1);
        for result in [
            sounds::Host::stop(&mut game, Some(99), None, None),
            screen::Host::title(&mut game, Some(99), None),
            particles::Host::show(&mut game, Some(99), cloud()),
            condition::Host::hold(&mut game, 99, true),
            visibility::Host::glow(&mut game, 99, 1, true),
            combat::Host::side(&mut game, 99, 1),
            watching::Host::watch(&mut game, 99, true),
            world_view::Host::look(&mut game, 99).map(drop),
            items::Host::lock(&mut game, 99, 0, true),
            props::Host::remove(&mut game, 32),
            rules::Host::sky(&mut game, 0, rules::Weather::Rain),
        ] {
            assert!(matches!(result, Err(Denied)));
        }
        assert_eq!(game.data.refusals.len(), 11);
        assert!(game.data.effects.is_empty());
    }

    fn lantern() -> props::Body {
        props::Body {
            item: "minecraft:lantern".into(),
            at: vector([0.5, 65., 1.]),
            yaw: 0.,
            pitch: 0.,
            scale: 0.1,
            full_bright: true,
            transform: props::Transform::Fixed,
        }
    }

    #[test]
    fn props_check_pose_audience_and_slot_before_charging_packets() {
        let g = &mut interactive();
        for body in [
            props::Body {
                item: "minecraft:air".into(),
                ..lantern()
            },
            props::Body {
                item: "cnt_unknown".into(),
                ..lantern()
            },
            props::Body {
                scale: 0.09,
                ..lantern()
            },
            props::Body {
                scale: f32::NAN,
                ..lantern()
            },
            props::Body {
                scale: 8.1,
                ..lantern()
            },
            props::Body {
                yaw: f32::INFINITY,
                ..lantern()
            },
            props::Body {
                pitch: 91.,
                ..lantern()
            },
            props::Body {
                at: vector([0., 320., 0.]),
                ..lantern()
            },
        ] {
            assert!(matches!(
                props::Host::show(g, 0, None, body),
                Err(InvalidArgument)
            ));
        }
        assert!(matches!(
            props::Host::show(g, 32, None, lantern()),
            Err(InvalidArgument)
        ));
        assert!(matches!(
            props::Host::show(g, 31, Some(99), lantern()),
            Err(InvalidHandle)
        ));
        assert!(matches!(
            props::Host::glide(g, 31, lantern().at, 0., 0., 1),
            Err(InvalidHandle)
        ));
        assert!(g.data.effects.is_empty());
        assert_eq!(g.data.play.recipients, 0);
        props::Host::show(g, 31, None, lantern()).unwrap();
        assert!(matches!(
            props::Host::glide(g, 31, lantern().at, 0., 0., 60),
            Err(InvalidArgument)
        ));
        props::Host::glide(g, 31, lantern().at, -360., -90., 59).unwrap();
        let item = atoll_types::ContentId::generate().to_string();
        props::Host::show(
            g,
            31,
            Some(1),
            props::Body {
                item,
                scale: 8.,
                ..lantern()
            },
        )
        .unwrap();
        assert_eq!(g.data.play.recipients, 4 + 2 + 2 + 2);
        let owner = g.member(1).unwrap();
        assert!(
            !g.data
                .effects
                .last()
                .unwrap()
                .targets_current(|id| id != owner)
        );
        g.data.release(Some(owner));
        assert!(matches!(
            props::Host::glide(g, 31, lantern().at, 0., 0., 0),
            Err(InvalidHandle)
        ));
        props::Host::remove(g, 31).unwrap();
        assert_eq!(g.data.play.recipients, 10);
    }

    #[test]
    fn a_missing_release_item_keeps_the_old_prop_and_audience() {
        let g = &mut interactive();
        props::Host::show(g, 0, Some(1), lantern()).unwrap();
        g.data.play.view = Some(Arc::new(Hall));
        let unknown = props::Body {
            item: atoll_types::ContentId::generate().to_string(),
            ..lantern()
        };
        assert!(matches!(
            props::Host::show(g, 0, None, unknown),
            Err(InvalidArgument)
        ));
        assert_eq!(g.data.effects.len(), 1);
        assert_eq!(g.data.play.props[&0], Some(g.member(1).unwrap()));
        props::Host::glide(g, 0, lantern().at, 0., 0., 1).unwrap();
        assert_eq!(g.data.play.recipients, 3);
    }

    #[test]
    fn replacing_a_prop_is_atomic_at_the_packet_limit() {
        let g = &mut interactive();
        props::Host::show(g, 0, None, lantern()).unwrap();
        g.budget.effects_per_callback = 1;
        // No more effects fit. Keep the public display and all the remaining
        // delivery budget for a glide or removal.
        assert!(matches!(
            props::Host::show(g, 0, Some(1), lantern()),
            Err(LimitExceeded)
        ));
        assert_eq!(g.data.effects.len(), 1);
        assert_eq!(g.data.play.recipients, 4);
        g.budget.effects_per_callback = 64;
        g.data.play.recipients = 1021;
        assert!(matches!(
            props::Host::show(g, 0, Some(1), lantern()),
            Err(LimitExceeded)
        ));
        assert_eq!(g.data.effects.len(), 1);
        props::Host::glide(g, 0, lantern().at, 0., 0., 0).unwrap();
        assert_eq!(g.data.play.recipients, 1023);
        g.data.release_round();
        assert!(g.data.play.props.is_empty());
        assert!(matches!(g.data.effects.last(), Some(Effect::RoundEnded)));
    }

    fn cloud() -> particles::Dust {
        particles::Dust {
            start: vector([0.0, 64.0, 0.0]),
            end: None,
            count: 32,
            color: 0x11ffff,
            spread: 0.1,
        }
    }

    #[test]
    fn game_sound_names_follow_the_release_key_grammar() {
        let mut game = interactive();
        for invalid in [
            "...:bell",
            "a/b:bell",
            "a:./bell",
            "a:bell//end",
            "a:bell/..",
        ] {
            assert!(matches!(
                sounds::Host::stop(&mut game, None, Some(invalid.into()), None),
                Err(InvalidArgument)
            ));
        }
        assert!(game.data.effects.is_empty());
        assert!(sounds::Host::stop(&mut game, None, Some("a:bell..end".into()), None).is_ok());
    }

    #[test]
    fn invalid_arguments_and_stale_viewers_queue_nothing() {
        let mut g = interactive();
        assert!(matches!(
            visibility::Host::hide(&mut g, 1, Some(3), true),
            Err(InvalidHandle)
        ));
        assert!(matches!(
            visibility::Host::glow(&mut g, 3, 1, true),
            Err(InvalidHandle)
        ));
        assert!(matches!(
            screen::Host::title(&mut g, Some(3), None),
            Err(InvalidHandle)
        ));
        for result in [
            condition::Host::heal(&mut g, 1, f32::NAN),
            condition::Host::push(&mut g, 1, vector([0.0, 0.0, f64::INFINITY])),
            condition::Host::leap(&mut g, 1, vector([0.0, 0.0, 0.2])),
            condition::Host::leap(&mut g, 1, vector([f64::NAN, 1.0, 0.0])),
            condition::Host::set_health(
                &mut g,
                1,
                condition::Vitality {
                    current: 21.0,
                    maximum: 20.0,
                },
            ),
            items::Host::lock(&mut g, 1, 41, true),
            items::Host::cooldown(&mut g, 1, "minecraft:../stone".into(), 10),
            combat::Host::allow(&mut g, 16, 0, false),
            rules::Host::sky(&mut g, 24000, rules::Weather::Thunder),
            screen::Host::boss_bar(
                &mut g,
                None,
                0,
                Some(screen::Bar {
                    text: "bad".into(),
                    progress: f32::NAN,
                    color: screen::BarColor::Blue,
                }),
            ),
            particles::Host::show(
                &mut g,
                None,
                particles::Dust {
                    color: 1 << 24,
                    ..cloud()
                },
            ),
            watching::Host::revive(&mut g, 1, vector([0.0, 320.0, 0.0])),
            sounds::Host::play(
                &mut g,
                None,
                sounds::Sound {
                    name: "minecraft:test".into(),
                    channel: sounds::Category::Weather,
                    at: None,
                    volume: 1.0,
                    pitch: f32::INFINITY,
                },
            ),
        ] {
            assert!(matches!(result, Err(InvalidArgument)));
        }
        assert!(matches!(combat::Host::intercept(&mut g, true), Err(Denied)));
        assert!(g.data.effects.is_empty());
    }

    #[test]
    fn callbacks_share_the_tick_limit_but_matches_do_not() {
        let mut a = interactive();
        let show = |game: &mut MatchState| particles::Host::show(game, None, cloud());
        for _ in 0..2 {
            a.begin_callback();
            for _ in 0..4 {
                assert!(show(&mut a).is_ok());
            }
            assert!(matches!(show(&mut a), Err(LimitExceeded)));
        }
        a.begin_callback();
        assert!(matches!(show(&mut a), Err(LimitExceeded)));
        assert!(condition::Host::hold(&mut a, 1, true).is_ok());
        assert!(show(&mut interactive()).is_ok());
        a.data.tick += 1;
        a.begin_callback();
        assert!(show(&mut a).is_ok());
    }

    #[test]
    fn a_full_audience_spends_the_shared_viewer_budget_until_the_next_tick() {
        let mut game = state(32);
        game.granted.extend(Capability::ALL);
        let line = particles::Dust {
            end: Some(vector([16.0, 64.0, 0.0])),
            ..cloud()
        };
        assert!(particles::Host::show(&mut game, None, line).is_ok());
        game.begin_callback();
        assert!(matches!(
            screen::Host::action_bar(&mut game, Some(1), "one".into()),
            Err(LimitExceeded)
        ));
        assert!(matches!(
            sounds::Host::stop(&mut game, None, None, None),
            Err(LimitExceeded)
        ));
        assert_eq!(game.data.effects.len(), 1);
        // The guest cannot spend the host's cleanup or a sibling's allowance.
        game.data.release(None);
        assert_eq!(game.data.effects.last(), Some(&Effect::Clear(None)));
        assert!(screen::Host::action_bar(&mut interactive(), Some(1), "two".into()).is_ok());
        game.data.tick += 1;
        game.begin_callback();
        assert!(screen::Host::action_bar(&mut game, Some(1), "three".into()).is_ok());
    }

    #[test]
    fn changing_a_body_pays_for_every_viewer_before_mutating_state() {
        let mut game = state(32);
        game.granted.extend(Capability::ALL);
        let at = vector([0., 64., 0.]);
        assert!(visibility::Host::hide(&mut game, 1, None, true).is_ok());
        assert!(watching::Host::watch(&mut game, 1, true).is_ok());
        game.begin_callback();
        assert!(watching::Host::revive(&mut game, 1, at).is_ok());
        assert!(visibility::Host::hide(&mut game, 1, None, false).is_ok());
        assert!(matches!(
            watching::Host::watch(&mut game, 2, true),
            Err(LimitExceeded)
        ));
        assert!(game.data.play.watching.is_empty());
        assert_eq!(game.data.effects.len(), 4);
        game.data.tick += 1;
        game.begin_callback();
        assert!(visibility::Host::hide(&mut game, 1, Some(2), true).is_ok());
        assert!(visibility::Host::glow(&mut game, 1, 2, true).is_ok());
        assert_eq!(game.data.play.recipients, 16);
    }

    #[test]
    fn a_teleport_alone_owns_round_cleanup() {
        let mut game = state(1);
        game.granted.insert(Capability::Teleport);
        super::super::teleport::Host::teleport(&mut game, 1, vector([1., 64., 2.])).unwrap();
        game.data.release_round();
        assert!(matches!(
            game.data.effects.last(),
            Some(Effect::Clear(None))
        ));
    }

    #[test]
    fn legacy_effects_have_independent_tick_limits_across_callbacks() {
        use super::super::{blocks, messages, teleport};
        let mut game = state(32);
        game.granted.extend(Capability::ALL);
        let tell = |g: &mut MatchState| messages::Host::broadcast(g, "go".into());
        let move_one = |g: &mut MatchState| teleport::Host::teleport(g, 1, vector([1., 64., 2.]));
        let place =
            |g: &mut MatchState| blocks::Host::set_block(g, BlockPos { x: 1, y: 64, z: 2 }, 1);
        for i in 0..256 {
            game.begin_callback();
            if i < 128 {
                assert!(tell(&mut game).is_ok());
            }
            assert!(place(&mut game).is_ok());
            assert!(move_one(&mut game).is_ok());
        }
        game.begin_callback();
        for result in [tell(&mut game), place(&mut game), move_one(&mut game)] {
            assert!(matches!(result, Err(LimitExceeded)));
        }
        game.data.tick += 1;
        game.begin_callback();
        assert!(tell(&mut game).is_ok() && place(&mut game).is_ok() && move_one(&mut game).is_ok());
    }

    #[test]
    fn lightning_waits_twenty_ticks_even_across_rounds_and_callbacks() {
        let flash = |game: &mut MatchState| rules::Host::lightning(game, vector([0., 64., 0.]));
        let mut game = interactive();
        assert!(flash(&mut game).is_ok());
        game.begin_callback();
        assert!(matches!(flash(&mut game), Err(LimitExceeded)));
        game.data.release_round();
        game.data.tick = 19;
        game.begin_callback();
        assert!(matches!(flash(&mut game), Err(LimitExceeded)));
        assert!(flash(&mut interactive()).is_ok());
        game.data.tick = 20;
        game.begin_callback();
        assert!(flash(&mut game).is_ok());
        assert_eq!(
            game.data
                .effects
                .iter()
                .filter(|e| matches!(e, Effect::Present(Cue::Lightning { .. })))
                .count(),
            2
        );
    }

    #[test]
    fn world_queries_and_rules_have_independent_tick_limits() {
        let mut game = interactive();
        game.data.play.view = Some(Arc::new(Hall));
        let step = |game: &mut MatchState| {
            world_view::Host::free_way(game, vector([0.5, 64.0, 0.5]), vector([1.0, 0.0, 0.0]), 1.0)
        };
        for _ in 0..2 {
            game.begin_callback();
            for _ in 0..8 {
                assert!(rules::Host::sky(&mut game, 0, rules::Weather::Rain).is_ok());
                assert!(step(&mut game).is_ok());
            }
            assert!(matches!(step(&mut game), Err(LimitExceeded)));
            assert!(matches!(
                rules::Host::sky(&mut game, 1, rules::Weather::Clear),
                Err(LimitExceeded)
            ));
        }
        game.begin_callback();
        assert!(matches!(step(&mut game), Err(LimitExceeded)));
        assert!(matches!(
            rules::Host::sky(&mut game, 1, rules::Weather::Clear),
            Err(LimitExceeded)
        ));
        assert!(items::Host::lock(&mut game, 1, 0, true).is_ok());
    }

    #[test]
    fn returning_from_elimination_projects_full_health_immediately() {
        for seat in [false, true] {
            let mut game = interactive();
            let player = game.member(1).unwrap();
            game.data.play.health.insert(player, [1., 32.]);
            game.data.play.down_deadlines.insert(player, 100);
            if seat {
                watching::Host::watch(&mut game, 1, true).unwrap();
            }
            watching::Host::watch(&mut game, 1, false).unwrap();
            assert_eq!(condition::Host::health(&mut game, 1).unwrap().current, 32.);
            game.data.play.health.insert(player, [7., 32.]);
            watching::Host::watch(&mut game, 1, true).unwrap();
            watching::Host::watch(&mut game, 1, false).unwrap();
            assert_eq!(condition::Host::health(&mut game, 1).unwrap().current, 7.);
        }
    }

    #[test]
    fn a_real_death_cannot_be_turned_into_a_watcher_or_healed_by_the_guest() {
        let mut game = interactive();
        let player = game.member(1).unwrap();
        game.data.play.health.insert(player, [0., 20.]);
        let full = condition::Vitality {
            current: 20.,
            maximum: 20.,
        };
        for result in [
            condition::Host::set_health(&mut game, 1, full),
            condition::Host::heal(&mut game, 1, 1.),
            watching::Host::watch(&mut game, 1, true),
            watching::Host::revive(&mut game, 1, vector([0., 64., 0.])),
        ] {
            assert!(matches!(result, Err(InvalidArgument)));
        }
        assert!(game.data.play.watching.is_empty());
        assert!(game.data.effects.is_empty());
        game.data.release_round();
        assert!(matches!(
            watching::Host::watch(&mut game, 1, true),
            Err(InvalidArgument)
        ));
        game.data.release(None);
        assert_eq!(condition::Host::health(&mut game, 1).unwrap().current, 0.);
        assert!(matches!(
            condition::Host::heal(&mut game, 1, 1.),
            Err(InvalidArgument)
        ));
        game.data.play.health.insert(player, [1., 20.]);
        assert!(watching::Host::watch(&mut game, 1, true).is_ok());
        game.data.play.health.insert(player, [0., 20.]);
        game.data.release(Some(player));
        assert!(!game.data.play.health.contains_key(&player));
    }

    #[test]
    fn a_successful_decision_cancels_the_timeout_even_on_the_last_tick() {
        let mut game = interactive();
        let first = game.member(1).unwrap();
        let second = game.member(2).unwrap();
        game.data
            .play
            .down_deadlines
            .extend([(first, 100), (second, 100)]);
        game.data.tick = 100;
        assert!(
            watching::Host::revive(
                &mut game,
                1,
                Vec3 {
                    x: 1.,
                    y: 65.,
                    z: 2.
                }
            )
            .is_ok()
        );
        assert!(watching::Host::watch(&mut game, 2, true).is_ok());
        game.watch_unanswered();
        assert_eq!(game.data.effects.len(), 2);
        assert!(game.data.play.down_deadlines.is_empty());
        assert!(game.data.log.is_empty());
    }

    #[test]
    fn a_refused_watch_restores_scoring_but_preserves_newer_requests() {
        let mut game = interactive();
        game.data.play.confirm_returns = true;
        let player = game.member(1).unwrap();
        watching::Host::watch(&mut game, 1, true).unwrap();
        // A sample taken before this signal cannot decide its outcome.
        game.data.rollback_watch(player);
        assert!(matches!(
            scores::Host::set_score(&mut game, "wins".into(), 1, 1),
            Err(Denied)
        ));
        game.data.effects.clear();
        game.data.rollback_watch(player);
        assert!(scores::Host::set_score(&mut game, "wins".into(), 1, 1).is_ok());
    }

    #[test]
    fn changing_revive_destinations_keep_one_priority_slot() {
        let mut game = interactive();
        game.data.play.confirm_returns = true;
        let player = game.member(1).unwrap();
        watching::Host::watch(&mut game, 1, true).unwrap();
        game.data.effects.clear();
        watching::Host::revive(&mut game, 1, vector([1., 64., 0.])).unwrap();
        game.data.effects.clear();
        game.data.confirm_returns(&BTreeMap::new());

        let notice = Effect::Broadcast {
            text: "busy".into(),
        };
        game.data.effects.push(Effect::RoundEnded);
        game.data.effects.push(notice.clone());
        for x in [2., 3.] {
            watching::Host::revive(&mut game, 1, vector([x, 64., 0.])).unwrap();
        }
        game.data.retry_returns(1);
        assert_eq!(
            game.data.effects,
            [
                Effect::RoundEnded,
                Effect::Player(Action::Revive {
                    player,
                    at: [3., 64., 0.]
                }),
                notice,
            ]
        );
    }

    #[test]
    fn spectator_returns_retry_until_accepted_and_expire_on_leave() {
        let mut game = interactive();
        game.data.play.confirm_returns = true;
        let player = game.member(1).unwrap();
        watching::Host::watch(&mut game, 1, true).unwrap();
        watching::Host::watch(&mut game, 1, false).unwrap();
        let action = Action::Watch {
            player,
            enabled: false,
        };
        for _ in 0..2 {
            game.data.effects.clear();
            game.data.confirm_returns(&BTreeMap::new());
            assert!(matches!(
                scores::Host::set_score(&mut game, "wins".into(), 1, 1),
                Err(Denied)
            ));
            game.data.retry_returns(0);
            assert_eq!(game.data.effects, [Effect::Player(action.clone())]);
        }
        game.data.effects.clear();
        game.data.confirm_returns(&[(player, action)].into());
        game.data.retry_returns(0);
        assert!(game.data.effects.is_empty());
        assert!(scores::Host::set_score(&mut game, "wins".into(), 1, 1).is_ok());

        watching::Host::watch(&mut game, 1, true).unwrap();
        watching::Host::revive(&mut game, 1, vector([1., 64., 1.])).unwrap();
        assert!(game.data.play.watching.contains(&player));
        game.data.release(Some(player));
        assert!(game.data.play.returns.is_empty());
    }

    #[test]
    fn watching_suspends_scoring_and_release_is_idempotent() {
        let mut g = interactive();
        assert!(watching::Host::watch(&mut g, 1, true).is_ok());
        assert!(matches!(
            scores::Host::set_score(&mut g, "wins".into(), 1, 1),
            Err(Denied)
        ));
        assert!(g.data.scores.is_empty());
        g.data.release(None);
        g.data.release(None);
        assert_eq!(g.data.effects.last(), Some(&Effect::Clear(None)));
        assert_eq!(g.data.effects.len(), 2);
        assert!(scores::Host::set_score(&mut g, "wins".into(), 1, 1).is_ok());
    }

    #[test]
    fn state_names_can_be_resolved_before_the_first_world_sample() {
        let mut game = interactive();
        game.block_states = Some(|name| (name == "minecraft:air").then_some(0));
        assert!(matches!(
            world_view::Host::state(&mut game, "minecraft:air".into()),
            Ok(0)
        ));
        assert!(matches!(
            world_view::Host::state(&mut game, "minecraft:unknown".into()),
            Err(InvalidArgument)
        ));
        assert!(matches!(
            world_view::Host::block(&mut game, BlockPos { x: 0, y: 1, z: 0 }),
            Err(InvalidArgument)
        ));
    }

    struct Hall;

    impl WorldView for Hall {
        fn kit_item(&self, name: &str) -> bool {
            name == "minecraft:stick" || name == "cnt_01J00000000000000000000002"
        }

        fn released_item(&self, key: &str) -> Option<String> {
            (key == "hall:mask").then(|| "cnt_01J00000000000000000000002".into())
        }

        fn state(&self, name: &str) -> Option<u16> {
            (name == "minecraft:stone").then_some(1)
        }
        fn can_stand(&self, at: [f64; 3]) -> bool {
            at == [3.5, 66., 0.5]
        }
        fn block(&self, [x, y, z]: [i32; 3]) -> Option<(u16, bool)> {
            let wall = x == 3 && y == 65;
            (z >= 0).then_some((u16::from(wall), !wall))
        }
    }

    #[test]
    fn rays_cross_an_open_doorway_but_stop_at_its_panel_and_unloaded_terrain() {
        struct Door;
        impl WorldView for Door {
            fn kit_item(&self, _: &str) -> bool {
                false
            }
            fn state(&self, _: &str) -> Option<u16> {
                None
            }
            fn block(&self, [x, _, _]: [i32; 3]) -> Option<(u16, bool)> {
                (x >= 0).then_some(if x == 1 { (7, false) } else { (0, true) })
            }
            fn sight_through(
                &self,
                state: u16,
                pos: [i32; 3],
                start: [f64; 3],
                delta: [f64; 3],
            ) -> bool {
                assert_eq!((state, pos), (7, [1, 65, 0]));
                start[2].min(start[2] + delta[2]) > 0.1875
            }
        }
        let mut game = interactive();
        game.data.play.view = Some(Arc::new(Door));
        let centre = [1.5, 65.5, 0.5];
        for (from, to, clear) in [
            ([0.5, 65.5, 0.5], [2.5, 65.5, 0.5], true),
            (centre, centre, true),
            (centre, [1.75, 65.5, 0.1], false),
            (centre, [-0.5, 65.5, 0.5], false),
        ] {
            for (a, b) in [(from, to), (to, from)] {
                let seen = world_view::Host::line_clear(&mut game, vector(a), vector(b));
                assert_eq!(seen.ok(), Some(clear));
            }
        }
    }

    #[test]
    fn a_landing_needs_a_valid_position_and_a_floor_confirmed_by_the_view() {
        let mut game = interactive();
        let landing =
            |game: &mut MatchState, y| world_view::Host::can_stand(game, vector([3.5, y, 0.5]));
        assert_eq!(landing(&mut game, 66.).ok(), Some(false));
        game.data.play.view = Some(Arc::new(Hall));
        assert_eq!(landing(&mut game, 66.).ok(), Some(true));
        assert_eq!(landing(&mut game, 67.).ok(), Some(false));
        assert!(landing(&mut game, f64::NAN).is_err());
    }

    #[test]
    fn sight_at_a_corner_is_reciprocal() {
        let mut game = interactive();
        game.data.play.view = Some(Arc::new(Hall));
        let a = [2.5, 65.5, 0.5];
        // The wall at (3, 65, 0) meets the exact diagonal at a single edge.
        for (y, clear) in [(66.49, false), (66.5, false), (66.51, true)] {
            let b = [3.5, y, 0.5];
            for (from, to) in [(a, b), (b, a)] {
                let seen = world_view::Host::line_clear(&mut game, vector(from), vector(to));
                assert_eq!(seen.ok(), Some(clear));
            }
        }
    }

    #[test]
    fn sight_checks_the_endpoints_solid_cells_and_the_query_bounds() {
        let mut game = interactive();
        game.data.play.view = Some(Arc::new(Hall));
        let p = |x| vector([x, 65.5, 0.5]);
        for (start, end, open) in [
            (0.1, 2.9, true),
            (4.5, 0.5, false),
            (3.0, 3.0, false),
            (2.5, 3.0, false),
        ] {
            assert_eq!(
                world_view::Host::line_clear(&mut game, p(start), p(end)).ok(),
                Some(open)
            );
        }
        assert!(world_view::Host::line_clear(&mut game, p(0.0), p(33.0)).is_err());
        assert!(world_view::Host::arrow_crossed(&mut game, p(0.0), f64::NAN).is_err());
        assert!(world_view::Host::motion(&mut game, 99).is_err());
        assert!(matches!(world_view::Host::motion(&mut game, 1), Ok(None)));
    }

    #[test]
    fn kit_lookup_equip_and_cooldown_agree_on_the_release_id() {
        use crate::bindings::atoll::game::kits;
        let mut game = interactive();
        game.data.play.view = Some(Arc::new(Hall));
        let Ok(Some(item)) = kits::Host::released_item(&mut game, "hall:mask".into()) else {
            panic!("missing released item");
        };
        let slot = kits::KitSlot {
            slot: 39,
            item: item.clone(),
            count: 1,
        };
        assert!(kits::Host::equip(&mut game, 1, "mask".into(), vec![slot]).is_ok());
        assert!(items::Host::lock(&mut game, 1, 39, true).is_ok());
        assert!(items::Host::cooldown(&mut game, 1, item, 30).is_ok());
        let absent = kits::KitSlot {
            slot: 39,
            item: "cnt_01J00000000000000000000003".into(),
            count: 1,
        };
        assert!(matches!(
            kits::Host::equip(&mut game, 1, "mask".into(), vec![absent]),
            Err(InvalidArgument)
        ));
        assert_eq!(game.data.effects.len(), 3);
    }

    #[test]
    fn an_unknown_cooldown_does_not_consume_a_slot_or_send_an_effect() {
        let mut game = interactive();
        game.data.play.view = Some(Arc::new(Hall));
        for item in ["other:stick", "minecraft:unknown"] {
            assert!(matches!(
                items::Host::cooldown(&mut game, 1, item.into(), 5),
                Err(InvalidArgument)
            ));
        }
        assert!(game.data.play.cooldowns.is_empty());
        assert!(game.data.effects.is_empty());
        assert!(items::Host::cooldown(&mut game, 1, "minecraft:stick".into(), 5).is_ok());
    }

    #[test]
    fn a_maximum_length_step_reads_each_block_only_once() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        struct Open(AtomicUsize);
        impl WorldView for Open {
            fn kit_item(&self, _: &str) -> bool {
                false
            }
            fn state(&self, _: &str) -> Option<u16> {
                None
            }
            fn block(&self, _: [i32; 3]) -> Option<(u16, bool)> {
                self.0.fetch_add(1, Ordering::Relaxed);
                Some((0, true))
            }
        }
        let mut game = interactive();
        let view = Arc::new(Open(AtomicUsize::new(0)));
        game.data.play.view = Some(view.clone());
        let end = world_view::Host::free_way(
            &mut game,
            vector([0.5, 64.0, 0.5]),
            vector([0.0, 0.0, 1.0]),
            32.0,
        )
        .unwrap();
        assert_eq!(end.z, 32.5);
        assert_eq!(view.0.load(Ordering::Relaxed), 33 * 2);
    }

    #[test]
    fn steps_stop_at_head_height_and_unloaded_chunks_even_on_a_diagonal() {
        let mut g = interactive();
        g.data.play.view = Some(Arc::new(Hall));
        let walk = |g: &mut MatchState, dir| {
            world_view::Host::free_way(g, vector([0.5, 64.0, 0.5]), vector(dir), 8.0)
        };
        let hit = walk(&mut g, [2.0, 0.0, 1.0]).unwrap();
        assert!(hit.x > 2.4 && hit.x <= 2.7 && hit.z > 1.0);
        assert_eq!(walk(&mut g, [0.0, 0.0, -1.0]).unwrap().z, 0.5);
        assert_eq!(walk(&mut g, [0.0, 0.0, 1.0]).unwrap().z, 8.5);
        assert!(matches!(walk(&mut g, [0.0; 3]), Err(InvalidArgument)));
        assert!(matches!(
            world_view::Host::state(&mut g, "minecraft:stone".into()),
            Ok(1)
        ));
    }
}
