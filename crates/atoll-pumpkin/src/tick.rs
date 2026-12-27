mod matches;
mod observe;
mod profile;
mod runtime;

use std::{
    num::NonZeroU16,
    sync::{
        Arc, Mutex, PoisonError, Weak,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};

use atoll_observe::{Counter, LATENCY_BUCKETS_SECONDS, Registry};
use pumpkin_core::{
    net::DisconnectReason,
    server::{
        Server,
        ticker::{EnqueueError, TickCommands, TickHooks, TickSample},
    },
};
use pumpkin_util::text::TextComponent;
use tokio::sync::oneshot;
use uuid::Uuid;

use crate::{EngineError, MatchId, PackGate, RunningEngine, arena::Arena};
pub(crate) use matches::view;
pub use matches::{MatchPlayer, game_block_state, game_kit_item, game_passable};
pub(crate) use observe::spawn_pose;
use runtime::{RuntimeSampler, TickWindow};

/// Short-lived access to this instance at the start of a tick.
pub struct TickContext<'a> {
    server: &'a Server,
    arena: Option<&'a Arena>,
    pinned: Option<(MatchId, crate::MatchActions<'a>)>,
    /// One-based number of the tick about to run.
    pub tick: u64,
}

impl TickContext<'_> {
    /// Read the forwarded viewer's latest pack state before rendering content.
    /// Returns `None` if there is no trusted state for this player.
    pub fn pack_gate(&self, player: atoll_types::PlayerId) -> Option<Arc<PackGate>> {
        crate::packs::current(self.server, player)
    }

    /// Commit one authorized host edit in a loaded build chunk. The host
    /// must recheck the project grant in this same tick-boundary command.
    pub fn edit_build_block(&self, [x, y, z]: [i32; 3], state: u16) -> Option<u16> {
        use pumpkin_data::BlockStateId;
        use pumpkin_util::math::position::BlockPos;
        use pumpkin_world::world::BlockFlags;
        self.server.player_access.get()?;
        if !(-64..320).contains(&y)
            || x.unsigned_abs() > 29_999_984
            || z.unsigned_abs() > 29_999_984
        {
            return None;
        }
        let world = self.server.worlds.load();
        let world = world.first()?;
        let pos = BlockPos::new(x, y, z);
        world.get_block_state_id_if_loaded(&pos)?;
        Some(
            world
                .set_block_state(&pos, BlockStateId::new(state)?, BlockFlags::NOTIFY_ALL)
                .as_u16(),
        )
    }

    /// Close admission while allowing current players to leave.
    pub fn drain(&self) {
        self.server.close_admission();
    }

    /// Send a plain system message to every current player. This is an
    /// instance notice: in an arena it reaches every match and the players
    /// waiting outside one. A match host uses [`Self::broadcast_to_match`].
    pub fn broadcast(&self, message: impl Into<String>) {
        let text = TextComponent::text(message.into());
        self.server
            .for_each_player(|player| player.send_system_message(&text));
    }

    /// Send a plain system message to the players in one match only. Returns
    /// how many received it: zero for an unknown match or another profile.
    pub fn broadcast_to_match(&self, id: MatchId, message: impl Into<String>) -> usize {
        let Some(world) = self.match_world(id) else {
            return 0;
        };
        let text = TextComponent::text(message.into());
        let players = world.players.load();
        let mut sent = 0;
        for player in players.iter().filter(|player| {
            !player.is_observing()
                && crate::scenes::connected(player)
                && player.world().uuid == world.uuid
        }) {
            player.send_system_message(&text);
            sent += 1;
        }
        sent
    }

    /// Show a named bar to listed players in this match, including on rejoin.
    /// Returns its packet UUID, or none if the match is absent, the name
    /// already exists in this match or no recipients were supplied.
    pub fn add_match_bossbar(
        &self,
        id: MatchId,
        name: &str,
        title: &str,
        recipients: &[Uuid],
    ) -> Option<Uuid> {
        use pumpkin_core::world::bossbar::Bossbar;
        let world = self.match_world(id)?;
        let mut bars = world
            .bossbars
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if recipients.is_empty() || bars.has_bossbar(name) {
            return None;
        }
        let bar = Bossbar::new(TextComponent::text(title.to_owned()));
        let uuid = bar.uuid;
        bars.create_bossbar(name.to_owned(), bar, Some(world.uuid));
        bars.set_players(self.server, name.to_owned(), recipients.to_vec())
            .ok()?;
        Some(uuid)
    }

    /// Remove a named bar from one match. A reset also discards its bars.
    pub fn remove_match_bossbar(&self, id: MatchId, name: &str) -> bool {
        let Some(world) = self.match_world(id) else {
            return false;
        };
        world
            .bossbars
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove_bossbar(self.server, name.to_owned())
            .is_ok()
    }

    /// Request a disconnect. Returns false if the player is already offline.
    pub fn kick(&self, uuid: Uuid, reason: impl Into<String>) -> bool {
        let Some(player) = self.server.get_player_by_uuid(uuid) else {
            return false;
        };
        player.kick(
            DisconnectReason::Kicked,
            &TextComponent::text(reason.into()),
        );
        true
    }
}

/// A pre-tick command could not be accepted or completed.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum CommandError {
    /// Retry after a tick or shed the work.
    #[error("tick command queue is full")]
    Full,
    /// The ticker stopped before accepting or completing this command.
    #[error("ticker is closed")]
    Closed,
}

/// Acknowledgement of an accepted command. Dropping it leaves the command queued.
pub struct CommandReceipt<T>(oneshot::Receiver<(u64, T)>);

impl<T> CommandReceipt<T> {
    /// Wait for the execution tick and return value.
    pub async fn wait(self) -> Result<(u64, T), CommandError> {
        self.0.await.map_err(|_| CommandError::Closed)
    }
}

/// A cloneable producer for one instance. Holding it does not keep the engine alive.
#[derive(Clone)]
pub struct CommandQueue {
    sender: TickCommands,
    rejected: Counter,
    content_ns: Arc<AtomicU64>,
    arena: Option<Weak<Arena>>,
}

impl CommandQueue {
    /// Enqueue without waiting for space. The ticker takes a FIFO batch before
    /// simulation. Commands submitted during that batch run on the next tick.
    ///
    /// Use short synchronous actions. Blocking work delays the entire tick and
    /// a panic in a command fails the instance.
    pub fn try_enqueue<T: Send + 'static>(
        &self,
        command: impl FnOnce(&TickContext<'_>) -> T + Send + 'static,
    ) -> Result<CommandReceipt<T>, CommandError> {
        let (send, receive) = oneshot::channel();
        let arena = self.arena.clone();
        self.sender
            .try_enqueue(move |server, tick| {
                let arena = arena.as_ref().and_then(Weak::upgrade);
                let result = command(&TickContext {
                    server,
                    arena: arena.as_deref(),
                    pinned: None,
                    tick,
                });
                let _ = send.send((tick, result));
            })
            .map_err(|error| match error {
                EnqueueError::Full => {
                    self.rejected.increment(1);
                    CommandError::Full
                }
                EnqueueError::Closed => CommandError::Closed,
            })?;
        Ok(CommandReceipt(receive))
    }

    /// Submit content work through the same bounded queue and account its
    /// execution time separately within the pre-tick command phase.
    pub fn try_enqueue_content<T: Send + 'static>(
        &self,
        command: impl FnOnce(&TickContext<'_>) -> T + Send + 'static,
    ) -> Result<CommandReceipt<T>, CommandError> {
        let content_ns = Arc::clone(&self.content_ns);
        self.try_enqueue(move |ctx| {
            let start = Instant::now();
            let result = command(ctx);
            content_ns.fetch_add(runtime::nanos(start.elapsed()), Relaxed);
            result
        })
    }
}

/// Latest completed tick for a single engine. Counts span all its loaded worlds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TickMetrics {
    /// Completed ticks since the ticker started.
    pub tick_count: u64,
    /// Total work through tick-end callbacks, excluding the wait for the next tick.
    pub duration: Duration,
    /// Time spent draining the pre-tick queue.
    pub command_duration: Duration,
    /// Subset of command work submitted through [`CommandQueue::try_enqueue_content`].
    pub content_duration: Duration,
    /// Time inside simulation, including player and network updates.
    pub simulation_duration: Duration,
    /// Time spent delivering the final tick event.
    pub end_event_duration: Duration,
    /// Delay between the scheduled and actual start of the tick.
    pub scheduling_delay: Duration,
    /// Whether this tick ended after the next tick was due.
    pub missed_deadline: bool,
    /// Number of commands run in this tick.
    pub commands_run: usize,
    /// Commands waiting at the end of this tick.
    pub queue_depth: usize,
    /// Loaded non-player entities.
    pub entities: usize,
    /// Loaded terrain chunks.
    pub loaded_chunks: usize,
    /// Connected network players.
    pub players_online: usize,
}

impl TickMetrics {
    fn from_sample(sample: TickSample, content_duration: Duration) -> Self {
        Self {
            tick_count: sample.tick_count,
            duration: sample.duration,
            command_duration: sample.command_duration,
            content_duration,
            simulation_duration: sample.simulation_duration,
            end_event_duration: sample.end_event_duration,
            scheduling_delay: sample.scheduling_delay,
            missed_deadline: sample.missed_deadline,
            commands_run: sample.commands_run,
            queue_depth: sample.queue_depth,
            entities: sample.entities,
            loaded_chunks: sample.loaded_chunks,
            players_online: sample.players_online,
        }
    }
}

/// Fine geometric buckets (20 percent steps from 20 microseconds to about two
/// seconds) for tick percentiles. The coarse latency buckets cannot resolve
/// sub-millisecond ticks.
const TICK_BUCKETS_SECONDS: &[f64] = &[
    2e-05, 2.4e-05, 2.88e-05, 3.46e-05, 4.15e-05, 4.98e-05, 5.97e-05, 7.17e-05, 8.6e-05, 0.000103,
    0.000124, 0.000149, 0.000178, 0.000214, 0.000257, 0.000308, 0.00037, 0.000444, 0.000532,
    0.000639, 0.000767, 0.00092, 0.0011, 0.00132, 0.00159, 0.00191, 0.00229, 0.00275, 0.0033,
    0.00396, 0.00475, 0.0057, 0.00684, 0.0082, 0.00984, 0.0118, 0.0142, 0.017, 0.0204, 0.0245,
    0.0294, 0.0353, 0.0423, 0.0508, 0.061, 0.0731, 0.0878, 0.105, 0.126, 0.152, 0.182, 0.218,
    0.262, 0.315, 0.377, 0.453, 0.543, 0.652, 0.783, 0.939, 1.13, 1.35, 1.62, 1.95,
];

pub(crate) struct Ticks {
    commands: CommandQueue,
    latest: Arc<Mutex<TickWindow>>,
    sampler: Arc<RuntimeSampler>,
    registry: Registry,
    pub(crate) actors: crate::actors::Actors,
}

impl Ticks {
    pub(crate) fn new(capacity: NonZeroU16) -> Result<(Self, TickHooks), EngineError> {
        let (mut hooks, sender) = TickHooks::with_command_queue(capacity);
        let mut registry = Registry::default();
        let setup = |error| EngineError::Setup(Box::new(error));
        let rejected = registry
            .counter("atoll_tick_queue_full_total")
            .map_err(setup)?;
        let work = registry
            .histogram("atoll_tick_work_seconds", TICK_BUCKETS_SECONDS)
            .map_err(setup)?;
        let mut latency = |name| {
            registry
                .histogram(name, LATENCY_BUCKETS_SECONDS)
                .map_err(setup)
        };
        let total = latency("atoll_tick_seconds")?;
        let commands = latency("atoll_tick_commands_seconds")?;
        let content = latency("atoll_tick_content_seconds")?;
        let simulation = latency("atoll_tick_simulation_seconds")?;
        let end_event = latency("atoll_tick_end_event_seconds")?;
        let delay = latency("atoll_tick_scheduling_delay_seconds")?;
        let missed = registry
            .counter("atoll_tick_missed_deadlines_total")
            .map_err(setup)?;
        let players = registry.gauge("atoll_players").map_err(setup)?;
        let entities = registry.gauge("atoll_entities").map_err(setup)?;
        let chunks = registry.gauge("atoll_loaded_chunks").map_err(setup)?;
        let queue_depth = registry.gauge("atoll_tick_queue_depth").map_err(setup)?;
        let sampler = Arc::new(RuntimeSampler::new(&mut registry).map_err(setup)?);
        let actors = crate::actors::Actors::new(&mut registry).map_err(setup)?;
        let latest = Arc::new(Mutex::new(TickWindow::default()));
        let snapshot = Arc::clone(&latest);
        let content_ns = Arc::new(AtomicU64::default());
        let content_time = Arc::clone(&content_ns);
        hooks.observe(move |sample| {
            let tick = TickMetrics::from_sample(
                sample,
                Duration::from_nanos(content_time.swap(0, Relaxed)),
            );
            for (histogram, duration) in [
                (&total, tick.duration),
                (&work, tick.duration),
                (&commands, tick.command_duration),
                (&content, tick.content_duration),
                (&simulation, tick.simulation_duration),
                (&end_event, tick.end_event_duration),
                (&delay, tick.scheduling_delay),
            ] {
                if let Err(error) = histogram.observe(duration.as_secs_f64()) {
                    tracing::warn!(%error, "Could not record tick duration");
                }
            }
            missed.increment(u64::from(tick.missed_deadline));
            players.set(tick.players_online as f64);
            entities.set(tick.entities as f64);
            chunks.set(tick.loaded_chunks as f64);
            queue_depth.set(tick.queue_depth as f64);
            snapshot
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .record(tick, Instant::now());
        });
        Ok((
            Self {
                commands: CommandQueue {
                    sender,
                    rejected,
                    content_ns,
                    arena: None,
                },
                latest,
                sampler,
                registry,
                actors,
            },
            hooks,
        ))
    }
}

impl RunningEngine {
    /// Get a producer for this instance's bounded queue.
    pub fn commands(&self) -> CommandQueue {
        let mut commands = self.ticks.commands.clone();
        commands.arena = self.arena.as_ref().map(Arc::downgrade);
        commands
    }

    /// Copy the most recent completed tick without retaining a lock.
    pub fn metrics(&self) -> TickMetrics {
        self.ticks
            .latest
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .latest
    }

    /// Per-instance fixed-bucket tick histograms, counters and gauges. Process
    /// and network gauges refresh on [`Self::sample_runtime_metrics`].
    pub fn tick_registry(&self) -> &Registry {
        &self.ticks.registry
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Engine, EngineConfig};
    use pumpkin_core::plugin::{
        BoxFuture, EventPriority, EventRwHandler, server::server_tick_end::ServerTickEndEvent,
    };

    struct SlowEnd;

    impl EventRwHandler<ServerTickEndEvent> for SlowEnd {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            _: &'a mut ServerTickEndEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(tokio::time::sleep(Duration::from_millis(10)))
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn whole_tick_includes_final_callbacks() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let engine = Engine::start(EngineConfig {
            data_dir: dir.path().to_owned(),
            port: 0,
            online_mode: false,
            ..Default::default()
        })
        .await?;
        engine.server.plugin_manager.register_blocking(
            Arc::new(SlowEnd),
            EventPriority::Normal,
            None,
        );
        let observed = tokio::time::timeout(Duration::from_secs(5), async {
            let queue = engine.commands();
            queue
                .try_enqueue_content(|_| std::thread::sleep(Duration::from_millis(2)))?
                .wait()
                .await?;
            queue.try_enqueue(|_| ())?.wait().await?;
            engine.sample_runtime_metrics().await
        })
        .await;
        let rendered = engine.tick_registry().render_prometheus();
        engine.shutdown().await?;
        let sample = observed??;
        assert!(sample.end_event_ns >= 9_000_000);
        assert!(sample.tick_ns >= sample.end_event_ns);
        assert!(sample.tick_count >= 2 && sample.tps_milli > 0);
        assert_eq!((sample.players, sample.participants), (0, 0));
        assert_eq!(sample.pending_chunks, Some(0));
        assert_eq!(sample.outbound_queue_bytes, 0);
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        assert!(sample.rss_bytes > 0);
        assert!(rendered.contains(&format!(
            "atoll_process_resident_memory_bytes {}\n",
            sample.rss_bytes
        )));
        let content: f64 = rendered
            .lines()
            .find_map(|line| line.strip_prefix("atoll_tick_content_seconds_sum "))
            .ok_or("missing content histogram")?
            .parse()?;
        assert!(content >= 0.001);
        Ok(())
    }
}
