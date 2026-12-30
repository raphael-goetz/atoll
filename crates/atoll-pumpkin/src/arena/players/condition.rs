//! Snapshots exist only while this game owns a change. The engine invalidates
//! an effect's token when a potion, command or natural expiry replaces it.

use std::{
    collections::BTreeMap,
    sync::{Arc, Weak, atomic::Ordering::Relaxed},
};

use atoll_types::play::Status;
use pumpkin_core::entity::player::Player;
use pumpkin_data::{attributes::Attributes, effect::StatusEffect, potion::Effect};
use pumpkin_util::math::vector3::Vector3;

use super::GamePlayers;

fn status(kind: Status) -> &'static StatusEffect {
    match kind {
        Status::Darkness => &StatusEffect::DARKNESS,
        Status::Blindness => &StatusEffect::BLINDNESS,
        Status::Slowness => &StatusEffect::SLOWNESS,
        Status::Speed => &StatusEffect::SPEED,
        Status::Invisibility => &StatusEffect::INVISIBILITY,
        Status::Strength => &StatusEffect::STRENGTH,
        Status::Weakness => &StatusEffect::WEAKNESS,
        Status::Regeneration => &StatusEffect::REGENERATION,
        Status::JumpBoost => &StatusEffect::JUMP_BOOST,
        Status::Resistance => &StatusEffect::RESISTANCE,
        Status::NightVision => &StatusEffect::NIGHT_VISION,
    }
}

struct Applied {
    owner: Weak<()>,
    previous: Option<Effect>,
    since: i32,
}

impl Applied {
    fn release(self, player: &Player, kind: Status) {
        let effect = status(kind);
        if self.owner.upgrade().is_some() {
            // The living-entity path already sends removal to self and viewers.
            player.living_entity.remove_effect(effect);
        } else if player.has_effect(effect) {
            // A newer source owns this status.
            return;
        }
        if let Some(mut prior) = self.previous {
            if prior.duration >= 0 {
                prior.duration -= player.tick_counter.load(Relaxed).wrapping_sub(self.since);
                if prior.duration <= 0 {
                    return;
                }
            }
            player.add_effect(prior);
        }
    }
}

#[derive(Default)]
pub(super) struct Condition {
    effects: BTreeMap<Status, Applied>,
    leap: Option<Vector3<f64>>,
    health: Option<(f32, f32)>,
    refill: bool,
    movement: Option<bool>,
    held: bool,
}

impl Condition {
    pub(super) fn leap(&mut self, player: &Player) {
        // Pumpkin charges only the part of a fall below the impulse's
        // origin. The bottom of this dimension covers every possible
        // landing. The fall calculation itself consumes the impulse.
        let mut origin = player.position();
        origin.y = f64::from(player.world().dimension.min_y);
        player
            .living_entity
            .set_ignore_fall_damage_from_current_impulse(true, origin);
        self.leap = Some(origin);
    }

    pub(super) fn end_leap(&mut self, player: &Player) {
        let living = &player.living_entity;
        if self
            .leap
            .take()
            .is_some_and(|origin| living.current_impulse_impact_pos.load() == Some(origin))
        {
            living.reset_current_impulse_context();
        }
    }

    fn check_leap(&mut self, player: &Player) {
        let Some(origin) = self.leap else { return };
        let living = &player.living_entity;
        if living.current_impulse_impact_pos.load() != Some(origin) {
            self.leap = None;
        } else if living.entity.is_in_liquid()
            || living.climbing.load(Relaxed)
            || player.is_spectator()
        {
            self.end_leap(player);
        } else if !living.entity.on_ground.load(Relaxed) {
            // Until takeoff, tolerate late ground packets for the usual
            // impulse grace period. In flight, even a harmless landing
            // should consume the protection immediately.
            living.set_ignore_fall_damage_from_current_impulse(false, origin);
        } else if !living.is_in_post_impulse_grace_time() {
            self.end_leap(player);
        }
    }

    pub(super) fn save_health(&mut self, player: &Player) {
        self.health.get_or_insert_with(|| {
            let living = &player.living_entity;
            (
                living.health.load(),
                living.get_attribute_base(&Attributes::MAX_HEALTH) as f32,
            )
        });
    }

    pub(super) fn down(&mut self, player: &Player) {
        self.end_leap(player);
        self.save_health(player);
        self.after_death();
        self.movement
            .get_or_insert_with(|| player.is_movement_locked());
        player.set_movement_locked(true);
    }

    pub(super) fn after_death(&mut self) {
        // The pre-hit health belongs to the life that just ended. The
        // original maximum still belongs to the player, including modifiers.
        self.refill = true;
    }

    pub(super) fn release_down(&mut self, player: &Player) {
        if !self.held
            && let Some(previous) = self.movement.take()
        {
            player.set_movement_locked(previous);
        }
    }

    fn expired(&mut self) -> impl Iterator<Item = (Status, Applied)> + '_ {
        self.effects
            .extract_if(.., |_, applied| applied.owner.strong_count() == 0)
    }

    pub(super) fn restore(mut self, player: &Player) {
        self.end_leap(player);
        for (kind, effect) in self.effects {
            effect.release(player, kind);
        }
        if let Some((health, base)) = self.health {
            player.set_max_health(base);
            if !player.living_entity.is_dead_or_dying() {
                player.set_health(if self.refill {
                    player.living_entity.get_max_health()
                } else {
                    health
                });
            }
        }
        if let Some(previous) = self.movement {
            player.set_movement_locked(previous);
        }
    }
}

impl GamePlayers {
    pub(super) fn effect(&self, player: &Arc<Player>, kind: Status, ticks: u32, level: u8) -> bool {
        let Ok(duration) = i32::try_from(ticks) else {
            return false;
        };
        let Some(amplifier) = level.checked_sub(1) else {
            return false;
        };
        let saved = self.state().actor(player).condition.effects.remove(&kind);
        if let Some(saved) = saved {
            saved.release(player, kind);
        }
        if ticks == 0 {
            return true;
        }

        let effect = status(kind);
        let previous = player.get_effect(effect);
        if previous.is_some() {
            player.living_entity.remove_effect(effect);
        }
        if !player.add_effect(Effect::new(effect, duration, amplifier).hidden().blend()) {
            if let Some(prior) = previous {
                player.add_effect(prior);
            }
            return false;
        }
        let Some(owner) = player.living_entity.effect_token(effect) else {
            return false;
        };
        let since = player.tick_counter.load(Relaxed);
        self.state().actor(player).condition.effects.insert(
            kind,
            Applied {
                owner,
                previous,
                since,
            },
        );
        true
    }

    pub(super) fn hold(&self, player: &Arc<Player>, still: bool) {
        {
            let mut state = self.state();
            let actor = state.actor(player);
            actor.condition.held = still;
            if !still {
                if !actor.down {
                    actor.condition.release_down(player);
                }
                return;
            }
            actor
                .condition
                .movement
                .get_or_insert_with(|| player.is_movement_locked());
            player.set_movement_locked(true);
        }
        player.living_entity.entity.stop_riding();
        player.set_velocity(Vector3::default());
    }

    pub(super) fn expire(&self, player: &Player) {
        let (expired, cooldowns): (Vec<_>, _) = {
            let mut state = self.state();
            let Some(actor) = state.get_mut(player) else {
                return;
            };
            actor.condition.check_leap(player);
            (
                actor.condition.expired().collect(),
                actor
                    .inventory
                    .take_expired(player.tick_counter.load(Relaxed)),
            )
        };
        cooldowns.restore(player);
        for (kind, effect) in expired {
            effect.release(player, kind);
        }
    }
}
