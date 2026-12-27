//! The objective denotes the candle itself, the recessed bulb, or the first
//! lower door leaf. Resolve state IDs against the running game version.

use atoll_game_sdk::{BlockPos, Vec3};

use super::{Frame, Presence, assets, distance2, nearest};

pub(super) const CANDLES: [&str; 4] = [
    "minecraft:candle[candles=1,lit=true,waterlogged=false]",
    "minecraft:candle[candles=2,lit=true,waterlogged=false]",
    "minecraft:orange_candle[candles=3,lit=true,waterlogged=false]",
    "minecraft:red_candle[candles=4,lit=true,waterlogged=false]",
];
pub(super) const LAMP: &str = "minecraft:redstone_lamp[lit=true]";

fn block(at: Vec3) -> BlockPos {
    BlockPos {
        x: at.x.floor() as i32,
        y: at.y.floor() as i32,
        z: at.z.floor() as i32,
    }
}

fn set(frame: &mut Frame<'_>, pos: BlockPos, state: u32) -> bool {
    #[cfg(target_arch = "wasm32")]
    {
        frame.emit(|_| atoll_game_sdk::blocks::set_block(pos, state))
    }
    // The raw blocks import has no native binding. Keep just this frame's
    // writes so the same motion and effect limits can be tested on the mock.
    #[cfg(not(target_arch = "wasm32"))]
    {
        if !frame.emit(|_| Ok(())) {
            return false;
        }
        frame.writes.push((pos, state));
        true
    }
}

#[derive(Clone, Copy)]
struct Switch {
    on: u32,
    off: u32,
}

impl Switch {
    fn resolve(frame: &mut Frame<'_>, name: &str) -> Option<Self> {
        let on = frame.view(1, |ctx| ctx.block_state(name))?;
        let off = frame.view(1, |ctx| ctx.block_state(&name.replace("=true", "=false")))?;
        Some(Self { on, off })
    }
}

struct Candle {
    at: Vec3,
    states: Option<Switch>,
    dark: bool,
    near: bool,
    entered: u64,
    relight: u64,
    flicker: u64,
}

impl Candle {
    fn update(&mut self, frame: &mut Frame<'_>, palette: &[Switch]) {
        let now = frame.ctx.tick();
        // One gutter before going out, then a short pause after the ghost
        // leaves. A knock briefly inverts either state, even in a dark room.
        let gutter = (4..8).contains(&now.saturating_sub(self.entered));
        let dark = (now < self.relight && !gutter) ^ (now < self.flicker);
        if dark == self.dark || frame.left == 0 {
            return;
        }
        let pos = block(self.at);
        if self.states.is_none() {
            let Some(state) = frame.view(1, |ctx| ctx.block(pos)) else {
                return;
            };
            self.states = palette.iter().find(|pair| pair.on == state).copied();
        }
        if let Some(pair) = self.states
            && set(frame, pos, if dark { pair.off } else { pair.on })
        {
            self.dark = dark;
        }
    }
}

#[derive(Clone, Copy)]
struct Leaves {
    east: bool,
    states: [Switch; 4],
}

impl Leaves {
    fn resolve(frame: &mut Frame<'_>, east: bool) -> Option<Self> {
        let facing = if east { "east" } else { "south" };
        let mut half = |first: bool, height| {
            let hinge = if first == east { "left" } else { "right" };
            let name = format!(
                "minecraft:dark_oak_door[facing={facing},half={height},hinge={hinge},open=true,powered=false]"
            );
            Switch::resolve(frame, &name)
        };
        let states = [
            half(true, "lower")?,
            half(true, "upper")?,
            half(false, "lower")?,
            half(false, "upper")?,
        ];
        Some(Self { east, states })
    }

    fn swing(self, frame: &mut Frame<'_>, at: Vec3, open: bool) -> bool {
        if frame.left < 4 {
            return false;
        }
        let base = block(at);
        self.states.iter().enumerate().all(|(i, pair)| {
            let mut pos = base;
            if i >= 2 {
                if self.east {
                    pos.z += 1;
                } else {
                    pos.x += 1;
                }
            }
            pos.y += (i % 2) as i32;
            set(frame, pos, if open { pair.on } else { pair.off })
        })
    }
}

struct Door {
    at: Vec3,
    occupied: bool,
    rushed: bool,
    reopen: Option<(u64, Leaves)>,
}

impl Door {
    fn restore(&mut self, frame: &mut Frame<'_>, force: bool) {
        if let Some((due, leaves)) = self.reopen
            && (force || frame.ctx.tick() >= due)
            && leaves.swing(frame, self.at, true)
        {
            self.reopen = None;
        }
    }

    fn tick(&mut self, frame: &mut Frame<'_>, players: &[Presence], styles: &[Leaves]) {
        self.restore(frame, false);
        let mut occupied = false;
        for player in players {
            if distance2(player.at, self.at) <= 2.5_f64.powi(2) {
                occupied = true;
                self.rushed |= player.ghost && player.frenzy;
            }
        }
        if occupied && !self.occupied {
            frame.sound(None, assets::CREAK, Some(self.at), 0.53, 0.55);
        }
        self.occupied = occupied;
        // Never swing a door onto someone. A partial write schedules an
        // immediate repair, including if escape begins during the slam.
        if !occupied && self.rushed && self.reopen.is_none() && frame.left >= 5 && frame.queries > 0
        {
            self.rushed = false;
            if let Some(state) = frame.view(1, |ctx| ctx.block(block(self.at)))
                && let Some(leaves) = styles.iter().find(|d| d.states[0].on == state)
            {
                let shut = leaves.swing(frame, self.at, false);
                self.reopen = Some((frame.ctx.tick() + if shut { 24 } else { 0 }, *leaves));
            }
            frame.sound(None, assets::SLAM, Some(self.at), 1.0, 0.7);
        }
    }
}

pub(super) struct Fixtures {
    candles: Vec<Candle>,
    doors: Vec<Door>,
    lamps: Vec<Vec3>,
    originals: Vec<(BlockPos, u32)>,
    palette: Vec<Switch>,
    styles: Vec<Leaves>,
    warmup: usize,
    lamp: Option<u32>,
    range: f64,
    delay: u64,
}

impl Fixtures {
    pub(super) fn new(
        candles: &[Vec3],
        lamps: &[Vec3],
        doors: &[Vec3],
        range: f64,
        delay: u64,
    ) -> Self {
        let hall = Vec3 {
            x: 0.5,
            y: 64.0,
            z: 7.5,
        };
        let mut lamps = lamps.to_vec();
        // Pop from the near end so the light spreads out from the chandelier.
        lamps.sort_by(|a, b| distance2(*b, hall).total_cmp(&distance2(*a, hall)));
        Self {
            candles: candles
                .iter()
                .map(|&at| Candle {
                    at,
                    states: None,
                    near: false,
                    dark: false,
                    entered: 0,
                    relight: 0,
                    flicker: 0,
                })
                .collect(),
            doors: doors
                .iter()
                .map(|&at| Door {
                    at,
                    occupied: false,
                    rushed: false,
                    reopen: None,
                })
                .collect(),
            originals: Vec::with_capacity(lamps.len()),
            lamps,
            palette: Vec::with_capacity(CANDLES.len()),
            styles: Vec::with_capacity(2),
            warmup: 0,
            lamp: None,
            range,
            delay,
        }
    }

    // One variant per hiding tick, at most eight lookups. A missing variant
    // leaves unfamiliar fixtures alone, including on an edited map.
    fn prepare(&mut self, frame: &mut Frame<'_>) {
        if let Some(name) = CANDLES.get(self.warmup) {
            self.palette.extend(Switch::resolve(frame, name));
        } else if self.warmup < CANDLES.len() + 2 && frame.queries >= 8 {
            self.styles
                .extend(Leaves::resolve(frame, self.warmup == CANDLES.len()));
        } else {
            return;
        }
        self.warmup += 1;
    }

    pub(super) fn tick(&mut self, frame: &mut Frame<'_>, players: &[Presence]) {
        self.prepare(frame);
        for door in &mut self.doors {
            door.tick(frame, players, &self.styles);
        }

        let now = frame.ctx.tick();
        for candle in &mut self.candles {
            let near = nearest(candle.at, players, true) <= self.range;
            if near {
                if !candle.near {
                    candle.entered = now;
                }
                candle.relight = now + self.delay;
            }
            candle.near = near;
            candle.update(frame, &self.palette);
        }
    }

    pub(super) fn knock(&mut self, at: Vec3, now: u64) {
        if let Some(candle) = self
            .candles
            .iter_mut()
            .min_by(|a, b| distance2(at, a.at).total_cmp(&distance2(at, b.at)))
        {
            candle.flicker = now + 7;
        }
    }

    pub(super) fn lights_on(&mut self) {
        for candle in &mut self.candles {
            candle.relight = 0;
            candle.flicker = 0;
        }
    }

    fn restore_doors_and_candles(&mut self, frame: &mut Frame<'_>) {
        for door in &mut self.doors {
            door.restore(frame, true);
        }
        for candle in &mut self.candles {
            candle.update(frame, &self.palette);
        }
    }

    pub(super) fn reset(&mut self, frame: &mut Frame<'_>) {
        self.lights_on();
        self.restore_doors_and_candles(frame);
        while let Some(&(pos, state)) = self.originals.last() {
            if !set(frame, pos, state) {
                break;
            }
            self.originals.pop();
        }
    }

    pub(super) fn light(&mut self, frame: &mut Frame<'_>) {
        self.restore_doors_and_candles(frame);
        if !self.lamps.is_empty() && self.lamp.is_none() {
            self.lamp = frame.view(1, |ctx| ctx.block_state(LAMP));
        }
        if let Some(state) = self.lamp {
            for _ in 0..2 {
                let Some(&at) = self.lamps.last() else {
                    break;
                };
                let pos = block(at);
                let Some(original) = frame.view(1, |ctx| ctx.block(pos)) else {
                    break;
                };
                if original != state {
                    if !set(frame, pos, state) {
                        break;
                    }
                    self.originals.push((pos, original));
                }
                self.lamps.pop();
            }
        }
    }
}
