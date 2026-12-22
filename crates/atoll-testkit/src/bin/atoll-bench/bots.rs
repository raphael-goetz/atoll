//! Play-like bot behaviour. Every bot runs a 50 ms client tick: it moves with
//! position and rotation packets, ends the tick, and acts on its role.

use std::{
    collections::HashMap,
    net::SocketAddr,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed},
    },
    time::Duration,
};

use atoll_testkit::{Bot, BotError, BotEvent, BotOptions};
use tokio::{
    sync::{broadcast::error::TryRecvError, watch},
    time::{Instant, MissedTickBehavior, interval, sleep, timeout},
};

/// What a bot mostly does. Every role also turns, chats and switches servers
/// at the configured rates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Role {
    Walk,
    Sprint,
    Jump,
    Fight,
    /// Fly long straight lines as a spectator does.
    Fly,
    /// Place a block and break it again, twice a second. Needs creative mode.
    Build,
    Idle,
}

impl Role {
    pub(crate) const ALL: [Role; 7] = [
        Role::Walk,
        Role::Sprint,
        Role::Jump,
        Role::Fight,
        Role::Fly,
        Role::Build,
        Role::Idle,
    ];

    pub(crate) fn name(self) -> &'static str {
        match self {
            Role::Walk => "walk",
            Role::Sprint => "sprint",
            Role::Jump => "jump",
            Role::Fight => "fight",
            Role::Fly => "fly",
            Role::Build => "build",
            Role::Idle => "idle",
        }
    }
}

/// Shared settings for one load run.
#[derive(Clone, Debug)]
pub(crate) struct Load {
    pub(crate) chat_every: f64,
    pub(crate) switch_every: f64,
    /// Proxy replica names a bot may switch between. Empty without a proxy.
    pub(crate) servers: Vec<String>,
    /// Fighters move to this replica first when a proxy is in front.
    pub(crate) arena_server: Option<String>,
    pub(crate) arena_size: usize,
    pub(crate) arena_spacing: f64,
    pub(crate) arenas: usize,
    pub(crate) lenient: bool,
}

/// Counters shared by all bots of one run.
#[derive(Default)]
pub(crate) struct Tally {
    pub(crate) connected: AtomicUsize,
    pub(crate) failed: AtomicUsize,
    pub(crate) disconnected: AtomicUsize,
    pub(crate) moves: AtomicU64,
    pub(crate) attacks: AtomicU64,
    pub(crate) edits: AtomicU64,
    /// Edits the server answered. Every place and every break has its own sequence.
    pub(crate) edit_acks: AtomicU64,
    pub(crate) chats: AtomicU64,
    pub(crate) switches: AtomicU64,
    pub(crate) switch_failures: AtomicU64,
    pub(crate) corrections: AtomicU64,
    /// Fighters by (server, arena): bot index and world-local entity ID.
    targets: Mutex<Arenas>,
}

type Arenas = HashMap<(String, usize), Vec<(usize, i32)>>;

impl Tally {
    fn register(&self, key: (String, usize), index: usize, entity: i32) {
        let mut targets = self.targets.lock().unwrap_or_else(PoisonError::into_inner);
        for list in targets.values_mut() {
            list.retain(|(i, _)| *i != index);
        }
        targets.entry(key).or_default().push((index, entity));
    }

    fn pick(&self, key: &(String, usize), index: usize, roll: u64) -> Option<i32> {
        let targets = self.targets.lock().unwrap_or_else(PoisonError::into_inner);
        let others: Vec<i32> = targets
            .get(key)?
            .iter()
            .filter(|(i, _)| *i != index)
            .map(|(_, e)| *e)
            .collect();
        (!others.is_empty()).then(|| others[(roll % others.len() as u64) as usize])
    }
}

/// Small deterministic generator so that runs with the same seed act alike.
pub(crate) struct Rng(u64);

impl Rng {
    pub(crate) fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    pub(crate) fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }

    fn chance(&mut self, per_second: f64) -> bool {
        per_second > 0.0 && self.unit() < 1.0 / (per_second * 20.0)
    }
}

const WALK: f64 = 0.2158;
const SPRINT: f64 = 0.2806;
/// Spectator flight without sprinting covers about half a block per tick.
const FLY: f64 = 0.5;
/// Flying bots stay in a square of this half width around the origin and at
/// this height above their spawn, so the terrain in view settles.
const FLY_RANGE: f64 = 64.0;
const FLY_HEIGHT: f64 = 8.0;
const FORWARD: i8 = 1;
const JUMP_FLAG: i8 = 16;
const SPRINT_FLAG: i8 = 64;

/// Connect one bot, retrying a refused login a few times while the server warms up.
pub(crate) async fn connect(
    addr: SocketAddr,
    name: String,
    lenient: bool,
) -> Result<Bot, BotError> {
    let options = BotOptions {
        connect_timeout: Duration::from_secs(30),
        lenient,
        ..BotOptions::named(name)
    };
    let mut attempt = 0;
    loop {
        match Bot::connect(addr, options.clone()).await {
            Ok(bot) => return Ok(bot),
            Err(error) if attempt >= 3 => return Err(error),
            Err(_) => {
                attempt += 1;
                sleep(Duration::from_millis(500 * attempt)).await;
            }
        }
    }
}

struct Motion {
    ground: f64,
    position: [f64; 3],
    yaw: f32,
    pitch: f32,
    waypoint: Option<[f64; 2]>,
    rest: u32,
    vertical: f64,
    airborne: bool,
    idle_ticks: u32,
    sprinting: bool,
    /// Edit sequence sent last. Odd ones place, even ones break.
    sequence: i32,
}

/// Drive one connected bot until `stop` turns true or the connection ends.
pub(crate) async fn play(
    index: usize,
    mut bot: Bot,
    role: Role,
    load: Arc<Load>,
    tally: Arc<Tally>,
    mut stop: watch::Receiver<bool>,
) {
    let mut rng = Rng::new(index as u64 + 1);
    let arena = (index / load.arena_size.max(1)) % load.arenas.max(1);
    let side = (load.arenas as f64).sqrt().ceil().max(1.0) as usize;
    let mut server = load
        .servers
        .first()
        .cloned()
        .unwrap_or_else(|| "main".into());
    let spawn = bot.position();
    // Arena grids share the world origin, because servers spread spawn points.
    let center = |_: [f64; 3]| {
        let offset = |cell: usize| (cell as f64 - (side as f64 - 1.0) / 2.0) * load.arena_spacing;
        [offset(arena % side), offset(arena / side)]
    };
    let mut middle = center(spawn);
    let mut motion = Motion {
        ground: spawn[1],
        position: spawn,
        yaw: 0.0,
        pitch: 0.0,
        waypoint: None,
        rest: 0,
        vertical: 0.0,
        airborne: false,
        idle_ticks: 0,
        sprinting: false,
        sequence: 0,
    };
    tally.connected.fetch_add(1, Relaxed);
    if role == Role::Fight {
        if let Some(target) = &load.arena_server
            && *target != server
        {
            if switch(&mut bot, target, &tally).await {
                server.clone_from(target);
            }
            let here = bot.position();
            motion.position = here;
            motion.ground = here[1];
            middle = center(here);
        }
        tally.register((server.clone(), arena), index, bot.entity_id());
    }
    // An empty hand would turn every edit into a no-op.
    if role == Role::Build
        && (bot.creative_block(36, 64).await.is_err() || bot.select_hotbar(0).await.is_err())
    {
        tally.disconnected.fetch_add(1, Relaxed);
        tally.connected.fetch_sub(1, Relaxed);
        return;
    }
    let mut ticker = interval(Duration::from_millis(50));
    ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut tick: u64 = 0;
    let mut messages = 0u64;
    loop {
        tokio::select! {
            _ = ticker.tick() => {}
            _ = stop.changed() => break,
        }
        if *stop.borrow() {
            break;
        }
        tick += 1;
        // Consume observations so the event buffer never holds the bot back.
        loop {
            match bot.events().try_recv() {
                Ok(BotEvent::Disconnect { .. }) | Err(TryRecvError::Closed) => {
                    tally.disconnected.fetch_add(1, Relaxed);
                    tally.connected.fetch_sub(1, Relaxed);
                    return;
                }
                Ok(BotEvent::PositionSync { position, .. }) => {
                    motion.position = position;
                    motion.ground = position[1];
                    motion.airborne = false;
                    tally.corrections.fetch_add(1, Relaxed);
                }
                Ok(BotEvent::BlockAck(_)) => {
                    tally.edit_acks.fetch_add(1, Relaxed);
                }
                Ok(_) | Err(TryRecvError::Lagged(_)) => {}
                Err(TryRecvError::Empty) => break,
            }
        }
        if let Err(error) = act(
            &mut bot,
            role,
            &mut motion,
            middle,
            &mut rng,
            index,
            &server,
            arena,
            &tally,
        )
        .await
        {
            if matches!(error, BotError::MovementInterrupted) {
                motion.position = bot.position();
                continue;
            }
            tally.disconnected.fetch_add(1, Relaxed);
            tally.connected.fetch_sub(1, Relaxed);
            return;
        }
        if rng.chance(load.chat_every) {
            messages += 1;
            if bot
                .chat(&format!("bench {index} says hello {messages}"))
                .await
                .is_ok()
            {
                tally.chats.fetch_add(1, Relaxed);
            }
        }
        if load.servers.len() > 1 && tick > 100 && rng.chance(load.switch_every) {
            let choices: Vec<&String> = load.servers.iter().filter(|s| **s != server).collect();
            let target = choices[(rng.next() % choices.len() as u64) as usize].clone();
            if motion.sprinting {
                motion.sprinting = false;
                let _ = bot.sprint(false).await;
            }
            if switch(&mut bot, &target, &tally).await {
                server = target;
                let here = bot.position();
                motion.position = here;
                motion.ground = here[1];
                motion.airborne = false;
                motion.waypoint = None;
                middle = center(here);
                if role == Role::Fight {
                    tally.register((server.clone(), arena), index, bot.entity_id());
                }
            }
        }
    }
    tally.connected.fetch_sub(1, Relaxed);
    let _ = timeout(Duration::from_secs(2), bot.disconnect()).await;
}

async fn switch(bot: &mut Bot, target: &str, tally: &Tally) -> bool {
    if bot.command(&format!("/server {target}")).await.is_err() {
        return false;
    }
    let done = bot
        .wait_for(
            |event| matches!(event, BotEvent::Reconfigured { .. }),
            Duration::from_secs(15),
        )
        .await;
    if done.is_ok() {
        tally.switches.fetch_add(1, Relaxed);
        true
    } else {
        tally.switch_failures.fetch_add(1, Relaxed);
        false
    }
}

#[allow(clippy::too_many_arguments)]
async fn act(
    bot: &mut Bot,
    role: Role,
    motion: &mut Motion,
    middle: [f64; 2],
    rng: &mut Rng,
    index: usize,
    server: &str,
    arena: usize,
    tally: &Tally,
) -> Result<(), BotError> {
    let half = 4.0;
    let mut moved = false;
    match role {
        Role::Idle => {
            if rng.chance(3.0) {
                motion.yaw = (rng.unit() * 360.0 - 180.0) as f32;
                motion.pitch = (rng.unit() * 40.0 - 20.0) as f32;
                bot.look(motion.yaw, motion.pitch).await?;
            }
        }
        Role::Fight => {
            let target = tally.pick(&(server.to_owned(), arena), index, rng.next() / 64);
            // Circle the arena middle closely so that opponents stay in reach.
            let angle = (motion_angle(motion, middle) + 0.15) % std::f64::consts::TAU;
            let goal = [middle[0] + 1.5 * angle.cos(), middle[1] + 1.5 * angle.sin()];
            moved = walk_toward(motion, goal, WALK);
            if let Some(entity) = target
                && rng.next().is_multiple_of(12)
            {
                bot.attack(entity).await?;
                tally.attacks.fetch_add(1, Relaxed);
            }
        }
        Role::Fly => {
            let goal = *motion.waypoint.get_or_insert_with(|| {
                [
                    (rng.unit() * 2.0 - 1.0) * FLY_RANGE,
                    (rng.unit() * 2.0 - 1.0) * FLY_RANGE,
                ]
            });
            let climb = motion.ground + FLY_HEIGHT - motion.position[1];
            motion.position[1] += climb.clamp(-FLY, FLY);
            moved = walk_toward(motion, goal, FLY);
            if !moved {
                motion.waypoint = None;
            }
        }
        Role::Build => {
            // Each builder has a column beside the arena, where nobody walks.
            let lane = (index % 8) as f64 - 3.5;
            moved = walk_toward(motion, [middle[0] + 5.5, middle[1] + lane], WALK);
            if !moved && rng.next().is_multiple_of(10) {
                let below = [
                    (middle[0] + 7.5).floor() as i32,
                    motion.ground.floor() as i32 - 1,
                    (middle[1] + lane).floor() as i32,
                ];
                motion.sequence += 1;
                if motion.sequence % 2 == 1 {
                    bot.use_item_on(below, motion.sequence).await?;
                } else {
                    let placed = [below[0], below[1] + 1, below[2]];
                    bot.break_block(placed, motion.sequence).await?;
                }
                tally.edits.fetch_add(1, Relaxed);
            }
        }
        Role::Walk | Role::Sprint | Role::Jump => {
            if motion.rest > 0 {
                motion.rest -= 1;
            } else {
                let goal = *motion.waypoint.get_or_insert_with(|| {
                    [
                        middle[0] + (rng.unit() * 2.0 - 1.0) * half,
                        middle[1] + (rng.unit() * 2.0 - 1.0) * half,
                    ]
                });
                let speed = if role == Role::Sprint { SPRINT } else { WALK };
                if role == Role::Sprint && !motion.sprinting {
                    motion.sprinting = true;
                    bot.sprint(true).await?;
                    bot.input(FORWARD | SPRINT_FLAG).await?;
                }
                moved = walk_toward(motion, goal, speed);
                if !moved {
                    motion.waypoint = None;
                    motion.rest = (rng.next() % 30) as u32;
                    if motion.sprinting {
                        motion.sprinting = false;
                        bot.sprint(false).await?;
                        bot.input(0).await?;
                    }
                }
            }
            if role == Role::Jump && !motion.airborne && rng.chance(1.5) {
                motion.airborne = true;
                motion.vertical = 0.42;
                bot.input(FORWARD | JUMP_FLAG).await?;
            }
        }
    }
    if motion.airborne {
        motion.position[1] += motion.vertical;
        motion.vertical = (motion.vertical - 0.08) * 0.98;
        if motion.position[1] <= motion.ground {
            motion.position[1] = motion.ground;
            motion.airborne = false;
            bot.input(0).await?;
        }
        moved = true;
    }
    if moved {
        motion.idle_ticks = 0;
        let grounded = !motion.airborne && role != Role::Fly;
        bot.step(motion.position, motion.yaw, motion.pitch, grounded)
            .await?;
        tally.moves.fetch_add(1, Relaxed);
    } else {
        motion.idle_ticks += 1;
        // Clients repeat their position at least once a second.
        if motion.idle_ticks >= 20 {
            motion.idle_ticks = 0;
            bot.step(motion.position, motion.yaw, motion.pitch, role != Role::Fly)
                .await?;
        }
    }
    bot.tick_end().await
}

fn motion_angle(motion: &Motion, middle: [f64; 2]) -> f64 {
    (motion.position[2] - middle[1]).atan2(motion.position[0] - middle[0])
}

/// Move one tick toward `goal` and face it. Returns false once there.
fn walk_toward(motion: &mut Motion, goal: [f64; 2], speed: f64) -> bool {
    let dx = goal[0] - motion.position[0];
    let dz = goal[1] - motion.position[2];
    let distance = dx.hypot(dz);
    if distance < 0.05 {
        return false;
    }
    let step = distance.min(speed);
    motion.position[0] += dx / distance * step;
    motion.position[2] += dz / distance * step;
    motion.yaw = (-dx.atan2(dz).to_degrees()) as f32;
    motion.pitch = 0.0;
    true
}

/// Wait up to `limit` for a predicate over the shared tally, polling.
pub(crate) async fn settle(limit: Duration, mut done: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    while start.elapsed() < limit {
        if done() {
            return true;
        }
        sleep(Duration::from_millis(100)).await;
    }
    done()
}
