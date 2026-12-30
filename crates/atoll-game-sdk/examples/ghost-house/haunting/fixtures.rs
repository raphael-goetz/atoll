//! The map supplies the lamp states and locations. Only change a fixture
//! once its original state is known, and keep it until restoration succeeds.

use atoll_game_sdk::{BlockPos, Ctx, Vec3};
use std::collections::VecDeque;

use super::{Frame, Manor, Presence, SECOND, assets, distance2, nearest};

const CANDLE_PREFIXES: [&str; 17] = [
    "",
    "orange_",
    "red_",
    "white_",
    "magenta_",
    "light_blue_",
    "yellow_",
    "lime_",
    "pink_",
    "gray_",
    "light_gray_",
    "cyan_",
    "purple_",
    "blue_",
    "brown_",
    "green_",
    "black_",
];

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
    dark: Option<Switch>,
    relight: u64,
}

impl Candle {
    fn restore(&mut self, frame: &mut Frame<'_>) {
        if let Some(pair) = self.dark
            && set(frame, block(self.at), pair.on)
        {
            self.dark = None;
        }
    }

    fn tick(&mut self, frame: &mut Frame<'_>, players: &[Presence], palette: &[Switch]) {
        if nearest(self.at, players) <= 7.0 {
            self.relight = frame.ctx.tick() + 4 * SECOND;
            let pos = block(self.at);
            if self.dark.is_none()
                && frame.left > 0
                && let Some(state) = frame.view(1, |ctx| ctx.block(pos))
                && let Some(pair) = palette.iter().find(|pair| pair.on == state)
                && set(frame, pos, pair.off)
            {
                self.dark = Some(*pair);
            }
        } else if frame.ctx.tick() >= self.relight {
            self.restore(frame);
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

    fn positions(self, at: Vec3) -> [BlockPos; 4] {
        let base = block(at);
        std::array::from_fn(|i| BlockPos {
            x: base.x + i32::from(i >= 2 && !self.east),
            z: base.z + i32::from(i >= 2 && self.east),
            y: base.y + (i % 2) as i32,
        })
    }

    // A custom map may have a single door, or a wall against the leaf.
    // Only move a matching double door after checking all four blocks.
    fn matches(self, frame: &mut Frame<'_>, at: Vec3) -> bool {
        self.positions(at)
            .into_iter()
            .zip(self.states)
            .all(|(pos, pair)| frame.view(1, |ctx| ctx.block(pos)) == Some(pair.on))
    }

    fn swing(self, frame: &mut Frame<'_>, at: Vec3, open: bool) -> bool {
        frame.left >= 4
            && self
                .positions(at)
                .into_iter()
                .zip(self.states)
                .all(|(pos, pair)| set(frame, pos, if open { pair.on } else { pair.off }))
    }
}

struct Door {
    at: Vec3,
    occupied: bool,
    passed: bool,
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
                self.passed |= player.ghost;
                self.rushed |= player.ghost && player.rush;
            }
        }
        if occupied && !self.occupied {
            frame.sound(None, assets::CREAK, Some(self.at), 0.53, 0.55);
        }
        self.occupied = occupied;
        // Never swing a door onto someone. A partial write schedules an
        // immediate repair, even if the lights come on mid-slam.
        if !occupied
            && self.passed
            && self.reopen.is_none()
            && frame.left >= 5
            && frame.queries >= 5
        {
            self.passed = false;
            if self.rushed
                && let Some(leaves) = styles.iter().find(|door| door.matches(frame, self.at))
            {
                let shut = leaves.swing(frame, self.at, false);
                self.reopen = Some((frame.ctx.tick() + if shut { 24 } else { 0 }, *leaves));
            }
            self.rushed = false;
            frame.sound(None, assets::SLAM, Some(self.at), 1.0, 0.7);
        }
    }
}

struct Lamp {
    at: Vec3,
    name: String,
    states: Option<Switch>,
    lit: bool,
    dark_until: u64,
    read_after: u64,
}

impl Lamp {
    fn change(&mut self, frame: &mut Frame<'_>, on: bool) {
        if self.lit == on || frame.left == 0 {
            return;
        }
        let pos = block(self.at);
        if self.states.is_none() {
            // A temporarily unloaded chunk must not keep later lamps dark.
            if frame.queries < 2 || frame.ctx.tick() < self.read_after {
                return;
            }
            self.read_after = frame.ctx.tick() + SECOND;
            let Some(on) = frame.view(1, |ctx| ctx.block_state(&self.name)) else {
                return;
            };
            let Some(off) = frame.view(1, |ctx| ctx.block(pos)) else {
                return;
            };
            self.states = Some(Switch { on, off });
        }
        if let Some(pair) = self.states
            && (pair.on == pair.off || set(frame, pos, if on { pair.on } else { pair.off }))
        {
            self.lit = on;
        }
    }

    // The lamp itself is solid. Stop the ray just outside the facing surface.
    fn surface(&self, eye: Vec3) -> Vec3 {
        let (x, y, z) = (eye.x - self.at.x, eye.y - self.at.y, eye.z - self.at.z);
        let t = 0.501 / x.abs().max(y.abs()).max(z.abs()).max(0.501);
        Vec3 {
            x: self.at.x + x * t,
            y: self.at.y + y * t,
            z: self.at.z + z * t,
        }
    }
}

pub(super) struct Fixtures {
    candles: Vec<Candle>,
    doors: Vec<Door>,
    lamps: Vec<Lamp>,
    palette: Vec<Switch>,
    styles: Vec<Leaves>,
    warmup: usize,
    wave: u64,
    shrieks: VecDeque<(usize, Vec3, u64)>,
}

impl Fixtures {
    pub(super) fn new(manor: &Manor) -> Self {
        // The haunted start in the hall, including on an imported map.
        let n = manor.haunted.len().max(1) as f64;
        let hall = Vec3 {
            x: manor.haunted.iter().map(|p| p.x).sum::<f64>() / n,
            y: manor.haunted.iter().map(|p| p.y).sum::<f64>() / n,
            z: manor.haunted.iter().map(|p| p.z).sum::<f64>() / n,
        };
        let mut lamps: Vec<_> = manor
            .lamps
            .iter()
            .zip(&manor.lamp_states)
            .map(|(&at, name)| Lamp {
                at,
                name: name.clone(),
                states: None,
                lit: false,
                dark_until: 0,
                read_after: 0,
            })
            .collect();
        lamps.sort_by(|a, b| distance2(a.at, hall).total_cmp(&distance2(b.at, hall)));
        Self {
            candles: manor
                .candles
                .iter()
                .map(|&at| Candle {
                    at,
                    dark: None,
                    relight: 0,
                })
                .collect(),
            doors: manor
                .doors
                .iter()
                .map(|&at| Door {
                    at,
                    occupied: false,
                    passed: false,
                    rushed: false,
                    reopen: None,
                })
                .collect(),
            lamps,
            palette: Vec::new(),
            styles: Vec::new(),
            warmup: if manor.doors.is_empty() { 2 } else { 0 },
            wave: 0,
            shrieks: VecDeque::new(),
        }
    }

    pub(super) fn tick(&mut self, frame: &mut Frame<'_>, players: &[Presence]) {
        // Resolve one fixture style per tick, including dyed candles on other maps.
        let variant = self.warmup.saturating_sub(2);
        if self.warmup < 2 {
            if frame.queries >= 8 {
                self.styles.extend(Leaves::resolve(frame, self.warmup == 0));
                self.warmup += 1;
            }
        } else if !self.candles.is_empty()
            && let Some(colour) = CANDLE_PREFIXES.get(variant / 4)
            && frame.queries >= 2
        {
            let count = variant % 4 + 1;
            let name =
                format!("minecraft:{colour}candle[candles={count},lit=true,waterlogged=false]");
            self.palette.extend(Switch::resolve(frame, &name));
            self.warmup += 1;
        }
        self.shadows(frame);
        for door in &mut self.doors {
            door.tick(frame, players, &self.styles);
        }
        for candle in &mut self.candles {
            candle.tick(frame, players, &self.palette);
        }
    }

    pub(super) fn shriek(&mut self, ctx: &Ctx, at: Vec3) {
        let eye = Vec3 {
            y: at.y + 1.62,
            ..at
        };
        for (i, lamp) in self.lamps.iter().enumerate() {
            if distance2(eye, lamp.at) <= 64.0 {
                self.shrieks.push_back((i, eye, ctx.tick() + 5 * SECOND));
            }
        }
        let mut frame = Frame::new(ctx, 0);
        frame.queries = 28;
        self.shadows(&mut frame);
    }

    fn shadows(&mut self, frame: &mut Frame<'_>) {
        while frame.queries >= 2
            && let Some((i, eye, until)) = self.shrieks.pop_front()
        {
            let lamp = &mut self.lamps[i];
            if until > frame.ctx.tick()
                && frame.view(2, |ctx| ctx.line_clear(eye, lamp.surface(eye))) == Some(true)
            {
                lamp.dark_until = until;
            }
        }
    }

    pub(super) fn lights_on(&mut self, now: u64) {
        self.wave = now;
    }

    fn restore(&mut self, frame: &mut Frame<'_>) {
        for door in &mut self.doors {
            door.restore(frame, true);
        }
        for candle in &mut self.candles {
            candle.restore(frame);
        }
    }

    pub(super) fn reset(&mut self, frame: &mut Frame<'_>) -> bool {
        self.restore(frame);
        for lamp in &mut self.lamps {
            lamp.change(frame, false);
        }
        self.doors.iter().all(|d| d.reopen.is_none())
            && self.candles.iter().all(|c| c.dark.is_none())
            && self.lamps.iter().all(|l| !l.lit)
    }

    pub(super) fn light(&mut self, frame: &mut Frame<'_>) {
        let now = frame.ctx.tick();
        // The first lamp comes on at tick one, the last at tick sixty.
        let span = (3 * SECOND - 1) as usize;
        let elapsed = (now.saturating_sub(self.wave + 1) as usize).min(span);
        let due = 1 + self.lamps.len().saturating_sub(1) * elapsed / span;
        for lamp in self.lamps.iter_mut().take(due) {
            lamp.change(frame, now >= lamp.dark_until);
        }
        self.shadows(frame);
        self.restore(frame);
    }
}
