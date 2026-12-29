//! One boundary sample, shared by every world query in that tick. Do not
//! retain engine entities or consult live projectiles from the guest worker.

use std::collections::BTreeMap;

use pumpkin_core::world::World;
use pumpkin_data::entity::EntityType;
use uuid::Uuid;

type Point = [f64; 3];

#[derive(Default)]
pub(super) struct Sample {
    pub(super) players: BTreeMap<Uuid, (bool, bool, u32)>,
    arrows: Vec<(Point, Point)>,
}

impl Sample {
    pub(super) fn read(world: &World, actions: &crate::MatchActions<'_>) -> Self {
        let players = world
            .players
            .load()
            .iter()
            .filter(|player| !player.is_observing() && player.world().uuid == world.uuid)
            .map(|player| (player.gameprofile.id, actions.motion(player)))
            .collect();
        let arrows = world
            .entities
            .load()
            .iter()
            .filter_map(|actor| {
                let entity = actor.get_entity();
                if entity.entity_type != &EntityType::ARROW
                    && entity.entity_type != &EntityType::SPECTRAL_ARROW
                {
                    return None;
                }
                let start = entity.last_pos.load();
                let end = entity.pos.load();
                (start != end).then_some(([start.x, start.y, start.z], [end.x, end.y, end.z]))
            })
            .take(128)
            .collect();
        Self { players, arrows }
    }

    pub(super) fn crossed(&self, centre: Point, radius: f64) -> bool {
        self.arrows.iter().any(|&(a, b)| {
            let delta: Point = std::array::from_fn(|i| b[i] - a[i]);
            let length2 = delta.iter().map(|d| d * d).sum::<f64>();
            if length2 < 0.0001 {
                return false;
            }
            let dot = (0..3).map(|i| (centre[i] - a[i]) * delta[i]).sum::<f64>();
            let t = (dot / length2).clamp(0.0, 1.0);
            (0..3)
                .map(|i| (a[i] + t * delta[i] - centre[i]).powi(2))
                .sum::<f64>()
                <= radius * radius
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_moving_arrow_on_the_actual_segment_counts() {
        let sample = Sample {
            arrows: vec![
                ([0., 65., 0.], [3., 65., 0.]),
                ([5., 65., 0.], [5., 65., 0.]),
            ],
            ..Sample::default()
        };
        assert!(sample.crossed([1.5, 65.5, 0.], 0.6));
        assert!(!sample.crossed([1.5, 65.7, 0.], 0.6));
        assert!(!sample.crossed([5., 65., 0.], 0.6));
    }
}
