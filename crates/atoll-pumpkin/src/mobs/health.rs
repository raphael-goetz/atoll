//! One health pool per mob, whichever hitbox a hit names.

/// Result of one hit.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Outcome {
    /// Dead already, armored, or not stronger than the hit before it.
    Absorbed,
    /// The mob lost health and lives.
    Hurt,
    /// This hit took the last health. No later hit can return this again.
    Died,
}

/// The authoritative health of one mob.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Health {
    current: f32,
    /// Ticks in which only the excess over `last` counts.
    cooldown: u64,
    protected_until: u64,
    last: f32,
}

impl Health {
    pub(super) fn new(current: f32, cooldown: u32) -> Self {
        Self {
            current,
            cooldown: cooldown.into(),
            protected_until: 0,
            last: 0.,
        }
    }

    pub(super) fn current(&self) -> f32 {
        self.current
    }

    /// Apply a hit of `amount` at `tick`.
    pub(super) fn hit(&mut self, amount: f32, tick: u64) -> Outcome {
        if self.current <= 0. || amount.is_nan() || amount <= 0. {
            return Outcome::Absorbed;
        }
        let lost = if tick < self.protected_until {
            // As in vanilla, a stronger hit adds only the difference and does
            // not extend the protection.
            let excess = amount - self.last;
            if excess <= 0. {
                return Outcome::Absorbed;
            }
            excess
        } else {
            self.protected_until = tick + self.cooldown;
            amount
        };
        self.last = amount;
        self.current = (self.current - lost).max(0.);
        if self.current > 0. {
            Outcome::Hurt
        } else {
            Outcome::Died
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_weaker_hit_in_the_cooldown_is_absorbed_and_a_stronger_one_adds_the_difference() {
        let mut health = Health::new(20., 10);
        assert_eq!(health.hit(4., 100), Outcome::Hurt);
        assert_eq!(health.hit(4., 101), Outcome::Absorbed);
        assert_eq!(health.current(), 16.);
        assert_eq!(health.hit(6., 109), Outcome::Hurt);
        assert_eq!(health.current(), 14.);
        // The stronger hit did not extend the protection.
        assert_eq!(health.hit(4., 110), Outcome::Hurt);
        assert_eq!(health.current(), 10.);
    }

    #[test]
    fn without_a_cooldown_every_hit_counts_and_only_one_kills() {
        let mut health = Health::new(5., 0);
        assert_eq!(health.hit(0., 7), Outcome::Absorbed);
        assert_eq!(health.hit(f32::NAN, 7), Outcome::Absorbed);
        assert_eq!(health.hit(3., 7), Outcome::Hurt);
        assert_eq!(health.hit(3., 7), Outcome::Died);
        assert_eq!(health.hit(3., 7), Outcome::Absorbed);
        assert_eq!(health.current(), 0.);
    }
}
