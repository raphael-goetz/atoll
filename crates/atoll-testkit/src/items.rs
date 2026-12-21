//! Inventory, cooldown and item use probes. Decoding lives in
//! `atoll_wire::items`, so bots and the engine describe stacks identically.

use atoll_wire::{WireError, items};

use crate::{Bot, BotError, BotEvent, session::Change};

pub(super) fn observe(bytes: &[u8]) -> Result<Option<BotEvent>, WireError> {
    Ok(items::decode(bytes)?.map(BotEvent::Item))
}

impl Bot {
    /// Use the item in the main hand (0) or off hand (1) without a block target.
    pub async fn use_item(&self, hand: i32, sequence: i32) -> Result<(), BotError> {
        self.send(items::use_item(hand, sequence, 0.0, 0.0)?, Change::None)
            .await
    }

    /// Select hotbar slot 0 to 8 as the main hand.
    pub async fn select_hotbar(&self, slot: i16) -> Result<(), BotError> {
        self.send(items::select_hotbar(slot)?, Change::None).await
    }
}
