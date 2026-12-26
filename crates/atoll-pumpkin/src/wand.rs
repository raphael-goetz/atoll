//! What a builder holds and sees in a build world: the selection wand and the
//! block they stand at or look at. The host decides what a click means; nothing
//! here grants a right.

use std::sync::Arc;

use pumpkin_core::{
    plugin::{
        BoxFuture, EventPriority, EventRwHandler,
        player::player_interact_event::{InteractAction, PlayerInteractEvent},
    },
    server::Server,
};
use pumpkin_data::{
    data_component_impl::{CustomDataImpl, CustomNameImpl},
    item::Item,
    item_stack::ItemStack,
};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::{Hand, math::vector3::Vector3, text::TextComponent};
use pumpkin_world::clip::{ClipBlock, ClipContext, ClipFluid};
use uuid::Uuid;

use crate::{EngineError, RunningEngine};

/// Marks the wand. Without the `atoll:` prefix, which belongs to the items of
/// a content release.
const MARK: &str = "atoll_build_wand";

/// A click with the wand on a block. The block stays as it is.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WandClick {
    /// Who clicked.
    pub player: Uuid,
    /// Left click, which sets the first corner. A right click sets the second.
    pub first: bool,
    /// The clicked block.
    pub block: [i32; 3],
}

/// Receives wand clicks. It runs on the player's packet task and must not
/// block.
pub type WandListener = dyn Fn(WandClick) + Send + Sync;

struct Clicks(Arc<WandListener>);

impl EventRwHandler<PlayerInteractEvent> for Clicks {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut PlayerInteractEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            let first = match event.action {
                InteractAction::LeftClickBlock => true,
                InteractAction::RightClickBlock => false,
                _ => return,
            };
            let Some(block) = event.clicked_pos else {
                return;
            };
            let held = event.player.inventory().get_stack_in_hand(event.hand);
            if event.cancelled || !is_wand(&held) {
                return;
            }
            event.cancelled = true;
            (self.0)(WandClick {
                player: event.player.gameprofile.id,
                first,
                block: [block.0.x, block.0.y, block.0.z],
            });
        })
    }
}

fn is_wand(stack: &ItemStack) -> bool {
    stack
        .get_data_component::<CustomDataImpl>()
        .is_some_and(|data| data.data.get_byte(MARK).is_some())
}

fn wand() -> Option<ItemStack> {
    let mut stack = ItemStack::new(1, Item::from_registry_key("blaze_rod")?);
    let mut data = NbtCompound::new();
    data.put_byte(MARK, 1);
    stack.set_data_component(CustomDataImpl::new(data));
    stack.set_data_component(CustomNameImpl {
        name: TextComponent::text("Selection wand"),
    });
    Some(stack)
}

/// Where a builder is and where they look.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BuilderPose {
    /// The block their feet are in.
    pub block: [i32; 3],
    /// Horizontal view in degrees, 0 to the south, 90 to the west.
    pub yaw: f32,
    /// Vertical view in degrees, positive downwards.
    pub pitch: f32,
}

impl RunningEngine {
    /// Send every wand click of this build world to the listener.
    pub fn on_wand(&self, listener: Arc<WandListener>) -> Result<(), EngineError> {
        if self.server.player_access.get().is_none() {
            return Err(EngineError::InvalidConfig("not a build session"));
        }
        self.server
            .plugin_manager
            .register_blocking::<PlayerInteractEvent, _>(
                Arc::new(Clicks(listener)),
                EventPriority::Highest,
                None,
            );
        Ok(())
    }

    /// Put the wand into the player's hand. What they held moves to a free
    /// slot. Returns false if they are offline or have no free slot.
    pub async fn give_wand(&self, player: Uuid) -> Result<bool, EngineError> {
        let server = self.server.clone();
        let receipt = self.commands().try_enqueue(move |_| {
            let Some(online) = server.get_player_by_uuid(player) else {
                return false;
            };
            let Some(wand) = wand() else {
                return false;
            };
            let inventory = online.inventory();
            let mut held = inventory.get_stack_in_hand(Hand::Right);
            if !is_wand(&held) {
                if !held.is_empty() {
                    inventory.set_stack_in_hand(Hand::Right, wand);
                    if !inventory.insert_stack_anywhere(&mut held) {
                        inventory.set_stack_in_hand(Hand::Right, held);
                        return false;
                    }
                } else {
                    inventory.set_stack_in_hand(Hand::Right, wand);
                }
            }
            online.sync_inventory_to_client();
            true
        })?;
        Ok(receipt.wait().await?.1)
    }

    /// Where a player stands and looks.
    pub fn builder_pose(&self, player: Uuid) -> Option<BuilderPose> {
        let player = self.server.get_player_by_uuid(player)?;
        let position = player.position();
        let (yaw, pitch) = player.rotation();
        Some(BuilderPose {
            block: [position.x, position.y, position.z].map(|n| n.floor() as i32),
            yaw,
            pitch,
        })
    }

    /// The block a player looks at, up to a distance.
    pub fn builder_target(&self, player: Uuid, reach: f64) -> Option<[i32; 3]> {
        let player = self.server.get_player_by_uuid(player)?;
        let (yaw, pitch) = player.rotation();
        let from = player.eye_position();
        let view = Vector3::rotation_vector(f64::from(pitch), f64::from(yaw)) * reach;
        let hit = player.world().clip(&ClipContext::new(
            from,
            from.add(&view),
            ClipBlock::Outline,
            ClipFluid::None,
        ));
        (!hit.is_miss).then_some([hit.block_pos.0.x, hit.block_pos.0.y, hit.block_pos.0.z])
    }
}
