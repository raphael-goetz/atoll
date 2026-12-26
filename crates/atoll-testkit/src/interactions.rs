//! Interaction entities: what a bot sees of them and how it clicks them.

use atoll_wire::serverbound;

use crate::{Bot, BotError, session::Change};

/// One change of an interaction entity, by its ID in this world.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum InteractionChange {
    /// Entered view. The position is the center of the base.
    Spawned(i32, [f64; 3]),
    /// Has this width and height.
    Sized(i32, f32, f32),
    /// Moved to this absolute position.
    Moved(i32, [f64; 3]),
}

impl Bot {
    /// Use an entity with the main hand, claiming a hit position at its
    /// origin. The bot sneaks if it holds that key, see [`Bot::input`]. The ID
    /// does not have to exist.
    pub async fn interact(&self, entity_id: i32) -> Result<(), BotError> {
        let packet = serverbound::interact(entity_id, [0.; 3], self.sneaking())?;
        self.send(packet, Change::None).await
    }
}
