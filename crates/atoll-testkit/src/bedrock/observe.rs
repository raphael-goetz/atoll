//! A view of the world built from the packets a player actually receives.

mod actors;
mod camera;
mod hud;
mod inventory;

use std::{
    collections::{BTreeMap, VecDeque},
    sync::Arc,
};

use uuid::Uuid;

use super::{Error, Result, Terrain, actions::EYE_HEIGHT, codec::Reader};

pub use actors::{Entity, SkinShape};
pub use camera::Camera;
pub use hud::{Bar, Score, Sidebar, Sound, Titles};
pub use inventory::{Item, Recipe};

/// A server form, including its response correlation ID.
#[derive(Clone, Debug, PartialEq)]
pub struct Form {
    /// Identifier sent back in a response.
    pub id: u32,
    /// Full form definition, without interpreting or running any content.
    pub content: serde_json::Value,
}

/// A container open on the local screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Window {
    /// Session ID, also used to look up slots in [`State::containers`].
    pub id: u8,
    /// Bedrock container type.
    pub kind: u8,
    /// Block to which the window is attached.
    pub position: [i32; 3],
}

/// Most recent observations. Coordinates use feet for players and blocks as units.
#[derive(Clone, Debug, Default)]
pub struct State {
    /// Pack offers, applied stack and verified downloads.
    pub packs: super::Packs,
    /// Local runtime ID, valid from StartGame onwards.
    pub entity_id: i32,
    /// Local feet position.
    pub position: [f64; 3],
    /// Local facing direction in degrees.
    pub yaw: f32,
    /// Local vertical look angle in degrees.
    pub pitch: f32,
    /// Last velocity sent for this player, in blocks per tick.
    pub velocity: [f32; 3],
    /// Whether the last local MovePlayer was a teleport.
    pub teleported: bool,
    /// Bedrock game type. Spectator is 6.
    pub gamemode: i32,
    /// Server-reported health in half hearts.
    pub health: f32,
    /// Current attribute values by name, including hunger and saturation.
    pub attributes: BTreeMap<String, f32>,
    /// Current dimension number.
    pub dimension: i32,
    /// Last day time announced by the server, or none before the first SetTime.
    pub time: Option<i32>,
    /// Rain intensity.
    pub rain: f32,
    /// Thunder intensity.
    pub thunder: f32,
    /// Visible terrain in this dimension.
    pub terrain: Terrain,
    /// Tracked actors by runtime ID, excluding this player.
    pub entities: BTreeMap<i32, Entity>,
    /// Visible armor in head, chest, leg, foot and body order by actor.
    pub armor: BTreeMap<i32, Vec<Item>>,
    /// Pause-screen player list. Players can be listed without being in view.
    pub players: BTreeMap<Uuid, String>,
    /// Dimensions and arm shape advertised with each active list entry.
    pub skins: BTreeMap<Uuid, SkinShape>,
    /// Current hotbar slot, starting at zero.
    pub selected: u8,
    /// Slots by window ID. Main inventory, offhand and armor use 0, 119 and 120.
    pub containers: BTreeMap<u32, Vec<Item>>,
    /// Stack IDs confirmed by item actions, keyed by container type and slot.
    pub stack_ids: BTreeMap<(u8, u8), i32>,
    /// Item identifiers announced by this server.
    pub item_names: Arc<BTreeMap<i16, String>>,
    /// Data-driven block names and their encoded definitions from StartGame.
    pub block_definitions: Arc<BTreeMap<String, Vec<u8>>>,
    /// Actor types by resource pack runtime identifier.
    pub actor_names: Arc<BTreeMap<i32, String>>,
    /// Shaped and shapeless recipes by network ID.
    pub recipes: Arc<BTreeMap<u32, Recipe>>,
    /// Active container, if any.
    pub window: Option<Window>,
    /// Most recent form awaiting a reply.
    pub form: Option<Form>,
    /// Displayed sidebar, if any.
    pub sidebar: Option<Sidebar>,
    /// Scores by objective, then by score ID. Scores can precede display.
    pub scores: BTreeMap<String, BTreeMap<i64, Score>>,
    /// Boss bars by boss ID.
    pub bars: BTreeMap<i64, Bar>,
    /// Title, subtitle and action bar text.
    pub titles: Titles,
    /// Free camera target and timing, if the player is watching a scene.
    pub camera: Option<Camera>,
    /// Last registered camera preset and its parent.
    pub camera_preset: Option<(String, String)>,
    /// Most recent fade in, hold and fade out durations in seconds.
    pub fade: Option<[f32; 3]>,
    /// Most recent 128 sound events.
    pub sounds: VecDeque<Sound>,
    /// Named sounds stopped most recently, or None for a reset of the world.
    pub stopped_sounds: VecDeque<Option<String>>,
    /// Most recent 128 messages, including system and command feedback.
    pub chat: VecDeque<String>,
    /// Command roots and argument names in a palette without fixed enums.
    pub commands: BTreeMap<String, Vec<String>>,
    /// Dynamic argument suggestions by the name of their soft enum.
    pub command_choices: BTreeMap<String, Vec<String>>,
}

/// Observations in arrival order. Snapshot fields are updated before notification.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// The client learned about a pack or received a part of one.
    Packs,
    /// Terrain or its visible area changed.
    Terrain,
    /// The server indicated that the world is ready.
    Spawned,
    /// The client finished sending ChangeDimensionAck for this dimension.
    DimensionAcknowledged(i32),
    /// The server ended the connection.
    Disconnected(String),
    /// The server requested a new connection. Tests decide whether to follow it.
    Transfer {
        /// Public endpoint supplied by the server.
        host: String,
        /// Signalling and game port.
        port: u16,
        /// Whether the player must forget the current world.
        reload_world: bool,
    },
    /// A player or system message.
    Chat {
        /// Message or translation key with its substitution arguments.
        text: String,
    },
    /// Server correction or initial feet position.
    Position([f64; 3]),
    /// A stage in the respawn handshake.
    Respawn {
        /// Zero while searching for spawn and one when ready.
        state: u8,
        /// Server-selected feet position.
        position: [f64; 3],
    },
    /// Local health in half hearts.
    Health(f32),
    /// Local Bedrock game type.
    GameMode(i32),
    /// Server-assigned motion.
    Motion {
        /// Runtime ID.
        id: i32,
        /// Blocks per tick.
        velocity: [f32; 3],
    },
    /// An actor was added, changed or removed. Look up its ID in [`State::entities`].
    Entity(i32),
    /// A named animation triggered on one or more actors.
    Animation {
        /// Full animation resource name from the pack.
        clip: String,
        /// Runtime IDs targeted by the animation.
        targets: Vec<i32>,
    },
    /// Animation or status such as hurt (2) or death (3).
    Actor {
        /// Runtime ID.
        id: i32,
        /// Bedrock actor event number.
        action: u8,
    },
    /// A dropped item was collected.
    Pickup {
        /// Runtime ID of the dropped stack.
        item: i32,
        /// Runtime ID of the collector.
        collector: i32,
    },
    /// Player list membership changed.
    Players,
    /// The server replaced its command palette.
    Commands,
    /// Contents changed for this container ID.
    Inventory(u32),
    /// A batch of stack requests was answered, as (request ID, result code).
    StackResponse(Vec<(i32, u8)>),
    /// Container opened or closed.
    Window(Option<Window>),
    /// A form was presented.
    Form(Form),
    /// The server closed the form stack.
    FormsClosed,
    /// The active hotbar slot changed.
    Selected(u8),
    /// Day time update.
    Time(i32),
    /// A level event, including weather changes.
    Level(i32),
    /// A lightning bolt entered this viewer's world.
    Lightning(i32),
    /// One coloured dust particle in world space.
    Dust {
        /// Position after applying the spread.
        at: [f32; 3],
        /// Packed ARGB.
        color: u32,
    },
    /// A sound played.
    Sound(Sound),
    /// A new main title arrived, even when identical to the last one.
    Title {
        /// Text carried by this packet.
        text: String,
        /// Fade-in, stay and fade-out in ticks when the title arrived.
        times: Option<[i32; 3]>,
    },
    /// Other title settings, action bar, boss bar or scoreboard changed.
    Hud,
}

/// Keep bounded histories even on noisy servers.
fn remember<T>(history: &mut VecDeque<T>, value: T) {
    if history.len() >= 128 {
        history.pop_front();
    }
    history.push_back(value);
}

fn feet(pos: [f32; 3]) -> [f64; 3] {
    let [x, y, z] = pos.map(f64::from);
    [x, y - EYE_HEIGHT, z]
}

fn block_pos(input: &mut Reader<'_>) -> Result<[i32; 3]> {
    Ok([input.signed()?, input.signed()?, input.signed()?])
}

fn runtime_id(input: &mut Reader<'_>) -> Result<i32> {
    i32::try_from(input.long()?).map_err(|_| Error::Invalid("actor ID out of range"))
}

impl State {
    pub(super) fn observe(&mut self, id: u32, input: &mut Reader<'_>) -> Result<Option<Event>> {
        let event = match id {
            5 => {
                let reason = input.signed()?;
                Event::Disconnected(if input.bool()? {
                    format!("reason {reason}")
                } else {
                    input.string()?
                })
            }
            9 | 74 | 86..=88 | 106..=108 | 123 | 331 => return self.observe_hud(id, input),
            198 | 300 => {
                self.observe_camera(id, input)?;
                return Ok(None);
            }
            76 => {
                self.commands.clear();
                self.command_choices.clear();
                // Skip complex engine trees. The network palette uses
                // built-in argument types and soft enums alone.
                for _ in 0..5 {
                    if input.var()? != 0 {
                        return Ok(None);
                    }
                }
                for _ in 0..input.var()? {
                    let name = input.string()?;
                    input.bytes()?; // description
                    input.u16()?; // flags
                    input.bytes()?; // permission
                    input.i32()?; // alias
                    for _ in 0..input.var()? {
                        input.u32()?;
                    }
                    let mut arguments = Vec::new();
                    for _ in 0..input.var()? {
                        input.bool()?; // chaining
                        for _ in 0..input.var()? {
                            arguments.push(input.string()?);
                            input.u32()?; // parse symbol
                            input.bool()?; // optional
                            input.byte()?; // options
                        }
                    }
                    self.commands.insert(name, arguments);
                }
                for _ in 0..input.var()? {
                    let name = input.string()?;
                    let mut choices = Vec::new();
                    for _ in 0..input.var()? {
                        choices.push(input.string()?);
                    }
                    self.command_choices.insert(name, choices);
                }
                Event::Commands
            }
            10 => {
                let time = input.signed()?;
                self.time = Some(time);
                Event::Time(time)
            }
            11 => {
                self.start_game(input)?;
                Event::Position(self.position)
            }
            12..=15 | 17..=19 | 27 | 29 | 31 | 32 | 39 | 40 | 63 | 93 | 111 | 158 | 161 => {
                return self.observe_actor(id, input);
            }
            25 => {
                let event = input.signed()?;
                let at = input.vec3()?;
                let data = input.signed()?;
                match event {
                    0x4021 => {
                        return Ok(Some(Event::Dust {
                            at,
                            color: data as u32,
                        }));
                    }
                    3001 => self.rain = data as f32 / 65535.0,
                    3002 => self.thunder = data as f32 / 65535.0,
                    3003 => self.rain = 0.0,
                    3004 => self.thunder = 0.0,
                    _ => {}
                }
                Event::Level(event)
            }
            42 => {
                self.health = input.signed()? as f32;
                Event::Health(self.health)
            }
            45 => {
                let position = feet(input.vec3()?);
                let state = input.byte()?;
                if runtime_id(input)? != self.entity_id {
                    return Ok(None);
                }
                if state == 1 {
                    self.position = position;
                }
                Event::Respawn { state, position }
            }
            119 => {
                self.actor_names = Arc::new(inventory::actor_names(input)?);
                return Ok(None);
            }
            46..=50 | 52 | 148 | 162 => return self.observe_inventory(id, input),
            61 => {
                self.dimension = input.signed()?;
                self.position = input.vec3()?.map(f64::from);
                self.clear_world();
                Event::Position(self.position)
            }
            62 => {
                self.gamemode = input.signed()?;
                Event::GameMode(self.gamemode)
            }
            85 => Event::Transfer {
                host: input.string()?,
                port: input.u16()?,
                reload_world: input.bool()?,
            },
            100 => {
                let form = Form {
                    id: input.var()?,
                    content: serde_json::from_slice(input.bytes()?)?,
                };
                self.form = Some(form.clone());
                Event::Form(form)
            }
            310 => {
                self.form = None;
                Event::FormsClosed
            }
            _ => return Ok(None),
        };
        Ok(Some(event))
    }

    fn clear_world(&mut self) {
        self.camera = None;
        self.fade = None;
        self.terrain = Terrain::default();
        self.entities.clear();
        self.armor.clear();
        self.window = None;
        self.form = None;
        self.time = None;
        self.velocity = [0.0; 3];
        self.teleported = false;
    }

    fn start_game(&mut self, input: &mut Reader<'_>) -> Result<()> {
        self.clear_world();
        input.signed_long()?; // persistent ID
        self.entity_id = runtime_id(input)?;
        self.gamemode = input.signed()?;
        self.position = feet(input.vec3()?);
        self.pitch = input.f32()?;
        self.yaw = input.f32()?;
        input.take(10)?; // seed and biome type
        input.bytes()?; // custom biome
        self.dimension = input.signed()?;
        input.signed()?; // generator
        input.signed()?; // world game type
        input.bool()?; // hardcore
        input.signed()?; // difficulty
        block_pos(input)?;
        input.bool()?; // achievements disabled
        input.signed()?; // editor world type
        input.take(3)?; // editor flags and migration version
        input.signed()?; // day cycle stop time
        input.var()?; // education edition offer
        input.bool()?;
        input.bytes()?; // education product
        self.rain = input.f32()?;
        self.thunder = input.f32()?;
        if !input.remaining().is_empty() {
            self.block_definitions = Arc::new(inventory::blocks(input)?);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
