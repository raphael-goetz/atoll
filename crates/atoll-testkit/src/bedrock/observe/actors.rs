use super::{EYE_HEIGHT, Error, Event, Item, Reader, Result, State, block_pos, feet, runtime_id};

/// A player, dropped stack or other visible actor.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Entity {
    /// Persistent actor ID, used by remove packets.
    pub unique_id: i64,
    /// Namespaced type identifier.
    pub kind: String,
    /// Player name or actor name tag.
    pub name: String,
    /// Feet for players, network origin for other actors.
    pub position: [f64; 3],
    /// Latest motion in blocks per tick.
    pub velocity: [f32; 3],
    /// Dropped item or main hand, where applicable.
    pub item: Option<Item>,
}

impl State {
    pub(super) fn observe_actor(
        &mut self,
        id: u32,
        input: &mut Reader<'_>,
    ) -> Result<Option<Event>> {
        let event = match id {
            12 => {
                input.uuid()?;
                let name = input.string()?;
                let id = runtime_id(input)?;
                input.bytes()?; // platform chat ID
                let position = feet(input.vec3()?);
                let velocity = input.vec3()?;
                input.take(12)?; // rotation and head yaw
                let item = Item::read(input)?;
                self.entities.insert(
                    id,
                    Entity {
                        unique_id: i64::from(id),
                        kind: "minecraft:player".into(),
                        name,
                        position,
                        velocity,
                        item: Some(item),
                    },
                );
                Event::Entity(id)
            }
            13 | 15 => {
                let unique_id = input.signed_long()?;
                let actor = runtime_id(input)?;
                let (kind, item) = if id == 15 {
                    ("minecraft:item".into(), Some(Item::read(input)?))
                } else {
                    (input.string()?, None)
                };
                let position = input.vec3()?.map(f64::from);
                let velocity = input.vec3()?;
                if id == 13 {
                    input.take(16)?; // rotation, head and body yaw
                    for _ in 0..input.var()? {
                        input.bytes()?;
                        input.take(12)?;
                    }
                }
                let name = metadata_name(input)?.unwrap_or_default();
                self.entities.insert(
                    actor,
                    Entity {
                        unique_id,
                        kind,
                        name,
                        position,
                        velocity,
                        item,
                    },
                );
                Event::Entity(actor)
            }
            14 => {
                let unique_id = input.signed_long()?;
                let Some((&id, _)) = self.entities.iter().find(|(_, e)| e.unique_id == unique_id)
                else {
                    return Ok(None);
                };
                self.entities.remove(&id);
                self.armor.remove(&id);
                Event::Entity(id)
            }
            17 => Event::Pickup {
                item: runtime_id(input)?,
                collector: runtime_id(input)?,
            },
            18 | 19 | 111 => return self.movement(id, input),
            27 => Event::Actor {
                id: runtime_id(input)?,
                action: input.byte()?,
            },
            29 => return self.update_attributes(input),
            31 => {
                let id = runtime_id(input)?;
                let item = Item::read(input)?;
                input.byte()?; // inventory slot
                let selected = input.byte()?;
                if input.byte()? != 0 {
                    return Ok(None);
                }
                if id == self.entity_id {
                    self.selected = selected;
                    Event::Selected(selected)
                } else if let Some(entity) = self.entities.get_mut(&id) {
                    entity.item = Some(item);
                    Event::Entity(id)
                } else {
                    return Ok(None);
                }
            }
            32 => {
                let id = runtime_id(input)?;
                let armor = (0..5)
                    .map(|_| Item::read(input))
                    .collect::<Result<Vec<_>>>()?;
                if !self.entities.contains_key(&id) {
                    return Ok(None);
                }
                self.armor.insert(id, armor);
                Event::Entity(id)
            }
            39 => {
                let id = runtime_id(input)?;
                if let Some(entity) = self.entities.get_mut(&id)
                    && let Some(name) = metadata_name(input)?
                {
                    entity.name = name;
                    Event::Entity(id)
                } else {
                    return Ok(None);
                }
            }
            40 => {
                let id = runtime_id(input)?;
                let velocity = input.vec3()?;
                if self.entity_id == id {
                    self.velocity = velocity;
                } else if let Some(e) = self.entities.get_mut(&id) {
                    e.velocity = velocity;
                }
                Event::Motion { id, velocity }
            }
            63 => {
                for _ in 0..input.var()? {
                    let kind = input.var()?;
                    let action = input.byte()?;
                    let uuid = input.uuid()?;
                    match (kind, action) {
                        (0, 1) => {
                            self.players.remove(&uuid);
                        }
                        (1, 0) => {
                            input.signed_long()?;
                            let name = input.string()?;
                            for _ in 0..3 {
                                input.bytes()?; // account, skin account and platform IDs
                            }
                            input.i32()?; // platform
                            skip_skin(input)?;
                            input.take(7)?; // three flags and ARGB
                            self.players.insert(uuid, name);
                        }
                        _ => return Err(Error::Invalid("unknown player list action")),
                    }
                }
                Event::Players
            }
            161 => {
                if input.byte()? != 0 {
                    return Ok(None);
                } // vehicle correction
                self.position = feet(input.vec3()?);
                self.velocity = input.vec3()?;
                Event::Position(self.position)
            }
            _ => return Ok(None),
        };
        Ok(Some(event))
    }

    fn movement(&mut self, packet: u32, input: &mut Reader<'_>) -> Result<Option<Event>> {
        let id = runtime_id(input)?;
        let local = self.entity_id == id;
        let (position, player) = if local {
            (&mut self.position, true)
        } else if let Some(e) = self.entities.get_mut(&id) {
            (&mut e.position, e.kind == "minecraft:player")
        } else {
            return Ok(None);
        };
        // MoveActorDelta carries optional *absolute* coordinates, not offsets.
        if packet == 111 {
            for (axis, coordinate) in position.iter_mut().enumerate() {
                if input.bool()? {
                    *coordinate = f64::from(input.f32()?);
                    if axis == 1 && player {
                        *coordinate -= EYE_HEIGHT;
                    }
                }
            }
        } else {
            if packet == 18 {
                input.byte()?;
            } // flags
            let raw = input.vec3()?;
            let mut rotation_only = false;
            if packet == 19 {
                let pitch = input.f32()?;
                let yaw = input.f32()?;
                input.f32()?; // head yaw
                let mode = input.byte()?;
                rotation_only = mode == 3;
                if local {
                    self.teleported = mode == 2;
                    self.pitch = pitch;
                    self.yaw = yaw;
                }
            }
            if !rotation_only {
                *position = if player {
                    feet(raw)
                } else {
                    raw.map(f64::from)
                };
            }
        }
        Ok(Some(if local {
            Event::Position(*position)
        } else {
            Event::Entity(id)
        }))
    }

    fn update_attributes(&mut self, input: &mut Reader<'_>) -> Result<Option<Event>> {
        if runtime_id(input)? != self.entity_id {
            return Ok(None);
        }
        let mut event = None;
        for _ in 0..input.var()? {
            input.take(8)?; // bounds
            let value = input.f32()?;
            input.take(12)?; // default bounds and value
            let name = input.string()?;
            for _ in 0..input.var()? {
                input.bytes()?;
                input.bytes()?;
                input.take(13)?; // amount, operation, operand, serializable
            }
            if name == "minecraft:health" {
                self.health = value;
                event = Some(Event::Health(value));
            }
            self.attributes.insert(name, value);
        }
        Ok(event)
    }
}

fn metadata_name(input: &mut Reader<'_>) -> Result<Option<String>> {
    let mut name = None;
    for _ in 0..input.var()? {
        let key = input.var()?;
        let kind = input.var()?;
        if u32::from(input.byte()?) != kind {
            return Err(Error::Invalid("actor metadata type mismatch"));
        }
        match kind {
            0 => {
                input.byte()?;
            }
            1 => {
                input.i16()?;
            }
            2 => {
                input.signed()?;
            }
            3 => {
                input.f32()?;
            }
            4 if key == 4 => name = Some(input.string()?),
            4 => {
                input.bytes()?;
            }
            5 => super::inventory::skip_nbt(input)?,
            6 => {
                block_pos(input)?;
            }
            7 => {
                input.signed_long()?;
            }
            8 => {
                input.vec3()?;
            }
            _ => return Err(Error::Invalid("unknown actor metadata type")),
        }
    }
    Ok(name)
}

// Walk nested skin records without retaining textures, device IDs or profile hashes.
fn skip_skin(input: &mut Reader<'_>) -> Result<()> {
    input.bytes()?;
    input.bytes()?;
    input.take(8)?;
    input.bytes()?;
    for _ in 0..input.var()? {
        input.take(8)?;
        input.bytes()?;
        input.var()?;
        input.f32()?;
        input.var()?;
    }
    input.take(8)?;
    for _ in 0..6 {
        input.bytes()?;
    }
    input.take(5)?; // arm size and color
    for _ in 0..input.var()? {
        input.bytes()?;
        input.take(21)?;
        input.bytes()?;
    }
    for _ in 0..input.var()? {
        input.bytes()?;
        input.take(16)?;
    }
    input.take(5)?;
    input.bytes()?;
    input.bytes()?;
    Ok(())
}
