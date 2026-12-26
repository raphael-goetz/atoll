//! How much furniture there can be and how fast a player can change it. Every
//! number of the runtime is here, and the guide names them.

use std::{collections::HashMap, time::Instant};

use uuid::Uuid;

use super::Refusal;

/// Most pieces in one world. Each one is an actor that a tick looks at.
pub const MAX_FURNITURE: usize = 2000;
/// Most pieces of one owner in one world.
pub const MAX_OWNED: usize = 500;
/// Most filled blocks and clickable boxes of all pieces in one chunk. Each is
/// an entity that every client in range tracks. A piece counts in the chunk
/// that it was placed in.
pub const MAX_CHUNK_BOXES: usize = 512;
/// Freed cells at which the server saves their terrain to shorten the list.
/// Until then each change writes them again with the records. Tests must not
/// need a thousand pieces to get there.
pub(super) const SAVE_FREED: usize = if cfg!(test) { 16 } else { 1024 };
/// Freed cells at which pieces can only be removed, until that save is done.
pub(super) const MAX_FREED: usize = 8 * SAVE_FREED;
/// Changes of all players that wait for the one before them.
const MAX_WAITING: usize = 256;
/// Changes of one player that wait or run.
const MAX_WAITING_EACH: usize = 2;
/// Clicks and placements that a player can make at once.
const BURST: f64 = 8.;
/// How many of them come back per second.
const PER_SECOND: f64 = 4.;

struct Player {
    left: f64,
    seen: Instant,
    waiting: usize,
}

impl Player {
    fn left(&self, now: Instant) -> f64 {
        let since = now.saturating_duration_since(self.seen).as_secs_f64();
        (self.left + since * PER_SECOND).min(BURST)
    }
}

/// Whose turn it is to change furniture. No player can take the turns of
/// everybody else.
#[derive(Default)]
pub(super) struct Turns {
    players: HashMap<Uuid, Player>,
    waiting: usize,
}

impl Turns {
    /// Admit a change. Call [`Self::end`] once it has run.
    pub(super) fn begin(&mut self, player: Uuid, now: Instant) -> Result<(), Refusal> {
        self.players
            .retain(|_, player| player.waiting > 0 || player.left(now) < BURST);
        if self.waiting >= MAX_WAITING {
            return Err(Refusal::Crowded);
        }
        let turn = self.players.entry(player).or_insert(Player {
            left: BURST,
            seen: now,
            waiting: 0,
        });
        turn.left = turn.left(now);
        turn.seen = now;
        if turn.waiting >= MAX_WAITING_EACH || turn.left < 1. {
            return Err(Refusal::Quick);
        }
        turn.left -= 1.;
        turn.waiting += 1;
        self.waiting += 1;
        Ok(())
    }

    pub(super) fn end(&mut self, player: Uuid) {
        if let Some(turn) = self.players.get_mut(&player) {
            turn.waiting = turn.waiting.saturating_sub(1);
            self.waiting = self.waiting.saturating_sub(1);
        }
    }
}

#[cfg(test)]
impl Turns {
    /// Whether no change waits or runs.
    pub(super) fn idle(&self) -> bool {
        self.waiting == 0
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn one_player_cannot_take_the_turns_of_another() {
        let mut turns = Turns::default();
        let [busy, other] = [Uuid::from_u128(1), Uuid::from_u128(2)];
        let start = Instant::now();
        for _ in 0..MAX_WAITING_EACH {
            assert_eq!(turns.begin(busy, start), Ok(()));
        }
        for _ in 0..1000 {
            assert_eq!(turns.begin(busy, start), Err(Refusal::Quick));
        }
        assert_eq!(turns.begin(other, start), Ok(()));
        // One that has run makes room for one more.
        turns.end(busy);
        assert_eq!(turns.begin(busy, start), Ok(()));
        assert_eq!(turns.begin(busy, start), Err(Refusal::Quick));
    }

    #[test]
    fn a_fast_player_waits_for_the_next_turn_and_is_forgotten_later() {
        let mut turns = Turns::default();
        let player = Uuid::from_u128(1);
        let start = Instant::now();
        let mut click = |now| {
            let admitted = turns.begin(player, now);
            if admitted.is_ok() {
                turns.end(player);
            }
            admitted
        };
        for _ in 0..BURST as usize {
            assert_eq!(click(start), Ok(()));
        }
        assert_eq!(click(start), Err(Refusal::Quick));
        let next = start + Duration::from_secs_f64(1. / PER_SECOND);
        assert_eq!(click(next), Ok(()));
        assert_eq!(click(next), Err(Refusal::Quick));
        let later = next + Duration::from_secs(60);
        assert_eq!(turns.begin(Uuid::from_u128(2), later), Ok(()));
        assert_eq!(turns.players.len(), 1);
    }

    #[test]
    fn a_full_server_refuses_the_next_change_of_anybody() {
        let mut turns = Turns::default();
        let now = Instant::now();
        for player in 0..MAX_WAITING as u128 {
            assert_eq!(turns.begin(Uuid::from_u128(player), now), Ok(()));
        }
        let last = Uuid::from_u128(MAX_WAITING as u128);
        assert_eq!(turns.begin(last, now), Err(Refusal::Crowded));
        turns.end(Uuid::from_u128(0));
        assert_eq!(turns.begin(last, now), Ok(()));
    }
}
