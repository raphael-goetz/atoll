//! Item display packets for the pinned Java client. Each packet is encoded
//! once and shared by every viewer that receives the same change.

use std::borrow::Cow;

use atoll_model::rig::{
    Brightness, DisplayOptions, DisplayTransform, InterpolationWindow, ItemDisplay, Volume,
};
use bytes::Bytes;
use pumpkin_data::{
    data_component::DataComponent,
    data_component_impl::{DataComponentImpl, ItemModelImpl},
    entity::EntityType,
    item::Item,
    item_stack::ItemStack,
    packet::CURRENT_MC_VERSION,
    tracked_data::{TrackedData, interaction, item_display as field, text_display},
};
use pumpkin_protocol::{
    ClientPacket, VarInt,
    codec::item_stack_seralizer::ItemStackSerializer,
    java::{
        client::play::{
            CBundleDelimiter, CEntityPositionSync, CRemoveEntities, CSetEntityMetadata,
            CSpawnEntity, Metadata, MetadataSerializer,
        },
        packet_encoder::serialize_packet,
    },
};
use pumpkin_util::math::vector3::Vector3;
use uuid::Uuid;

/// The client rejects larger bundles.
pub(crate) const MAX_BUNDLE: usize = 4096;

pub(crate) fn encode(packet: &impl ClientPacket) -> Option<Bytes> {
    serialize_packet(packet, &CURRENT_MC_VERSION).ok()
}

/// Metadata of one entity in the client's format.
pub(crate) struct Entries(Vec<u8>);

impl Entries {
    pub(crate) fn new() -> Self {
        Self(Vec::with_capacity(64))
    }

    pub(crate) fn put(
        &mut self,
        tracked: TrackedData,
        value: impl MetadataSerializer,
    ) -> Option<()> {
        Metadata::new(tracked, value)
            .write(&mut self.0, &CURRENT_MC_VERSION)
            .ok()
    }

    fn brightness(&mut self, light: Brightness) -> Option<()> {
        // Vanilla LightTexture.pack: block light in bits 4..8, sky light in bits 20..24.
        let packed = (i32::from(light.block) << 4) | (i32::from(light.sky) << 20);
        self.put(field::DATA_BRIGHTNESS_OVERRIDE_ID, VarInt(packed))
    }

    fn item(&mut self, stack: ItemStack) -> Option<()> {
        self.put(
            field::DATA_ITEM_STACK_ID,
            ItemStackSerializer(Cow::Owned(stack)),
        )
    }

    fn transform(&mut self, t: DisplayTransform, window: InterpolationWindow) -> Option<()> {
        // Resend the start delta even when unchanged, as vanilla does, so the
        // client restarts interpolation towards the new target.
        self.put(
            field::DATA_TRANSFORMATION_INTERPOLATION_START_DELTA_TICKS_ID,
            VarInt(window.start_delta),
        )?;
        self.put(
            field::DATA_TRANSFORMATION_INTERPOLATION_DURATION_ID,
            VarInt(i32::from(window.duration)),
        )?;
        let [x, y, z] = t.translation;
        self.put(field::DATA_TRANSLATION_ID, Vector3::new(x, y, z))?;
        let [x, y, z] = t.scale;
        self.put(field::DATA_SCALE_ID, Vector3::new(x, y, z))?;
        self.put(field::DATA_LEFT_ROTATION_ID, t.left_rotation)?;
        self.put(field::DATA_RIGHT_ROTATION_ID, t.right_rotation)
    }

    pub(crate) fn finish(mut self, entity: i32) -> Option<Bytes> {
        self.0.push(0xff);
        encode(&CSetEntityMetadata::new(
            VarInt(entity),
            self.0.into_boxed_slice(),
        ))
    }
}

/// Carrier stack whose `minecraft:item_model` selects the baked part.
fn stack(display: &ItemDisplay) -> ItemStack {
    let model = ItemModelImpl {
        id: Cow::Owned(display.item_model.as_str().to_owned()),
    };
    ItemStack::new_with_component(
        1,
        &Item::PAPER,
        vec![(DataComponent::ItemModel, Some(model.to_dyn()))],
    )
}

/// Spawn plus the complete initial metadata, without interpolating from defaults.
pub(crate) fn spawn(entity: i32, uuid: Uuid, display: &ItemDisplay) -> Option<[Bytes; 2]> {
    spawn_stack(
        entity,
        uuid,
        display.anchor,
        display.transform,
        display.options,
        stack(display),
        None,
    )
}

/// Share one display format between baked rig parts and game-placed items.
pub(crate) fn spawn_stack(
    entity: i32,
    uuid: Uuid,
    [x, y, z]: [f64; 3],
    transform: DisplayTransform,
    options: DisplayOptions,
    stack: ItemStack,
    context: Option<i8>,
) -> Option<[Bytes; 2]> {
    let spawn = encode(&CSpawnEntity::new(
        VarInt(entity),
        uuid,
        VarInt(i32::from(EntityType::ITEM_DISPLAY.id)),
        Vector3::new(x, y, z),
        0.,
        0.,
        0.,
        VarInt(0),
        Vector3::new(0., 0., 0.),
    ))?;
    let mut entries = Entries(Vec::with_capacity(160));
    entries.transform(transform, InterpolationWindow::default())?;
    entries.put(field::DATA_VIEW_RANGE_ID, options.view_range)?;
    if let Some(light) = options.brightness {
        entries.brightness(light)?;
    }
    entries.item(stack)?;
    if let Some(context) = context {
        entries.put(field::DATA_ITEM_DISPLAY_ID, context)?;
    }
    Some([spawn, entries.finish(entity)?])
}

/// Change the item without restarting or ending a client glide.
pub(crate) fn update_stack(entity: i32, stack: ItemStack) -> Option<Bytes> {
    let mut entries = Entries::new();
    entries.item(stack)?;
    entries.finish(entity)
}

/// A new transform target with this interpolation window.
pub(crate) fn update(
    entity: i32,
    display: &ItemDisplay,
    window: InterpolationWindow,
) -> Option<Bytes> {
    update_transform(entity, display.transform, window, None)
}

pub(crate) fn update_transform(
    entity: i32,
    transform: DisplayTransform,
    window: InterpolationWindow,
    brightness: Option<Brightness>,
) -> Option<Bytes> {
    let mut entries = Entries(Vec::with_capacity(96));
    entries.transform(transform, window)?;
    if let Some(light) = brightness {
        entries.brightness(light)?;
    }
    entries.finish(entity)
}

/// The new anchor of a display that travels with its actor. The client covers
/// the way in the same number of ticks as the transform, so both arrive
/// together.
pub(crate) fn travel(
    entity: i32,
    display: &ItemDisplay,
    window: InterpolationWindow,
) -> Option<[Bytes; 2]> {
    let mut entries = Entries(Vec::with_capacity(8));
    entries.put(
        field::DATA_POS_ROT_INTERPOLATION_DURATION_ID,
        VarInt(i32::from(window.duration)),
    )?;
    Some([entries.finish(entity)?, position(entity, display.anchor)?])
}

pub(crate) fn position(entity: i32, [x, y, z]: [f64; 3]) -> Option<Bytes> {
    encode(&CEntityPositionSync::new(
        VarInt(entity),
        Vector3::new(x, y, z),
        Vector3::new(0., 0., 0.),
        0.,
        0.,
        0.,
        false,
    ))
}

/// Spawn and size of one clickable box.
pub(crate) fn interaction(entity: i32, uuid: Uuid, volume: &Volume) -> Option<[Bytes; 2]> {
    let [x, y, z] = volume.position;
    let spawn = encode(&CSpawnEntity::new(
        VarInt(entity),
        uuid,
        VarInt(i32::from(EntityType::INTERACTION.id)),
        Vector3::new(x, y, z),
        0.,
        0.,
        0.,
        VarInt(0),
        Vector3::new(0., 0., 0.),
    ))?;
    Some([spawn, interaction_size(entity, volume)?])
}

pub(super) fn label(entity: i32, uuid: Uuid, [x, y, z]: [f64; 3]) -> Option<Bytes> {
    encode(&CSpawnEntity::new(
        VarInt(entity),
        uuid,
        VarInt(i32::from(EntityType::TEXT_DISPLAY.id)),
        Vector3::new(x, y, z),
        0.,
        0.,
        0.,
        VarInt(0),
        Vector3::default(),
    ))
}

pub(super) fn caption(entity: i32, text: &str) -> Option<Bytes> {
    let mut entries = Entries::new();
    entries.put(text_display::DATA_BILLBOARD_RENDER_CONSTRAINTS_ID, 3_i8)?;
    entries.put(
        text_display::DATA_TEXT_ID,
        pumpkin_util::text::TextComponent::text(text.to_owned()),
    )?;
    entries.finish(entity)
}

/// Size of a clickable box. The client answers a click with an arm swing.
pub(crate) fn interaction_size(entity: i32, volume: &Volume) -> Option<Bytes> {
    let mut entries = Entries(Vec::with_capacity(16));
    entries.put(interaction::DATA_WIDTH_ID, volume.width)?;
    entries.put(interaction::DATA_HEIGHT_ID, volume.height)?;
    entries.put(interaction::DATA_RESPONSE_ID, true)?;
    entries.finish(entity)
}

/// New absolute position of a clickable box.
pub(crate) fn interaction_move(entity: i32, volume: &Volume) -> Option<Bytes> {
    position(entity, volume.position)
}

/// Release several entity IDs of one viewer at once.
pub(crate) fn remove(entities: &[i32]) -> Option<Bytes> {
    let ids: Vec<VarInt> = entities.iter().copied().map(VarInt).collect();
    encode(&CRemoveEntities::new(&ids))
}

/// Delimits packets the client applies within the same frame.
pub(crate) fn bundle() -> Option<Bytes> {
    encode(&CBundleDelimiter)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::sync::Arc;

    use atoll_wire::{PlayPacket, decode_play};

    use super::*;

    fn display() -> ItemDisplay {
        ItemDisplay {
            node: 0,
            item_model: Arc::new("atoll:rig/test/0".parse().unwrap()),
            anchor: [1., 2., 3.],
            transform: DisplayTransform {
                translation: [0.5, 0., 0.],
                left_rotation: [0., 0., 0., 1.],
                scale: [1.; 3],
                right_rotation: [0., 0., 0., 1.],
            },
            options: DisplayOptions::default(),
        }
    }

    #[test]
    fn interactions_round_trip_through_the_client_decoder() {
        let volume = Volume {
            position: [1., 2., 3.],
            width: 1.5,
            height: 2.,
        };
        let [spawned, sized] = interaction(9, Uuid::from_u128(1), &volume).unwrap();
        assert_eq!(
            decode_play(&spawned).unwrap(),
            PlayPacket::InteractionSpawned {
                entity_id: 9,
                position: [1., 2., 3.],
            }
        );
        assert_eq!(
            decode_play(&sized).unwrap(),
            PlayPacket::InteractionData {
                entity_id: 9,
                width: 1.5,
                height: 2.,
            }
        );
        assert_eq!(
            decode_play(&interaction_move(9, &volume).unwrap()).unwrap(),
            PlayPacket::EntityPosition {
                entity_id: 9,
                position: [1., 2., 3.],
            }
        );
    }

    #[test]
    fn plain_stacks_share_the_rig_transform_packet() {
        let d = display();
        let [_, initial] = spawn_stack(
            7,
            Uuid::new_v4(),
            d.anchor,
            d.transform,
            d.options,
            ItemStack::new(1, &Item::LANTERN),
            Some(8),
        )
        .unwrap();
        let PlayPacket::DisplayData { data, .. } = decode_play(&initial).unwrap() else {
            panic!("expected display data");
        };
        assert_eq!(data.item.as_deref(), Some("minecraft:lantern"));
        assert_eq!(data.item_transform, Some(8));
        let window = InterpolationWindow {
            duration: 59,
            start_delta: 0,
        };
        assert_eq!(
            update(7, &d, window),
            update_transform(7, d.transform, window, None)
        );
        let light = Brightness { block: 6, sky: 2 };
        let glide = update_transform(7, d.transform, window, Some(light)).unwrap();
        let PlayPacket::DisplayData { data, .. } = decode_play(&glide).unwrap() else {
            panic!("expected display data");
        };
        assert_eq!(data.brightness, Some((6 << 4) | (2 << 20)));
        assert_eq!(data.duration, Some(59));
    }

    #[test]
    fn displays_round_trip_through_the_client_decoder() {
        let uuid = Uuid::from_u128(9);
        let [spawned, initial] = spawn(7, uuid, &display()).unwrap();
        assert_eq!(
            decode_play(&spawned).unwrap(),
            PlayPacket::DisplaySpawned {
                entity_id: 7,
                uuid,
                position: [1., 2., 3.],
            }
        );
        let PlayPacket::DisplayData { entity_id, data } = decode_play(&initial).unwrap() else {
            panic!("expected display data");
        };
        assert_eq!(entity_id, 7);
        assert_eq!(data.item_model.as_deref(), Some("atoll:rig/test/0"));
        assert_eq!(data.translation, Some([0.5, 0., 0.]));
        assert_eq!((data.start_delta, data.duration), (Some(0), Some(0)));
        let window = InterpolationWindow {
            start_delta: 0,
            duration: 3,
        };
        let PlayPacket::DisplayData { data, .. } =
            decode_play(&update(7, &display(), window).unwrap()).unwrap()
        else {
            panic!("expected display data");
        };
        assert_eq!((data.duration, data.item_model), (Some(3), None));
        assert_eq!(
            decode_play(&remove(&[7, 8]).unwrap()).unwrap(),
            PlayPacket::EntitiesRemoved(vec![7, 8])
        );
        assert_eq!(decode_play(&bundle().unwrap()).unwrap(), PlayPacket::Other);
    }
}
