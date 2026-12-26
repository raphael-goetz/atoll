//! Goals of a mob, decided from plain positions. No engine types, so every
//! rule here can be tested without a world.

use atoll_content::Goal;
use rand::{Rng, RngExt};
use uuid::Uuid;

/// Ticks a wandering mob stands before it picks its next destination.
const REST: std::ops::Range<u64> = 40..160;
/// A destination that was not reached by then is given up.
const PATIENCE: u64 = 300;

/// A player the mob may react to.
#[derive(Clone, Debug)]
pub(super) struct Seen {
    pub(super) id: Uuid,
    /// Feet in world blocks.
    pub(super) position: [f64; 3],
    /// Straight distance in blocks between the two bodies.
    pub(super) gap: f64,
    /// Not hidden behind blocks.
    pub(super) visible: bool,
}

/// What the mob knows in one tick.
pub(super) struct Senses<'a> {
    pub(super) tick: u64,
    pub(super) position: [f64; 3],
    pub(super) home: [f64; 3],
    /// Still on the way to the last destination.
    pub(super) walking: bool,
    /// Players that can be fought, in any order.
    pub(super) players: &'a [Seen],
}

/// What the mob does in one tick.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Decision {
    /// Walk here. Without it the mob stops.
    pub(super) walk: Option<[f64; 3]>,
    /// Turn to this point. Without it the mob faces where it walks.
    pub(super) face: Option<[f64; 3]>,
    /// Strike this player now.
    pub(super) strike: Option<Uuid>,
}

/// Memory of one mob's goals.
#[derive(Clone, Debug, Default)]
pub(super) struct Brain {
    ready_at: u64,
    wander: Option<([f64; 3], u64)>,
    rest_until: Option<u64>,
}

fn nearest(players: &[Seen], range: f32) -> Option<&Seen> {
    players
        .iter()
        .filter(|seen| seen.visible && seen.gap <= f64::from(range))
        .min_by(|a, b| a.gap.total_cmp(&b.gap))
}

impl Brain {
    /// Run the goals in priority order. A goal takes the legs, the look or
    /// both, and a later goal gets only what is left.
    pub(super) fn decide(
        &mut self,
        goals: &[Goal],
        senses: &Senses<'_>,
        rng: &mut impl Rng,
    ) -> Decision {
        let mut decision = Decision::default();
        let (mut legs, mut look) = (true, true);
        let mut wandered = false;
        for goal in goals {
            match *goal {
                Goal::Melee {
                    reach,
                    cooldown_ticks,
                    range,
                } if legs => {
                    let Some(target) = nearest(senses.players, range) else {
                        continue;
                    };
                    if look {
                        decision.face = Some(target.position);
                    }
                    (legs, look) = (false, false);
                    if target.gap > f64::from(reach) {
                        decision.walk = Some(target.position);
                    } else if senses.tick >= self.ready_at {
                        self.ready_at = senses.tick + u64::from(cooldown_ticks);
                        decision.strike = Some(target.id);
                    }
                }
                Goal::LookAtPlayer { range } if look => {
                    if let Some(target) = nearest(senses.players, range) {
                        look = false;
                        decision.face = Some(target.position);
                    }
                }
                Goal::Wander { radius } if legs && !wandered => {
                    wandered = true;
                    if let Some(point) = self.wander(radius, senses, rng) {
                        decision.walk = Some(point);
                        (legs, look) = (false, false);
                    }
                }
                _ => {}
            }
        }
        if !wandered {
            // Another goal had the legs. Start over with a rest.
            (self.wander, self.rest_until) = (None, None);
        }
        decision
    }

    fn wander(&mut self, radius: f32, senses: &Senses<'_>, rng: &mut impl Rng) -> Option<[f64; 3]> {
        if let Some((point, since)) = self.wander {
            let age = senses.tick.saturating_sub(since);
            // The first tick only hands the destination over.
            if age < PATIENCE && (age <= 1 || senses.walking) {
                return Some(point);
            }
            self.wander = None;
        }
        let until = *self
            .rest_until
            .get_or_insert_with(|| senses.tick + rng.random_range(REST));
        if senses.tick < until {
            return None;
        }
        self.rest_until = None;
        // An even spread over the circle around the home position.
        let distance = f64::from(radius) * rng.random::<f64>().sqrt();
        let angle = std::f64::consts::TAU * rng.random::<f64>();
        let point = [
            senses.home[0] + distance * angle.cos(),
            senses.position[1],
            senses.home[2] + distance * angle.sin(),
        ];
        self.wander = Some((point, senses.tick));
        Some(point)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MELEE: Goal = Goal::Melee {
        reach: 2.,
        cooldown_ticks: 20,
        range: 10.,
    };

    fn seen(n: u128, x: f64, visible: bool) -> Seen {
        Seen {
            id: Uuid::from_u128(n),
            position: [x, 0., 0.],
            gap: x,
            visible,
        }
    }

    fn senses(tick: u64, players: &[Seen]) -> Senses<'_> {
        Senses {
            tick,
            position: [0.; 3],
            home: [0.; 3],
            walking: false,
            players,
        }
    }

    #[test]
    fn melee_walks_to_the_nearest_visible_player_and_strikes_with_a_cooldown() {
        let mut brain = Brain::default();
        let mut rng = rand::rng();
        let far = [seen(1, 9., true), seen(2, 5., true), seen(3, 3., false)];
        let decision = brain.decide(&[MELEE], &senses(1, &far), &mut rng);
        assert_eq!(decision.walk, Some([5., 0., 0.]));
        assert_eq!(decision.face, decision.walk);
        assert_eq!(decision.strike, None);

        let near = [seen(2, 1.5, true)];
        let mut strikes = Vec::new();
        for tick in 10..60 {
            let decision = brain.decide(&[MELEE], &senses(tick, &near), &mut rng);
            assert_eq!(decision.walk, None);
            if decision.strike == Some(Uuid::from_u128(2)) {
                strikes.push(tick);
            }
        }
        assert_eq!(strikes, [10, 30, 50]);
        let away = [seen(2, 10.5, true)];
        let decision = brain.decide(&[MELEE], &senses(70, &away), &mut rng);
        assert_eq!(decision, Decision::default());
    }

    #[test]
    fn a_higher_goal_keeps_the_legs_and_a_free_look_goes_to_the_next_one() {
        let mut rng = rand::rng();
        let players = [seen(1, 4., true)];
        let look = Goal::LookAtPlayer { range: 6. };
        let wander = Goal::Wander { radius: 5. };
        let mut brain = Brain::default();
        for tick in 0..400 {
            let decision = brain.decide(
                &[MELEE, look.clone(), wander.clone()],
                &senses(tick, &players),
                &mut rng,
            );
            assert_eq!(decision.walk, Some([4., 0., 0.]));
        }
        // Resting, so the look is free.
        let decision = Brain::default().decide(&[wander, look], &senses(0, &players), &mut rng);
        assert_eq!((decision.walk, decision.face), (None, Some([4., 0., 0.])));
    }

    #[test]
    fn wandering_stays_around_home_and_rests_in_between() {
        let mut brain = Brain::default();
        let mut rng = rand::rng();
        let goals = [Goal::Wander { radius: 5. }];
        let (mut points, mut rests) = (Vec::new(), 0);
        for tick in 0..4000 {
            let mut now = senses(tick, &[]);
            now.home = [100., 0., -40.];
            match brain.decide(&goals, &now, &mut rng).walk {
                Some(point) if points.last() != Some(&point) => points.push(point),
                Some(_) => {}
                None => rests += 1,
            }
        }
        assert!(points.len() > 10 && rests > 400);
        for [x, _, z] in points {
            assert!((x - 100.).hypot(z + 40.) <= 5.);
        }
    }
}
