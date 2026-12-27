//! Explore nearby reachable squares, changing course after a hit.

use std::{
    collections::HashSet,
    hash::{DefaultHasher, Hash, Hasher},
    time::Duration,
};

use tokio::{
    sync::mpsc,
    time::{Instant, MissedTickBehavior, interval},
};

use super::{Block, Journey, Keys, Live, Pace, Point, TICK, lock, tile};
use crate::{Order, view::distance};

struct Explorer {
    visited: HashSet<Block>,
    seed: u64,
    start: Point,
    flee: Option<(Point, Instant)>,
}

impl Explorer {
    fn new(start: Point, seed: u64) -> Self {
        Self {
            visited: HashSet::new(),
            seed,
            start,
            flee: None,
        }
    }

    fn remember(&mut self, position: Point) {
        if self.visited.len() >= 1024 {
            self.visited.clear();
        }
        self.visited.insert(tile(position));
    }

    fn hurt(&mut self, threat: Point, now: Instant) {
        self.flee = Some((threat, now + Duration::from_secs(4)));
    }

    fn pace(&mut self, requested: Pace, now: Instant) -> Pace {
        if self.flee.is_some_and(|(_, until)| now < until) {
            Pace::Run
        } else {
            self.flee = None;
            requested
        }
    }

    fn score(&self, at: Block) -> u64 {
        // Vary ties between bots and between walks. Give a fresh destination
        // priority over distance, except when getting away from danger.
        let mut hash = DefaultHasher::new();
        (self.seed, at).hash(&mut hash);
        let fresh = u64::from(!self.visited.contains(&at));
        let [x, y, z] = at.map(f64::from);
        let point = [x + 0.5, y, z + 0.5];
        let far = distance(self.start, point).min(8.0);
        let escape = self.flee.map_or(0, |(threat, _)| {
            (distance(threat, point).min(1_000_000.0) * 100.0) as u64
        });
        escape * 100_000 + fresh * 20_000 + (far * 1000.0) as u64 + hash.finish() % 3000
    }
}

impl Journey {
    // Finish a rise or fall before taking another order. Otherwise the next
    // command could leave the bot hanging halfway up a jump or off a ledge.
    fn can_stop(&self) -> bool {
        self.stride.along == 0.0
            || self
                .steps
                .front()
                .is_none_or(|s| s.start()[1] == s.end()[1])
    }
}

impl Live {
    pub(crate) async fn wander(
        &mut self,
        pace: Pace,
        orders: &mut mpsc::UnboundedReceiver<Order>,
    ) -> Option<Order> {
        let mut clock = interval(TICK);
        clock.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut keys = Keys::new(&self.bot);
        let start = self.bot.position();
        let mut explorer = Explorer::new(start, self.bot.uuid().as_u128() as u64);
        let mut trip = Journey::new(None, start, lock(&self.view).syncs);
        let mut pause = Instant::now();
        let mut divert = false;
        lock(&self.view).danger = None;

        let next = loop {
            tokio::select! {
                biased;
                order = orders.recv(), if trip.can_stop() || orders.is_closed() => break order,
                _ = clock.tick() => {}
            }
            let now = Instant::now();
            let position = self.bot.position();
            let (syncs, danger) = {
                let mut view = lock(&self.view);
                (view.syncs, view.danger.take())
            };
            if let Some(threat) = danger {
                explorer.hurt(threat, now);
                divert = true;
                pause = now;
            }
            if now < pause {
                continue;
            }
            if divert && trip.can_stop() {
                explorer.start = position;
                trip = Journey::new(None, position, syncs);
                divert = false;
            }
            let speed = explorer.pace(pace, now);
            explorer.remember(position);
            let result = match self
                .advance(&mut trip, &mut keys, speed, |at| explorer.score(at))
                .await
            {
                Ok(false) => continue,
                Ok(true) => Ok(()),
                Err(error) => Err(error),
            };
            let failed = result.is_err();
            self.outcome(None, result);
            if let Err(error) = keys.set(&self.bot, None).await {
                self.outcome(None, Err(error));
                return orders.recv().await;
            }
            explorer.seed = explorer.seed.wrapping_add(1);
            explorer.start = self.bot.position();
            trip = Journey::new(None, explorer.start, lock(&self.view).syncs);
            if failed {
                // A missing floor or a refused door should not flood stdout.
                pause = now + Duration::from_secs(2);
            } else if explorer.flee.is_none() && explorer.seed.is_multiple_of(3) {
                let turn = if explorer.seed.is_multiple_of(2) {
                    70.0
                } else {
                    -70.0
                };
                let yaw = self.facing().0;
                if let Err(error) = self.turn(yaw + turn, 5.0).await {
                    self.outcome(None, Err(error));
                    return orders.recv().await;
                }
                pause = now + Duration::from_millis(1200);
            }
        };
        if let Err(error) = keys.set(&self.bot, None).await {
            self.outcome(None, Err(error));
        }
        next
    }
}

#[cfg(test)]
mod tests {
    use atoll_testkit::BotEvent;
    use atoll_wire::player::PlayerPacket;
    use uuid::Uuid;

    use super::*;
    use crate::View;

    #[test]
    fn prefer_new_places_but_run_from_the_nearest_player_after_damage() {
        let start = [0.5, 64.0, 0.5];
        let mut view = View::default();
        view.observe(BotEvent::PositionSync {
            position: start,
            yaw: 0.0,
            pitch: 0.0,
        });
        for (entity_id, x) in [(1, 2.5), (2, -10.5)] {
            view.observe(BotEvent::EntitySpawned {
                entity_id,
                uuid: Uuid::from_u128(entity_id as u128),
                position: [x, 64.0, 0.5],
            });
        }
        let health = |health| BotEvent::Player(PlayerPacket::Health { health, food: 20 });
        view.observe(health(18.0));
        view.observe(health(20.0));
        assert_eq!(view.danger, None);

        let mut explorer = Explorer::new(start, 5);
        explorer.remember([-5.5, 64.0, 0.5]);
        let old = [-6, 64, 0];
        let new = [6, 64, 0];
        assert!(explorer.score(new) > explorer.score(old));
        view.observe(health(16.0));
        let now = Instant::now();
        explorer.hurt(view.danger.unwrap(), now);
        assert_eq!(explorer.pace(Pace::Sneak, now), Pace::Run);
        assert!(explorer.score(old) > explorer.score(new));
        assert_eq!(
            explorer.pace(Pace::Sneak, now + Duration::from_secs(4)),
            Pace::Sneak
        );
        assert!(explorer.score(new) > explorer.score(old));
    }
}
