//! Puts bot players on a running offline-mode network and steers them from a
//! file, for checks of a real host while somebody looks at Studio.
//!
//! ```text
//! atoll-bots --host 127.0.0.1:25565 --names Staff1,Player1 --commands FILE
//! ```
//!
//! See `docs/guide/test-bots.md` for the commands and the printed events.

mod movement;
mod script;
mod view;

use std::{
    collections::{BTreeMap, HashMap},
    io::Write as _,
    net::SocketAddr,
    path::PathBuf,
    process::ExitCode,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, bail, ensure};
use atoll_testkit::{Bot, BotError, BotEvent, BotOptions, ChatMode, PackStore};
use atoll_wire::{packs::Status, serverbound::SNEAK};
use script::{Action, Line, Tail};
use serde_json::{Value, json};
use tokio::{
    sync::{broadcast, mpsc, oneshot},
    task::JoinHandle,
    time::{Instant, MissedTickBehavior, interval, sleep, sleep_until, timeout},
};
use uuid::Uuid;
use view::{End, View};

const HELP: &str = "\
atoll-bots: bot players on a running offline-mode network

Options (defaults in brackets):
  --host ADDR          Java address of the proxy [127.0.0.1:25565]
  --names LIST         player names, separated by commas
  --commands FILE      file with one command per line, followed as it grows
  --locale TAG         language of the clients, such as de_de [en_us]
  --packs ANSWER       accept or decline resource packs [decline]
  --pack-delay MS      time from accepting a pack to reporting it as loaded [0]
  --load-delay MS      time from entering a world to reporting it as loaded [0]
  --stay SECS          leave and end after this time [until `quit`]
  --text-filtering     ask for filtered text, as many real clients do [off]
  --chat-mode MODE     chat visibility: enabled, commands or hidden [enabled]

Commands:
  <name|all> say TEXT | command TEXT | look YAW PITCH | walk DX DZ | jump
  <name|all> go X Y Z [sneak|walk|run] | wander [sneak|walk|run]
  <name|all> click SLOT [left|right|shift] | close | hotbar 0-8 | use
  <name|all> face X Y Z | use-on X Y Z | sneak on|off
  <name|all> attack ENTITY | interact ENTITY | answer NUMBER | respawn | leave | join
  <name|all> chat-mode enabled|commands|hidden
  wait SECS
  quit
";

/// One client tick.
const TICK: Duration = Duration::from_millis(50);

/// Walking speed in blocks per tick.
const WALK: f64 = 0.2158;

/// Eyes over the feet, in blocks.
const EYE: f64 = 1.62;
const SNEAKING_EYE: f64 = 1.27;

/// Time between two looks at the command file.
const POLL: Duration = Duration::from_millis(100);

/// Deadline for a login and for each move to another server.
const CONNECT: Duration = Duration::from_secs(30);

/// Pack offers answered per connection. Later ones stay unanswered.
const PACKS: usize = 1024;

struct Args {
    host: String,
    names: Vec<String>,
    commands: PathBuf,
    accept: bool,
    locale: String,
    pack_delay: Duration,
    load_delay: Duration,
    stay: Option<Duration>,
    text_filtering: bool,
    chat_mode: ChatMode,
}

impl Args {
    fn parse() -> Result<Self> {
        let mut host = "127.0.0.1:25565".to_owned();
        let (mut names, mut commands) = (Vec::new(), None);
        let (mut accept, mut stay, mut text_filtering) = (false, None, false);
        let (mut pack_delay, mut load_delay) = (Duration::ZERO, Duration::ZERO);
        let mut chat_mode = ChatMode::Enabled;
        let mut locale = "en_us".to_owned();
        let mut input = std::env::args().skip(1);
        while let Some(flag) = input.next() {
            if flag == "--help" || flag == "-h" {
                print!("{HELP}");
                std::process::exit(0);
            }
            if flag == "--text-filtering" {
                text_filtering = true;
                continue;
            }
            let value = input
                .next()
                .with_context(|| format!("{flag} needs a value"))?;
            match flag.as_str() {
                "--host" => host = value,
                "--names" => names = value.split(',').map(str::to_owned).collect(),
                "--commands" => commands = Some(PathBuf::from(value)),
                "--packs" => {
                    accept = match value.as_str() {
                        "accept" => true,
                        "decline" => false,
                        _ => bail!("--packs takes accept or decline"),
                    }
                }
                "--locale" => locale = value,
                "--pack-delay" => pack_delay = delay(&flag, &value)?,
                "--load-delay" => load_delay = delay(&flag, &value)?,
                "--chat-mode" => {
                    chat_mode = script::chat_mode(&value)
                        .context("--chat-mode takes enabled, commands or hidden")?;
                }
                "--stay" => {
                    let seconds = value.parse::<f64>().context("--stay takes seconds")?;
                    stay =
                        Some(Duration::try_from_secs_f64(seconds).context("--stay takes seconds")?);
                }
                _ => bail!("unknown option {flag}, see --help"),
            }
        }
        ensure!(!names.is_empty(), "--names is missing, see --help");
        for (index, name) in names.iter().enumerate() {
            ensure!(
                (1..=16).contains(&name.len())
                    && name
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_'),
                "a name has 1 to 16 letters, digits or underscores"
            );
            ensure!(
                !["all", "wait", "quit"].contains(&name.as_str()),
                "{name} is a command, not a name"
            );
            ensure!(!names[..index].contains(name), "{name} is named twice");
        }
        Ok(Self {
            host,
            names,
            commands: commands.context("--commands is missing, see --help")?,
            accept,
            locale,
            pack_delay,
            load_delay,
            stay,
            text_filtering,
            chat_mode,
        })
    }
}

/// A delay in milliseconds, at most a minute.
fn delay(flag: &str, value: &str) -> Result<Duration> {
    let time = value
        .parse()
        .with_context(|| format!("{flag} takes milliseconds"))?;
    ensure!(time <= 60_000, "{flag} takes at most 60000 milliseconds");
    Ok(Duration::from_millis(time))
}

/// Print one event line in UTC. A closed output must not stop the bots.
fn emit(name: &str, kind: &str, data: &Value) {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let day = now.as_secs() % 86_400;
    let mut out = std::io::stdout().lock();
    let _ = writeln!(
        out,
        "{:02}:{:02}:{:02}.{:03} {name} {kind} {data}",
        day / 3600,
        day / 60 % 60,
        day % 60,
        now.subsec_millis()
    );
    let _ = out.flush();
}

fn lock<T>(state: &Mutex<T>) -> MutexGuard<'_, T> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Profile ID of this name on an offline-mode server.
fn offline_uuid(name: &str) -> Uuid {
    uuid::Builder::from_md5_bytes(md5::compute(format!("OfflinePlayer:{name}")).0).into_uuid()
}

/// The middle of a block's upper side.
fn top([x, y, z]: [i32; 3]) -> [f64; 3] {
    [f64::from(x) + 0.5, f64::from(y) + 1.0, f64::from(z) + 0.5]
}

/// Angles from eyes this high over the feet to a point.
fn aim([x, y, z]: [f64; 3], eye: f64, target: [f64; 3]) -> (f32, f32) {
    let [dx, dy, dz] = [target[0] - x, target[1] - (y + eye), target[2] - z];
    let yaw = (-dx).atan2(dz).to_degrees();
    let pitch = (-dy).atan2(dx.hypot(dz)).to_degrees();
    (yaw as f32, pitch as f32)
}

/// A bot has one writer of commands, so a group can walk concurrently
/// without two commands ever moving the same bot.
struct Connection {
    orders: mpsc::UnboundedSender<Order>,
    driver: JoinHandle<Result<(), BotError>>,
    reader: JoinHandle<()>,
}

struct Order {
    action: Action,
    done: oneshot::Sender<Result<()>>,
}

type Completion = oneshot::Receiver<Result<()>>;

struct Live {
    name: String,
    bot: Bot,
    view: Arc<Mutex<View>>,
    doors: Arc<Mutex<movement::DoorClicks>>,
    load_delay: Duration,
    /// Item uses so far, numbered as a client does.
    uses: i32,
}

/// A connection ended on its own.
struct Note {
    name: String,
    connection: u64,
    end: End,
}

struct House {
    host: String,
    accept: bool,
    locale: String,
    pack_delay: Duration,
    load_delay: Duration,
    /// Packs each bot has downloaded, kept while it is away.
    stores: HashMap<String, PackStore>,
    text_filtering: bool,
    chat_mode: ChatMode,
    seats: BTreeMap<String, Option<(u64, Connection)>>,
    /// Names of the bots by profile ID.
    names: HashMap<Uuid, String>,
    doors: Arc<Mutex<movement::DoorClicks>>,
    connections: u64,
    notes: mpsc::UnboundedReceiver<Note>,
    note: mpsc::UnboundedSender<Note>,
}

async fn read(
    name: String,
    connection: u64,
    mut events: broadcast::Receiver<BotEvent>,
    view: Arc<Mutex<View>>,
    notes: mpsc::UnboundedSender<Note>,
) {
    loop {
        let arriving = lock(&view).arriving();
        let next = if arriving {
            // The boxes of a mob arrive together. Quiet means that was all.
            match tokio::time::timeout(Duration::from_millis(50), events.recv()).await {
                Ok(next) => next,
                Err(_) => {
                    for (kind, data) in lock(&view).settle() {
                        emit(&name, kind, &data);
                    }
                    continue;
                }
            }
        } else {
            events.recv().await
        };
        let (lines, end) = match next {
            Ok(event) => lock(&view).observe(event),
            Err(broadcast::error::RecvError::Lagged(count)) => {
                lock(&view).terrain.clear();
                emit(
                    &name,
                    "error",
                    &json!({"message": "events were lost", "count": count}),
                );
                continue;
            }
            // The bot left on command.
            Err(broadcast::error::RecvError::Closed) => return,
        };
        for (kind, data) in lines {
            emit(&name, kind, &data);
        }
        if let Some(end) = end {
            let _ = notes.send(Note {
                name,
                connection,
                end,
            });
            return;
        }
    }
}

impl House {
    fn new(args: &Args) -> Self {
        let (note, notes) = mpsc::unbounded_channel();
        Self {
            host: args.host.clone(),
            accept: args.accept,
            locale: args.locale.clone(),
            pack_delay: args.pack_delay,
            load_delay: args.load_delay,
            stores: args
                .names
                .iter()
                .map(|name| (name.clone(), PackStore::default()))
                .collect(),
            text_filtering: args.text_filtering,
            chat_mode: args.chat_mode,
            seats: args.names.iter().map(|name| (name.clone(), None)).collect(),
            names: args
                .names
                .iter()
                .map(|name| (offline_uuid(name), name.clone()))
                .collect(),
            doors: Arc::default(),
            connections: 0,
            notes,
            note,
        }
    }

    async fn join(&mut self, name: &str, host: &str) -> bool {
        match self.connect(name, host).await {
            Ok(live) => {
                self.connections += 1;
                self.seats
                    .insert(name.to_owned(), Some((self.connections, live)));
                true
            }
            Err(error) => {
                match error.downcast_ref() {
                    Some(BotError::Disconnected(reason)) => {
                        emit(name, "kicked", &json!({"reason": reason}));
                    }
                    _ => emit(
                        name,
                        "error",
                        &json!({"action": "join", "message": format!("{error:#}")}),
                    ),
                }
                false
            }
        }
    }

    async fn connect(&self, name: &str, host: &str) -> Result<Connection> {
        let address: SocketAddr = tokio::net::lookup_host(host)
            .await
            .context("the host is not an address with a port")?
            .next()
            .context("the host has no address")?;
        let answer = if self.accept {
            vec![Status::Accepted, Status::Downloaded, Status::Loaded]
        } else {
            vec![Status::Declined]
        };
        let options = BotOptions {
            // The proxy routes the handshake by the name the operator entered.
            host: if host.parse::<SocketAddr>().is_ok() {
                None
            } else {
                host.rsplit_once(':').map(|(name, _)| name.to_owned())
            },
            connect_timeout: CONNECT + self.pack_delay + self.load_delay,
            pack_responses: vec![answer; PACKS],
            pack_delay: self.pack_delay,
            load_delay: self.load_delay,
            pack_store: self.stores.get(name).cloned(),
            observe_sounds: true,
            observe_chunks: true,
            lenient: true,
            auto_respawn: false,
            locale: self.locale.clone(),
            text_filtering: self.text_filtering,
            chat_mode: self.chat_mode,
            ..BotOptions::named(name)
        };
        let mut bot = Bot::connect(address, options).await?;
        let packs = if self.accept { "accept" } else { "decline" };
        let view = Arc::new(Mutex::new(View::new(self.names.clone(), packs)));
        // Take the receiver that holds the events of the login.
        let rest = bot.events().resubscribe();
        let events = std::mem::replace(bot.events(), rest);
        let reader = tokio::spawn(read(
            name.to_owned(),
            self.connections + 1,
            events,
            Arc::clone(&view),
            self.note.clone(),
        ));
        let live = Live {
            name: name.to_owned(),
            bot,
            view,
            doors: Arc::clone(&self.doors),
            load_delay: self.load_delay,
            uses: 0,
        };
        let (orders, incoming) = mpsc::unbounded_channel();
        let driver = tokio::spawn(live.drive(incoming));
        Ok(Connection {
            orders,
            driver,
            reader,
        })
    }

    async fn leave(&mut self, name: &str) -> Result<()> {
        let (_, live) = self
            .seats
            .get_mut(name)
            .and_then(Option::take)
            .context("the bot is not connected")?;
        drop(live.orders);
        let result = timeout(Duration::from_secs(5), live.driver).await;
        // Print what arrived before the end.
        let _ = timeout(Duration::from_secs(1), live.reader).await;
        emit(name, "left", &json!({}));
        result
            .context("the connection did not close in time")?
            .context("the command task stopped")??;
        Ok(())
    }

    async fn note(&mut self, note: Note) {
        let current = self
            .seats
            .get(&note.name)
            .and_then(Option::as_ref)
            .is_some_and(|(connection, _)| *connection == note.connection);
        if !current {
            return;
        }
        self.seats.insert(note.name.clone(), None);
        // Only an online proxy authenticates a transfer, so this is a new login.
        if let End::Transfer(host, port) = note.end {
            let target = format!("{host}:{port}");
            emit(&note.name, "switched", &json!({"transfer": target}));
            self.join(&note.name, &target).await;
        }
    }

    async fn idle(&mut self, until: Instant) {
        loop {
            tokio::select! {
                () = sleep_until(until) => return,
                note = self.notes.recv() => {
                    if let Some(note) = note {
                        self.note(note).await;
                    }
                }
            }
        }
    }

    /// Run the command file until it says `quit`.
    async fn follow(&mut self, tail: &mut Tail) -> Result<()> {
        loop {
            while let Ok(note) = self.notes.try_recv() {
                self.note(note).await;
            }
            let Some(line) = tail.line().context("cannot read the command file")? else {
                self.idle(Instant::now() + POLL).await;
                continue;
            };
            match script::parse(&line) {
                Ok(None) => {}
                Ok(Some(Line::Quit)) => return Ok(()),
                Ok(Some(Line::Wait(time))) => match Instant::now().checked_add(time) {
                    Some(until) => self.idle(until).await,
                    None => emit(
                        "-",
                        "error",
                        &json!({"message": "the time is out of range"}),
                    ),
                },
                Ok(Some(Line::Bot(name, action))) => self.act(name, &action).await,
                // The line may hold a code, so only the reason is printed.
                Err(message) => emit("-", "error", &json!({"message": message})),
            }
        }
    }

    async fn act(&mut self, name: Option<String>, action: &Action) {
        let names = match name {
            Some(name) if self.seats.contains_key(&name) => vec![name],
            Some(name) => {
                emit(
                    "-",
                    "error",
                    &json!({"message": "unknown bot", "name": name}),
                );
                return;
            }
            None => {
                // `all` means those the action can apply to.
                let join = *action == Action::Join;
                self.seats
                    .iter()
                    .filter(|(_, seat)| seat.is_none() == join)
                    .map(|(name, _)| name.clone())
                    .collect()
            }
        };
        let mut pending = Vec::new();
        for name in names {
            match self.submit(&name, action).await {
                Ok(Some(done)) if matches!(action, Action::Go(..)) => pending.push((name, done)),
                Ok(Some(done)) => Self::finish(&name, done).await,
                Ok(None) => {}
                Err(error) => emit(&name, "error", &json!({"message": format!("{error:#}")})),
            }
        }
        for (name, done) in pending {
            Self::finish(&name, done).await;
        }
    }

    async fn finish(name: &str, done: Completion) {
        if let Err(error) = done
            .await
            .context("the bot disconnected")
            .and_then(|result| result)
        {
            emit(name, "error", &json!({"message": format!("{error:#}")}));
        }
    }

    async fn submit(&mut self, name: &str, action: &Action) -> Result<Option<Completion>> {
        match action {
            Action::Join => {
                ensure!(
                    self.seats.get(name).is_some_and(Option::is_none),
                    "the bot is connected already"
                );
                let host = self.host.clone();
                self.join(name, &host).await;
                return Ok(None);
            }
            Action::Leave => {
                self.leave(name).await?;
                return Ok(None);
            }
            _ => {}
        }
        let (_, live) = self
            .seats
            .get_mut(name)
            .and_then(Option::as_mut)
            .context("the bot is not connected")?;
        let (done, result) = oneshot::channel();
        live.orders
            .send(Order {
                action: action.clone(),
                done,
            })
            .map_err(|_| BotError::Closed)?;
        Ok(Some(result))
    }

    async fn leave_all(&mut self) {
        let names: Vec<_> = self.seats.keys().cloned().collect();
        for name in names {
            if self.seats.get(&name).is_some_and(Option::is_some)
                && let Err(error) = self.leave(&name).await
            {
                emit(&name, "error", &json!({"message": format!("{error:#}")}));
            }
        }
    }
}

impl Live {
    async fn drive(mut self, mut orders: mpsc::UnboundedReceiver<Order>) -> Result<(), BotError> {
        let mut next = orders.recv().await;
        while let Some(Order { action, mut done }) = next {
            if let Action::Wander(pace) = action {
                // Release the file immediately. Only another order addressed
                // to this connection ends its wandering.
                let _ = done.send(Ok(()));
                next = self.wander(pace, &mut orders).await;
                continue;
            }
            // A signal or --stay can end the file even during a long walk.
            let result = tokio::select! {
                () = done.closed() => break,
                result = self.perform(&action) => result,
            };
            let _ = done.send(result);
            next = orders.recv().await;
        }
        self.bot.disconnect().await
    }

    fn facing(&self) -> (f32, f32) {
        let view = lock(&self.view);
        (view.yaw, view.pitch)
    }

    async fn turn(&mut self, yaw: f32, pitch: f32) -> Result<()> {
        self.bot.look(yaw, pitch).await?;
        let mut view = lock(&self.view);
        (view.yaw, view.pitch) = (yaw, pitch);
        Ok(())
    }

    async fn face(&mut self, target: [f64; 3]) -> Result<()> {
        let height = if self.bot.sneaking() {
            SNEAKING_EYE
        } else {
            EYE
        };
        let (yaw, pitch) = aim(self.bot.position(), height, target);
        self.turn(yaw, pitch).await
    }

    /// Turn to a hitbox before a click on it: the server clicks what the
    /// player looks at. Nothing is known about where other entities can be hit.
    async fn face_box(&mut self, entity: i32) -> Result<()> {
        let middle = lock(&self.view).middle(entity);
        match middle {
            Some(middle) => self.face(middle).await,
            None => Ok(()),
        }
    }

    async fn perform(&mut self, action: &Action) -> Result<()> {
        match action {
            Action::Say(text) => self.bot.chat(text).await?,
            Action::Command(text) => self.bot.command(text).await?,
            Action::ChatMode(mode) => self.bot.set_chat_mode(*mode).await?,
            Action::Look(yaw, pitch) => self.turn(*yaw, *pitch).await?,
            Action::Face(block) => self.face(block.map(|v| f64::from(v) + 0.5)).await?,
            Action::Walk(dx, dz) => self.walk(*dx, *dz).await?,
            Action::Go(block, pace) => self.go(*block, *pace).await?,
            Action::Jump => self.jump().await?,
            Action::Click(slot, button, mode) => {
                let (window, state) = {
                    let view = lock(&self.view);
                    let window = view.window.unwrap_or(0);
                    (window, view.state(window))
                };
                self.bot
                    .click_window(window, state, *slot, *button, *mode)
                    .await?;
            }
            Action::Close => {
                let window = lock(&self.view).close().context("no window is open")?;
                self.bot.close_window(window).await?;
            }
            Action::Hotbar(slot) => self.bot.select_hotbar(*slot).await?,
            Action::Use => {
                self.uses += 1;
                let (yaw, pitch) = self.facing();
                self.bot.use_item_facing(0, self.uses, yaw, pitch).await?;
            }
            Action::UseOn(block) => {
                self.face(top(*block)).await?;
                self.uses += 1;
                self.bot.use_item_on(*block, self.uses).await?;
            }
            Action::Sneak(on) => self.bot.input(if *on { SNEAK } else { 0 }).await?,
            Action::Interact(entity) => {
                self.face_box(*entity).await?;
                self.bot.interact(*entity).await?;
            }
            Action::Answer(number) => {
                let id = lock(&self.view).button(*number);
                let id = id.context("no such button on an open dialogue")?;
                self.bot.answer_dialog(&id).await?;
            }
            Action::Attack(entity) => {
                self.face_box(*entity).await?;
                self.bot.attack(*entity).await?;
            }
            Action::Respawn => {
                ensure!(lock(&self.view).dead, "the bot is not dead");
                self.bot.respawn().await?;
            }
            Action::Join | Action::Leave | Action::Wander(_) => bail!("not a single bot action"),
        }
        Ok(())
    }

    // Send positions one tick apart. A teleport meanwhile ends the path.
    async fn path(&mut self, path: impl IntoIterator<Item = ([f64; 3], bool)>) -> Result<()> {
        let (yaw, pitch) = self.facing();
        let mut clock = interval(TICK);
        clock.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut expected = self.bot.position();
        for (position, ground) in path {
            clock.tick().await;
            ensure!(
                self.bot.position() == expected,
                "the server moved the bot, which ended the movement"
            );
            self.bot.step(position, yaw, pitch, ground).await?;
            expected = position;
            for (kind, data) in lock(&self.view).moved(position, ground) {
                emit(&self.name, kind, &data);
            }
        }
        Ok(())
    }

    async fn walk(&mut self, dx: f64, dz: f64) -> Result<()> {
        let [x, y, z] = self.bot.position();
        let steps = (dx.hypot(dz) / WALK).ceil().max(1.0) as u32;
        self.path((1..=steps).map(|step| {
            let part = f64::from(step) / f64::from(steps);
            ([x + dx * part, y, z + dz * part], true)
        }))
        .await
    }

    // The jump arc of the Java client on level ground.
    async fn jump(&mut self) -> Result<()> {
        let [x, y, z] = self.bot.position();
        let (mut height, mut speed) = (0.0_f64, 0.42_f64);
        let mut path = Vec::new();
        loop {
            height += speed;
            speed = (speed - 0.08) * 0.98;
            if height <= 0.0 {
                path.push(([x, y, z], true));
                break;
            }
            path.push(([x, y + height, z], false));
        }
        self.path(path).await
    }
}

#[cfg(unix)]
async fn interrupted() -> std::io::Result<()> {
    use tokio::signal::unix::{SignalKind, signal};
    let mut terminate = signal(SignalKind::terminate())?;
    tokio::select! {
        result = tokio::signal::ctrl_c() => result,
        _ = terminate.recv() => Ok(()),
    }
}

#[cfg(not(unix))]
async fn interrupted() -> std::io::Result<()> {
    tokio::signal::ctrl_c().await
}

#[tokio::main]
async fn main() -> Result<ExitCode> {
    let args = Args::parse()?;
    let mut house = House::new(&args);
    let mut tail = Tail::new(args.commands.clone());
    let stay = async {
        match args.stay {
            Some(time) => sleep(time).await,
            None => std::future::pending().await,
        }
    };
    let result = tokio::select! {
        result = async {
            let mut joined = false;
            for name in &args.names {
                joined |= house.join(name, &args.host).await;
            }
            if joined {
                house.follow(&mut tail).await?;
            }
            anyhow::Ok(joined)
        } => result,
        () = stay => Ok(true),
        result = interrupted() => result.map(|()| true).context("cannot wait for signals"),
    };
    house.leave_all().await;
    Ok(if result? && house.connections != 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_aim_hits_the_middle_of_a_box_or_of_the_upper_side() {
        let near = |a: (f32, f32), b: (f32, f32)| {
            assert!(
                (a.0 - b.0).abs() < 0.01 && (a.1 - b.1).abs() < 0.01,
                "{a:?}"
            );
        };
        let feet = [0.5, 64.0, 0.5];
        // South is 0, west 90 and east -90 degrees. Down is positive.
        near(aim(feet, 2.0, top([0, 63, 2])), (0.0, 45.0));
        near(aim(feet, 2.0, top([-2, 63, 0])), (90.0, 45.0));
        near(aim(feet, 2.0, top([2, 63, 0])), (-90.0, 45.0));
        near(aim(feet, 2.0, top([0, 67, 2])), (0.0, -45.0));
        near(aim(feet, 1.0, [2.5, 64.0, 2.5]), (-45.0, 19.47));
    }
}
