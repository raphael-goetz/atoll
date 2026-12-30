use super::{EYE_HEIGHT, Error, Event, Item, Reader, Result, State, block_pos, feet, runtime_id};

/// Non-identifying properties of a player skin.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SkinShape {
    /// Texture width and height in pixels.
    pub size: [u32; 2],
    /// Whether the skin uses narrow arms.
    pub slim: bool,
    /// Whether any pixel has colour. The engine's blank fallback is white.
    pub colored: bool,
}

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
    /// Head facing, in degrees.
    pub head_yaw: f32,
    /// Width and height of the advertised interaction box, in blocks.
    pub size: [f32; 2],
    /// The body is hidden. Worn gear may still be visible.
    pub invisible: bool,
    /// Mark variant selected for this viewer's attachables.
    pub mark: i32,
    /// Player profile addressed by a skin update. Other actors have none.
    pub profile: Option<uuid::Uuid>,
    /// Last skin advertised for this player, including after spawn.
    pub skin: Option<SkinShape>,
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
                let uuid = input.uuid()?;
                let name = input.string()?;
                let id = runtime_id(input)?;
                input.bytes()?; // platform chat ID
                let position = feet(input.vec3()?);
                let velocity = input.vec3()?;
                let [_, _, head_yaw] = input.vec3()?;
                let item = Item::read(input)?;
                input.signed()?; // game type
                let mut size = [0.; 2];
                let mut invisible = false;
                let mut mark = 0;
                metadata(input, &mut size, &mut invisible, &mut mark)?;
                self.entities.insert(
                    id,
                    Entity {
                        unique_id: i64::from(id),
                        kind: "minecraft:player".into(),
                        head_yaw,
                        size,
                        invisible,
                        mark,
                        profile: Some(uuid),
                        skin: self.skins.get(&uuid).copied(),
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
                let mut head_yaw = 0.;
                if id == 13 {
                    head_yaw = input.vec3()?[2];
                    input.f32()?; // body yaw
                    for _ in 0..input.var()? {
                        input.bytes()?;
                        input.take(12)?;
                    }
                }
                let mut size = [0.; 2];
                let mut invisible = false;
                let mut mark = 0;
                let name =
                    metadata(input, &mut size, &mut invisible, &mut mark)?.unwrap_or_default();
                self.entities.insert(
                    actor,
                    Entity {
                        unique_id,
                        kind,
                        head_yaw,
                        size,
                        invisible,
                        mark,
                        profile: None,
                        skin: None,
                        name,
                        position,
                        velocity,
                        item,
                    },
                );
                if self.entities[&actor].kind == "minecraft:lightning_bolt" {
                    Event::Lightning(actor)
                } else {
                    Event::Entity(actor)
                }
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
                if let Some(entity) = self.entities.get_mut(&id) {
                    if let Some(name) = metadata(
                        input,
                        &mut entity.size,
                        &mut entity.invisible,
                        &mut entity.mark,
                    )? {
                        entity.name = name;
                    }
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
                            self.skins.remove(&uuid);
                        }
                        (1, 0) => {
                            input.signed_long()?;
                            let name = input.string()?;
                            for _ in 0..3 {
                                input.bytes()?; // account, skin account and platform IDs
                            }
                            input.i32()?; // platform
                            let skin = skin_shape(input)?;
                            input.take(7)?; // three flags and ARGB
                            self.skins.insert(uuid, skin);
                            self.players.insert(uuid, name);
                        }
                        _ => return Err(Error::Invalid("unknown player list action")),
                    }
                }
                Event::Players
            }
            93 => {
                let profile = input.uuid()?;
                let skin = skin_shape(input)?;
                input.bytes()?; // new skin name
                input.bytes()?; // previous skin name
                if let Some(listed) = self.skins.get_mut(&profile) {
                    *listed = skin;
                }
                for actor in self.entities.values_mut() {
                    if actor.profile == Some(profile) {
                        actor.skin = Some(skin);
                    }
                }
                Event::Players
            }
            158 => {
                let clip = input.string()?;
                input.bytes()?; // next state
                input.bytes()?; // stop expression
                input.i32()?; // expression version
                input.bytes()?; // controller
                input.f32()?; // blend-out
                let mut targets = Vec::new();
                for _ in 0..input.var()? {
                    targets.push(runtime_id(input)?);
                }
                Event::Animation { clip, targets }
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
        let (position, player, head) = if local {
            (&mut self.position, true, None)
        } else if let Some(e) = self.entities.get_mut(&id) {
            (
                &mut e.position,
                e.kind == "minecraft:player",
                Some(&mut e.head_yaw),
            )
        } else {
            return Ok(None);
        };
        // MoveActorDelta carries optional *absolute* coordinates, not offsets.
        let angle = |byte: u8| f32::from(byte as i8) * (360. / 256.);
        if packet == 111 {
            for (axis, coordinate) in position.iter_mut().enumerate() {
                if input.bool()? {
                    *coordinate = f64::from(input.f32()?);
                    if axis == 1 && player {
                        *coordinate -= EYE_HEIGHT;
                    }
                }
            }
            for _ in 0..2 {
                if input.bool()? {
                    input.byte()?; // pitch, body yaw
                }
            }
            if input.bool()?
                && let Some(head) = head
            {
                *head = angle(input.byte()?);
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
                let head_yaw = input.f32()?;
                if let Some(head) = head {
                    *head = head_yaw;
                }
                let mode = input.byte()?;
                rotation_only = mode == 3;
                if local {
                    self.teleported = mode == 2;
                    self.pitch = pitch;
                    self.yaw = yaw;
                }
            } else if let Some(head) = head {
                input.take(2)?;
                *head = angle(input.byte()?);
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

fn metadata(
    input: &mut Reader<'_>,
    size: &mut [f32; 2],
    invisible: &mut bool,
    mark: &mut i32,
) -> Result<Option<String>> {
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
            2 if key == 43 => *mark = input.signed()?,
            2 => {
                input.signed()?;
            }
            3 if key == 53 => size[0] = input.f32()?,
            3 if key == 54 => size[1] = input.f32()?,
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
            7 if key == 0 => *invisible = input.signed_long()? & (1 << 5) != 0,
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
fn skin_shape(input: &mut Reader<'_>) -> Result<SkinShape> {
    input.bytes()?;
    input.bytes()?;
    let size = [input.u32()?, input.u32()?];
    let colored = input
        .bytes()?
        .as_chunks::<4>()
        .0
        .iter()
        .any(|p| p[0] != p[1] || p[1] != p[2]);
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
    let slim = input.byte()? == 0;
    input.take(4)?; // color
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
    Ok(SkinShape {
        size,
        slim,
        colored,
    })
}
