//! Play-like bot behaviour. Every bot runs a 50 ms client tick: it moves with
//! position and rotation packets, ends the tick, and acts on its role.

use std::{
    collections::{BTreeMap, HashMap},
    net::SocketAddr,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed},
    },
    time::Duration,
};

use atoll_testkit::{Bot, BotError, BotEvent, BotOptions, Reception};
use tokio::{
    sync::{
        broadcast::error::{RecvError, TryRecvError},
        watch,
    },
    time::{Instant, Interval, MissedTickBehavior, interval, sleep, timeout},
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
    /// Place a block and break it again, two edits a second. Needs creative mode.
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
    /// Feet height on the flat world. A bot that appears above it falls first.
    /// `None` where the height at which it appears is all that is known.
    pub(crate) ground: Option<f64>,
    /// Chunks the bots ask for, like a client set to the server's own distance.
    pub(crate) view_distance: i8,
    /// Address the bots connect to, where a proxy chooses the server by it.
    pub(crate) host: Option<String>,
    /// The one place all bots gather at, instead of the grid of arenas.
    pub(crate) center: Option<[f64; 2]>,
    /// The bots wait in a queue first and play once a server has taken them.
    pub(crate) queued: bool,
    /// The driver places the bots with a command. They only stand and look, so a
    /// position from the server corrects nothing, and [`Tally::places`] has theirs.
    pub(crate) placed: bool,
}

/// What everybody does in the scenarios that only one kind of server serves.
impl Default for Load {
    fn default() -> Self {
        Self {
            chat_every: 0.0,
            switch_every: 0.0,
            servers: Vec::new(),
            arena_server: None,
            arena_size: 8,
            arena_spacing: 16.0,
            arenas: 1,
            lenient: false,
            ground: None,
            view_distance: 4,
            host: None,
            center: None,
            queued: false,
            placed: false,
        }
    }
}

impl Load {
    /// The arena a bot belongs to.
    fn arena(&self, index: usize) -> usize {
        (index / self.arena_size.max(1)) % self.arenas.max(1)
    }
}

/// Counters shared by all bots of one run.
#[derive(Default)]
pub(crate) struct Tally {
    pub(crate) connected: AtomicUsize,
    /// Bots on their way from one server to another over a new connection.
    pub(crate) moving: AtomicUsize,
    /// Such moves that arrived.
    pub(crate) reconnects: AtomicU64,
    /// Bots that a queue moved into a match.
    pub(crate) seated: AtomicUsize,
    pub(crate) failed: AtomicUsize,
    pub(crate) disconnected: AtomicUsize,
    /// Positions from the server that did not decode, so no bot confirmed them.
    pub(crate) undecoded_positions: AtomicU64,
    pub(crate) moves: AtomicU64,
    pub(crate) attacks: AtomicU64,
    pub(crate) edits: AtomicU64,
    /// Edits the server answered. Every place and every break has its own sequence.
    /// The answer comes for a refused edit as well.
    pub(crate) edit_acks: AtomicU64,
    /// Edits after which the server reported the changed block.
    pub(crate) edits_done: AtomicU64,
    pub(crate) chats: AtomicU64,
    pub(crate) switches: AtomicU64,
    pub(crate) switch_failures: AtomicU64,
    /// Positions the server forced on a bot outside a join, switch or respawn.
    pub(crate) corrections: AtomicU64,
    pub(crate) deaths: AtomicU64,
    /// Client ticks the bots ran, and those the driver was too slow for.
    pub(crate) ticks: AtomicU64,
    pub(crate) skipped_ticks: AtomicU64,
    /// Play packets received.
    pub(crate) packets: AtomicU64,
    /// Those that did not decode, by name.
    undecoded: Mutex<Kinds>,
    /// Fighters by (server, arena): bot index and world-local entity ID.
    targets: Mutex<Arenas>,
    /// Where the bots of a [`Load::placed`] are, by bot index.
    places: Mutex<Places>,
}

/// Positions by bot index.
pub(crate) type Places = HashMap<usize, [f64; 3]>;

type Arenas = HashMap<(String, usize), Vec<(usize, i32)>>;

/// Everything the bots did so far, by the name it has in a record.
pub(crate) type Counts = BTreeMap<&'static str, u64>;

/// Numbers of packets by the name of their kind.
pub(crate) type Kinds = BTreeMap<&'static str, u64>;

impl Tally {
    /// Bots that play, or that left one server to join the next.
    pub(crate) fn online(&self) -> usize {
        self.connected.load(Relaxed) + self.moving.load(Relaxed)
    }

    pub(crate) fn counts(&self) -> Counts {
        [
            ("moves", &self.moves),
            ("attacks", &self.attacks),
            ("edits", &self.edits),
            ("edit_acks", &self.edit_acks),
            ("edits_done", &self.edits_done),
            ("chats", &self.chats),
            ("switches", &self.switches),
            ("switch_failures", &self.switch_failures),
            ("reconnects", &self.reconnects),
            ("corrections", &self.corrections),
            ("deaths", &self.deaths),
            ("ticks", &self.ticks),
            ("skipped_ticks", &self.skipped_ticks),
            ("packets", &self.packets),
        ]
        .into_iter()
        .map(|(name, counter)| (name, counter.load(Relaxed)))
        .collect()
    }

    /// Where the bots stand that the driver placed.
    pub(crate) fn places(&self) -> Places {
        self.places
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Note where a placed bot stands, or that it stands there no longer.
    fn stand(&self, index: usize, at: Option<[f64; 3]>) {
        let mut places = self.places.lock().unwrap_or_else(PoisonError::into_inner);
        match at {
            Some(at) => places.insert(index, at),
            None => places.remove(&index),
        };
    }

    /// Packets that did not decode since the session began.
    pub(crate) fn undecoded(&self) -> Kinds {
        self.undecoded
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Add what one connection received since `seen`.
    fn receive(&self, bot: &Bot, seen: &mut Reception) {
        let now = bot.reception();
        self.packets.fetch_add(now.packets - seen.packets, Relaxed);
        if now.undecoded != seen.undecoded {
            let mut all = self
                .undecoded
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            for (kind, count) in bot.take_undecoded() {
                *all.entry(kind).or_default() += count;
            }
        }
        self.undecoded_positions
            .fetch_add(now.undecoded_positions - seen.undecoded_positions, Relaxed);
        *seen = now;
    }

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
/// Client ticks per second.
const TICKS: f64 = 20.0;
const TICK: Duration = Duration::from_millis(50);
/// Walking bots pick waypoints in a square of this half width.
const ROAM: f64 = 4.0;
/// They rest for less than this many ticks at each.
const REST: u64 = 30;
/// A jumper on the ground jumps after this many seconds on average.
const JUMP_EVERY: f64 = 1.5;
const JUMP_SPEED: f64 = 0.42;
/// A fighter with an opponent strikes in one of this many ticks.
const ATTACK_ONE_IN: u64 = 12;
/// A builder waits this many ticks after an edit, so that the server reports
/// each one, and then edits in one of `EDIT_ONE_IN` ticks.
const EDIT_PAUSE: u32 = 4;
const EDIT_ONE_IN: u64 = 6;
const FORWARD: i8 = 1;
const JUMP_FLAG: i8 = 16;
const SPRINT_FLAG: i8 = 64;

/// Next vertical speed of a falling player.
fn gravity(vertical: f64) -> f64 {
    (vertical - 0.08) * 0.98
}

/// Share of its ticks in which a bot of this role moves, from the constants
/// that drive [`act`].
fn moving(role: Role) -> f64 {
    // Mean distance between two random points of a unit square.
    let trip = 0.521_405 * 2.0 * ROAM;
    let roaming = |speed: f64| {
        // The last step is a part of one, and one tick notices the arrival.
        let ticks = trip / speed + 0.5;
        ticks / (ticks + 1.0 + (REST - 1) as f64 / 2.0)
    };
    match role {
        Role::Walk => roaming(WALK),
        Role::Sprint => roaming(SPRINT),
        Role::Jump => {
            let (mut height, mut speed, mut air) = (0.0, JUMP_SPEED, 0.0);
            loop {
                height += speed;
                speed = gravity(speed);
                air += 1.0;
                if height <= 0.0 {
                    break;
                }
            }
            let airborne = air / (air + JUMP_EVERY * TICKS);
            1.0 - (1.0 - roaming(WALK)) * (1.0 - airborne)
        }
        Role::Fight | Role::Fly => 1.0,
        Role::Build | Role::Idle => 0.0,
    }
}

/// How often an action should happen in a window.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Expected {
    pub(crate) mean: f64,
    variance: f64,
}

/// Share of the expected actions below which the load did not happen.
const LOAD_SHARE: f64 = 0.7;

/// Chance alone stays within this many standard deviations.
const DEVIATIONS: f64 = 3.5;

impl Expected {
    /// Actions of two groups of bots that do not depend on each other.
    pub(crate) fn plus(self, other: Self) -> Self {
        Self {
            mean: self.mean + other.mean,
            variance: self.variance + other.variance,
        }
    }

    /// Actions that do not depend on each other.
    pub(crate) fn independent(mean: f64) -> Self {
        Self {
            mean,
            variance: mean,
        }
    }

    /// The fewest actions that still count as the load. It is zero when so few
    /// are expected that chance alone can leave all of them out.
    pub(crate) fn least(self) -> f64 {
        (self.mean * LOAD_SHARE)
            .min(self.mean - DEVIATIONS * self.variance.sqrt())
            .max(0.0)
    }
}

/// What bots of these roles should do in `seconds`, by the name in [`Counts`].
pub(crate) fn expected(roles: &[Role], load: &Load, seconds: f64) -> [(&'static str, Expected); 4] {
    let ticks = seconds * TICKS;
    let moves: f64 = roles.iter().map(|role| moving(*role) * ticks).sum();
    let builders = roles.iter().filter(|role| **role == Role::Build).count() as f64;
    let edits = builders * ticks / (f64::from(EDIT_PAUSE) + EDIT_ONE_IN as f64);
    let mut fighters: BTreeMap<usize, i32> = BTreeMap::new();
    for (index, _) in roles.iter().enumerate().filter(|(_, r)| **r == Role::Fight) {
        *fighters.entry(load.arena(index)).or_default() += 1;
    }
    let servers = load.servers.len().max(1) as f64;
    let mut attacks = Expected::default();
    for count in fighters.into_values() {
        // Switches spread an arena over the servers, and a fighter needs an
        // opponent on its own. Who is where changes slowly, so it adds variance.
        let together = 1.0 - (1.0 - 1.0 / servers).powi(count - 1);
        let most = f64::from(count) * ticks / ATTACK_ONE_IN as f64;
        attacks.mean += most * together;
        attacks.variance += most * together + most * most * together * (1.0 - together);
    }
    let switches = if load.servers.len() > 1 && load.switch_every > 0.0 {
        roles.len() as f64 * seconds / load.switch_every
    } else {
        0.0
    };
    [
        // Trips and rests last about ten ticks, so moves come in groups.
        (
            "moves",
            Expected {
                mean: moves,
                variance: moves * 10.0,
            },
        ),
        ("attacks", attacks),
        ("edits_done", Expected::independent(edits)),
        ("switches", Expected::independent(switches)),
    ]
}

/// Connect one bot, retrying a refused login a few times while the server warms up.
pub(crate) async fn connect(
    addr: SocketAddr,
    name: String,
    role: Role,
    load: &Load,
) -> Result<Bot, BotError> {
    let options = BotOptions {
        observe_blocks: role == Role::Build,
        connect_timeout: Duration::from_secs(30),
        lenient: load.lenient,
        view_distance: load.view_distance,
        host: load.host.clone(),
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
    edit_pause: u32,
    /// The block this builder edits, and whether the server last reported one there.
    block: Option<([i32; 3], bool)>,
    /// The next position from the server is a respawn, not a correction.
    respawning: bool,
}

impl Motion {
    /// Take over a position from the server, which can be in the air.
    fn arrive(&mut self, position: [f64; 3], role: Role, load: &Load) {
        self.position = position;
        self.ground = load.ground.map_or(position[1], |y| y.min(position[1]));
        self.vertical = 0.0;
        self.airborne = role != Role::Fly && position[1] > self.ground;
    }

    /// One tick in the air. Returns true on landing.
    fn fall(&mut self) -> bool {
        self.position[1] += self.vertical;
        self.vertical = gravity(self.vertical);
        if self.position[1] <= self.ground {
            self.position[1] = self.ground;
            self.vertical = 0.0;
            self.airborne = false;
        }
        !self.airborne
    }

    /// Whether the server reported that the builder's own block changed.
    fn edited(&mut self, states: &[([i32; 3], u16)]) -> u64 {
        let Some((at, present)) = &mut self.block else {
            return 0;
        };
        let mut changes = 0;
        for (_, state) in states.iter().filter(|(position, _)| position == at) {
            // A refused edit is answered with the unchanged block.
            if (*state != 0) != *present {
                *present = !*present;
                changes += 1;
            }
        }
        changes
    }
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
    let arena = load.arena(index);
    let side = (load.arenas as f64).sqrt().ceil().max(1.0) as usize;
    let mut server = load
        .servers
        .first()
        .cloned()
        .unwrap_or_else(|| "main".into());
    let spawn = bot.position();
    // Arena grids share the world origin, because servers spread spawn points.
    let center = |_: [f64; 3]| {
        if let Some(center) = load.center {
            return center;
        }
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
        edit_pause: 0,
        block: None,
        respawning: false,
    };
    motion.arrive(spawn, role, &load);
    // Everything up to here belongs to the login.
    let mut seen = Reception::default();
    tally.receive(&bot, &mut seen);
    while let Ok(event) = bot.events().try_recv() {
        if let BotEvent::Disconnect { reason } = event {
            eprintln!("[bench] bot {index} was disconnected: {reason}");
            tally.disconnected.fetch_add(1, Relaxed);
            return;
        }
    }
    tally.connected.fetch_add(1, Relaxed);
    let mut waiting = load.queued;
    let mut placed = load.placed;
    if role == Role::Fight && !waiting {
        if let Some(target) = &load.arena_server
            && *target != server
        {
            if switch(&mut bot, target, &tally).await {
                server.clone_from(target);
            }
            let here = bot.position();
            motion.arrive(here, role, &load);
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
    let mut ticker = interval(TICK);
    ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
    // When the previous tick was due. A switch starts the count anew.
    let mut previous: Option<Instant> = None;
    let mut tick: u64 = 0;
    let mut messages = 0u64;
    loop {
        let due = tokio::select! {
            due = ticker.tick() => due,
            _ = stop.changed() => break,
        };
        if *stop.borrow() {
            break;
        }
        tick += 1;
        tally.ticks.fetch_add(1, Relaxed);
        if let Some(previous) = previous.replace(due) {
            tally
                .skipped_ticks
                .fetch_add(skipped(due.duration_since(previous)), Relaxed);
        }
        tally.receive(&bot, &mut seen);
        // Consume observations so the event buffer never holds the bot back.
        let mut arrived = false;
        loop {
            match bot.events().try_recv() {
                Ok(BotEvent::Disconnect { reason }) => {
                    eprintln!("[bench] bot {index} was disconnected: {reason}");
                    tally.disconnected.fetch_add(1, Relaxed);
                    tally.connected.fetch_sub(1, Relaxed);
                    return;
                }
                Err(TryRecvError::Closed) => {
                    tally.disconnected.fetch_add(1, Relaxed);
                    tally.connected.fetch_sub(1, Relaxed);
                    return;
                }
                Ok(BotEvent::PositionSync { position, .. }) => {
                    motion.arrive(position, role, &load);
                    // The one that belongs to an arrival corrects nothing.
                    if !std::mem::take(&mut motion.respawning) && !waiting && !placed {
                        tally.corrections.fetch_add(1, Relaxed);
                    }
                }
                Ok(BotEvent::Reconfigured { .. }) => arrived = true,
                Ok(BotEvent::Died) => {
                    motion.respawning = true;
                    tally.deaths.fetch_add(1, Relaxed);
                }
                Ok(BotEvent::BlocksChanged { states, .. }) => {
                    tally.edits_done.fetch_add(motion.edited(&states), Relaxed);
                }
                Ok(BotEvent::BlockAck(_)) => {
                    tally.edit_acks.fetch_add(1, Relaxed);
                }
                Ok(_) | Err(TryRecvError::Lagged(_)) => {}
                Err(TryRecvError::Empty) => break,
            }
        }
        if arrived {
            if waiting {
                tally.seated.fetch_add(1, Relaxed);
            }
            waiting = false;
            // A waiting room only leads to a lobby, where nobody places bots.
            if std::mem::take(&mut placed) {
                tally.stand(index, None);
            }
            motion.arrive(bot.position(), role, &load);
            motion.waypoint = None;
            // A game moves its players to their places next.
            motion.respawning = true;
            if role == Role::Fight {
                tally.register((server.clone(), arena), index, bot.entity_id());
            }
        }
        if placed {
            tally.stand(index, Some(motion.position));
        }
        if waiting {
            // Nothing to do in a waiting room but to stay connected.
            if bot.tick_end().await.is_err() {
                tally.disconnected.fetch_add(1, Relaxed);
                tally.connected.fetch_sub(1, Relaxed);
                return;
            }
            continue;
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
                motion.arrive(bot.position(), role, &load);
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
            previous = None;
            land(&mut bot, &mut motion, &mut ticker).await;
            if switch(&mut bot, &target, &tally).await {
                server = target;
                let here = bot.position();
                motion.arrive(here, role, &load);
                motion.respawning = false;
                motion.waypoint = None;
                middle = center(here);
                if role == Role::Fight {
                    tally.register((server.clone(), arena), index, bot.entity_id());
                }
            }
            ticker.reset();
        }
    }
    land(&mut bot, &mut motion, &mut ticker).await;
    tally.connected.fetch_sub(1, Relaxed);
    let _ = timeout(Duration::from_secs(2), bot.disconnect()).await;
}

/// Play at one place after the other, as players do who leave a server and join
/// the next. Every move is a new connection. The bot is at the first place.
pub(crate) async fn wander(
    index: usize,
    mut bot: Bot,
    entry: SocketAddr,
    places: Vec<(Arc<Load>, Role)>,
    move_every: f64,
    tally: Arc<Tally>,
    mut stop: watch::Receiver<bool>,
) {
    let mut rng = Rng::new(index as u64 + 10_007);
    let mut place = 0;
    loop {
        let (load, role) = places[place].clone();
        let (leave, left) = watch::channel(false);
        let playing = play(index, bot, role, load, tally.clone(), left);
        tokio::pin!(playing);
        let stay = async {
            if move_every > 0.0 {
                sleep(Duration::from_secs_f64(move_every * (0.5 + rng.unit()))).await;
            } else {
                std::future::pending::<()>().await;
            }
        };
        let halted = tokio::select! {
            // The connection ended, which `play` has counted.
            () = &mut playing => {
                tally.stand(index, None);
                return;
            }
            () = stay => false,
            _ = stop.changed() => true,
        };
        if !halted {
            tally.moving.fetch_add(1, Relaxed);
        }
        let _ = leave.send(true);
        playing.await;
        tally.stand(index, None);
        if halted {
            return;
        }
        place = (place + 1) % places.len();
        let (load, role) = &places[place];
        match connect(entry, crate::bot_name(index), *role, load).await {
            Ok(next) => {
                bot = next;
                tally.reconnects.fetch_add(1, Relaxed);
                tally.moving.fetch_sub(1, Relaxed);
            }
            Err(error) => {
                eprintln!("[bench] bot {index} could not come back: {error}");
                tally.failed.fetch_add(1, Relaxed);
                tally.moving.fetch_sub(1, Relaxed);
                return;
            }
        }
    }
}

/// Finish a jump before leaving a server. It saves the position, and a player
/// who comes back in the air and does not fall is kicked for floating.
async fn land(bot: &mut Bot, motion: &mut Motion, ticker: &mut Interval) {
    // A jump takes 12 ticks. The limit only ends an argument with the server.
    for _ in 0..60 {
        if !motion.airborne {
            return;
        }
        ticker.tick().await;
        let landed = motion.fall();
        match bot
            .step(motion.position, motion.yaw, motion.pitch, landed)
            .await
        {
            Ok(()) => {}
            Err(BotError::MovementInterrupted) => {
                motion.position = bot.position();
                motion.airborne = motion.position[1] > motion.ground;
            }
            Err(_) => return,
        }
        if bot.tick_end().await.is_err() {
            return;
        }
    }
}

/// Client ticks that fell out between two ticks this far apart.
fn skipped(between: Duration) -> u64 {
    let ticks = (between.as_secs_f64() / TICK.as_secs_f64()).round() as u64;
    ticks.saturating_sub(1)
}

async fn switch(bot: &mut Bot, target: &str, tally: &Tally) -> bool {
    if bot.command(&format!("/server {target}")).await.is_err() {
        return false;
    }
    let arrived = async {
        loop {
            match bot.events().recv().await {
                Ok(BotEvent::Reconfigured { .. }) => return true,
                // A crowded server can fill the buffer. The arrival comes last.
                Ok(_) | Err(RecvError::Lagged(_)) => {}
                Err(RecvError::Closed) => return false,
            }
        }
    };
    if timeout(Duration::from_secs(15), arrived)
        .await
        .unwrap_or(false)
    {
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
                && rng.next().is_multiple_of(ATTACK_ONE_IN)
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
            if motion.edit_pause > 0 {
                motion.edit_pause -= 1;
            } else if !moved && rng.next().is_multiple_of(EDIT_ONE_IN) {
                let below = [
                    (middle[0] + 7.5).floor() as i32,
                    motion.ground.floor() as i32 - 1,
                    (middle[1] + lane).floor() as i32,
                ];
                let above = [below[0], below[1] + 1, below[2]];
                motion.block.get_or_insert((above, false));
                motion.edit_pause = EDIT_PAUSE;
                motion.sequence += 1;
                if motion.sequence % 2 == 1 {
                    bot.use_item_on(below, motion.sequence).await?;
                } else {
                    bot.break_block(above, motion.sequence).await?;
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
                        middle[0] + (rng.unit() * 2.0 - 1.0) * ROAM,
                        middle[1] + (rng.unit() * 2.0 - 1.0) * ROAM,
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
                    motion.rest = (rng.next() % REST) as u32;
                    if motion.sprinting {
                        motion.sprinting = false;
                        bot.sprint(false).await?;
                        bot.input(0).await?;
                    }
                }
            }
            if role == Role::Jump && !motion.airborne && rng.chance(JUMP_EVERY) {
                motion.airborne = true;
                motion.vertical = JUMP_SPEED;
                bot.input(FORWARD | JUMP_FLAG).await?;
            }
        }
    }
    if motion.airborne {
        if motion.fall() {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn load(servers: &[&str]) -> Load {
        Load {
            chat_every: 30.0,
            switch_every: 60.0,
            servers: servers.iter().map(|name| (*name).to_owned()).collect(),
            arena_server: None,
            arena_size: 8,
            arena_spacing: 16.0,
            arenas: 13,
            lenient: false,
            ground: Some(-60.0),
            view_distance: 6,
            ..Load::default()
        }
    }

    fn mean(roles: &[Role], load: &Load, name: &str) -> f64 {
        expected(roles, load, 60.0)
            .into_iter()
            .find_map(|(action, expected)| (action == name).then_some(expected.mean))
            .unwrap_or(f64::NAN)
    }

    #[test]
    fn expected_actions_follow_from_the_roles() {
        let alone = load(&[]);
        // A trip of 4.17 blocks takes about 20 ticks, the rest 15.5.
        let walked = mean(&[Role::Walk], &alone, "moves") / 1200.0;
        assert!((0.55..0.58).contains(&walked), "{walked}");
        assert!(moving(Role::Sprint) < walked && moving(Role::Jump) > walked);
        assert_eq!(mean(&[Role::Fight, Role::Idle], &alone, "moves"), 1200.0);
        // One fighter has nobody to hit. Two strike 1.67 times a second each.
        assert_eq!(mean(&[Role::Fight], &alone, "attacks"), 0.0);
        let both = [Role::Fight, Role::Fight];
        assert_eq!(mean(&both, &alone, "attacks"), 200.0);
        assert_eq!(mean(&both, &load(&["a", "b"]), "attacks"), 100.0);
        assert_eq!(mean(&[Role::Build], &alone, "edits_done"), 120.0);
        assert_eq!(mean(&both, &alone, "switches"), 0.0);
        assert_eq!(mean(&both, &load(&["a", "b"]), "switches"), 2.0);
    }

    #[test]
    fn few_expected_actions_leave_room_for_chance() {
        assert_eq!(Expected::independent(4.0).least(), 0.0);
        let many = Expected::independent(10_000.0);
        assert_eq!(many.least(), 7000.0);
    }

    fn motion() -> Motion {
        Motion {
            ground: -60.0,
            position: [0.0; 3],
            yaw: 0.0,
            pitch: 0.0,
            waypoint: None,
            rest: 0,
            vertical: 0.0,
            airborne: false,
            idle_ticks: 0,
            sprinting: false,
            sequence: 0,
            edit_pause: 0,
            block: None,
            respawning: false,
        }
    }

    #[test]
    fn a_bot_that_appears_in_the_air_falls_to_the_floor() {
        let (mut motion, load) = (motion(), load(&[]));
        motion.arrive([3.0, -58.8, 1.0], Role::Jump, &load);
        assert!(motion.airborne);
        let ticks = (1..60).find(|_| motion.fall());
        assert!(ticks.is_some_and(|ticks| ticks < 12), "{ticks:?}");
        assert_eq!(motion.position, [3.0, -60.0, 1.0]);
        assert!(!motion.airborne);
        motion.arrive([0.0, -60.0, 0.0], Role::Walk, &load);
        assert!(!motion.airborne);
        // Spectators fly, and generated terrain has no known floor.
        motion.arrive([0.0, -50.0, 0.0], Role::Fly, &load);
        assert!(!motion.airborne);
        let hills = Load {
            ground: None,
            ..load
        };
        motion.arrive([0.0, 80.0, 0.0], Role::Idle, &hills);
        assert!(!motion.airborne);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_bot_lands_before_it_leaves_a_server() -> anyhow::Result<()> {
        atoll_testkit::run_scenario(async |server| {
            let mut bot = Bot::connect_embedded(server, BotOptions::named("Jumper")).await?;
            let mut motion = motion();
            motion.position = bot.position();
            motion.ground = motion.position[1];
            motion.airborne = true;
            motion.vertical = JUMP_SPEED;
            assert!(!motion.fall());
            let height = async |wanted: f64| {
                timeout(Duration::from_secs(20), async {
                    while !server
                        .online_players()
                        .iter()
                        .any(|player| (player.y - wanted).abs() < 1e-6)
                    {
                        sleep(Duration::from_millis(10)).await;
                    }
                })
                .await
            };
            bot.step(motion.position, 0.0, 0.0, false).await?;
            height(motion.position[1]).await?;
            let mut ticker = interval(TICK);
            land(&mut bot, &mut motion, &mut ticker).await;
            assert!(!motion.airborne);
            assert_eq!(motion.position[1], motion.ground);
            // The server saves this height.
            height(motion.ground).await?;
            bot.disconnect().await?;
            anyhow::Ok(())
        })
        .await
    }

    #[test]
    fn only_a_reported_change_completes_an_edit() {
        let at = [7, -60, 0];
        let mut motion = motion();
        motion.block = Some((at, false));
        // Refused: the server repeats the air that was there.
        assert_eq!(motion.edited(&[(at, 0)]), 0);
        assert_eq!(motion.edited(&[([8, -60, 0], 14)]), 0);
        assert_eq!(motion.edited(&[(at, 14)]), 1);
        assert_eq!(motion.edited(&[(at, 14), (at, 0)]), 1);
    }

    #[test]
    fn late_ticks_are_counted() {
        let after = |ms| skipped(Duration::from_millis(ms));
        assert_eq!([after(0), after(50), after(51), after(150)], [0, 0, 0, 2]);
    }
}
