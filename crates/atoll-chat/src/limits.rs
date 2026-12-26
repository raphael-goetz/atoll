//! Network-local attempt quotas. Only the server clock advances the buckets.

use std::{
    collections::{BTreeSet, HashMap},
    time::Duration,
};

use atoll_types::{
    ApiError, ErrorCode, Timestamp,
    chat::limits::{Bucket, LimitReason, RateLimits},
    players::PlayerRef,
};

const MAX_PLAYERS: usize = 8_192;
const MAX_CHANNELS: usize = 1_024;
const MAX_REPEATS: usize = 64;

pub(crate) fn validate(limits: &RateLimits) -> Result<(), ApiError> {
    let valid = |b: Bucket| b.burst > 0 && (1..=60_000).contains(&b.refill_ms);
    if !valid(limits.player)
        || !valid(limits.channel)
        || !(1..=32).contains(&limits.flood_per_second)
        || !(1..=60_000).contains(&limits.duplicate_window_ms)
    {
        return Err(ApiError::new(
            ErrorCode::InvalidInput,
            "Invalid chat limits",
        ));
    }
    Ok(())
}

// Each charge advances the time at which the bucket will be full by one
// token's refill duration. This preserves fractional credit and outstanding
// debt on a channel change without rounding or floating-point arithmetic.
fn charge_time(
    full: Option<Timestamp>,
    bucket: Bucket,
    now: Timestamp,
    exhausted: LimitReason,
) -> Result<Timestamp, LimitReason> {
    let cost = Duration::from_millis(bucket.refill_ms.into());
    let next = now
        .max(full.unwrap_or(now))
        .checked_add(cost)
        .ok_or(LimitReason::Clock)?;
    if next.duration_since(now).ok_or(LimitReason::Clock)? > cost * u32::from(bucket.burst) {
        return Err(exhausted);
    }
    Ok(next)
}

struct Sender {
    full: Timestamp,
    flood: Vec<Timestamp>,
    repeats: Vec<(blake3::Hash, Timestamp)>,
}

#[derive(Default)]
pub(crate) struct Limiter {
    senders: HashMap<PlayerRef, Sender>,
    channels: HashMap<blake3::Hash, Timestamp>,
    last_cleanup: Option<Timestamp>,
    latest: Option<Timestamp>,
}

impl Limiter {
    pub(crate) fn prune(&mut self, now: Timestamp, forgotten: &BTreeSet<PlayerRef>) {
        for id in forgotten {
            self.senders.remove(id);
        }
        self.expire(now);
    }

    fn advance(&mut self, now: Timestamp) -> Result<(), LimitReason> {
        if self.latest.is_some_and(|last| now < last) {
            return Err(LimitReason::Clock);
        }
        self.latest = Some(now);
        self.expire(now);
        Ok(())
    }

    fn expire(&mut self, now: Timestamp) {
        // A flood of new keys at capacity cannot force a scan per message.
        if self.last_cleanup.is_none_or(|last| {
            now.duration_since(last)
                .is_some_and(|age| age >= Duration::from_secs(1))
        }) {
            self.channels.retain(|_, full| *full > now);
            self.senders.retain(|_, sender| {
                sender.flood.retain(|until| *until > now);
                sender.repeats.retain(|(_, until)| *until > now);
                sender.full > now || !sender.flood.is_empty() || !sender.repeats.is_empty()
            });
            self.last_cleanup = Some(now);
        }
    }

    /// Charge both quotas before doing any filter work. A throttled sender
    /// cannot drain another player's share of the channel.
    pub(crate) fn charge(
        &mut self,
        player: PlayerRef,
        channel: &str,
        limits: &RateLimits,
        now: Timestamp,
    ) -> Result<(), LimitReason> {
        self.advance(now)?;
        let channel = blake3::hash(channel.as_bytes());
        let sender = self.senders.get(&player);
        let aggregate = self.channels.get(&channel);
        if (sender.is_none() && self.senders.len() >= MAX_PLAYERS)
            || (aggregate.is_none() && self.channels.len() >= MAX_CHANNELS)
        {
            return Err(LimitReason::Capacity);
        }
        let full = charge_time(
            sender.map(|s| s.full),
            limits.player,
            now,
            LimitReason::Player,
        )?;
        let channel_full = charge_time(
            aggregate.copied(),
            limits.channel,
            now,
            LimitReason::Channel,
        )?;
        let until = now
            .checked_add(Duration::from_secs(1))
            .ok_or(LimitReason::Clock)?;
        let sender = self.senders.entry(player).or_insert_with(|| Sender {
            full,
            flood: Vec::new(),
            repeats: Vec::new(),
        });
        sender.flood.retain(|until| *until > now);
        if sender.flood.len() >= usize::from(limits.flood_per_second) {
            return Err(LimitReason::Flood);
        }
        sender.flood.push(until);
        sender.full = full;
        self.channels.insert(channel, channel_full);
        Ok(())
    }

    /// Called after charging and folding. A repeat still costs an attempt.
    /// Keep a fingerprint only, even if private evidence capture is enabled.
    pub(crate) fn duplicate(
        &mut self,
        player: PlayerRef,
        channel: &str,
        limits: &RateLimits,
        folded: &str,
        now: Timestamp,
    ) -> Result<(), LimitReason> {
        let sender = self.senders.get_mut(&player).ok_or(LimitReason::Capacity)?;
        let mut hash = blake3::Hasher::new();
        hash.update(channel.as_bytes());
        hash.update(&[0]); // canonical channel names exclude NUL
        hash.update(folded.as_bytes());
        let fingerprint = hash.finalize();
        sender.repeats.retain(|(_, until)| *until > now);
        if sender
            .repeats
            .iter()
            .any(|(known, _)| *known == fingerprint)
        {
            return Err(LimitReason::Duplicate);
        }
        if sender.repeats.len() >= MAX_REPEATS {
            return Err(LimitReason::Capacity);
        }
        let until = now
            .checked_add(Duration::from_millis(limits.duplicate_window_ms.into()))
            .ok_or(LimitReason::Clock)?;
        sender.repeats.push((fingerprint, until));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(ms: u64) -> Timestamp {
        "2026-01-01T00:00:00Z"
            .parse::<Timestamp>()
            .unwrap()
            .checked_add(Duration::from_millis(ms))
            .unwrap()
    }

    #[test]
    fn erasure_drops_one_senders_fingerprints_and_idle_limits_expire() {
        let mut limiter = Limiter::default();
        let limits = RateLimits::default();
        let player = PlayerRef::generate();
        let peer = PlayerRef::generate();
        for sender in [player, peer] {
            limiter.charge(sender, "direct", &limits, at(0)).unwrap();
            limiter
                .duplicate(sender, "direct", &limits, "example", at(0))
                .unwrap();
        }
        limiter.prune(at(1), &BTreeSet::from([player]));
        assert!(!limiter.senders.contains_key(&player));
        assert_eq!(limiter.senders[&peer].repeats.len(), 1);
        limiter.prune(at(60_000), &BTreeSet::new());
        assert!(limiter.senders.is_empty());
        assert!(limiter.channels.is_empty());
    }

    #[test]
    fn player_debt_survives_switches_and_refills_exactly() {
        let mut limiter = Limiter::default();
        let mut limits = RateLimits::default();
        limits.player.burst = 2;
        let player = PlayerRef::generate();
        limiter.charge(player, "public", &limits, at(0)).unwrap();
        limiter.charge(player, "party", &limits, at(250)).unwrap();
        assert_eq!(
            limiter.charge(player, "direct", &limits, at(499)),
            Err(LimitReason::Player)
        );
        limiter.charge(player, "direct", &limits, at(500)).unwrap();
        assert_eq!(
            limiter.charge(player, "public", &limits, at(499)),
            Err(LimitReason::Clock)
        );
        limiter
            .charge(player, "public", &limits, at(1_000))
            .unwrap();
    }

    #[test]
    fn aggregate_exhaustion_is_channel_local_and_does_not_spend_player_tokens() {
        let mut limiter = Limiter::default();
        let mut limits = RateLimits::default();
        limits.player.burst = 1;
        limits.channel.burst = 1;
        let first = PlayerRef::generate();
        let second = PlayerRef::generate();
        limiter.charge(first, "clan", &limits, at(0)).unwrap();
        assert_eq!(
            limiter.charge(second, "clan", &limits, at(4)),
            Err(LimitReason::Channel)
        );
        limiter.charge(second, "public", &limits, at(4)).unwrap();
        limiter
            .charge(PlayerRef::generate(), "clan", &limits, at(5))
            .unwrap();
    }

    #[test]
    fn flood_is_rolling_and_repeats_are_channel_specific_and_nonconsecutive() {
        let mut limiter = Limiter::default();
        let limits = RateLimits {
            flood_per_second: 2,
            ..RateLimits::default()
        };
        let player = PlayerRef::generate();
        let mut submit = |ms, channel: &str, folded: &str| {
            limiter.charge(player, channel, &limits, at(ms))?;
            limiter.duplicate(player, channel, &limits, folded, at(ms))
        };
        submit(990, "clan", "same").unwrap();
        submit(1_100, "clan", "other").unwrap();
        assert_eq!(submit(1_989, "direct", "same"), Err(LimitReason::Flood));
        submit(1_990, "direct", "same").unwrap();
        assert_eq!(submit(2_100, "clan", "same"), Err(LimitReason::Duplicate));
        assert_eq!(submit(5_989, "clan", "same"), Err(LimitReason::Duplicate));
        submit(5_990, "clan", "same").unwrap();
    }

    #[test]
    fn capacity_never_evicts_active_debt_and_idle_entries_expire() {
        let mut limiter = Limiter::default();
        let mut limits = RateLimits::default();
        limits.player.burst = 1;
        limits.channel.burst = u16::MAX;
        let player = PlayerRef::generate();
        let now = at(0);
        limiter.charge(player, "public", &limits, now).unwrap();
        for _ in 1..MAX_PLAYERS {
            limiter
                .charge(PlayerRef::generate(), "public", &limits, now)
                .unwrap();
        }
        let next = PlayerRef::generate();
        assert_eq!(
            limiter.charge(next, "public", &limits, now),
            Err(LimitReason::Capacity)
        );
        assert_eq!(
            limiter.charge(player, "public", &limits, now),
            Err(LimitReason::Player)
        );
        limiter.charge(next, "public", &limits, at(1_000)).unwrap();
        assert_eq!(limiter.senders.len(), 1);
    }

    #[test]
    fn new_fingerprints_cannot_evict_earlier_repeats() {
        let mut limiter = Limiter::default();
        let mut limits = RateLimits {
            duplicate_window_ms: 60_000,
            ..RateLimits::default()
        };
        limits.player.refill_ms = 250;
        let player = PlayerRef::generate();
        let mut submit = |ms, folded: &str| {
            limiter.charge(player, "public", &limits, at(ms))?;
            limiter.duplicate(player, "public", &limits, folded, at(ms))
        };
        for n in 0..MAX_REPEATS {
            submit(n as u64 * 250, &n.to_string()).unwrap();
        }
        assert_eq!(submit(16_000, "new"), Err(LimitReason::Capacity));
        assert_eq!(submit(16_250, "0"), Err(LimitReason::Duplicate));
        submit(60_000, "0").unwrap();
    }

    #[test]
    fn unsafe_limits_are_invalid() {
        let mut limits = RateLimits::default();
        validate(&limits).unwrap();
        limits.player.refill_ms = 0;
        assert!(validate(&limits).is_err());
        limits.player.refill_ms = 1;
        limits.flood_per_second = 33;
        assert!(validate(&limits).is_err());
        limits.flood_per_second = 1;
        limits.duplicate_window_ms = 0;
        assert!(validate(&limits).is_err());
    }
}
