//! Inventory, cooldown and item use probes. Decoding lives in
//! `atoll_wire::items`, so bots and the engine describe stacks identically.

use atoll_wire::{WireError, items};

use crate::{Bot, BotError, BotEvent, session::Change};

pub(super) fn observe(bytes: &[u8]) -> Result<Option<BotEvent>, WireError> {
    Ok(items::decode(bytes)?.map(BotEvent::Item))
}

impl Bot {
    /// Shift-click a player inventory window slot.
    pub async fn quick_move(&self, slot: i16) -> Result<(), BotError> {
        self.send(items::quick_move(slot)?, Change::None).await
    }

    /// Click a player inventory window slot in any mode.
    pub async fn click(&self, slot: i16, button: i8, mode: items::Click) -> Result<(), BotError> {
        self.send(items::click(slot, button, mode)?, Change::None)
            .await
    }

    /// Auto-fill the inventory crafting grid with the recipe that makes `result`.
    pub async fn place_recipe(&self, result: &str, use_max: bool) -> Result<(), BotError> {
        let display = items::crafting_display(result).ok_or(atoll_wire::WireError::Invalid(
            "no crafting recipe for result",
        ))?;
        self.send(items::place_recipe(display, use_max)?, Change::None)
            .await
    }

    /// Ask a creative server to replace a window slot with a paper stack.
    pub async fn creative_paper(
        &self,
        slot: i16,
        identity: Option<&str>,
        model: Option<&str>,
    ) -> Result<(), BotError> {
        self.send(items::creative_paper(slot, identity, model)?, Change::None)
            .await
    }

    /// Ask a creative server to put a claimed paper stack of `count` items
    /// in a window slot, or to drop it with slot `-1`.
    pub async fn creative_stack(
        &self,
        slot: i16,
        count: u8,
        identity: Option<&str>,
        model: Option<&str>,
    ) -> Result<(), BotError> {
        self.send(
            items::creative_stack(slot, count, identity, model)?,
            Change::None,
        )
        .await
    }

    /// Use the item in the main hand (0) or off hand (1) without a block target.
    pub async fn use_item(&self, hand: i32, sequence: i32) -> Result<(), BotError> {
        self.use_item_towards(hand, sequence, 0.0, 0.0).await
    }

    /// Use the item while looking in the direction of `yaw` and `pitch`.
    pub async fn use_item_towards(
        &self,
        hand: i32,
        sequence: i32,
        yaw: f32,
        pitch: f32,
    ) -> Result<(), BotError> {
        self.send(items::use_item(hand, sequence, yaw, pitch)?, Change::None)
            .await
    }

    /// Use the item in the main hand (0) or off hand (1) with this view.
    pub async fn use_item_facing(
        &self,
        hand: i32,
        sequence: i32,
        yaw: f32,
        pitch: f32,
    ) -> Result<(), BotError> {
        self.send(items::use_item(hand, sequence, yaw, pitch)?, Change::None)
            .await
    }

    /// Select hotbar slot 0 to 8 as the main hand.
    pub async fn select_hotbar(&self, slot: i16) -> Result<(), BotError> {
        self.send(items::select_hotbar(slot)?, Change::None).await
    }
}
