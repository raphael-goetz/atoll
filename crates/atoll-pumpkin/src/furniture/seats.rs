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

use super::{FurnitureRecord, FurnitureRuntime, Refusal, clear_line, lock};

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

    /// Chairs are for players. A mob that sat down would block the seat.
    fn can_add_passenger(&self, passenger: &dyn EntityBase) -> bool {
        passenger.get_player().is_some() && !self.get_entity().has_passengers()
    }

    fn dismount_location_for_passenger(&self, passenger: &dyn EntityBase) -> Vector3<f64> {
        self.ground(passenger)
    }

    /// Runs for every way off the seat. A rider who loses the connection is
    /// saved right after this, without a dismount that would move them.
    fn on_passenger_removed(&self, passenger: &dyn EntityBase, _: bool) {
        passenger.get_entity().set_pos(self.ground(passenger));
    }
}

impl Seat {
    /// Where the rider came from, or up to two blocks above it if that place
    /// was filled in the meantime. Never at the seat itself: sitting down must
    /// not lead past a wall.
    fn ground(&self, passenger: &dyn EntityBase) -> Vector3<f64> {
        let world = self.get_entity().world.load();
        let size = passenger.get_entity().entity_dimension.load();
        let above = |up: i32| {
            let mut at = self.before;
            at.y += f64::from(up);
            at
        };
        (0..=2)
            .map(above)
            .find(|at| {
                let bounds = BoundingBox::new_from_pos(at.x, at.y, at.z, &size);
                dismount_helper::can_dismount_to(&world, &bounds)
            })
            .unwrap_or(self.before)
    }
}

impl FurnitureRuntime {
    /// Sit down on the first free seat that is not behind or in a block, seen
    /// from the point that was clicked. A piece without seats changes nothing.
    pub(super) fn sit(
        &self,
        player: &Arc<Player>,
        piece: &FurnitureRecord,
        clicked: [f64; 3],
    ) -> Result<(), Refusal> {
        let _changes = self.begin()?;
        let content = self.content();
        let Some(kind) = content.kinds.get(&piece.definition) else {
            return Ok(());
        };
        if kind.shape.seats.is_empty() {
            return Ok(());
        }
        // The change before this one may have removed or turned the piece.
        if lock(&self.state).pieces.get(&piece.id) != Some(piece) {
            return Err(Refusal::Gone);
        }
        if player.get_entity().has_vehicle() {
            return Err(Refusal::Riding);
        }
        let world = self.world.upgrade().ok_or(Refusal::Stopping)?;
        Self::is_here(&world, player)?;
        let taken: Vec<usize> = lock(&self.state)
            .seats
            .get(&piece.id)
            .into_iter()
            .flatten()
            .filter(|seat| seat.get_entity().has_passengers())
            .map(|seat| seat.index)
            .collect();
        let origin = piece.origin();
        let mut free = kind
            .shape
            .seats
            .iter()
            .enumerate()
            .filter(|(index, _)| !taken.contains(index))
            .map(|(index, seat)| {
                let offset = turned(seat.position.map(f64::from), piece.turn);
                let at = [0, 1, 2].map(|axis| origin[axis] + offset[axis]);
                (index, seat, at)
            })
            .peekable();
        if free.peek().is_none() {
            return Err(Refusal::Taken);
        }
        // A box can reach through a wall, and a slanted piece into a block.
        let (index, seat, [x, y, z]) = free
            .find(|(_, _, at)| clear_line(&world, &piece.cells, [clicked, *at]))
            .ok_or(Refusal::Blocked)?;
        let at = Vector3::new(x, y, z);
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
            return Err(Refusal::Seat);
        }
        let rider: Arc<dyn EntityBase> = player.clone();
        if !vehicle
            .get_entity()
            .add_passenger(Arc::clone(&vehicle), rider)
        {
            world.remove_entity(vehicle.as_ref());
            return Err(Refusal::Seat);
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
