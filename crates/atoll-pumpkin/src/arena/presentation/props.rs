//! A display exists only as a handful of packets owned by this match world.
//! Keep the destination for new viewers. Existing clients animate the change.

use std::{
    cell::OnceCell,
    collections::BTreeMap,
    sync::{Arc, Weak},
};

use atoll_model::rig::{Affine, Brightness, DisplayOptions, DisplayTransform, InterpolationWindow};
use atoll_types::play::{PropBody, PropChange, PropTransform};
use bytes::Bytes;
use pumpkin_core::{
    entity::{Entity, player::Player},
    world::World,
};
use pumpkin_data::{item::Item, item_stack::ItemStack};
use pumpkin_util::math::position::BlockPos;
use uuid::Uuid;

use super::{Delivery, Services};
use crate::{
    actors::{self, bedrock},
    arrival::connected,
    figures::send_display as send,
    items::Installed,
};

// Bots identify slots without receiving guest handles or a separate channel.
// The remaining random bytes distinguish every incarnation of a slot.
const PREFIX: &[u8; 5] = b"ATLPD";

fn display_id(slot: u8) -> Uuid {
    let mut bytes = Uuid::new_v4().into_bytes();
    bytes[..5].copy_from_slice(PREFIX);
    bytes[5] = slot;
    Uuid::from_bytes(bytes)
}

/// Match-local prop slot of a Java item display, if it is a game prop.
pub fn game_prop_slot(uuid: Uuid) -> Option<u8> {
    let bytes = uuid.as_bytes();
    (bytes.starts_with(PREFIX) && bytes[5] < 32).then_some(bytes[5])
}

#[derive(Default)]
pub(super) struct Props(BTreeMap<u8, Display>);

impl Props {
    pub(super) fn audiences(&self) -> BTreeMap<u8, Option<Uuid>> {
        self.0
            .iter()
            .map(|(&slot, display)| (slot, display.viewer.map(|(id, _)| id)))
            .collect()
    }

    pub(super) fn apply(
        &mut self,
        world: &super::super::Audience<'_>,
        services: &Services,
        slot: u8,
        viewer: Option<Uuid>,
        change: PropChange,
        packets: &mut Delivery,
    ) -> bool {
        if slot >= 32 {
            return false;
        }
        match change {
            PropChange::Show(body) => {
                let Some(mut display) = Display::new(world, services, slot, viewer, body) else {
                    return false;
                };
                if !self.remove(slot, packets) {
                    return false;
                }
                display.sync(world, packets);
                self.0.insert(slot, display);
                true
            }
            PropChange::Glide {
                to,
                yaw,
                pitch,
                ticks,
            } => self.0.get_mut(&slot).is_some_and(|display| {
                display.viewer.map(|(id, _)| id) == viewer
                    && display.glide(world, to, yaw, pitch, ticks, packets)
            }),
            PropChange::Remove => self.remove(slot, packets),
        }
    }

    fn remove(&mut self, slot: u8, packets: &mut Delivery) -> bool {
        let Some(old) = self.0.get(&slot) else {
            return true;
        };
        let count = old
            .paired
            .values()
            .filter_map(|pair| pair.player.upgrade())
            .filter(|p| connected(p))
            .count();
        if !packets.reserve(count) {
            return false;
        }
        self.0.remove(&slot);
        true
    }

    pub(super) fn tick(&mut self, world: &World, services: &Services, packets: &mut Delivery) {
        self.0.retain(|_, display| {
            if let Some(active) = &display.appearance.release
                && services
                    .items()
                    .is_none_or(|current| !Arc::ptr_eq(active, &current))
            {
                let Some(next) = Appearance::new(&display.body.item, services) else {
                    return false;
                };
                display.appearance = next;
                for pair in display.paired.values_mut() {
                    pair.packed = None;
                }
            }
            display.sync(world, packets);
            true
        });
    }

    pub(super) fn departed(&mut self, id: Uuid, connection: Option<&Arc<Player>>) {
        self.0.retain(|_, display| {
            if display.viewer.is_some_and(|(viewer, entity)| {
                viewer == id && connection.is_none_or(|p| p.entity_id() == entity)
            }) {
                return false;
            }
            if let Some(pair) = display.paired.get(&id)
                && connection.is_none_or(|p| pair.player.ptr_eq(&Arc::downgrade(p)))
            {
                display.unpair(id);
            }
            true
        });
    }

    pub(super) fn clear(&mut self) {
        self.0.clear();
    }
}

struct Appearance {
    release: Option<Arc<Installed>>,
    stack: ItemStack,
    waiting: Option<ItemStack>,
    // At most two encodings per pose, independent of the number of viewers.
    initial: [OnceCell<Option<[Bytes; 2]>>; 2],
    // Stack-only refreshes stay valid through successive glides.
    refresh: [OnceCell<Option<Bytes>>; 2],
}

impl Appearance {
    fn new(name: &str, services: &Services) -> Option<Self> {
        let (release, stack, waiting) = if name.starts_with("minecraft:") {
            let item = Item::from_registry_key(name).filter(|item| item.id != Item::AIR.id)?;
            (None, ItemStack::new(1, item), None)
        } else {
            let active = services.items()?;
            let (stack, waiting) = active.display_stacks(name.parse().ok()?)?;
            (Some(active), stack, waiting)
        };
        Some(Self {
            release,
            stack,
            waiting,
            initial: Default::default(),
            refresh: Default::default(),
        })
    }

    fn stack_for(&self, packed: bool) -> Option<ItemStack> {
        let stack = if packed {
            &self.stack
        } else {
            self.waiting.as_ref()?
        };
        Some(stack.copy_with_count(1))
    }

    fn refresh_packet(&self, entity: i32, packed: bool) -> Option<Bytes> {
        self.refresh[usize::from(packed)]
            .get_or_init(|| actors::update_stack(entity, self.stack_for(packed)?))
            .clone()
    }
}

struct Pair {
    player: Weak<Player>,
    packed: Option<bool>,
}

fn withdraw(player: &Player, entity: i32) {
    let packet = if player.client.bedrock().is_some() {
        bedrock::remove(entity)
    } else {
        actors::remove(&[entity])
    };
    send(player, packet);
}

struct Display {
    entity: i32,
    uuid: Uuid,
    viewer: Option<(Uuid, i32)>,
    anchor: [f64; 3],
    body: PropBody,
    pose: DisplayTransform,
    brightness: Option<Brightness>,
    appearance: Appearance,
    paired: BTreeMap<Uuid, Pair>,
}

fn pose(offset: [f64; 3], yaw: f32, pitch: f32, scale: f32) -> Option<DisplayTransform> {
    Affine::trs(
        offset,
        [f64::from(pitch), -f64::from(yaw), 0.],
        [f64::from(scale); 3],
    )
    .decompose()
}

fn eligible(world: &World, player: &Player) -> bool {
    !player.is_observing()
        && player.has_client_loaded()
        && player.world().uuid == world.uuid
        && connected(player)
}

impl Display {
    fn new(
        world: &super::super::Audience<'_>,
        services: &Services,
        slot: u8,
        viewer: Option<Uuid>,
        body: PropBody,
    ) -> Option<Self> {
        let viewer = if let Some(id) = viewer {
            let player = world.member(id)?;
            if player.is_observing() || player.world().uuid != world.uuid {
                return None;
            }
            Some((id, player.entity_id()))
        } else {
            None
        };
        let appearance = Appearance::new(&body.item, services)?;
        let pose = pose([0.; 3], body.yaw, body.pitch, body.scale)?;
        let display = Self {
            entity: Entity::reserve_ids(1),
            uuid: display_id(slot),
            viewer,
            anchor: body.at,
            brightness: body
                .full_bright
                .then_some(Brightness { block: 15, sky: 15 }),
            body,
            pose,
            appearance,
            paired: BTreeMap::new(),
        };
        // Establish that both possible audiences can receive this display.
        // Even a show before the first join must report an encoding failure.
        display.initial(true)?;
        if display.appearance.waiting.is_some() {
            display.initial(false)?;
        }
        Some(display)
    }

    fn initial(&self, packed: bool) -> Option<[Bytes; 2]> {
        self.appearance.initial[usize::from(packed)]
            .get_or_init(|| {
                let options = DisplayOptions {
                    // Client distance checks use the original anchor even after
                    // translation. A display can cross the entire match map.
                    view_range: 1_500_000.,
                    brightness: self.brightness,
                };
                let context = match self.body.transform {
                    PropTransform::Head => 5,
                    PropTransform::Fixed => 8,
                };
                actors::spawn_stack(
                    self.entity,
                    self.uuid,
                    self.anchor,
                    self.pose,
                    options,
                    self.appearance.stack_for(packed)?,
                    Some(context),
                )
            })
            .clone()
    }

    fn sync(&mut self, world: &World, packets: &mut Delivery) {
        let entity = self.entity;
        self.paired.retain(|_, pair| {
            let Some(player) = pair.player.upgrade() else {
                return false;
            };
            if eligible(world, &player) {
                return true;
            }
            withdraw(&player, entity);
            false
        });
        if let Some((id, entity)) = self.viewer {
            if let Some(player) = world
                .get_player_by_uuid(id)
                .filter(|p| p.entity_id() == entity)
            {
                self.pair(world, &player, packets);
            }
        } else {
            for player in world.players.load().iter() {
                self.pair(world, player, packets);
            }
        }
    }

    fn pair(&mut self, world: &World, player: &Arc<Player>, packets: &mut Delivery) {
        if !eligible(world, player) {
            return;
        }
        let id = player.gameprofile.id;
        let connection = Arc::downgrade(player);
        let packed = self.appearance.waiting.is_none()
            || self
                .appearance
                .release
                .as_ref()
                .is_some_and(|active| active.has_pack(player));
        let existing = self
            .paired
            .get(&id)
            .filter(|pair| pair.player.ptr_eq(&connection));
        if existing.is_some_and(|pair| pair.packed == Some(packed)) {
            return;
        }
        if let Some(client) = player.client.bedrock() {
            let Some(stack) = self.appearance.stack_for(packed) else {
                return;
            };
            let Some(batch) =
                bedrock::prop(client, self.entity, &self.body, &stack, existing.is_some())
            else {
                return;
            };
            if !packets.reserve(batch.len()) {
                return;
            }
            if existing.is_none() {
                self.unpair(id);
            }
            send(player, batch);
        } else if !packets.reserve(if existing.is_some() { 1 } else { 2 }) {
            return;
        } else if existing.is_some() {
            let Some(metadata) = self.appearance.refresh_packet(self.entity, packed) else {
                return;
            };
            send(player, [metadata]);
        } else {
            let Some([spawn, metadata]) = self.initial(packed) else {
                return;
            };
            self.unpair(id);
            send(player, [spawn, metadata]);
        }
        self.paired.insert(
            id,
            Pair {
                player: connection,
                packed: Some(packed),
            },
        );
    }

    fn glide(
        &mut self,
        world: &World,
        to: [f64; 3],
        yaw: f32,
        pitch: f32,
        ticks: u8,
        packets: &mut Delivery,
    ) -> bool {
        let offset = std::array::from_fn(|i| to[i] - self.anchor[i]);
        let Some(target) = pose(offset, yaw, pitch, self.body.scale) else {
            return false;
        };
        let window = InterpolationWindow {
            start_delta: 0,
            duration: ticks,
        };
        // A transform moves the model but leaves the client's light probe
        // at the spawn anchor. Sample loaded light at each glide destination
        // in the same packet. The cached pose also serves late arrivals.
        let light = (!self.body.full_bright).then(|| {
            let [x, y, z] = to.map(|v| v.floor() as i32);
            let pos = BlockPos::new(x, y, z);
            Brightness {
                block: world.get_block_light_level(&pos).unwrap_or(0),
                sky: world.get_sky_light_level(&pos),
            }
        });
        let Some(packet) = actors::update_transform(self.entity, target, window, light) else {
            return false;
        };
        let viewers: Vec<_> = self
            .paired
            .values()
            .filter_map(|pair| pair.player.upgrade())
            .filter(|player| eligible(world, player))
            .collect();
        if !packets.reserve(viewers.len()) {
            return false;
        }
        self.brightness = light.or(self.brightness);
        self.pose = target;
        self.body.at = to;
        self.body.yaw = yaw;
        self.body.pitch = pitch;
        self.appearance.initial = Default::default();
        let native = OnceCell::new();
        for player in viewers {
            if player.client.bedrock().is_some() {
                send(
                    &player,
                    native
                        .get_or_init(|| bedrock::glide(self.entity, &self.body))
                        .clone(),
                );
            } else {
                send(&player, [packet.clone()]);
            }
        }
        true
    }

    fn unpair(&mut self, id: Uuid) {
        if let Some(player) = self
            .paired
            .remove(&id)
            .and_then(|pair| pair.player.upgrade())
        {
            withdraw(&player, self.entity);
        }
    }
}

impl Drop for Display {
    fn drop(&mut self) {
        let java = OnceCell::new();
        let native = OnceCell::new();
        for pair in self.paired.values() {
            if let Some(player) = pair.player.upgrade() {
                let packet = if player.client.bedrock().is_some() {
                    native.get_or_init(|| bedrock::remove(self.entity))
                } else {
                    java.get_or_init(|| actors::remove(&[self.entity]))
                };
                send(&player, packet.clone());
            }
        }
    }
}
