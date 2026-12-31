//! Only presentation and reply correlation live here. The menu handler owns
//! the slots, actions, throttle, visit, rights and lifetime on both editions.
use super::{
    Arc, BTreeMap, CustomNameImpl, Inventory, ItemModelImpl, ItemStack, LoreImpl, MenuHandler,
    MenuView, Player, SimpleInventory, TextComponent, Weak,
};
use crate::bedrock_resources::{active, line};
use pumpkin_core::net::bedrock::BedrockClient;
use pumpkin_data::{Block, BlockState};
use pumpkin_inventory::screen_handler::BedrockMenu;
use pumpkin_nbt::{Nbt, compound::NbtCompound};
use pumpkin_protocol::{
    bedrock::{
        client::{
            CBlockActorData, CContainerOpen, CInventoryContent, CModalFormRequest, CUpdateBlock,
        },
        network_item::{ContainerName, FullContainerName, NetworkItemStackDescriptor},
    },
    codec::{var_long::VarLong, var_uint::VarUInt},
};
use pumpkin_util::math::position::BlockPos;
use serde_json::json;
use std::{collections::VecDeque, num::NonZero};

// A list can be reflowed. Preserve authored holes, counters, navigation and
// decoration in a real grid. Slot order in the input need not be sorted.
fn list(view: &MenuView) -> bool {
    view.list
        || !view.slots.is_empty()
            && view.slots.iter().all(|slot| {
                usize::from(slot.index) < view.slots.len()
                    && slot.action.is_some()
                    && slot.count == 1
                    && slot.item != "minecraft:arrow"
            })
}

pub(super) struct Window {
    player: Weak<Player>,
    title: String,
    face: Face,
}

enum Face {
    List {
        pending: VecDeque<u32>,
        retried: bool,
    },
    Chest {
        blocks: Vec<BlockPos>,
        tokens: Vec<Option<NonZero<i32>>>,
    },
}

impl Window {
    pub(super) fn new(
        player: &Arc<Player>,
        view: &MenuView,
        title: &TextComponent,
    ) -> Option<Box<Self>> {
        player.client.bedrock()?;
        // A Java chest background starts with a cursor move and ends just
        // before the actual caption. It is not part of the window's name.
        let caption = if title
            .0
            .extra
            .first()
            .is_some_and(|r| r.style.font.as_deref() == Some(atoll_content::SPACE_FONT))
        {
            title.0.extra.last().cloned().map(TextComponent)
        } else {
            None
        };
        let face = if list(view) {
            Face::List {
                pending: VecDeque::new(),
                retried: false,
            }
        } else {
            Face::Chest {
                blocks: Vec::new(),
                tokens: vec![None; if view.rows > 3 { 54 } else { 27 }],
            }
        };
        Some(Box::new(Self {
            player: Arc::downgrade(player),
            title: line(player, caption.as_ref().unwrap_or(title)),
            face,
        }))
    }

    pub(super) fn matches(&self, view: &MenuView) -> bool {
        matches!(self.face, Face::List { .. }) == list(view)
    }

    pub(super) fn draw(
        &mut self,
        inventory: &SimpleInventory,
        actions: &BTreeMap<usize, u32>,
        sync_id: u8,
        keep: bool,
    ) {
        let Some(player) = self.player.upgrade() else {
            return;
        };
        let Some(client) = player.client.bedrock() else {
            return;
        };
        match &mut self.face {
            Face::List { pending, .. } => {
                if !pending.is_empty() {
                    close_form(client);
                }
                if !keep {
                    pending.clear();
                }
                // Mirror the engine's bounded pending-form history. A value
                // refresh keeps a racing click valid only for the same actions.
                if pending.len() == 64 {
                    pending.pop_front();
                }
                let id = client.next_menu_form();
                pending.push_back(id);
                let (mut content, mut buttons) = (Vec::new(), Vec::new());
                for i in 0..inventory.size() {
                    let stack = inventory.get_stack(i);
                    if stack.is_empty() {
                    } else if actions.contains_key(&i) {
                        buttons.push(button(&player, client, &stack));
                    } else {
                        content.push(label(&player, &stack));
                    }
                }
                let content = content.join("\n");
                client.try_enqueue_client_packet(&CModalFormRequest {
                    form_id: VarUInt(id),
                    form_ui_json: json!({
                        "type":"form", "title":self.title, "content":content, "buttons":buttons
                    })
                    .to_string(),
                });
            }
            Face::Chest { blocks, tokens } => {
                if blocks.is_empty() {
                    *blocks = open_chest(&player, client, &self.title, sync_id, tokens.len() > 27);
                }
                let slots = tokens
                    .iter_mut()
                    .enumerate()
                    .map(|(i, token)| {
                        if i >= inventory.size() {
                            return NetworkItemStackDescriptor::default();
                        }
                        let stack = inventory.get_stack(i);
                        if stack.is_empty() {
                            *token = None;
                            return NetworkItemStackDescriptor::default();
                        }
                        if !keep || token.is_none() {
                            // Draw from the engine's normal stack ID sequence.
                            *token = Some(ItemStack::new(1, stack.item).uid);
                        }
                        let mut descriptor = icon(&player, client, &stack);
                        descriptor.net_id = *token;
                        descriptor
                    })
                    .collect();
                client.try_enqueue_client_packet(&CInventoryContent {
                    container_id: VarUInt(u32::from(sync_id)),
                    slots,
                    full_container_name: FullContainerName {
                        container_name: ContainerName::LevelEntity,
                        dynamic_id: None,
                    },
                    storage_item: NetworkItemStackDescriptor::default(),
                });
            }
        }
    }

    pub(super) fn close(&mut self) {
        let Some(player) = self.player.upgrade() else {
            return;
        };
        match &mut self.face {
            Face::List { pending, .. } => {
                if !pending.is_empty()
                    && let Some(client) = player.client.bedrock()
                {
                    close_form(client);
                }
                pending.clear();
            }
            Face::Chest { blocks, .. } => {
                let world = player.world();
                for pos in blocks.drain(..) {
                    player.sync_block_state(&world, pos);
                }
            }
        }
    }
}

fn close_form(client: &BedrockClient) {
    client.try_enqueue_raw_packet_direct(310, &[]);
}

fn label(player: &Player, stack: &ItemStack) -> String {
    let mut label = stack
        .get_data_component::<CustomNameImpl>()
        .map_or_else(String::new, |name| line(player, &name.name));
    if let Some(lore) = stack.get_data_component::<LoreImpl>() {
        for below in &lore.lines {
            label.push('\n');
            label.push_str(&line(player, below));
        }
    }
    label
}

fn button(player: &Player, client: &BedrockClient, stack: &ItemStack) -> serde_json::Value {
    let path = stack
        .get_data_component::<ItemModelImpl>()
        .and_then(|model| active(client)?.icon(model.id.as_ref()))
        .map_or_else(
            || format!("textures/items/{}", stack.item.registry_key),
            str::to_owned,
        );
    json!({"text":label(player,stack),"image":{"type":"path","data":path}})
}

fn icon(player: &Player, client: &BedrockClient, stack: &ItemStack) -> NetworkItemStackDescriptor {
    let mut descriptor = client.item_descriptor(stack);
    if let Some(model) = stack.get_data_component::<ItemModelImpl>()
        && let Some(id) = active(client).and_then(|r| r.model(model.id.as_ref()))
    {
        descriptor.id = id;
        descriptor.aux_value = VarUInt(0);
        descriptor.block_runtime_id = VarUInt(0);
    }
    let mut display = NbtCompound::new();
    display.put_string("Name", label(player, stack));
    let mut tag = NbtCompound::new();
    tag.put_compound("display", display);
    let mut data = vec![255, 255, 1];
    data.extend(Nbt::new(String::new(), tag).write_bedrock());
    data.extend_from_slice(&[0; 8]);
    descriptor.extra_data = data;
    descriptor
}

// The stock client needs an actual chest block to anchor its screen. Only
// this viewer sees the temporary blocks. Closing reads the current terrain.
fn open_chest(
    player: &Player,
    client: &BedrockClient,
    title: &str,
    sync_id: u8,
    double: bool,
) -> Vec<BlockPos> {
    let p = player.position();
    let x = p.x.floor() as i32;
    let z = p.z.floor() as i32;
    let world = player.world();
    let adjacent = if x.rem_euclid(16) == 15 { x - 1 } else { x + 1 };
    let pair = |dy| {
        let y = p.y.floor() as i32 + dy;
        let mut blocks = vec![BlockPos::new(x, y, z)];
        if double {
            blocks.push(BlockPos::new(adjacent, y, z));
        }
        blocks
    };
    let blocks = [-3, -2, 3, 4]
        .into_iter()
        .map(pair)
        .find(|blocks| {
            blocks
                .iter()
                .all(|pos| world.is_in_build_limit(*pos) && world.get_block_entity(pos).is_none())
        })
        .unwrap_or_else(|| pair(3));
    for &pos in &blocks {
        client.try_enqueue_client_packet(&CUpdateBlock::new(
            pos,
            BlockState::to_be_network_id(Block::CHEST.default_state.id),
        ));
    }
    for (i, &pos) in blocks.iter().enumerate() {
        let mut tag = NbtCompound::new();
        tag.put_string("id", "Chest".into());
        tag.put_string("CustomName", title.to_owned());
        tag.put_int("x", pos.0.x);
        tag.put_int("y", pos.0.y);
        tag.put_int("z", pos.0.z);
        if double {
            tag.put_int("pairx", blocks[1 - i].0.x);
            tag.put_int("pairz", z);
            tag.put_bool("pairlead", i == 0);
        }
        client.try_enqueue_client_packet(&CBlockActorData::new(pos, tag));
    }
    client.try_enqueue_client_packet(&CContainerOpen {
        container_id: sync_id,
        container_type: 0,
        position: blocks[0],
        target_entity_id: VarLong(-1),
    });
    blocks
}

impl BedrockMenu for MenuHandler {
    fn open(&mut self) {
        if !self.closed {
            self.sync(false);
        }
    }

    fn click(&mut self, take: Option<(u8, i32, u8)>) {
        let Some(Window {
            face: Face::Chest { tokens, .. },
            ..
        }) = self.presentation.as_deref()
        else {
            return;
        };
        let slot = take.and_then(|(slot, id, count)| {
            let index = usize::from(slot);
            let current = tokens.get(index)?.as_ref()?;
            (current.get() == id
                && count > 0
                && count <= self.inventory.get_stack(index).item_count)
                .then_some(index)
        });
        self.select(slot);
    }

    fn answer(&mut self, id: u32, answer: Option<&str>, busy: bool) -> bool {
        let Some(Window {
            face: Face::List { pending, retried },
            ..
        }) = self.presentation.as_deref_mut()
        else {
            return false;
        };
        if self.closed || !pending.contains(&id) {
            return false;
        }
        if answer.is_none() && pending.back() != Some(&id) {
            pending.retain(|&old| old != id);
            return false;
        }
        if pending.back() == Some(&id) {
            pending.pop_back();
        }
        if busy && !*retried {
            *retried = true;
            self.sync(false);
            return false;
        }
        *retried = false;
        let Some(data) = answer else {
            return true;
        };
        let button = serde_json::from_str::<u8>(data).ok().map(usize::from);
        // Buttons are the slots with an action, in their order.
        let slot = button.and_then(|button| self.actions.keys().nth(button).copied());
        self.select(slot);
        false
    }
}
