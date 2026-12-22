//! Cooldowns and countdowns measured in match ticks.
//!
//! Both are plain values compared against [`crate::Ctx::tick`], so they are
//! deterministic and need no host timer. Use [`crate::Ctx::after`] when the
//! game must be called back at a tick.

use std::collections::BTreeMap;

use crate::PlayerId;

/// Per-player cooldowns by key, for example an ability or a kit selection.
#[derive(Clone, Debug, Default)]
pub struct Cooldowns {
    ready_at: BTreeMap<(PlayerId, String), u64>,
}

impl Cooldowns {
    /// No cooldowns.
    pub fn new() -> Self {
        Self::default()
    }

    /// Use `key` for `player` at tick `now` if it is ready, starting a cooldown
    /// of `ticks`. Otherwise returns the ticks still remaining.
    pub fn try_use(
        &mut self,
        now: u64,
        player: PlayerId,
        key: &str,
        ticks: u64,
    ) -> Result<(), u64> {
        let remaining = self.remaining(now, player, key);
        if remaining > 0 {
            return Err(remaining);
        }
        self.ready_at
            .insert((player, key.to_owned()), now.saturating_add(ticks));
        Ok(())
    }

    /// Ticks until `key` is ready again for `player`, zero if ready.
    pub fn remaining(&self, now: u64, player: PlayerId, key: &str) -> u64 {
        self.ready_at
            .get(&(player, key.to_owned()))
            .map_or(0, |ready| ready.saturating_sub(now))
    }

    /// Drop every cooldown of a player, for example when they leave.
    pub fn clear_player(&mut self, player: PlayerId) {
        self.ready_at.retain(|(owner, _), _| *owner != player);
    }

    /// Drop every cooldown, for example at a phase or round end.
    pub fn clear(&mut self) {
        self.ready_at.clear();
    }

    /// Number of cooldowns still tracked (ready or not).
    pub fn len(&self) -> usize {
        self.ready_at.len()
    }

    /// Whether no cooldown is tracked.
    pub fn is_empty(&self) -> bool {
        self.ready_at.is_empty()
    }
}

/// A countdown of a fixed number of ticks that can pause, resume and reset.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Countdown {
    total: u64,
    /// Ticks counted before the current run.
    elapsed: u64,
    /// Tick the current run started, none while paused or stopped.
    running_since: Option<u64>,
}

impl Countdown {
    /// A stopped countdown of `total` ticks.
    pub fn new(total: u64) -> Self {
        Self {
            total,
            elapsed: 0,
            running_since: None,
        }
    }

    /// Start or resume at tick `now`.
    pub fn start(&mut self, now: u64) {
        if self.running_since.is_none() {
            self.running_since = Some(now);
        }
    }

    /// Pause at tick `now`, keeping the elapsed ticks.
    pub fn pause(&mut self, now: u64) {
        if let Some(since) = self.running_since.take() {
            self.elapsed = self.elapsed.saturating_add(now.saturating_sub(since));
        }
    }

    /// Stop and rewind to the full length.
    pub fn reset(&mut self) {
        self.elapsed = 0;
        self.running_since = None;
    }

    /// Whether the countdown runs.
    pub fn running(&self) -> bool {
        self.running_since.is_some()
    }

    /// Ticks left at tick `now`.
    pub fn remaining(&self, now: u64) -> u64 {
        let run = self
            .running_since
            .map_or(0, |since| now.saturating_sub(since));
        self.total.saturating_sub(self.elapsed.saturating_add(run))
    }

    /// Whether it ran out at tick `now`. A countdown that never started has not.
    pub fn expired(&self, now: u64) -> bool {
        (self.running() || self.elapsed > 0) && self.remaining(now) == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cooldown_blocks_until_it_expires() {
        let mut cooldowns = Cooldowns::new();
        assert_eq!(cooldowns.try_use(10, 1, "dash", 5), Ok(()));
        assert_eq!(cooldowns.try_use(12, 1, "dash", 5), Err(3));
        assert_eq!(cooldowns.try_use(12, 2, "dash", 5), Ok(()), "per player");
        assert_eq!(cooldowns.try_use(12, 1, "jump", 5), Ok(()), "per key");
        assert_eq!(cooldowns.try_use(15, 1, "dash", 5), Ok(()));
        cooldowns.clear_player(1);
        assert_eq!(cooldowns.len(), 1);
        cooldowns.clear();
        assert!(cooldowns.is_empty());
    }

    #[test]
    fn a_countdown_pauses_resumes_and_resets() {
        let mut countdown = Countdown::new(10);
        assert!(!countdown.expired(100));
        countdown.start(0);
        assert_eq!(countdown.remaining(4), 6);
        countdown.pause(4);
        assert_eq!(countdown.remaining(50), 6, "paused");
        countdown.start(50);
        assert_eq!(countdown.remaining(55), 1);
        assert!(countdown.expired(56));
        countdown.reset();
        assert_eq!(countdown.remaining(56), 10);
        assert!(!countdown.running());
    }
}
