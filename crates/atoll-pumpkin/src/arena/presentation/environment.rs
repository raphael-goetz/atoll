//! Runtime restrictions complement the arena's existing frozen clocks.
//! Restore only the settings this round borrowed, never the world age.

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use atoll_types::play::{Restrictions, Weather};
use pumpkin_core::{
    entity::{Entity, player::Player},
    world::{World, weather::Weather as EngineWeather},
};
use pumpkin_data::{entity::EntityType, game_rules::GameRuleRegistry};
use pumpkin_protocol::{
    VarInt,
    java::client::play::{CGameEvent, CRemoveEntities, CSpawnEntity, GameEvent},
};
use pumpkin_util::math::vector3::Vector3;
use uuid::Uuid;

use crate::{
    actors::bedrock,
    arena::{lock, round_blocks::RoundBlocks},
};

/// The world policy reads these switches without locking game or HUD state.
pub(in crate::arena) struct MatchRules {
    pub(in crate::arena) hunger: AtomicBool,
    pub(in crate::arena) drops: AtomicBool,
    pub(in crate::arena) placing: AtomicBool,
    pub(in crate::arena) breaking: AtomicBool,
    pub(in crate::arena) blocks: std::sync::Arc<RoundBlocks>,
}

impl Default for MatchRules {
    fn default() -> Self {
        Self {
            hunger: AtomicBool::new(true),
            drops: AtomicBool::new(true),
            placing: AtomicBool::new(true),
            breaking: AtomicBool::new(true),
            blocks: Default::default(),
        }
    }
}

impl MatchRules {
    fn set(&self, limits: Restrictions) {
        self.hunger.store(!limits.no_hunger, Relaxed);
        self.drops.store(!limits.no_drops, Relaxed);
        self.placing.store(!limits.no_placing, Relaxed);
        self.breaking.store(!limits.no_breaking, Relaxed);
    }
}

#[derive(Default)]
pub(super) struct Environment {
    original: Option<GameRuleRegistry>,
    sky: Option<(i64, EngineWeather)>,
}

fn write_rules(world: &World, original: &GameRuleRegistry, limits: Restrictions) {
    world.level_info.rcu(|info| {
        let mut info = (**info).clone();
        let rules = &mut info.game_rules;
        rules.natural_health_regeneration =
            original.natural_health_regeneration && !limits.no_healing;
        rules.keep_inventory = original.keep_inventory || limits.no_drops;
        rules.entity_drops = original.entity_drops && !limits.no_drops;
        rules.block_drops = original.block_drops && !limits.no_drops;
        rules.mob_drops = original.mob_drops && !limits.no_drops;
        info
    });
}

fn write_sky(world: &World, time: i64, weather: EngineWeather) {
    world.set_time_of_day(time);
    let rain = if weather.raining {
        GameEvent::BeginRaining
    } else {
        GameEvent::EndRaining
    };
    *lock(&world.weather) = weather.clone();
    // The arena has no weather cycle. Apply the requested levels immediately
    // and keep them in the world for people joining later.
    world.broadcast_packet_all(&CGameEvent::new(rain, 0.));
    weather.broadcast_levels(world);
}

impl Environment {
    pub(super) fn restrict(&mut self, world: &World, rules: &MatchRules, limits: Restrictions) {
        let original = self
            .original
            .get_or_insert_with(|| world.level_info.load().game_rules.clone());
        write_rules(world, original, limits);
        rules.set(limits);
    }

    pub(super) fn sky(&mut self, world: &World, time: u32, climate: Weather) {
        self.sky
            .get_or_insert_with(|| (world.get_time_of_day(), lock(&world.weather).clone()));
        let raining = climate != Weather::Clear;
        let thundering = climate == Weather::Thunder;
        let rain_level = if raining { 1.0 } else { 0.0 };
        let thunder_level = if thundering { 1.0 } else { 0.0 };
        let weather = EngineWeather {
            raining,
            thundering,
            rain_level,
            old_rain_level: rain_level,
            thunder_level,
            old_thunder_level: thunder_level,
            weather_cycle_enabled: false,
            ..Default::default()
        };
        write_sky(world, i64::from(time), weather);
    }

    pub(super) fn clear(&mut self, world: &World, rules: &MatchRules) {
        if let Some(original) = self.original.take() {
            write_rules(world, &original, Restrictions::default());
            rules.set(Restrictions::default());
        }
        if let Some((time, weather)) = self.sky.take() {
            write_sky(world, time, weather);
        }
    }
}

/// A packet-only bolt. Even a visual-only simulation entity would trigger
/// copper, lightning rods and a thunder sound at the wrong time.
#[derive(Default)]
pub(super) struct Bolt(Option<(i32, u64)>);

impl Bolt {
    pub(super) fn flash(&mut self, player: &Player, now: u64, [x, y, z]: [f64; 3]) {
        self.clear(player);
        if !crate::scenes::connected(player) {
            return;
        }
        let id = Entity::reserve_ids(1);
        if let Some(client) = player.client.bedrock() {
            if let Some(packet) = bedrock::lightning(id, [x, y, z])
                && client.try_enqueue_packet_data(packet)
            {
                self.0 = Some((id, now.saturating_add(2)));
            }
            return;
        }
        player.try_send_client_packet(&CSpawnEntity::new(
            VarInt(id),
            Uuid::new_v4(),
            VarInt(i32::from(EntityType::LIGHTNING_BOLT.id)),
            Vector3::new(x, y, z),
            0.,
            0.,
            0.,
            VarInt(0),
            Vector3::default(),
        ));
        self.0 = Some((id, now.saturating_add(2)));
    }

    pub(super) fn tick(&mut self, player: &Player, now: u64) {
        if self.0.is_some_and(|(_, until)| now >= until) {
            self.clear(player);
        }
    }

    pub(super) fn clear(&mut self, player: &Player) {
        if let Some((id, _)) = self.0.take()
            && crate::scenes::connected(player)
        {
            if let Some(client) = player.client.bedrock() {
                if let Some(packet) = bedrock::remove(id) {
                    client.try_enqueue_packet_data(packet);
                }
            } else {
                player.try_send_client_packet(&CRemoveEntities::new(&[VarInt(id)]));
            }
        }
    }
}
