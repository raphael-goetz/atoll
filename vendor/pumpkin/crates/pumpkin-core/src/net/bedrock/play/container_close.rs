#[allow(clippy::wildcard_imports)]
use super::*;

impl BedrockClient {
    pub fn handle_container_close(&self, player: &Arc<Player>, packet: &SContainerClose) {
        // A server close can be acknowledged after another chest has opened.
        // An acknowledgement must not close that chest or reset its cursor.
        let inventory = matches!(packet.container_id, 0 | 0xff);
        let id = if inventory {
            0
        } else {
            i32::from(packet.container_id)
        };
        if packet.server_initiated_close || !player.on_window_closed(id) {
            return;
        }
        if inventory {
            self.inventory_opened.store(false, Ordering::Relaxed);
        }

        self.try_enqueue_client_packet(&SContainerClose {
            container_id: packet.container_id,
            container_type: packet.container_type,
            server_initiated_close: false,
        });

        // Sync the cursor (make it empty) to Bedrock client
        self.try_enqueue_client_packet(&CInventoryContent {
            container_id: VarUInt(59), // Cursor container ID
            slots: vec![NetworkItemStackDescriptor::default()],
            full_container_name: FullContainerName {
                container_name: ContainerName::Cursor,
                dynamic_id: None,
            },
            storage_item: NetworkItemStackDescriptor::default(),
        });

        // Sync the inventory content to Bedrock client
        let slots = player
            .inventory()
            .main_inventory
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .map(|stack| self.item_descriptor(stack))
            .collect();
        self.try_enqueue_client_packet(&CInventoryContent {
            container_id: VarUInt(0), // player inventory
            slots,
            full_container_name: FullContainerName {
                container_name: ContainerName::Inventory,
                dynamic_id: None,
            },
            storage_item: NetworkItemStackDescriptor::default(),
        });
    }
}
