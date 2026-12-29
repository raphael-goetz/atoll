use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex, PoisonError, Weak};

use crossbeam::atomic::AtomicCell;
use pumpkin_nbt::compound::NbtCompound;
use uuid::Uuid;

use crate::entity::player::Player;
use crate::entity::{Entity, EntityBase};
use crate::world::World;
use crate::world::game_event::GameEventContext;
use pumpkin_data::game_event::GameEvent;

// P235: publish the UUID and the arena connection in a single store.
#[derive(Clone, Copy)]
struct Identity {
    uuid: Uuid,
    arena: Option<(Uuid, i32)>,
}

impl Identity {
    fn player(self, world: &World) -> Option<Arc<Player>> {
        if let Some((origin, entity)) = self.arena {
            return (world.uuid == origin)
                .then(|| world.get_player_by_uuid(self.uuid))?
                .filter(|player| player.entity_id() == entity && world.respawn_member(player));
        }
        world
            .get_player_by_uuid(self.uuid)
            .or_else(|| world.server.upgrade()?.get_player_by_uuid(self.uuid))
    }
}

/// Vanilla `EntityReference`: an entity known by UUID, found in any dimension.
#[derive(Default)]
pub struct EntityReference {
    identity: AtomicCell<Option<Identity>>,
    /// Vanilla keeps the resolved entity until it is removed. Players are always looked up,
    /// since leaving the server does not mark them removed.
    resolved: Mutex<Option<Weak<dyn EntityBase>>>,
}

impl EntityReference {
    #[must_use]
    pub const fn none() -> Self {
        Self {
            identity: AtomicCell::new(None),
            resolved: Mutex::new(None),
        }
    }

    #[must_use]
    pub fn new(entity: Option<&Entity>) -> Self {
        Self {
            identity: AtomicCell::new(entity.map(|entity| Identity {
                uuid: entity.entity_uuid,
                arena: None,
            })),
            resolved: Mutex::new(None),
        }
    }

    #[must_use]
    pub fn uuid(&self) -> Option<Uuid> {
        self.identity.load().map(|id| id.uuid)
    }

    #[must_use]
    pub fn matches(&self, entity: &Entity) -> bool {
        self.identity.load().is_some_and(|id| {
            id.uuid == entity.entity_uuid
                && id.arena.is_none_or(|(world, number)| {
                    entity.entity_id == number && entity.world.load().uuid == world
                })
        })
    }

    #[must_use]
    pub fn get(&self, world: &World) -> Option<Arc<dyn EntityBase>> {
        let id = self.identity.load()?;
        if id.arena.is_some() {
            return Some(id.player(world)?);
        }
        let uuid = id.uuid;
        let mut resolved = self.resolved.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(entity) = resolved.as_ref().and_then(Weak::upgrade)
            && entity.get_entity().entity_uuid == uuid
            && !entity.get_entity().is_removed()
        {
            return Some(entity);
        }
        *resolved = None;
        if let Some(player) = id.player(world) {
            return Some(player);
        }
        let entity = world.get_entity_by_uuid(uuid).or_else(|| {
            world
                .server
                .upgrade()?
                .worlds
                .load()
                .iter()
                .find_map(|other| other.get_entity_by_uuid(uuid))
        })?;
        *resolved = Some(Arc::downgrade(&entity));
        Some(entity)
    }

    #[must_use]
    pub fn get_player(&self, world: &World) -> Option<Arc<Player>> {
        self.identity.load()?.player(world)
    }

    pub fn write_nbt(&self, nbt: &mut NbtCompound, key: &str) {
        if let Some(uuid) = self.uuid() {
            nbt.put_uuid(key, uuid);
        }
    }

    /// Updates only when `key` is present
    /// an invalid UUID clears it like vanilla.
    pub fn read_nbt(&self, nbt: &NbtCompound, key: &str) {
        if nbt.has(key) {
            self.set_uuid(nbt.get_uuid(key));
        }
    }

    /// Forgets the entity, e.g. `data remove`.
    pub fn clear(&self) {
        self.set_uuid(None);
    }

    pub fn set_uuid(&self, uuid: Option<Uuid>) {
        self.set_identity(uuid.map(|uuid| Identity { uuid, arena: None }));
    }

    fn set_identity(&self, identity: Option<Identity>) {
        self.identity.store(identity);
        *self.resolved.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }
}

/// State every projectile shares: who shot it, whether it has cleared them and whether the
/// shot was announced.
#[derive(Default)]
pub struct ProjectileOwner {
    owner: EntityReference,
    left_owner: AtomicBool,
    has_been_shot: AtomicBool,
    /// Not saved, so a reload can deflect off the same entity again.
    last_deflected_by: AtomicCell<Option<i32>>,
}

impl ProjectileOwner {
    #[must_use]
    pub const fn none() -> Self {
        Self {
            owner: EntityReference::none(),
            left_owner: AtomicBool::new(false),
            has_been_shot: AtomicBool::new(false),
            last_deflected_by: AtomicCell::new(None),
        }
    }

    #[must_use]
    pub fn new(owner: Option<&Entity>) -> Self {
        let shot = Self::none();
        if let Some(entity) = owner {
            let world = entity.world.load();
            let arena = (entity.entity_type == &pumpkin_data::entity::EntityType::PLAYER
                && world.player_policy.get().is_some())
            .then_some((world.uuid, entity.entity_id));
            shot.owner.identity.store(Some(Identity {
                uuid: entity.entity_uuid,
                arena,
            }));
        }
        shot
    }

    /// Redirects that keep the same UUID must keep its original connection,
    /// even if somebody has since logged back in under that name.
    pub(crate) fn redirect(&self, world: &World, uuid: Option<Uuid>, source: Option<&Entity>) {
        if self.orphaned(world) {
            return;
        }
        if world.player_policy.get().is_none() {
            self.owner.set_uuid(uuid);
            return;
        }
        if self.uuid() == uuid {
            return;
        }
        let Some(uuid) = uuid else {
            self.owner.clear();
            return;
        };
        // Use the deflecting body itself, even if it is leaving. Never
        // substitute a new connection that happens to have the same UUID.
        let resolved;
        let entity = if let Some(source) = source.filter(|entity| entity.entity_uuid == uuid) {
            source
        } else {
            // A redirected projectile can credit its own shooter.
            let Some(shooter) = world.get_entity_by_uuid(uuid) else {
                return;
            };
            resolved = shooter;
            resolved.get_entity()
        };
        let arena = (entity.entity_type == &pumpkin_data::entity::EntityType::PLAYER)
            .then_some((world.uuid, entity.entity_id));
        self.owner.set_identity(Some(Identity { uuid, arena }));
    }

    #[must_use]
    pub(crate) fn orphaned(&self, world: &World) -> bool {
        self.owner
            .identity
            .load()
            .is_some_and(|id| id.arena.is_some() && id.player(world).is_none())
    }

    /// Start of every projectile tick: announces the shot once, then checks the owner.
    pub fn tick(&self, projectile: &Entity) {
        if !self.has_been_shot.swap(true, Relaxed) {
            let world = projectile.world.load();
            let owner = self.get(&world);
            world.emit_game_event_with_context(
                GameEvent::ProjectileShoot.name(),
                projectile.pos.load(),
                &GameEventContext::from_source(owner.as_ref(), None),
            );
        }
        self.check_left_owner(projectile);
    }

    /// The entity that deflected the projectile last, which can't deflect it again in a row.
    #[must_use]
    pub fn last_deflected_by(&self) -> Option<i32> {
        self.last_deflected_by.load()
    }

    pub fn set_last_deflected_by(&self, entity: &Entity) {
        self.last_deflected_by.store(Some(entity.entity_id));
    }

    fn check_left_owner(&self, projectile: &Entity) {
        if self.left_owner.load(Relaxed) {
            return;
        }
        let outside = self
            .get(&projectile.world.load())
            .is_none_or(|owner| Self::outside_owner_collision_range(projectile, &*owner));
        self.left_owner.store(outside, Relaxed);
    }

    /// Vanilla `isOutsideOwnerCollisionRange`: nothing of the owner's vehicle near the path.
    fn outside_owner_collision_range(projectile: &Entity, owner: &dyn EntityBase) -> bool {
        let velocity = projectile.velocity.load();
        let area = projectile
            .bounding_box
            .load()
            .expand_towards(velocity.x, velocity.y, velocity.z)
            .expand_all(1.0);
        let root = owner.get_entity().get_root_vehicle();
        !Self::any_self_or_passenger(root.as_deref().unwrap_or(owner), &|entity| {
            entity.get_entity().bounding_box.load().intersects(&area)
        })
    }

    fn any_self_or_passenger(
        entity: &dyn EntityBase,
        predicate: &dyn Fn(&dyn EntityBase) -> bool,
    ) -> bool {
        predicate(entity)
            || entity
                .get_entity()
                .passengers
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .iter()
                .any(|passenger| Self::any_self_or_passenger(&**passenger, predicate))
    }

    /// Also used to recheck an attached hook after a policy change.
    pub(super) fn permitted(&self, world: &World, entity: &Entity) -> bool {
        if self.orphaned(world) {
            return false;
        }
        if entity.entity_type == &pumpkin_data::entity::EntityType::PLAYER
            && let Some(policy) = world.player_policy.get()
            && let Some(target) = world.get_player_by_uuid(entity.entity_uuid)
        {
            return policy.allow_damage(&target, self.get_player(world).as_deref());
        }
        true
    }

    /// Vanilla `canHitEntity` owner rule: the owner's vehicle group only once it has left.
    #[must_use]
    pub fn can_hit(&self, world: &World, entity: &Entity) -> bool {
        if !self.permitted(world, entity) {
            return false;
        }
        self.left_owner.load(Relaxed)
            || self
                .get(world)
                .is_none_or(|owner| !owner.get_entity().is_passenger_of_same_vehicle(entity))
    }

    pub fn write_nbt(&self, nbt: &mut NbtCompound) {
        if let Some(id) = self.owner.identity.load() {
            nbt.put_uuid("Owner", id.uuid);
            if let Some((world, entity)) = id.arena {
                nbt.put_uuid("atoll:shooter_world", world);
                nbt.put_int("atoll:shooter_entity", entity);
            }
        }
        if self.left_owner.load(Relaxed) {
            nbt.put_bool("LeftOwner", true);
        }
        nbt.put_bool("HasBeenShot", self.has_been_shot.load(Relaxed));
    }

    /// Updates only the keys present, so a partial read keeps the rest.
    pub fn read_nbt(&self, nbt: &NbtCompound) {
        // A partial update cannot rebind a live arena shot.
        if nbt.has("Owner")
            && self
                .owner
                .identity
                .load()
                .is_none_or(|id| id.arena.is_none())
        {
            let arena = nbt
                .get_uuid("atoll:shooter_world")
                .zip(nbt.get_int("atoll:shooter_entity"));
            self.owner
                .set_identity(nbt.get_uuid("Owner").map(|uuid| Identity { uuid, arena }));
        }
        if nbt.has("LeftOwner") {
            self.left_owner
                .store(nbt.get_bool("LeftOwner").unwrap_or(false), Relaxed);
        }
        if nbt.has("HasBeenShot") {
            self.has_been_shot
                .store(nbt.get_bool("HasBeenShot").unwrap_or(false), Relaxed);
        }
    }

    /// Resets the removed keys to vanilla's defaults.
    pub fn remove_nbt(&self, removed: &[Box<str>]) {
        for key in removed {
            match &**key {
                "Owner" => self.owner.clear(),
                "LeftOwner" => self.left_owner.store(false, Relaxed),
                "HasBeenShot" => self.has_been_shot.store(false, Relaxed),
                _ => {}
            }
        }
    }
}

impl std::ops::Deref for ProjectileOwner {
    type Target = EntityReference;

    fn deref(&self) -> &EntityReference {
        &self.owner
    }
}
