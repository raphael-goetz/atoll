//! One use per right click, and cooldowns that start after the carrier's use.
//!
//! A stock client that right-clicks a block first sends "use on block". If it
//! predicts that nothing happened, it sends "use" for the same hand right
//! after, with the next sequence number. Both belong to one click. The first
//! packet decides, and [`Clicks`] hands that decision to the second one. Each
//! packet also arrives alone: the first when the client predicts a success,
//! the second when it aims at nothing. A click therefore waits for its second
//! packet only until the end of the next tick. A later "use" with the next
//! number is a new click. A click on an entity works the same way, except that
//! its first packet has no number: the next "use" of that hand and item before
//! the wait is over belongs to it.
//!
//! The engine skips the carrier's own use while the item's cooldown runs. An
//! accepted use therefore only notes its cooldown here. The engine starts it
//! itself after most uses; the end of the tick starts it for the rest. A
//! consumable cools down once it is finished. If the player does not begin to
//! eat, for example without hunger, the use still starts the cooldown.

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

/// Full ticks left for the second packet of a click. The first tick end after
/// the first packet uses this up, the second one ends the click.
const WAIT: u8 = 1;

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
    /// Number of the first packet. Clicks on entities have none.
    sequence: Option<i32>,
    outcome: Outcome,
    wait: u8,
}

struct Start {
    group: String,
    ticks: i32,
    /// Full ticks to leave for the second packet of the click.
    wait: u8,
    /// Hand of a consumable that the player may be eating at the tick end. The
    /// engine then starts the cooldown itself.
    meal: Option<Hand>,
}

#[derive(Default)]
struct Recent {
    click: Option<Click>,
    /// Sequence number of the last "use" packet and the ticks to keep it.
    used: Option<(i32, u8)>,
    starts: Vec<Start>,
}

/// Count one tick end. False once the wait is over.
fn waits(wait: &mut u8) -> bool {
    let more = *wait > 0;
    *wait = wait.saturating_sub(1);
    more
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

/// The hand whose item the player is eating, drawing or holding up.
fn active_hand(player: &Player) -> Option<Hand> {
    *player
        .living_entity
        .active_hand
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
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
        all.entry(player.gameprofile.id).or_default().click = Some(Click {
            hand,
            item,
            sequence: Some(sequence),
            outcome,
            wait: WAIT,
        });
    }

    /// Remember the decision about a click on an entity.
    pub(super) fn on_entity(&self, player: &Player, hand: Hand, item: ContentId, outcome: Outcome) {
        self.lock().entry(player.gameprofile.id).or_default().click = Some(Click {
            hand,
            item,
            sequence: None,
            outcome,
            wait: WAIT,
        });
    }

    /// Remember that the packet being handled is a "use", with any item.
    pub(super) fn seen_use(&self, player: &Player) {
        if let Some(sequence) = sequence(player) {
            self.lock().entry(player.gameprofile.id).or_default().used = Some((sequence, WAIT));
        }
    }

    /// The decision that a "use" packet inherits, at most once per click.
    pub(super) fn on_use(&self, player: &Player, hand: Hand, item: ContentId) -> Option<Outcome> {
        let sequence = sequence(player)?;
        let mut all = self.lock();
        let recent = all.get_mut(&player.gameprofile.id)?;
        let click = recent.click.take()?;
        if click.hand != hand
            || click.item != item
            || click
                .sequence
                .is_some_and(|first| first.checked_add(1) != Some(sequence))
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
                .and_then(|recent| recent.used)
                .is_some_and(|(used, _)| used == sequence)
        })
    }

    /// Note a cooldown that starts once the carrier's own use is over. After a
    /// click `on_block` that use may still come with the second packet. `meal`
    /// is the hand that may begin to eat now.
    pub(super) fn note(
        &self,
        player: &Player,
        group: String,
        ticks: i32,
        on_block: bool,
        meal: Option<Hand>,
    ) {
        let wait = if on_block { WAIT } else { 0 };
        self.lock()
            .entry(player.gameprofile.id)
            .or_default()
            .starts
            .push(Start {
                group,
                ticks,
                wait,
                meal,
            });
    }

    /// The second packet of a click has come, and its hand may begin to eat.
    pub(super) fn may_eat(&self, player: &Player, group: &str, hand: Hand) {
        if let Some(recent) = self.lock().get_mut(&player.gameprofile.id) {
            for start in &mut recent.starts {
                if start.group == group {
                    start.meal = Some(hand);
                }
            }
        }
    }

    /// Whether a noted cooldown already blocks this group.
    pub(super) fn noted(&self, player: &Player, group: &str) -> bool {
        self.lock()
            .get(&player.gameprofile.id)
            .is_some_and(|recent| recent.starts.iter().any(|start| start.group == group))
    }

    fn tick(&self, server: &Server) {
        self.lock().retain(|uuid, recent| {
            if recent
                .click
                .as_mut()
                .is_some_and(|click| !waits(&mut click.wait))
            {
                recent.click = None;
            }
            if recent.used.as_mut().is_some_and(|(_, wait)| !waits(wait)) {
                recent.used = None;
            }
            if !recent.starts.is_empty() {
                let player = server.get_player_by_uuid(*uuid);
                recent.starts.retain_mut(|start| {
                    if waits(&mut start.wait) {
                        return true;
                    }
                    if let Some(player) = &player
                        && !(start.meal.is_some() && start.meal == active_hand(player))
                        && !player.is_on_cooldown(&start.group)
                    {
                        player.start_cooldown(start.group.clone(), start.ticks);
                    }
                    false
                });
            }
            recent.click.is_some() || recent.used.is_some() || !recent.starts.is_empty()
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
        self.0.refresh_ready(server);
        Box::pin(std::future::ready(()))
    }
}
