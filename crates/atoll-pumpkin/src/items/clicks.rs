//! One use per right click, and cooldowns that start after the carrier's use.
//!
//! A stock client that right-clicks a block first sends "use on block". If it
//! predicts that nothing happened, it sends "use" for the same hand right
//! after, with the next sequence number. Both belong to one click. The first
//! packet decides, and [`Clicks`] hands that decision to the second one. Each
//! packet also arrives alone: the first when the client predicts a success,
//! the second when it aims at nothing.
//!
//! The engine skips the carrier's own use while the item's cooldown runs. An
//! accepted use therefore only notes its cooldown here. The engine starts it
//! itself after most uses; the end of the tick starts it for the rest.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard, PoisonError, atomic::Ordering::Relaxed},
};

use atoll_content::ContentId;
use pumpkin_core::{
    entity::player::Player,
    net::ClientPlatform,
    plugin::{BoxFuture, EventRwHandler, server::server_tick_end::ServerTickEndEvent},
    server::Server,
};
use pumpkin_util::Hand;
use uuid::Uuid;

use super::ItemRuntime;

/// Ticks after which a player's last click is forgotten.
const KEEP: u8 = 40;

/// What the first packet of a click means for the second one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Outcome {
    /// The use was accepted and reported. The carrier's own use may follow.
    Accepted,
    /// The click is finished: refused, or spent on placing a block.
    Done,
}

struct Click {
    hand: Hand,
    item: ContentId,
    sequence: i32,
    outcome: Outcome,
}

struct Start {
    group: String,
    ticks: i32,
    /// Full ticks to leave for the second packet of the click.
    wait: u8,
}

#[derive(Default)]
struct Recent {
    click: Option<Click>,
    /// Sequence number of the last "use" packet.
    used: Option<i32>,
    starts: Vec<Start>,
    idle: u8,
}

/// Recent clicks and noted cooldowns by player.
#[derive(Default)]
pub(super) struct Clicks(Mutex<HashMap<Uuid, Recent>>);

/// The number of the packet being handled. Both handlers record it before they
/// ask the host. Clients without sequence numbers have no paired packets.
fn sequence(player: &Player) -> Option<i32> {
    match player.client.as_ref() {
        ClientPlatform::Java(client) => {
            Some(client.packet_sequence.load(Relaxed)).filter(|sequence| *sequence >= 0)
        }
        _ => None,
    }
}

impl Clicks {
    fn lock(&self) -> MutexGuard<'_, HashMap<Uuid, Recent>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Remember the decision about a "use on block" packet.
    pub(super) fn on_block(&self, player: &Player, hand: Hand, item: ContentId, outcome: Outcome) {
        let Some(sequence) = sequence(player) else {
            return;
        };
        let mut all = self.lock();
        let recent = all.entry(player.gameprofile.id).or_default();
        recent.idle = 0;
        recent.click = Some(Click {
            hand,
            item,
            sequence,
            outcome,
        });
    }

    /// The decision that a "use" packet inherits, at most once per click.
    pub(super) fn on_use(&self, player: &Player, hand: Hand, item: ContentId) -> Option<Outcome> {
        let sequence = sequence(player)?;
        let mut all = self.lock();
        let recent = all.entry(player.gameprofile.id).or_default();
        recent.idle = 0;
        recent.used = Some(sequence);
        let click = recent.click.take()?;
        if click.hand != hand
            || click.item != item
            || click.sequence.checked_add(1) != Some(sequence)
        {
            return None;
        }
        for start in &mut recent.starts {
            start.wait = 0;
        }
        Some(click.outcome)
    }

    /// Whether the packet being handled is a "use", not a "use on block".
    pub(super) fn is_use(&self, player: &Player) -> bool {
        sequence(player).is_some_and(|sequence| {
            self.lock()
                .get(&player.gameprofile.id)
                .is_some_and(|recent| recent.used == Some(sequence))
        })
    }

    /// Note a cooldown that starts once the carrier's own use is over.
    pub(super) fn note(&self, player: &Player, group: String, ticks: i32, wait: u8) {
        let mut all = self.lock();
        let recent = all.entry(player.gameprofile.id).or_default();
        recent.idle = 0;
        recent.starts.push(Start { group, ticks, wait });
    }

    /// Whether a noted cooldown already blocks this group.
    pub(super) fn noted(&self, player: &Player, group: &str) -> bool {
        self.lock()
            .get(&player.gameprofile.id)
            .is_some_and(|recent| recent.starts.iter().any(|start| start.group == group))
    }

    fn tick(&self, server: &Server) {
        self.lock().retain(|uuid, recent| {
            recent.idle = recent.idle.saturating_add(1);
            if !recent.starts.is_empty() {
                let player = server.get_player_by_uuid(*uuid);
                recent.starts.retain_mut(|start| {
                    if start.wait > 0 {
                        start.wait -= 1;
                        return true;
                    }
                    if let Some(player) = &player
                        && !player.is_on_cooldown(&start.group)
                    {
                        player.start_cooldown(start.group.clone(), start.ticks);
                    }
                    false
                });
            }
            !recent.starts.is_empty() || recent.idle < KEEP
        });
    }
}

pub(super) struct TickEnd(pub(super) Arc<ItemRuntime>);

impl EventRwHandler<ServerTickEndEvent> for TickEnd {
    fn handle<'a>(
        &'a self,
        server: &'a Arc<Server>,
        _: &'a mut ServerTickEndEvent,
    ) -> BoxFuture<'a, ()> {
        self.0.clicks.tick(server);
        Box::pin(std::future::ready(()))
    }
}
