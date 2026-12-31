//! What one bot sees, as printable events.

use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use atoll_testkit::{BotEvent, InteractionChange, Terrain};
use atoll_wire::{
    figures::{FigureData, FigurePacket},
    hud::HudPacket,
    menus::{WindowPacket, WindowStack},
    player::PlayerPacket,
    sounds::{SoundPacket, SoundPlace},
};
use serde_json::{Value, json};
use uuid::Uuid;

/// Event kind and its data.
pub(crate) type Line = (&'static str, Value);

/// Why no more events follow on this connection.
#[derive(Debug, PartialEq)]
pub(crate) enum End {
    /// The server or the transport ended it.
    Gone,
    /// The server asked for a new connection to this address.
    Transfer(String, u16),
}

/// Client state that commands and later events need.
#[derive(Default)]
pub(crate) struct View {
    /// View angles in degrees.
    pub(crate) yaw: f32,
    pub(crate) pitch: f32,
    /// Open window, not the inventory.
    pub(crate) window: Option<i32>,
    /// Names of the bots of this run by profile ID.
    names: HashMap<Uuid, String>,
    /// How resource packs are answered.
    packs: &'static str,
    joined: bool,
    switching: bool,
    entity: i32,
    pub(crate) dimension: Option<String>,
    // Dimension changed since the last position.
    changed: bool,
    mode: Option<i32>,
    position: [f64; 3],
    /// Every confirmed teleport invalidates the plan, even to the same block.
    pub(crate) syncs: u64,
    placed: Option<Instant>,
    /// State ID and contents by window, 0 for the inventory.
    windows: HashMap<i32, Window>,
    actionbar: Option<String>,
    overlay: bool,
    bars: HashMap<Uuid, String>,
    players: HashMap<i32, (Uuid, [f64; 3])>,
    profiles: HashMap<Uuid, String>,
    last_near: HashMap<Uuid, Instant>,
    /// NPCs and holograms in view, by entity ID.
    figures: HashMap<i32, Figure>,
    /// Custom click IDs of the open dialogue's buttons.
    buttons: Vec<String>,
    /// Boxes of one spawn that are still arriving, with their positions.
    arriving: Vec<(i32, [f64; 3])>,
    /// Boxes of each visible mob.
    mobs: Vec<Vec<i32>>,
    /// Middle of the base and height of each of those boxes.
    boxes: HashMap<i32, ([f64; 3], f64)>,
    /// What the bot sits on.
    seat: Option<i32>,
    /// On the death screen.
    pub(crate) dead: bool,
    health: Option<f32>,
    /// Likely threat at the last loss of health, consumed by a wandering bot.
    pub(crate) danger: Option<[f64; 3]>,
    pub(crate) terrain: Terrain,
    /// Last printed state under the feet. Empty while a line is due.
    ground: Option<u16>,
}

struct Figure {
    npc: bool,
    position: [f64; 3],
    skin: Option<String>,
    /// Entity that takes the clicks of a hologram.
    click: Option<i32>,
}

#[derive(Default)]
struct Window {
    kind: String,
    title: Option<String>,
    state: i32,
    slots: Option<Vec<Option<WindowStack>>>,
}

fn mode_name(mode: i32) -> Value {
    match mode {
        0 => json!("survival"),
        1 => json!("creative"),
        2 => json!("adventure"),
        3 => json!("spectator"),
        other => json!(other),
    }
}

fn sound(packet: SoundPacket) -> Value {
    match packet {
        SoundPacket::Play {
            name,
            channel,
            place,
            volume,
            pitch,
            ..
        } => {
            let mut data = json!({
                "name": name, "channel": channel, "volume": volume, "pitch": pitch,
            });
            match place {
                SoundPlace::Position(at) => data["position"] = json!(round(at)),
                SoundPlace::Entity(id) => data["entity"] = json!(id),
            }
            data
        }
        SoundPacket::Stop { name, channel } => {
            json!({"stopped": true, "name": name, "channel": channel})
        }
    }
}

// The first six window types are chests with one to six rows.
fn window_kind(kind: i32) -> String {
    match kind {
        0..=5 => format!("generic_9x{}", kind + 1),
        other => format!("type_{other}"),
    }
}

fn stack(slot: usize, stack: &WindowStack) -> Value {
    json!({"slot": slot, "item": stack.item, "count": stack.count, "name": stack.name})
}

pub(crate) fn round(position: [f64; 3]) -> [f64; 3] {
    position.map(|value| (value * 1000.0).round() / 1000.0)
}

pub(crate) fn distance(a: [f64; 3], b: [f64; 3]) -> f64 {
    (a[0] - b[0]).hypot(a[1] - b[1]).hypot(a[2] - b[2])
}

impl View {
    pub(crate) fn new(names: HashMap<Uuid, String>, packs: &'static str) -> Self {
        Self {
            names,
            packs,
            ..Self::default()
        }
    }

    pub(crate) fn ready(&self, delay: Duration) -> bool {
        !self.switching && self.placed.is_some_and(|at| at.elapsed() >= delay)
    }

    /// State ID to name in a click on this window.
    pub(crate) fn state(&self, window: i32) -> i32 {
        self.windows.get(&window).map_or(0, |window| window.state)
    }

    /// Forget a window the bot closed.
    pub(crate) fn close(&mut self) -> Option<i32> {
        let window = self.window.take()?;
        self.windows.remove(&window);
        Some(window)
    }

    /// Custom click ID of a button of the open dialogue, counted from zero.
    /// The client closes the screen on a press.
    pub(crate) fn button(&mut self, number: usize) -> Option<String> {
        let id = self.buttons.get(number).cloned()?;
        self.buttons.clear();
        Some(id)
    }

    fn figure(&mut self, packet: FigurePacket, lines: &mut Vec<Line>) {
        match packet {
            FigurePacket::Spawned {
                entity,
                kind,
                position,
                ..
            } => {
                let figure = Figure {
                    npc: kind == "mannequin",
                    position: round(position),
                    skin: None,
                    click: None,
                };
                self.figures.insert(entity, figure);
            }
            // Both appear in a line once their text is known.
            FigurePacket::Data { entity, data } => {
                let Some(figure) = self.figures.get_mut(&entity) else {
                    return;
                };
                let FigureData {
                    name, text, skin, ..
                } = data;
                if let Some(skin) = skin {
                    figure.skin = skin;
                }
                if let Some(name) = name.filter(|_| figure.npc) {
                    lines.push((
                        "npc",
                        json!({
                            "entity": entity, "name": name, "position": figure.position,
                            "skin": figure.skin,
                        }),
                    ));
                }
                if let Some(text) = text {
                    let shown: Vec<&str> = text.split('\n').collect();
                    lines.push((
                        "hologram",
                        json!({"entity": figure.click, "lines": shown, "position": figure.position}),
                    ));
                }
            }
            FigurePacket::Dialog(screen) => {
                let labels: Vec<&String> = screen.buttons.iter().map(|(label, _)| label).collect();
                lines.push((
                    "dialogue",
                    json!({"title": screen.title, "text": screen.text, "answers": labels}),
                ));
                self.buttons = screen.buttons.into_iter().map(|(_, id)| id).collect();
            }
            FigurePacket::DialogClosed => {
                self.buttons.clear();
                lines.push(("dialogue", json!({"closed": true})));
            }
        }
    }

    fn who(&self, uuid: Uuid) -> Value {
        self.names
            .get(&uuid)
            .map_or_else(|| json!(uuid), |name| json!(name))
    }

    fn place(&self) -> Value {
        json!({
            "entity": self.entity, "dimension": self.dimension,
            "gamemode": self.mode.map(mode_name), "position": round(self.position),
        })
    }

    /// Either end of the distance can move. A new entity ID for the same
    /// player must not bypass the one-second limit.
    fn nearby(&mut self, now: Instant, lines: &mut Vec<Line>) {
        if !self.joined || self.switching {
            return;
        }
        for (&entity, &(uuid, position)) in &self.players {
            let range = distance(self.position, position);
            if entity == self.entity
                || range > 16.0
                || self
                    .last_near
                    .get(&uuid)
                    .is_some_and(|last| now.duration_since(*last) < Duration::from_secs(1))
            {
                continue;
            }
            self.last_near.insert(uuid, now);
            let name = self
                .profiles
                .get(&uuid)
                .map_or_else(|| self.who(uuid), |name| json!(name));
            lines.push(("near", json!({
                "name": name, "position": round(position), "distance": (range * 1000.0).round() / 1000.0,
            })));
        }
    }

    /// The bot moved under its own control.
    pub(crate) fn moved(&mut self, position: [f64; 3], ground: bool) -> Vec<Line> {
        self.position = position;
        let mut lines = Vec::new();
        if ground {
            lines.extend(self.ground());
        }
        self.nearby(Instant::now(), &mut lines);
        lines
    }

    /// The block under the feet, if it is another one than in the last line
    /// or if the server moved the bot. Nothing before its chunk arrived.
    fn ground(&mut self) -> Option<Line> {
        if !self.joined || self.switching {
            return None;
        }
        let [x, y, z] = self.position;
        // As in the game, the block just below the feet carries the player.
        let below = [x, y - 0.2, z].map(|value| value.floor() as i32);
        let state = self.terrain.block(below)?;
        if self.ground.replace(state) == Some(state) {
            return None;
        }
        let block = atoll_pumpkin::block_name(state).filter(|name| !name.ends_with("air"));
        Some(("ground", json!({"position": below, "block": block})))
    }

    fn under_feet(&self, chunk: [i32; 2]) -> bool {
        let [x, _, z] = self.position;
        chunk == [x, z].map(|value| (value.floor() as i32).div_euclid(16))
    }

    /// Take one observation and return the lines to print for it.
    pub(crate) fn observe(&mut self, event: BotEvent) -> (Vec<Line>, Option<End>) {
        let mut lines = Vec::new();
        self.terrain.observe(&event);
        // The boxes of one mob arrive without other packets in between.
        if !matches!(
            event,
            BotEvent::Interaction(InteractionChange::Spawned(..) | InteractionChange::Sized(..))
        ) {
            lines = self.settle();
        }
        match event {
            BotEvent::Interaction(InteractionChange::Spawned(id, position)) => {
                // The box of a hologram has the ID after its text. All other
                // boxes belong to mobs.
                match self.figures.get_mut(&(id - 1)) {
                    Some(figure) if !figure.npc => figure.click = Some(id),
                    _ => {
                        self.arriving.push((id, position));
                        self.boxes.insert(id, (position, 0.0));
                    }
                }
            }
            BotEvent::Interaction(InteractionChange::Sized(id, _, height)) => {
                if let Some(shown) = self.boxes.get_mut(&id) {
                    shown.1 = f64::from(height);
                }
            }
            BotEvent::Interaction(InteractionChange::Moved(id, position)) => {
                if let Some(shown) = self.boxes.get_mut(&id) {
                    shown.0 = position;
                }
            }
            BotEvent::Player(packet) => self.player(packet, &mut lines),
            BotEvent::GameMode(mode) => self.mode(mode.into(), &mut lines),
            BotEvent::Camera(entity) => lines.push((
                "camera",
                json!({
                    "entity": entity, "own": entity == self.entity,
                    "player": self.players.get(&entity).map(|(uuid, _)| self.who(*uuid)),
                }),
            )),
            BotEvent::PositionSync {
                position,
                yaw,
                pitch,
            } => {
                self.position = position;
                self.syncs += 1;
                self.placed.get_or_insert_with(Instant::now);
                (self.yaw, self.pitch) = (yaw, pitch);
                if !self.joined {
                    self.joined = true;
                    self.switching = false;
                    self.changed = false;
                    lines.push(("joined", self.place()));
                } else if !self.switching {
                    let mut data = json!({"position": round(position)});
                    if std::mem::take(&mut self.changed) {
                        data["dimension"] = json!(self.dimension);
                    }
                    lines.push(("moved", data));
                }
                self.ground = None;
                lines.extend(self.ground());
                self.nearby(Instant::now(), &mut lines);
            }
            BotEvent::Reconfigured { .. } => {
                self.switching = false;
                self.changed = false;
                lines.push(("switched", self.place()));
                self.ground = None;
                lines.extend(self.ground());
                self.nearby(Instant::now(), &mut lines);
            }
            BotEvent::Chat { sender, text } => {
                let sender = sender.map(|uuid| self.who(uuid));
                lines.push(("chat", json!({"sender": sender, "text": text})));
            }
            BotEvent::SystemMessage(text) => {
                if std::mem::take(&mut self.overlay) {
                    self.actionbar(text, &mut lines);
                } else {
                    lines.push(("system", json!({"text": text})));
                }
            }
            BotEvent::PackPush { in_play, pack } => lines.push((
                "pack",
                json!({
                    "id": pack.uuid, "url": pack.url, "required": pack.required,
                    "prompt": pack.prompt, "in_play": in_play, "answer": self.packs,
                }),
            )),
            BotEvent::PackDownload { uuid, hash } => {
                lines.push(("download", json!({"id": uuid, "sha1": hash})));
            }
            BotEvent::PackPop { uuid, .. } => lines.push(("pack", json!({"removed": uuid}))),
            BotEvent::Heard(packet) => lines.push(("sound", sound(packet))),
            BotEvent::Chunk { position, .. } if self.under_feet(position) => {
                lines.extend(self.ground());
            }
            BotEvent::BlocksChanged { .. } => {
                lines.extend(self.ground());
            }
            BotEvent::Hud(packet) => self.hud(packet, &mut lines),
            BotEvent::Window(packet) => self.window(packet, &mut lines),
            BotEvent::Figure(packet) => self.figure(packet, &mut lines),
            BotEvent::PlayerNames(names) => {
                for (id, name) in names {
                    if let Some(name) = name {
                        self.profiles.insert(id, name);
                    } else {
                        self.profiles.remove(&id);
                    }
                }
            }
            BotEvent::EntitySpawned {
                entity_id,
                uuid,
                position,
            } => {
                self.players.insert(entity_id, (uuid, position));
                lines.push((
                    "seen",
                    json!({"entity": entity_id, "player": self.who(uuid), "position": round(position)}),
                ));
                self.nearby(Instant::now(), &mut lines);
            }
            BotEvent::EntityMoved {
                entity_id,
                uuid,
                position,
            } => {
                if let Some((id, at)) = self.players.get_mut(&entity_id)
                    && *id == uuid
                {
                    *at = position;
                    self.nearby(Instant::now(), &mut lines);
                }
            }
            BotEvent::EntitiesRemoved(ids) => {
                for id in ids {
                    if let Some(figure) = self.figures.remove(&id) {
                        let (kind, id) = if figure.npc {
                            ("npc", Some(id))
                        } else {
                            ("hologram", figure.click)
                        };
                        let position = figure.position;
                        lines.push((
                            kind,
                            json!({"entity": id, "position": position, "removed": true}),
                        ));
                    }
                    if let Some((uuid, _)) = self.players.remove(&id) {
                        self.last_near
                            .retain(|_, last| last.elapsed() < Duration::from_secs(1));
                        lines.push(("gone", json!({"entity": id, "player": self.who(uuid)})));
                    }
                    if self.seat.take_if(|seat| *seat == id).is_some() {
                        lines.push(("seat", json!({"entity": id, "taken": false})));
                    }
                    self.boxes.remove(&id);
                    if let Some(at) = self.mobs.iter().position(|boxes| boxes.contains(&id)) {
                        lines.push(("mob_gone", json!({"boxes": self.mobs.swap_remove(at)})));
                    }
                }
            }
            BotEvent::Passengers { vehicle, riders } => {
                let on = riders.contains(&self.entity);
                if on != (self.seat == Some(vehicle)) {
                    self.seat = on.then_some(vehicle);
                    lines.push(("seat", json!({"entity": vehicle, "taken": on})));
                }
            }
            BotEvent::Transfer { host, port } => return (lines, Some(End::Transfer(host, port))),
            BotEvent::Disconnect { reason } => {
                lines.push(("kicked", json!({"reason": reason})));
                return (lines, Some(End::Gone));
            }
            _ => {}
        }
        (lines, None)
    }

    /// The middle of a visible box of a mob or a piece of furniture.
    pub(crate) fn middle(&self, entity: i32) -> Option<[f64; 3]> {
        let ([x, y, z], height) = self.boxes.get(&entity)?;
        Some([*x, y + height / 2.0, *z])
    }

    /// Whether boxes wait for [`Self::settle`].
    pub(crate) fn arriving(&self) -> bool {
        !self.arriving.is_empty()
    }

    /// One line for each mob whose boxes have arrived. The server numbers the
    /// boxes of a mob without a gap, and never those of two mobs in a row.
    pub(crate) fn settle(&mut self) -> Vec<Line> {
        let mut arrived = std::mem::take(&mut self.arriving);
        arrived.sort_by_key(|(id, _)| *id);
        arrived
            .chunk_by(|a, b| a.0 + 1 == b.0)
            .map(|boxes| {
                let ids: Vec<_> = boxes.iter().map(|(id, _)| *id).collect();
                let line = json!({"boxes": ids, "position": round(boxes[0].1)});
                self.mobs.push(ids);
                ("mob", line)
            })
            .collect()
    }

    fn player(&mut self, packet: PlayerPacket, lines: &mut Vec<Line>) {
        match packet {
            PlayerPacket::Login {
                entity_id,
                dimension,
                game_mode,
            } => {
                // A new server knows nothing of what the last one showed.
                self.switching = true;
                self.entity = entity_id;
                self.dimension = Some(dimension);
                self.mode = Some(game_mode);
                self.window = None;
                self.windows.clear();
                self.profiles.clear();
                self.figures.clear();
                self.buttons.clear();
                self.mobs.clear();
                self.boxes.clear();
                self.seat = None;
                self.actionbar = None;
                self.bars.clear();
                self.dead = false;
                self.leave_world();
            }
            PlayerPacket::Respawn {
                dimension,
                game_mode,
            } => {
                self.changed |= self.dimension.as_ref() != Some(&dimension);
                self.dimension = Some(dimension);
                self.dead = false;
                self.leave_world();
                self.mode(game_mode, lines);
            }
            PlayerPacket::Health { health, food } => {
                lines.push(("health", json!({"health": health, "food": food})));
                if self
                    .health
                    .replace(health)
                    .is_some_and(|last| health < last)
                {
                    let nearest = self
                        .players
                        .iter()
                        .filter(|(id, _)| **id != self.entity)
                        .map(|(_, (_, at))| *at)
                        .min_by(|a, b| {
                            distance(self.position, *a).total_cmp(&distance(self.position, *b))
                        });
                    self.danger = Some(nearest.unwrap_or(self.position));
                }
                if health <= 0.0 {
                    self.died(None, lines);
                }
            }
            PlayerPacket::Death(message) => self.died(Some(message), lines),
            PlayerPacket::Overlay(_) => self.overlay = true,
        }
    }

    fn leave_world(&mut self) {
        self.health = None;
        self.danger = None;
        self.placed = None;
        self.players.clear();
        self.ground = None;
    }

    // Health zero and the death screen announce one death. The message may
    // come second, and is then printed on its own.
    fn died(&mut self, message: Option<String>, lines: &mut Vec<Line>) {
        if !std::mem::replace(&mut self.dead, true) || message.is_some() {
            lines.push(("died", json!({"message": message})));
        }
    }

    fn mode(&mut self, mode: i32, lines: &mut Vec<Line>) {
        if self.mode.replace(mode) != Some(mode) {
            lines.push(("gamemode", json!({"gamemode": mode_name(mode)})));
        }
    }

    // Servers repeat the text to keep it visible.
    fn actionbar(&mut self, text: String, lines: &mut Vec<Line>) {
        if self.actionbar.as_ref() != Some(&text) {
            lines.push(("actionbar", json!({"text": text})));
            self.actionbar = Some(text);
        }
    }

    fn hud(&mut self, packet: HudPacket, lines: &mut Vec<Line>) {
        match packet {
            HudPacket::ActionBar(text) => self.actionbar(text, lines),
            HudPacket::Title(text) => lines.push(("title", json!({"title": text}))),
            HudPacket::Subtitle(text) => lines.push(("title", json!({"subtitle": text}))),
            HudPacket::ClearTitles => lines.push(("title", json!({"cleared": true}))),
            HudPacket::BossAdded { uuid, title } | HudPacket::BossTitle { uuid, title } => {
                if self.bars.get(&uuid) != Some(&title) {
                    lines.push(("bossbar", json!({"id": uuid, "title": title})));
                    self.bars.insert(uuid, title);
                }
            }
            HudPacket::BossRemoved(uuid) => {
                self.bars.remove(&uuid);
                lines.push(("bossbar", json!({"id": uuid, "removed": true})));
            }
            _ => {}
        }
    }

    fn window(&mut self, packet: WindowPacket, lines: &mut Vec<Line>) {
        match packet {
            WindowPacket::Open {
                window,
                kind,
                title,
            } => {
                self.close();
                self.window = Some(window);
                self.windows.insert(
                    window,
                    Window {
                        kind: window_kind(kind),
                        title: Some(title),
                        ..Window::default()
                    },
                );
            }
            WindowPacket::Content {
                window: id,
                state,
                slots,
                ..
            } => {
                if id != 0 && self.window != Some(id) {
                    return;
                }
                let window = self.windows.entry(id).or_insert_with(|| Window {
                    kind: "inventory".into(),
                    ..Window::default()
                });
                window.state = state;
                if window.slots.as_ref() == Some(&slots) {
                    return;
                }
                let filled: Vec<_> = slots
                    .iter()
                    .enumerate()
                    .filter_map(|(slot, item)| Some(stack(slot, item.as_ref()?)))
                    .collect();
                lines.push((
                    "window",
                    json!({"id": id, "kind": window.kind, "title": window.title, "slots": filled}),
                ));
                window.slots = Some(slots);
            }
            WindowPacket::Slot {
                window: id,
                state,
                slot,
                stack: item,
            } => {
                let Some(window) = self.windows.get_mut(&id) else {
                    return;
                };
                window.state = state;
                let Ok(slot) = usize::try_from(slot) else {
                    return;
                };
                let held = window.slots.as_mut().and_then(|slots| slots.get_mut(slot));
                if held.is_some_and(|held| std::mem::replace(held, item.clone()) == item) {
                    return;
                }
                let mut data = item.map_or_else(
                    || json!({"slot": slot, "item": null}),
                    |item| stack(slot, &item),
                );
                data["window"] = json!(id);
                lines.push(("slot", data));
            }
            WindowPacket::Close(id) => {
                self.windows.remove(&id);
                if self.window == Some(id) {
                    self.window = None;
                }
                lines.push(("closed", json!({"window": id, "by": "server"})));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(view: &mut View, event: BotEvent) -> Vec<&'static str> {
        let (lines, _) = view.observe(event);
        lines.into_iter().map(|(kind, _)| kind).collect()
    }

    fn login(entity_id: i32) -> BotEvent {
        BotEvent::Player(PlayerPacket::Login {
            entity_id,
            dimension: "minecraft:overworld".into(),
            game_mode: 2,
        })
    }

    fn here() -> BotEvent {
        BotEvent::PositionSync {
            position: [0.5, 64.0, 0.5],
            yaw: 90.0,
            pitch: 0.0,
        }
    }

    #[test]
    fn a_position_means_joined_then_switched_then_moved() {
        let mut view = View::new(HashMap::new(), "decline");
        assert!(kinds(&mut view, login(1)).is_empty());
        let (lines, _) = view.observe(here());
        assert_eq!(lines[0].0, "joined");
        assert_eq!(lines[0].1["gamemode"], "adventure");
        assert_eq!(kinds(&mut view, here()), ["moved"]);
        assert!(kinds(&mut view, login(2)).is_empty());
        assert!(kinds(&mut view, here()).is_empty());
        let (lines, _) = view.observe(BotEvent::Reconfigured { entity_id: 2 });
        assert_eq!(lines[0].0, "switched");
        assert_eq!(lines[0].1["entity"], 2);
        assert_eq!(kinds(&mut view, here()), ["moved"]);
    }

    #[test]
    fn near_tracks_both_players_and_limits_each_profile_separately() {
        let mut view = View::default();
        kinds(&mut view, login(1));
        kinds(&mut view, here());
        let uuid = Uuid::from_u128(2);
        kinds(
            &mut view,
            BotEvent::PlayerNames(vec![(uuid, Some("Visitor".into()))]),
        );
        let spawn = |id, uuid| BotEvent::EntitySpawned {
            entity_id: id,
            uuid,
            position: [17.5, 64.0, 0.5],
        };
        assert_eq!(kinds(&mut view, spawn(2, uuid)), ["seen"]);
        let near = view.moved([1.5, 64.0, 0.5], true);
        assert_eq!(
            near,
            [(
                "near",
                json!({
                    "name": "Visitor", "position": [17.5, 64.0, 0.5], "distance": 16.0
                })
            )]
        );
        let moved = || BotEvent::EntityMoved {
            entity_id: 2,
            uuid,
            position: [1.5, 67.0, 4.5],
        };
        assert!(kinds(&mut view, moved()).is_empty());
        assert_eq!(
            kinds(&mut view, spawn(3, Uuid::from_u128(3))),
            ["seen", "near"]
        );
        let first = view.last_near[&uuid];
        let mut lines = vec![];
        view.nearby(first + Duration::from_secs(1), &mut lines);
        assert!(
            lines
                .iter()
                .any(|(_, data)| data["name"] == "Visitor" && data["distance"] == 5.0)
        );
        assert_eq!(
            kinds(&mut view, BotEvent::EntitiesRemoved(vec![2, 3])),
            ["gone", "gone"]
        );
        assert!(kinds(&mut view, moved()).is_empty());
        assert!(view.moved([3.5, 64.0, 0.5], true).is_empty());
    }

    #[test]
    fn a_seat_prints_when_the_bot_takes_and_leaves_it() {
        let mut view = View::new(HashMap::new(), "decline");
        kinds(&mut view, login(1));
        kinds(&mut view, here());
        let mut riders = |riders: &[i32]| {
            view.observe(BotEvent::Passengers {
                vehicle: 9,
                riders: riders.into(),
            })
            .0
        };
        assert!(riders(&[2]).is_empty(), "somebody else");
        assert_eq!(
            riders(&[1]),
            [("seat", json!({"entity": 9, "taken": true}))]
        );
        assert!(riders(&[1]).is_empty());
        assert_eq!(
            riders(&[]),
            [("seat", json!({"entity": 9, "taken": false}))]
        );
        riders(&[1]);
        // The seat is gone before its last rider was reported.
        let gone = view.observe(BotEvent::EntitiesRemoved(vec![9])).0;
        assert_eq!(gone, [("seat", json!({"entity": 9, "taken": false}))]);
    }

    #[test]
    fn a_changed_block_under_the_feet_prints_once() {
        let mut view = View::new(HashMap::new(), "decline");
        let change = |at, state| BotEvent::BlocksChanged {
            section: false,
            states: vec![(at, state)],
        };
        kinds(&mut view, login(1));
        // Unknown terrain prints nothing.
        assert_eq!(kinds(&mut view, here()), ["joined"]);
        let (lines, _) = view.observe(change([0, 63, 0], 1));
        assert_eq!(
            lines[0],
            ("ground", json!({"position": [0, 63, 0], "block": "stone"}))
        );
        assert!(kinds(&mut view, change([0, 63, 0], 1)).is_empty());
        assert!(kinds(&mut view, change([1, 63, 0], 0)).is_empty());
        assert_eq!(kinds(&mut view, here()), ["moved", "ground"]);
        let lines = view.moved([1.5, 64.0, 0.5], true);
        assert_eq!(lines[0].1["block"], Value::Null);
        // Another server knows other blocks.
        kinds(&mut view, login(2));
        kinds(&mut view, here());
        assert_eq!(
            kinds(&mut view, BotEvent::Reconfigured { entity_id: 2 }),
            ["switched"]
        );
    }

    #[test]
    fn a_mob_is_one_line_when_it_appears_and_one_when_it_goes() {
        let mut view = View::new(HashMap::new(), "decline");
        for id in [7, 8, 11] {
            let at = [f64::from(id), 64.0, 0.5];
            for change in [
                InteractionChange::Spawned(id, at),
                InteractionChange::Sized(id, 1.0, 2.0),
            ] {
                assert!(kinds(&mut view, BotEvent::Interaction(change)).is_empty());
            }
        }
        assert!(view.arriving());
        // Nothing else has to happen for the lines.
        let lines = view.settle();
        assert_eq!(
            lines,
            [
                (
                    "mob",
                    json!({"boxes": [7, 8], "position": [7.0, 64.0, 0.5]})
                ),
                ("mob", json!({"boxes": [11], "position": [11.0, 64.0, 0.5]})),
            ]
        );
        // A click aims at the middle, also after the mob moved.
        assert_eq!(view.middle(8), Some([8.0, 65.0, 0.5]));
        assert_eq!(view.middle(9), None);
        let moved = InteractionChange::Moved(7, [0.0; 3]);
        assert!(kinds(&mut view, BotEvent::Interaction(moved)).is_empty());
        assert_eq!(view.middle(7), Some([0.0, 1.0, 0.0]));
        let (lines, _) = view.observe(BotEvent::EntitiesRemoved(vec![6, 7, 8]));
        assert_eq!(lines, [("mob_gone", json!({"boxes": [7, 8]}))]);
        assert_eq!(view.middle(7), None);
        assert_eq!(
            kinds(&mut view, BotEvent::EntitiesRemoved(vec![11])),
            ["mob_gone"]
        );
    }

    #[test]
    fn sounds_print_their_start_and_their_end() {
        let mut view = View::new(HashMap::new(), "decline");
        let play = |place| {
            BotEvent::Heard(SoundPacket::Play {
                name: "harbor:waves".into(),
                channel: "ambient".into(),
                place,
                volume: 1.0,
                pitch: 1.0,
                seed: 7,
            })
        };
        let (lines, _) = view.observe(play(SoundPlace::Entity(4)));
        assert_eq!(lines[0].0, "sound");
        assert_eq!(lines[0].1["name"], "harbor:waves");
        assert_eq!(lines[0].1["entity"], 4);
        let (lines, _) = view.observe(play(SoundPlace::Position([1.0, 2.0, 3.0])));
        assert_eq!(lines[0].1["position"], json!([1.0, 2.0, 3.0]));
        let (lines, _) = view.observe(BotEvent::Heard(SoundPacket::Stop {
            name: Some("harbor:waves".into()),
            channel: None,
        }));
        assert_eq!(lines[0].1["stopped"], true);
        assert!(lines[0].1["channel"].is_null());
    }

    #[test]
    fn a_window_prints_its_filled_slots_and_keeps_the_state_for_clicks() {
        let mut view = View::new(HashMap::new(), "decline");
        let open = WindowPacket::Open {
            window: 3,
            kind: 2,
            title: "Shop".into(),
        };
        assert!(kinds(&mut view, BotEvent::Window(open)).is_empty());
        let item = WindowStack {
            item: "paper".into(),
            count: 1,
            name: Some("Info".into()),
            lines: Vec::new(),
        };
        let content = |state| {
            BotEvent::Window(WindowPacket::Content {
                window: 3,
                state,
                slots: vec![None, Some(item.clone())],
                carried: None,
            })
        };
        let (lines, _) = view.observe(content(7));
        assert_eq!(
            lines[0].1,
            json!({"id": 3, "kind": "generic_9x3", "title": "Shop", "slots": [
                {"slot": 1, "item": "paper", "count": 1, "name": "Info"}]})
        );
        assert!(kinds(&mut view, content(8)).is_empty());
        assert_eq!((view.window, view.state(3)), (Some(3), 8));
        let close = BotEvent::Window(WindowPacket::Close(3));
        assert_eq!(kinds(&mut view, close), ["closed"]);
        assert_eq!(view.window, None);
    }

    #[test]
    fn figures_print_their_text_and_dialogues_keep_their_buttons() {
        let mut view = View::new(HashMap::new(), "accept");
        let spawned = |entity, kind| {
            BotEvent::Figure(FigurePacket::Spawned {
                entity,
                kind,
                position: [1.0, 64.0, 2.0],
                yaw: 0.0,
            })
        };
        let data = |entity, data| BotEvent::Figure(FigurePacket::Data { entity, data });
        assert!(kinds(&mut view, spawned(5, "mannequin")).is_empty());
        assert!(kinds(&mut view, spawned(6, "text_display")).is_empty());
        let look = FigureData {
            skin: Some(Some("atoll:npc/ab".into())),
            ..FigureData::default()
        };
        assert!(kinds(&mut view, data(5, look)).is_empty());
        let name = FigureData {
            name: Some("Guide".into()),
            ..FigureData::default()
        };
        let (lines, _) = view.observe(data(5, name));
        assert_eq!(
            lines,
            [(
                "npc",
                json!({"entity": 5, "name": "Guide", "position": [1.0, 64.0, 2.0],
                    "skin": "atoll:npc/ab"})
            )]
        );
        let click = InteractionChange::Spawned(7, [1.0, 64.0, 2.0]);
        assert!(kinds(&mut view, BotEvent::Interaction(click)).is_empty());
        let text = FigureData {
            text: Some("One\nTwo".into()),
            ..FigureData::default()
        };
        let (lines, _) = view.observe(data(6, text));
        assert_eq!(lines[0].0, "hologram");
        assert_eq!(lines[0].1["lines"], json!(["One", "Two"]));
        assert_eq!(lines[0].1["entity"], 7);

        let screen = atoll_wire::figures::DialogScreen {
            title: "Guide".into(),
            text: "Hello".into(),
            buttons: vec![("Yes".into(), "a:0".into()), ("No".into(), "a:1".into())],
        };
        let (lines, _) = view.observe(BotEvent::Figure(FigurePacket::Dialog(screen)));
        assert_eq!(lines[0].1["answers"], json!(["Yes", "No"]));
        assert_eq!(view.button(1).as_deref(), Some("a:1"));
        assert_eq!(view.button(1), None);
        assert_eq!(
            kinds(&mut view, BotEvent::EntitiesRemoved(vec![5, 6])),
            ["npc", "hologram"]
        );
    }

    #[test]
    fn overlay_text_is_an_action_bar_and_repeats_are_dropped() {
        let mut view = View::new(HashMap::new(), "decline");
        for expected in [&["actionbar"][..], &[]] {
            view.observe(BotEvent::Player(PlayerPacket::Overlay("Hi".into())));
            let text = BotEvent::SystemMessage("Hi".into());
            assert_eq!(kinds(&mut view, text), expected);
        }
        let text = BotEvent::SystemMessage("Hi".into());
        assert_eq!(kinds(&mut view, text), ["system"]);
    }
}
