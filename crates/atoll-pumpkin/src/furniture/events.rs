//! What the engine tells furniture: uses of an item on a block, breaks, steps
//! and ticks. Clicks on placed pieces come from their actors instead.

use std::sync::Arc;

use pumpkin_core::{
    entity::EntityBase,
    plugin::{
        BoxFuture, EventPriority, EventRwHandler,
        block::block_break::BlockBreakEvent,
        player::{
            player_interact_event::{InteractAction, PlayerInteractEvent},
            player_move::PlayerMoveEvent,
        },
        server::server_tick_end::ServerTickEndEvent,
    },
    server::Server,
    world::World,
};
use pumpkin_util::GameMode;

use super::{FurnitureRuntime, Order, lock};
use crate::blocks;

pub(super) fn register(server: &Server, runtime: &Arc<FurnitureRuntime>) {
    let manager = &server.plugin_manager;
    let hooks = Arc::new(Hooks(Arc::clone(runtime)));
    manager.register_blocking::<ServerTickEndEvent, _>(hooks.clone(), EventPriority::Lowest, None);
    manager.register_blocking::<BlockBreakEvent, _>(hooks.clone(), EventPriority::Highest, None);
    manager.register_blocking::<PlayerMoveEvent, _>(hooks.clone(), EventPriority::Highest, None);
    manager.register_blocking::<PlayerInteractEvent, _>(hooks, EventPriority::Highest, None);
}

struct Hooks(Arc<FurnitureRuntime>);

impl Hooks {
    fn is_world(&self, world: &Arc<World>) -> bool {
        std::ptr::eq(self.0.world.as_ptr(), Arc::as_ptr(world))
    }

    fn interact(&self, server: &Arc<Server>, event: &mut PlayerInteractEvent) {
        if event.action != InteractAction::RightClickBlock || event.cancelled {
            return;
        }
        let (Some(clicked), Some(face)) = (event.clicked_pos, event.clicked_face) else {
            return;
        };
        let player = Arc::clone(&event.player);
        let world = player.world();
        if !self.is_world(&world) || player.gamemode.load() == GameMode::Spectator {
            return;
        }
        let hand = event.hand;
        let held = player.inventory().get_stack_in_hand(hand);
        let Some(item) = blocks::identity(&held)
            .map(|item| item.id)
            .filter(|item| self.0.by_item.contains_key(item))
        else {
            return;
        };
        // A use without a block target was accepted as a whole before, and
        // its event names whatever block the player looks at.
        if self.0.items.is_untargeted_use(&player) {
            return;
        }
        event.cancelled = true;
        let target = clicked.offset(face.to_offset());
        // A placement is a use of the item and obeys the same policy.
        let accepted = self
            .0
            .items
            .current()
            .and_then(|items| self.0.items.placing(&items, &player, hand, &held));
        let Some(accepted) = accepted else {
            blocks::resync(&player, &world, [clicked, target], hand);
            return;
        };
        let order = Order {
            player: Arc::clone(&player),
            hand,
            item,
            clicked,
            face,
            accepted,
        };
        self.0.queue(server, player, move |runtime, player| {
            let result = runtime.place(order);
            blocks::resync(player, &world, [clicked, target], hand);
            result.map(|_| ())
        });
    }
}

impl EventRwHandler<PlayerInteractEvent> for Hooks {
    fn handle<'a>(
        &'a self,
        server: &'a Arc<Server>,
        event: &'a mut PlayerInteractEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move { self.interact(server, event) })
    }
}

impl EventRwHandler<BlockBreakEvent> for Hooks {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut BlockBreakEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            let at = event.block_position.0;
            // The guard would refuse the write. Cancelling also tells the client.
            if self.is_world(&event.world)
                && lock(&self.0.state).cells.contains_key(&[at.x, at.y, at.z])
            {
                event.cancelled = true;
            }
        })
    }
}

impl EventRwHandler<PlayerMoveEvent> for Hooks {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut PlayerMoveEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            let [from, to] = [event.from, event.to].map(|at| [at.x, at.y, at.z]);
            if self.0.blocks_step(from, to)
                && event.player.gamemode.load() != GameMode::Spectator
                && self.is_world(&event.player.world())
            {
                event.cancelled = true;
            }
        })
    }
}

impl EventRwHandler<ServerTickEndEvent> for Hooks {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        _: &'a mut ServerTickEndEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if !lock(&self.0.state).waiting.is_empty() {
                self.0.compare();
            }
            self.0.clear_seats();
        })
    }
}
