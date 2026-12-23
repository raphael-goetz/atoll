//! Seats of placed pieces. A seat is a vehicle that exists while somebody sits
//! on it. No record and no chunk ever holds one.

use std::{any::Any, sync::Arc};

use atoll_content::turned;
use pumpkin_core::{
    entity::{
        Entity, EntityBase, decoration::display::ItemDisplayEntity, dismount_helper,
        living::LivingEntity, player::Player,
    },
    server::Server,
    world::World,
};
use pumpkin_data::entity::EntityType;
use pumpkin_util::math::{boundingbox::BoundingBox, vector3::Vector3};
use uuid::Uuid;

use super::{FurnitureRecord, FurnitureRuntime, Refusal, lock};

/// An empty item display that carries one player.
pub(super) struct Seat {
    display: Arc<ItemDisplayEntity>,
    /// Which seat of the definition.
    index: usize,
    /// Where the rider stood, which is on the ground.
    before: Vector3<f64>,
}

impl EntityBase for Seat {
    fn is_saved(&self) -> bool {
        false
    }

    fn tick(&self, _caller: &dyn EntityBase, _server: &Server) {}

    fn init_data_tracker(&self) {
        self.display.init_data_tracker();
    }

    fn get_entity(&self) -> &Entity {
        self.display.get_entity()
    }

    fn get_living_entity(&self) -> Option<&LivingEntity> {
        None
    }

    fn cast_any(&self) -> &dyn Any {
        self
    }

    fn is_pushable(&self) -> bool {
        false
    }

    fn can_hit(&self) -> bool {
        false
    }

    /// Back to where the rider came from, or on top of the seat if that place
    /// was filled in the meantime.
    fn dismount_location_for_passenger(&self, passenger: &dyn EntityBase) -> Vector3<f64> {
        let entity = self.get_entity();
        let rider = passenger.get_entity();
        let size = rider.entity_dimension.load();
        let bounds = BoundingBox::new_from_pos(self.before.x, self.before.y, self.before.z, &size);
        if dismount_helper::can_dismount_to(&entity.world.load(), &bounds) {
            self.before
        } else {
            let top = entity.pos.load();
            Vector3::new(top.x, top.y.ceil(), top.z)
        }
    }
}

impl FurnitureRuntime {
    /// Sit down on the first free seat. A piece without seats changes nothing.
    pub(super) fn sit(&self, player: &Arc<Player>, piece: &FurnitureRecord) -> Result<(), Refusal> {
        let _changes = self.begin()?;
        let Some(kind) = self.content.kinds.get(&piece.definition) else {
            return Ok(());
        };
        if kind.shape.seats.is_empty() {
            return Ok(());
        }
        // The change before this one may have removed or turned the piece.
        if lock(&self.state).pieces.get(&piece.id) != Some(piece)
            || player.get_entity().has_vehicle()
        {
            return Err(Refusal::Gone);
        }
        let world = self.world.upgrade().ok_or(Refusal::Gone)?;
        let taken: Vec<usize> = lock(&self.state)
            .seats
            .get(&piece.id)
            .into_iter()
            .flatten()
            .filter(|seat| seat.get_entity().has_passengers())
            .map(|seat| seat.index)
            .collect();
        let (index, seat) = kind
            .shape
            .seats
            .iter()
            .enumerate()
            .find(|(index, _)| !taken.contains(index))
            .ok_or(Refusal::Taken)?;

        let origin = piece.origin();
        let offset = turned(seat.position.map(f64::from), piece.turn);
        let at = Vector3::new(
            origin[0] + offset[0],
            origin[1] + offset[1],
            origin[2] + offset[2],
        );
        let before = player.position();
        // Without an angle of its own a seat faces where the model's front
        // faces, which is north before the turn. Players count the other way.
        let yaw = (180. - piece.turn - f64::from(seat.yaw)).rem_euclid(360.);
        player.request_teleport(before, yaw as f32, 0.);
        let entity = Entity::new(Arc::clone(&world), at, &EntityType::ITEM_DISPLAY);
        let seat = Arc::new(Seat {
            display: ItemDisplayEntity::new(entity),
            index,
            before,
        });
        let vehicle: Arc<dyn EntityBase> = seat.clone();
        if !world.spawn_entity(Arc::clone(&vehicle)) {
            return Err(Refusal::Gone);
        }
        let rider: Arc<dyn EntityBase> = player.clone();
        if !vehicle
            .get_entity()
            .add_passenger(Arc::clone(&vehicle), rider)
        {
            world.remove_entity(vehicle.as_ref());
            return Err(Refusal::Gone);
        }
        lock(&self.state)
            .seats
            .entry(piece.id)
            .or_default()
            .push(seat);
        Ok(())
    }

    /// Put everybody who sits on a piece back on the ground.
    pub(super) fn stand_up(&self, world: &Arc<World>, piece: Uuid) {
        let seats = lock(&self.state).seats.remove(&piece).unwrap_or_default();
        for seat in seats {
            let entity = seat.get_entity();
            let riders: Vec<i32> = entity
                .passengers
                .lock()
                .map(|riders| riders.iter().map(|r| r.get_entity().entity_id).collect())
                .unwrap_or_default();
            for rider in riders {
                entity.remove_passenger(rider);
            }
            world.remove_entity(seat.as_ref());
        }
    }

    /// Take away the seats that their riders left.
    pub(super) fn clear_seats(&self) {
        let left: Vec<Arc<Seat>> = {
            let mut state = lock(&self.state);
            if state.seats.is_empty() {
                return;
            }
            let mut left = Vec::new();
            state.seats.retain(|_, seats| {
                left.extend(seats.extract_if(.., |seat| !seat.get_entity().has_passengers()));
                !seats.is_empty()
            });
            left
        };
        let Some(world) = self.world.upgrade() else {
            return;
        };
        for seat in left {
            world.remove_entity(seat.as_ref());
        }
    }
}
