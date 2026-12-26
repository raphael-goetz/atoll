//! Builders who only have what a player has: commands, the wand and what the
//! server tells them.

mod furniture;
mod release;

use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        Mutex, OnceLock, Weak,
        atomic::{AtomicBool, Ordering::SeqCst},
    },
};

use atoll_ops::build::{
    Area, BuildAction, BuildEdit, BuildHost, HistoryEntry, LostSession, Placement, PreparedRun,
    ProjectRef, RUN_TOPIC, RunRequest, RunState,
};
use atoll_store::{
    WriteTransaction,
    backup::{BackupOptions, RecoveryKey, Repository},
};
use atoll_types::{ApiError, ErrorCode, InstanceId, OperationId};
use serde_json::json;
use tokio::sync::Notify;

use super::*;
use crate::{
    BuildNetwork, GameEvent, Hosting, Pending, Players, Settings, Slots, UnsavedProject,
    UnsavedReason, network::Timing,
};

/// Connects a bot wherever the host sends its player.
#[derive(Default)]
struct Crowd {
    host: OnceLock<Weak<BuildNetwork>>,
    staff: Mutex<HashMap<Uuid, (String, Principal)>>,
    bots: Mutex<HashMap<Uuid, Bot>>,
    told: Mutex<Vec<(Uuid, String)>>,
    records: Mutex<Vec<(String, GameEvent)>>,
    fail_audit: AtomicBool,
    /// Whether no lobby takes anybody.
    full: AtomicBool,
    /// Whose lobby does not answer.
    stuck: Mutex<Option<Uuid>>,
    news: Notify,
}

impl Players for Crowd {
    fn builder(&self, player: Uuid) -> std::result::Result<Principal, ApiError> {
        self.staff
            .lock()
            .unwrap()
            .get(&player)
            .map(|(_, principal)| principal.clone())
            .ok_or_else(|| ApiError::new(ErrorCode::Forbidden, "not linked"))
    }

    fn send(&self, player: Uuid, server: InstanceId) -> Pending<'_, bool> {
        Box::pin(async move {
            let host = self.host.get().and_then(Weak::upgrade).unwrap();
            let address = host
                .servers()
                .borrow()
                .iter()
                .find(|open| open.instance == server)
                .map(|open| open.address)
                .expect("the world is announced before a player is sent");
            let name = self.staff.lock().unwrap()[&player].0.clone();
            let options = BotOptions {
                observe_chunks: true,
                ..BotOptions::named(name)
            };
            let mut bot = Bot::connect(address, options).await.unwrap();
            bot.wait_for(|event| matches!(event, BotEvent::ChunkBatchFinished), WAIT)
                .await
                .unwrap();
            self.bots.lock().unwrap().insert(player, bot);
            true
        })
    }

    fn home(&self, player: Uuid) -> Pending<'_, bool> {
        Box::pin(async move {
            if self.full.load(SeqCst) {
                return false;
            }
            while *self.stuck.lock().unwrap() == Some(player) {
                sleep(Duration::from_millis(20)).await;
            }
            let bot = self.bots.lock().unwrap().remove(&player);
            let Some(bot) = bot else {
                return false;
            };
            // The connection may have ended before, and then they are gone too.
            if let Err(error) = bot.disconnect().await {
                tracing::warn!(%player, %error, "a client did not leave in order");
            }
            true
        })
    }

    fn record(&self, builder: &Principal, event: GameEvent) -> std::result::Result<(), ApiError> {
        if self.fail_audit.load(SeqCst) {
            return Err(ApiError::new(ErrorCode::Unavailable, "Audit unavailable"));
        }
        self.records
            .lock()
            .unwrap()
            .push((builder.id.clone(), event));
        Ok(())
    }

    fn tell(&self, player: Uuid, text: String) {
        self.told.lock().unwrap().push((player, text));
        self.news.notify_waiters();
    }
}

impl Crowd {
    fn join(&self, name: &str, principal: Principal) -> Uuid {
        let player = id(name);
        self.staff
            .lock()
            .unwrap()
            .insert(player, (name.into(), principal));
        player
    }

    fn bot(&self, player: Uuid) -> Bot {
        self.bots.lock().unwrap().remove(&player).unwrap()
    }

    /// How often a player was told something with this text.
    fn count(&self, player: Uuid, text: &str) -> usize {
        let told = self.told.lock().unwrap();
        told.iter()
            .filter(|(who, line)| *who == player && line.contains(text))
            .count()
    }

    /// Wait for a message with this text, and forget it and all before it.
    async fn hears(&self, player: Uuid, text: &str) -> Result<String> {
        let heard = timeout(WAIT, async {
            loop {
                let news = self.news.notified();
                {
                    let mut told = self.told.lock().unwrap();
                    if let Some(at) = told
                        .iter()
                        .position(|(who, line)| *who == player && line.contains(text))
                    {
                        let line = told[at].1.clone();
                        let mut index = 0;
                        told.retain(|(who, _)| {
                            index += 1;
                            *who != player || index > at + 1
                        });
                        return line;
                    }
                }
                let _ = timeout(Duration::from_millis(100), news).await;
            }
        })
        .await;
        heard.map_err(|_| format!("no \"{text}\" in {:?}", self.told.lock().unwrap()).into())
    }
}

impl Fixture {
    /// Change something about a map that is none of its blocks.
    fn change_metadata(&self, map: MapId) -> std::result::Result<(), ApiError> {
        let maps = MapStore::new(self.store.clone());
        let (head, mut metadata) = maps.read_metadata("local", "builder", map, "main")?;
        metadata.players.max += 1;
        maps.update_metadata("local", map, "main", head, &metadata)?;
        Ok(())
    }

    /// Give the builder rights to a map and to a region at its origin.
    fn allow(&self, map: MapId, world: &[MapAction], region: &[MapAction]) -> Result {
        let maps = MapStore::new(self.store.clone());
        let (head, mut metadata) = maps.read_metadata("local", "builder", map, "main")?;
        metadata.regions.insert(
            "keep".into(),
            ProtectedRegion {
                dimension: "minecraft:overworld".into(),
                shape: RegionShape::Cuboid {
                    bounds: MapBounds {
                        min: [0; 3],
                        max: [5; 3],
                    },
                },
                priority: 1,
                rules: Default::default(),
            },
        );
        maps.update_metadata("local", map, "main", head, &metadata)?;
        let grants = |actions: &[MapAction]| {
            [
                ("admin".to_owned(), [MapAction::Admin].into()),
                ("builder".to_owned(), actions.iter().copied().collect()),
            ]
            .into()
        };
        let policy = MapPolicy {
            map,
            version: 0,
            policy: Some(MapAccess {
                world: grants(world),
                regions: [("keep".to_owned(), grants(region))].into(),
            }),
        };
        self.store
            .write(|tx| Ok(policy.commit(tx, "local", "admin")?))?;
        Ok(())
    }

    fn backup(&self) -> Result {
        let folder = tempfile::tempdir()?;
        let repo = Repository::init(folder.path(), &RecoveryKey::generate()?.recipient())?;
        let options = BackupOptions {
            dedup_key: [7; 32].into(),
            max_bytes: None,
            created_at: None,
        };
        self.store.backup(&repo, &options)?;
        Ok(())
    }

    /// Back up, and restore into a new folder. `during` runs after the backup
    /// has listed its files and before it reads any of the store's.
    async fn restore_from_backup(&self, during: impl Future<Output = Result>) -> Result<Fixture> {
        fn options(created_at: u64) -> BackupOptions {
            BackupOptions {
                dedup_key: [7; 32].into(),
                max_bytes: None,
                created_at: Some(created_at),
            }
        }
        // The first file after the store snapshot. Pause at the reader so
        // the repository still contains only ordinary, intact objects.
        let data = self.root.path().join("catalog");
        std::fs::write(data.join("a-1"), b"marker")?;

        let folder = tempfile::tempdir()?;
        let key = RecoveryKey::generate()?;
        let repo = Repository::init(folder.path(), &key.recipient())?;
        let store = self.store.clone();
        let repo =
            tokio::task::spawn_blocking(move || store.backup(&repo, &options(1)).map(|_| repo))
                .await??;
        let (listed, ready) = tokio::sync::oneshot::channel();
        let (resume, paused) = tokio::sync::oneshot::channel();
        let store = self.store.clone();
        let backup = tokio::task::spawn_blocking(move || {
            let mut gate = Some((listed, paused));
            store
                .backup_observed(&repo, &options(2), &mut |path| {
                    if path == "a-1"
                        && let Some((listed, paused)) = gate.take()
                    {
                        let _ = listed.send(());
                        let _ = paused.blocking_recv();
                    }
                })
                .map(|_| repo)
        });
        timeout(4 * WAIT, ready).await??;
        during.await?;
        assert!(!backup.is_finished());
        resume.send(()).map_err(|()| "the backup ended early")?;
        let repo = backup.await??;

        let root = tempfile::tempdir()?;
        let target = root.path().join("catalog");
        repo.restore(None, &key, &target)?;
        let store = Store::open(&target)?;
        Ok(Fixture { store, root })
    }

    /// The state at the corner of an area in the branch's newest revision.
    async fn state(&self, map: MapId, area: Selection) -> Result<Option<u16>> {
        let host = self.host(map, Physics::default());
        let edit = host.edit(writer()).await?;
        let copied = edit
            .copy(area, Mask::Any, area.min(), Arc::default())
            .await?;
        drop(edit);
        let now = Instant::now();
        host.evict_idle(now).await?;
        host.evict_idle(now + GRACE).await?;
        Ok(copied.get([0, 0, 0]).map(|cell| cell.state))
    }
}

struct Stage {
    fixture: Fixture,
    crowd: Arc<Crowd>,
    host: Arc<BuildNetwork>,
    task: tokio::task::JoinHandle<()>,
}

impl Stage {
    async fn new() -> Result<Self> {
        Self::on(Fixture::new()?).await
    }

    /// Start a host on what an earlier one left behind.
    async fn on(fixture: Fixture) -> Result<Self> {
        Self::timed(fixture, Timing::default()).await
    }

    async fn timed(fixture: Fixture, timing: Timing) -> Result<Self> {
        // Says what keeps a world open. Shown for a test that fails.
        let _ = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::INFO)
            .with_test_writer()
            .try_init();
        let crowd = Arc::new(Crowd::default());
        let settings = Settings {
            // Inside the data directory, as `atoll up` has it.
            root: fixture.root.path().join("catalog/build"),
            scope: "local".into(),
            forwarding: None,
        };
        let host = BuildNetwork::timed(fixture.store.clone(), settings, crowd.clone(), timing)?;
        crowd.host.set(Arc::downgrade(&host)).unwrap();
        let running = host.clone();
        let task = tokio::spawn(async move { running.serve().await.unwrap() });
        // The host listens from the end of the outbox at its first poll.
        sleep(Duration::from_millis(100)).await;
        Ok(Self {
            fixture,
            crowd,
            host,
            task,
        })
    }

    /// Give a command and wait for the answer, at once or later.
    async fn say(&self, player: Uuid, command: &str, answer: &str) -> Result<String> {
        let now = self.host.command(player, command).await;
        if now.contains(answer) {
            return Ok(now);
        }
        assert!(
            now.is_empty() || now.starts_with("Opening"),
            "{command}: {now}"
        );
        self.crowd.hears(player, answer).await
    }

    async fn close(self) -> Result {
        self.task.abort();
        let _ = self.task.await;
        assert_eq!(self.host.close().await, Ok(()));
        Ok(())
    }

    /// End the host as a kill does: nothing is saved.
    async fn kill(self) -> Fixture {
        self.task.abort();
        let _ = self.task.await;
        self.fixture
    }

    async fn fill(&self, builder: Uuid, area: Selection, block: &str) -> Result {
        for (n, [x, y, z]) in [(1, area.min()), (2, area.max())] {
            self.say(builder, &format!("corner {n} {x} {y} {z}"), "Corner")
                .await?;
        }
        self.say(builder, &format!("fill {block}"), "Done: ")
            .await?;
        Ok(())
    }

    /// A project as the host itself has it.
    fn project(&self, map: MapId) -> Result<Project> {
        let branch = "main".into();
        Ok(self.host.project(&writer(), &ProjectRef { map, branch })?)
    }

    /// Plan or admit a fill through the API.
    async fn prepare(
        &self,
        map: MapId,
        area: Selection,
        admit: bool,
    ) -> std::result::Result<PreparedRun, ApiError> {
        let host = self.host.clone();
        let project = ProjectRef {
            map,
            branch: "main".into(),
        };
        let action = BuildAction::Edit {
            edit: BuildEdit::Fill {
                area: Area {
                    from: area.min(),
                    to: area.max(),
                },
                pattern: "glass".into(),
                mask: None,
            },
            file: None,
            seed: 0,
        };
        tokio::task::spawn_blocking(move || host.prepare(&writer(), &project, action, admit))
            .await
            .unwrap()
    }

    async fn history(&self, map: MapId) -> Result<Vec<HistoryEntry>> {
        let host = self.host.clone();
        let project = ProjectRef {
            map,
            branch: "main".into(),
        };
        Ok(tokio::task::spawn_blocking(move || host.history(&writer(), &project)).await??)
    }

    /// Copies of the world that the only session keeps.
    fn checkpoints(&self) -> Result<usize> {
        let folder = self.session()?.join("instance/world/.atoll/checkpoints");
        Ok(std::fs::read_dir(folder)?.count())
    }

    /// Commit the request that starts an admitted run, and wait for its end.
    async fn run(&self, run: OperationId) -> Result<RunState> {
        self.fixture
            .store
            .write(|tx| tx.append(RUN_TOPIC, RunRequest { run }))?;
        Ok(timeout(WAIT, async {
            loop {
                match self.host.run(&writer(), run).unwrap() {
                    RunState::Waiting | RunState::Running { .. } => {
                        sleep(Duration::from_millis(20)).await;
                    }
                    state => return state,
                }
            }
        })
        .await?)
    }

    /// What the store knows about a failed last save.
    async fn lost(&self, map: MapId) -> Result<LostSession> {
        let host = self.host.clone();
        let branch = "main".into();
        let project = ProjectRef { map, branch };
        Ok(tokio::task::spawn_blocking(move || host.unsaved(&writer(), &project)).await??)
    }

    /// The folder of the only session.
    fn session(&self) -> Result<PathBuf> {
        Ok(
            std::fs::read_dir(self.fixture.root.path().join("catalog/build"))?
                .next()
                .ok_or("no session")??
                .path(),
        )
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_failed_game_audit_leaves_the_edit_and_its_history_intact() -> Result {
    let stage = Stage::new().await?;
    let map = stage.fixture.create("Castle", Generator::Void)?;
    let builder = stage.crowd.join("Creator", writer());
    stage
        .say(builder, "open Castle", "You are in Castle.")
        .await?;
    let area = Selection::new([0, 70, 0], [1, 70, 0]);
    stage.fill(builder, area, "stone").await?;
    stage.crowd.fail_audit.store(true, SeqCst);
    for command in ["undo", "fill dirt"] {
        stage.say(builder, command, "audit record").await?;
        let history = stage.history(map).await?;
        assert_eq!(history.len(), 1);
        assert!(!history[0].undone);
        let edit = stage.project(map)?.edit(writer()).await?;
        let cells = edit
            .copy(area, Mask::Any, area.min(), Arc::default())
            .await?;
        assert_eq!(cells.get([0, 0, 0]).unwrap().state, STONE);
    }
    // A later undo is allowed, but a failed redo leaves the undo in place.
    stage.crowd.fail_audit.store(false, SeqCst);
    stage.say(builder, "undo", "Edit 1 undone").await?;
    stage.crowd.fail_audit.store(true, SeqCst);
    stage.say(builder, "redo", "audit record").await?;
    assert!(stage.history(map).await?[0].undone);
    let edit = stage.project(map)?.edit(writer()).await?;
    let cells = edit
        .copy(area, Mask::Any, area.min(), Arc::default())
        .await?;
    assert_eq!(cells.get([0, 0, 0]).unwrap().state, 0);
    drop(edit);
    stage.close().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_masked_fill_refuses_to_follow_a_block_moved_after_review() -> Result {
    use atoll_ops::{
        AuditEvent, AuditSink, Call, Context, Mode, Registry, WriteServices, build::Builds,
    };

    struct Audit;
    impl AuditSink for Audit {
        fn record(
            &self,
            _: &mut atoll_store::WriteTx,
            _: &AuditEvent<'_>,
        ) -> std::result::Result<(), ApiError> {
            Ok(())
        }
    }

    let stage = Stage::new().await?;
    let store = stage.fixture.store.clone();
    let mut caller = writer();
    caller.scope = "network:01ARZ3NDEKTSV4RRFFQ69G5FAV".into();
    let maps = MapStore::new(store.clone());
    let initial = maps.stage_new(Generator::Void)?;
    let map = store.write(|tx| Ok(maps.create(tx, &caller.scope, "Castle", None, &initial)?.id))?;
    let project = stage.host.project(
        &caller,
        &ProjectRef {
            map,
            branch: "main".into(),
        },
    )?;
    let edit = project.edit(caller.clone()).await?;
    let (a, b) = ([0, 70, 0], [1, 70, 0]);
    edit.set_block(a, STONE).await?;

    let registry = Registry::standard()?;
    let ctx = Context::new(caller)
        .with_service(WriteServices::new(store, Audit))
        .with_service(Builds(stage.host.clone()));
    let mut call = Call {
        input: json!({
            "map": map,
            "edit": {
                "action": "fill", "area": {"from": a, "to": b},
                "pattern": "gold_block", "mask": "stone",
            },
        }),
        mode: Mode::Plan,
        plan_id: None,
    };
    let plan = registry.dispatch(&ctx, "build.edit", call.clone()).await?;
    let plan: atoll_ops::Plan = serde_json::from_value(plan)?;
    assert_eq!(plan.impact.changes["effect"]["blocks"], 1);
    // Both positions are in the same chunk. Only the identity of the
    // affected cell changes, leaving every count in the preview intact.
    edit.set_block(a, 0).await?;
    edit.set_block(b, STONE).await?;
    call.mode = Mode::Apply;
    call.plan_id = Some(plan.plan_id);
    let error = registry
        .dispatch(&ctx, "build.edit", call)
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    let cells = edit
        .copy(Selection::new(a, b), Mask::Any, a, Arc::default())
        .await?;
    assert_eq!(cells.get([0, 0, 0]).unwrap().state, 0);
    assert_eq!(cells.get([1, 0, 0]).unwrap().state, STONE);
    drop(edit);
    stage.close().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_builder_works_with_the_wand_and_commands_while_another_watches() -> Result {
    let stage = Stage::new().await?;
    let map = stage.fixture.create("Old Town", Generator::Flat)?;
    let builder = stage.crowd.join("Creator", writer());
    let watcher = stage
        .crowd
        .join("Reader", Principal::new("viewer", ["maps.read"]));

    // Without an account nobody gets in, not even to look.
    let stranger = id("Stranger");
    stage
        .say(stranger, "open \"Old Town\"", "Link your staff account")
        .await?;
    stage.say(builder, "fill stone", "Open a project").await?;
    stage.say(builder, "list", "Old Town (main)").await?;
    stage.say(builder, "open Castle", "no project").await?;
    stage
        .say(builder, "open \"Old Town\"", "You are in Old Town.")
        .await?;
    stage
        .say(watcher, "open \"Old Town\"", "as a visitor")
        .await?;
    let mut bot = stage.crowd.bot(builder);
    let mut other = stage.crowd.bot(watcher);
    stage.say(watcher, "wand", "not build").await?;

    // Two clicks on the ground select, and neither changes a block.
    stage.say(builder, "fill stone", "Set two corners").await?;
    stage
        .say(builder, "wand", "Left click sets corner 1")
        .await?;
    let [x, y, z] = bot.position().map(|n| n.floor() as i32);
    let (first, second) = ([x + 1, y - 1, z], [x + 3, y - 1, z + 1]);
    bot.dig(first, 1).await?;
    let text = stage.crowd.hears(builder, "Corner 1").await?;
    assert!(
        text.contains(&format!("{} {} {}", first[0], first[1], first[2])),
        "{text}"
    );
    bot.use_item_on(second, 1).await?;
    let text = stage.crowd.hears(builder, "Corner 2").await?;
    assert!(text.contains("3 x 1 x 2, 6 blocks"), "{text}");

    // Lift the area off the ground, so that it is known to be air.
    stage.say(builder, "shift 3 up", "6 blocks").await?;
    let area = Selection::new([first[0], y + 2, first[2]], [second[0], y + 2, second[2]]);
    stage
        .say(builder, "fill white_wool", "Done: 6 changes, edit 1")
        .await?;
    let wool = state_from_name("minecraft:white_wool").ok_or("unknown state")?;
    sees(&mut other, area, wool).await?;
    // The mask matches nothing here.
    stage
        .say(builder, "fill stone dirt", "Nothing had to change")
        .await?;
    stage
        .say(builder, "fill stnoe", "character 1: unknown block")
        .await?;
    stage
        .say(builder, "undo", "Edit 1 undone: 6 changes")
        .await?;
    sees(&mut other, area, 0).await?;
    stage
        .say(builder, "redo", "Edit 1 repeated: 6 changes")
        .await?;
    sees(&mut other, area, wool).await?;

    // Cut and paste leave the area empty and fill a turned one.
    stage.say(builder, "cut", "Done: 6 changes").await?;
    sees(&mut other, area, 0).await?;
    stage
        .say(builder, "paste turn 1 noair", "Done: 6 changes")
        .await?;
    stage.say(builder, "history", "Your last edits").await?;

    // A cube of 33 blocks is more than one builder writes by accident.
    stage.say(builder, "area", "6 blocks").await?;
    stage.say(builder, "grow 30 east", "33 x 1 x 2").await?;
    stage.say(builder, "grow 31 south", "33 x 1 x 33").await?;
    stage
        .say(builder, "grow 32 up", "33 x 33 x 33, 35,937 blocks")
        .await?;
    let asked = stage.say(builder, "fill stone", "/build confirm").await?;
    assert!(asked.contains("35,937 blocks"), "{asked}");
    stage.say(builder, "cancel", "Nothing was changed").await?;
    stage.say(builder, "confirm", "nothing to confirm").await?;
    stage.say(builder, "fill stone", "/build confirm").await?;
    stage.say(builder, "confirm", "Done: ").await?;
    stage.say(builder, "undo", "undone").await?;

    // A ball at the block under the builder's eyes is one edit.
    bot.look(0.0, 90.0).await?;
    // The view travels on the bot's connection, the command does not.
    let project = ProjectRef {
        map,
        branch: "main".into(),
    };
    let open = stage.host.project(&writer(), &project)?;
    let engine = open.edit(writer()).await?.engine;
    timeout(WAIT, async {
        while engine
            .builder_pose(builder)
            .is_none_or(|pose| pose.pitch < 90.0)
        {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await?;
    drop(engine);
    let before = stage.say(builder, "ball 1 gold_block", "Done: ").await?;
    assert!(!before.contains("Done: 0"), "{before}");
    let undone = stage.say(builder, "undo", "undone").await?;
    let changes = |text: &str| {
        text.split_ascii_whitespace()
            .find_map(|word| word.parse::<u64>().ok().filter(|n| *n < 20))
    };
    assert_eq!(
        changes(before.split_once("Done:").ok_or("no count")?.1),
        changes(undone.split_once("undone:").ok_or("no count")?.1)
    );

    // Leaving saves the world, and its history is still there afterwards.
    stage
        .crowd
        .bots
        .lock()
        .unwrap()
        .extend([(builder, bot), (watcher, other)]);
    stage.say(builder, "leave", "Back to the lobby").await?;
    stage.say(watcher, "leave", "Back to the lobby").await?;

    // Entering and every bulk edit are on record, with who, where and what.
    {
        let records = stage.crowd.records.lock().unwrap();
        let opened: Vec<_> = records
            .iter()
            .filter(|(_, event)| event.operation == "build.open")
            .map(|(who, event)| (who.as_str(), event.details["role"].as_str().unwrap()))
            .collect();
        assert_eq!(opened, [("builder", "builder"), ("viewer", "visitor")]);
        assert!(records.iter().all(|(_, event)| event.project == project));
        let (who, first) = records
            .iter()
            .find(|(_, event)| event.operation == "build.edit")
            .ok_or("no record of an edit")?;
        assert_eq!((who.as_str(), &first.error), ("builder", &None));
        assert_eq!(
            first.details,
            json!({
                "kind": "fill", "min": area.min(), "max": area.max(), "blocks": 6,
                "displays": 0, "result": "done", "number": 1, "changed": 6, "left": 0,
            })
        );
        let kinds: Vec<_> = records
            .iter()
            .filter_map(|(_, event)| event.details["kind"].as_str())
            .collect();
        for kind in ["undo", "redo", "clear", "paste"] {
            assert!(kinds.contains(&kind), "{kind} is missing in {kinds:?}");
        }
    }
    stage.close().await
}

/// A chest with an item and a turned display, one block apart.
fn furnished() -> Result<Clipboard> {
    let chest = b"\x0a\x09\0\x05Items\x0a\0\0\0\x01\x01\0\x04Slot\x03\
\x08\0\x02id\0\x11minecraft:diamond\x03\0\x05count\0\0\0\x02\0\
\x08\0\x02id\0\x0fminecraft:chest\0";
    let north = "minecraft:chest[facing=north,type=single,waterlogged=false]";
    let state = state_from_name(north).ok_or("unknown state")?;
    let nbt = b"\x0a\x08\0\x02id\0\x17minecraft:block_display\0";
    let display = Display {
        id: Uuid::from_u128(1),
        position: [1.5, 0.25, 0.5],
        yaw: 90.0,
        pitch: 0.0,
        data: Arc::from(&nbt[..]),
        mirrors: true,
        stacked: false,
    };
    let cells = vec![
        Some(Cell::with_entity(state, chest.to_vec())),
        Some(Cell::default()),
        Some(Cell::plain(STONE)),
    ];
    Ok(Clipboard::new([3, 1, 1], [0; 3], cells, vec![display])?)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn an_exported_area_is_pasted_turned_and_undone_through_the_operations() -> Result {
    let stage = Stage::new().await?;
    let map = stage.fixture.create("Gallery", Generator::Void)?;
    let project = ProjectRef {
        map,
        branch: "main".into(),
    };
    let source = Selection::new([0, 60, 0], [2, 60, 0]);
    let open = stage.host.project(&writer(), &project)?;
    let edit = open.edit(writer()).await?;
    let paste = |clipboard: Clipboard, origin| Operation::Paste {
        clipboard: Arc::new(clipboard),
        origin,
        transform: Transform::IDENTITY,
        air: true,
    };
    let first = plan(&edit, source, paste(furnished()?, source.min())).await?;
    let first = edit.prepare(first, Arc::default()).await?;
    let first = edit.apply(first, Arc::default()).await?;
    assert_eq!((first.changed, first.conflicts.len()), (3, 0));

    // The origin lies two blocks before the area, so the file has an offset.
    let (host, target) = (stage.host.clone(), project.clone());
    let exported = tokio::task::spawn_blocking(move || {
        let area = Area {
            from: source.min(),
            to: source.max(),
        };
        host.export(&writer(), &target, area, [-2, 60, 0])
    })
    .await??;
    assert!(exported.notes.is_empty(), "{:?}", exported.notes);
    let origin = [100, 70, 100];
    let action = BuildAction::Edit {
        edit: BuildEdit::Schematic {
            asset: "demo:schematics/chest.schem".into(),
            to: origin,
            placement: Placement {
                turns: 1,
                ..Placement::default()
            },
        },
        file: Some(Arc::new(exported.bytes)),
        seed: 0,
    };
    let (host, target) = (stage.host.clone(), project.clone());
    let prepared =
        tokio::task::spawn_blocking(move || host.prepare(&writer(), &target, action, true))
            .await??;
    let run = prepared.run.ok_or("the run does not wait")?;
    // East of the origin becomes south of it.
    assert_eq!(prepared.effect.area, Some([[100, 70, 102], [100, 70, 104]]));
    assert_eq!((prepared.effect.blocks, prepared.effect.displays), (2, 1));
    assert!(matches!(stage.host.run(&writer(), run)?, RunState::Waiting));
    let outsider = Principal::new("other", ["maps.read", "maps.write"]);
    assert_eq!(
        stage.host.run(&outsider, run).unwrap_err().code,
        ErrorCode::NotFound
    );
    // Only the committed request starts it, and a repeated one changes nothing.
    for _ in 0..2 {
        stage
            .fixture
            .store
            .write(|tx| tx.append(RUN_TOPIC, RunRequest { run }))?;
    }
    let state = timeout(WAIT, async {
        loop {
            match stage.host.run(&writer(), run).unwrap() {
                RunState::Waiting | RunState::Running { .. } => {
                    sleep(Duration::from_millis(20)).await;
                }
                state => return state,
            }
        }
    })
    .await?;
    let RunState::Done {
        number: Some(number),
        changed: 3,
        left: 0,
    } = state
    else {
        return Err(format!("{state:?}").into());
    };

    // The copy is the original turned by a quarter, contents included.
    let turned = Selection::new([100, 70, 102], [100, 70, 104]);
    let copied = edit
        .copy(turned, Mask::Any, turned.min(), Arc::default())
        .await?;
    let original = edit
        .copy(source, Mask::Any, source.min(), Arc::default())
        .await?;
    let chest = copied.get([0, 0, 0]).ok_or("no chest")?;
    let east = "minecraft:chest[facing=east,type=single,waterlogged=false]";
    assert_eq!(Some(chest.state), state_from_name(east));
    assert!(chest.extra.is_some(), "the chest is empty");
    assert_eq!(
        chest.extra,
        original.get([0, 0, 0]).ok_or("no original")?.extra
    );
    assert_eq!(copied.get([0, 0, 2]).map(|cell| cell.state), Some(STONE));
    let [display] = copied.displays() else {
        return Err("no display".into());
    };
    assert_eq!(display.position, [0.5, 0.25, 1.5]);
    assert_eq!(display.yaw, 180.0);
    assert_eq!(display.data, original.displays()[0].data);

    let back = edit.undo(number, Arc::default()).await?;
    assert_eq!((back.changed, back.conflicts.len()), (3, 0));
    let empty = edit
        .copy(turned, Mask::Any, turned.min(), Arc::default())
        .await?;
    assert!(empty.displays().is_empty());
    assert!((0..3).all(|z| empty.get([0, 0, z]).is_some_and(|cell| cell.state == 0)));
    drop(edit);
    stage.close().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_world_left_by_a_stopped_host_opens_from_its_last_revision() -> Result {
    let stage = Stage::new().await?;
    let map = stage.fixture.create("Castle", Generator::Void)?;
    let maps = MapStore::new(stage.fixture.store.clone());
    // As a host leaves it that was killed.
    maps.open_workspace("local", map, "main")?;
    let builder = stage.crowd.join("Creator", writer());
    stage
        .say(builder, "open Castle", "You are in Castle.")
        .await?;
    stage.say(builder, "leave", "Back to the lobby").await?;
    stage.close().await?;
    assert_eq!(maps.writer_generation("local", map, "main")?, None);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_failed_last_save_is_reported_and_waits_for_an_operator() -> Result {
    let stage = Stage::new().await?;
    let map = stage.fixture.create("Castle", Generator::Void)?;
    let builder = stage.crowd.join("Creator", writer());
    stage
        .say(builder, "open Castle", "You are in Castle.")
        .await?;
    let area = Selection::new([0, 70, 0], [1, 70, 0]);
    stage.fill(builder, area, "stone").await?;
    let folder = stage.session()?;
    // The engine refuses to save a world that carries another generation.
    std::fs::write(folder.join("instance/world/.atoll/generation"), "999")?;
    stage.say(builder, "leave", "Back to the lobby").await?;
    let lost = stage.host.close().await.unwrap_err();
    assert_eq!(
        lost,
        [UnsavedProject {
            name: "Castle".into(),
            branch: "main".into(),
            folder: folder.clone(),
            // The save was tried. A world that does not close has the other
            // reason, and must not pass for one whose save failed.
            reason: UnsavedReason::SaveFailed,
        }]
    );

    // Neither this host nor a later one takes the branch over.
    let stage = Stage::on(stage.kill().await).await?;
    let builder = stage.crowd.join("Creator", writer());
    stage.say(builder, "open Castle", "build.abandon").await?;
    // Nor can anybody else change it, and the refusal says who decides.
    let refused = stage.fixture.change_metadata(map).err().ok_or("changed")?;
    assert!(refused.message.contains("build.abandon"), "{refused:?}");
    let project = ProjectRef {
        map,
        branch: "main".into(),
    };
    let (host, target) = (stage.host.clone(), project.clone());
    let session = tokio::task::spawn_blocking(move || host.unsaved(&writer(), &target)).await??;
    assert_eq!(
        stage
            .fixture
            .root
            .path()
            .join("catalog")
            .join(&session.folder)
            .canonicalize()?,
        folder.canonicalize()?
    );
    let maps = MapStore::new(stage.fixture.store.clone());
    stage
        .fixture
        .store
        .write(|tx| Ok(maps.abandon_session(tx, "local", map, "main", session.generation)?))?;
    stage
        .say(builder, "open Castle", "You are in Castle.")
        .await?;
    assert!(folder.join("instance/world").is_dir(), "the files are gone");
    let world = folder.join("instance/world");
    let archive = crate::recovery_archive(&world)?;
    let restored = maps.stage_zip(archive.reopen()?)?;
    let chunk = maps
        .chunk(
            restored.id(),
            crate::OVERWORLD,
            atoll_world::chunk::ChunkKind::Terrain,
            0,
            0,
        )?
        .into_data()?;
    let floor = chunk.sections[&4].blocks.as_ref().unwrap();
    assert_eq!(floor.get(0, 6, 0).unwrap().name, "minecraft:stone");
    assert_eq!(floor.get(1, 6, 0).unwrap().name, "minecraft:stone");
    assert_eq!(
        std::fs::read_to_string(world.join(".atoll/generation"))?,
        "999"
    );
    std::fs::create_dir(world.join(crate::journal::FOLDER))?;
    assert!(matches!(
        crate::recovery_archive(&world),
        Err(Error::Recovery)
    ));
    stage.say(builder, "leave", "Back to the lobby").await?;
    stage.close().await
}

/// A host that does not wait long for worlds that are still in use.
const HASTY: Timing = Timing {
    interval: Duration::from_secs(300),
    patience: Duration::from_secs(1),
};

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_world_that_is_still_in_use_is_saved_when_the_host_stops() -> Result {
    let stage = Stage::timed(Fixture::new()?, HASTY).await?;
    let map = stage.fixture.create("Castle", Generator::Void)?;
    let builder = stage.crowd.join("Creator", writer());
    stage
        .say(builder, "open Castle", "You are in Castle.")
        .await?;
    let area = Selection::new([0, 70, 0], [1, 70, 0]);
    stage.fill(builder, area, "stone").await?;
    // Whoever holds the engine keeps the world from closing.
    let project = stage.project(map)?;
    let held = project.edit(writer()).await?;
    stage.task.abort();
    assert_eq!(stage.host.close().await, Ok(()));
    let maps = MapStore::new(stage.fixture.store.clone());
    assert_eq!(maps.writer_generation("local", map, "main")?, None);

    // Nothing opens or runs any more.
    let answer = stage.host.command(builder, "open Castle").await;
    assert!(answer.contains("stopping"), "{answer}");
    let error = stage.prepare(map, area, true).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::Unavailable);
    drop(held);
    let fixture = stage.kill().await;
    assert_eq!(fixture.state(map, area).await?, Some(STONE));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_world_in_use_that_cannot_be_saved_waits_for_an_operator() -> Result {
    let stage = Stage::timed(Fixture::new()?, HASTY).await?;
    let map = stage.fixture.create("Castle", Generator::Void)?;
    let held = stage.project(map)?.edit(writer()).await?;
    let folder = stage.session()?;
    std::fs::write(folder.join("instance/world/.atoll/generation"), "999")?;
    let lost = stage.host.close().await.unwrap_err();
    assert_eq!(lost.len(), 1);
    assert_eq!(
        (&lost[0].folder, lost[0].reason),
        (&folder, UnsavedReason::StillInUse)
    );
    drop(held);
    let stage = Stage::on(stage.kill().await).await?;
    let builder = stage.crowd.join("Creator", writer());
    stage.say(builder, "open Castle", "build.abandon").await?;
    stage.close().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_player_in_the_world_does_not_keep_a_stopping_host_from_saving() -> Result {
    // So long that the test fails if the host waits for the player at all. A
    // save itself can take many seconds on a busy disk.
    let timing = Timing {
        patience: Duration::from_secs(3600),
        ..Timing::default()
    };
    let stage = Stage::timed(Fixture::new()?, timing).await?;
    let map = stage.fixture.create("Castle", Generator::Void)?;
    let builder = stage.crowd.join("Creator", writer());
    stage
        .say(builder, "open Castle", "You are in Castle.")
        .await?;
    let area = Selection::new([0, 70, 0], [1, 70, 0]);
    stage.fill(builder, area, "stone").await?;
    stage.task.abort();
    let closed = timeout(Duration::from_secs(300), stage.host.close()).await?;
    assert_eq!(closed, Ok(()));
    let fixture = stage.kill().await;
    assert_eq!(fixture.state(map, area).await?, Some(STONE));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_stopping_host_cancels_an_undo_in_the_game() -> Result {
    let stage = Stage::new().await?;
    let map = stage.fixture.create("Castle", Generator::Void)?;
    let builder = stage.crowd.join("Creator", writer());
    stage
        .say(builder, "open Castle", "You are in Castle.")
        .await?;
    let area = Selection::new([0, 70, 0], [255, 73, 255]);
    for (n, [x, y, z]) in [(1, area.min()), (2, area.max())] {
        stage
            .say(builder, &format!("corner {n} {x} {y} {z}"), "Corner")
            .await?;
    }
    stage
        .say(builder, "fill stone", "/build confirm writes it")
        .await?;
    stage.say(builder, "confirm", "Done: ").await?;
    assert_eq!(stage.host.command(builder, "undo").await, "");
    stage.task.abort();
    assert_eq!(stage.host.close().await, Ok(()));
    let history = stage.history(map).await?;
    assert_eq!(history.len(), 1);
    assert!(!history[0].undone, "the undo ran to its end");
    let fixture = stage.kill().await;
    assert_eq!(fixture.state(map, area).await?, Some(STONE));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_last_save_that_fails_while_the_signal_arrives_is_reported() -> Result {
    let stage = Stage::new().await?;
    let map = stage.fixture.create("Castle", Generator::Void)?;
    let project = stage.project(map)?;
    drop(project.edit(writer()).await?);
    let folder = stage.session()?;
    std::fs::write(folder.join("instance/world/.atoll/generation"), "999")?;
    // Nobody tells the network about this failure, as when `atoll up` drops
    // the loop that asked for the save.
    stage.task.abort();
    let (now, grace) = (Instant::now(), Duration::from_secs(60));
    assert!(project.evict_idle(now).await?.is_none());
    assert!(project.evict_idle(now + grace).await.is_err());
    let lost = stage.host.close().await.unwrap_err();
    assert_eq!(lost.len(), 1);
    assert_eq!(
        (&lost[0].folder, lost[0].reason),
        (&folder, UnsavedReason::SaveFailed)
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_restart_frees_the_projects_of_a_killed_host() -> Result {
    let stage = Stage::new().await?;
    let map = stage.fixture.create("Castle", Generator::Void)?;
    let builder = stage.crowd.join("Creator", writer());
    stage
        .say(builder, "open Castle", "You are in Castle.")
        .await?;
    let refused = stage.fixture.change_metadata(map).err().ok_or("changed")?;
    assert!(refused.message.contains("open in a build session"));
    let fixture = stage.kill().await;
    assert!(fixture.change_metadata(map).is_err());
    // Nobody enters the project.
    let stage = Stage::on(fixture).await?;
    stage.fixture.change_metadata(map)?;
    stage.close().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_backup_succeeds_after_a_save_and_after_a_kill() -> Result {
    let stage = Stage::new().await?;
    stage.fixture.create("Castle", Generator::Void)?;
    let builder = stage.crowd.join("Creator", writer());
    stage
        .say(builder, "open Castle", "You are in Castle.")
        .await?;
    let interval = Duration::from_secs(300);
    let mut now = Instant::now();
    for x in 0..3 {
        stage
            .fill(
                builder,
                Selection::new([x, 70, 0], [x, 70, 0]),
                "white_wool",
            )
            .await?;
        now += interval;
        stage.host.save_due(now, interval).await;
        assert_eq!(stage.checkpoints()?, 1);
        stage.fixture.backup()?;
    }
    stage
        .fill(builder, Selection::new([9, 70, 0], [9, 70, 0]), "stone")
        .await?;
    let fixture = stage.kill().await;
    fixture.backup()?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_backup_that_a_save_overlaps_is_restored_with_the_last_saved_work() -> Result {
    let stage = Stage::new().await?;
    let map = stage.fixture.create("Castle", Generator::Void)?;
    let builder = stage.crowd.join("Creator", writer());
    stage
        .say(builder, "open Castle", "You are in Castle.")
        .await?;
    let interval = Duration::from_secs(300);
    let now = Instant::now();
    let saved = Selection::new([0, 70, 0], [1, 70, 0]);
    let unsaved = Selection::new([0, 71, 0], [1, 71, 0]);
    stage.fill(builder, saved, "stone").await?;
    stage.host.save_due(now + interval, interval).await;
    stage.fill(builder, unsaved, "stone").await?;

    let current = stage.session()?.join("instance/world/.atoll/CURRENT");
    let listed = std::fs::read_to_string(&current)?;
    let restored = stage
        .fixture
        .restore_from_backup(async {
            stage.host.save_due(now + 2 * interval, interval).await;
            // The checkpoint that the backup could have listed is gone.
            assert_ne!(std::fs::read_to_string(&current)?, listed);
            assert_eq!(stage.checkpoints()?, 1);
            Ok(())
        })
        .await?;
    stage.close().await?;

    assert!(!restored.root.path().join("catalog/build").exists());
    let maps = MapStore::new(restored.store.clone());
    assert!(maps.writer_generation("local", map, "main")?.is_some());
    let stage = Stage::on(restored).await?;
    assert_eq!(maps.writer_generation("local", map, "main")?, None);
    let builder = stage.crowd.join("Creator", writer());
    stage
        .say(builder, "open Castle", "You are in Castle.")
        .await?;
    let edit = stage.project(map)?.edit(writer()).await?;
    for (area, state) in [(saved, STONE), (unsaved, 0)] {
        let copied = edit
            .copy(area, Mask::Any, area.min(), Arc::default())
            .await?;
        assert_eq!(copied.get([0, 0, 0]).map(|cell| cell.state), Some(state));
    }
    drop(edit);
    stage.close().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_failed_session_can_be_given_up_after_a_restore() -> Result {
    let stage = Stage::new().await?;
    let map = stage.fixture.create("Castle", Generator::Void)?;
    let edit = stage.project(map)?.edit(writer()).await?;
    let folder = stage.session()?;
    std::fs::write(folder.join("instance/world/.atoll/generation"), "999")?;
    drop(edit);
    assert_eq!(stage.host.close().await.unwrap_err().len(), 1);
    assert!(stage.lost(map).await?.kept);
    let restored = stage.fixture.restore_from_backup(async { Ok(()) }).await?;
    drop(stage.kill().await);

    let stage = Stage::on(restored).await?;
    let builder = stage.crowd.join("Creator", writer());
    stage.say(builder, "open Castle", "build.abandon").await?;
    let lost = stage.lost(map).await?;
    assert!(!lost.kept, "{lost:?}");
    let maps = MapStore::new(stage.fixture.store.clone());
    stage
        .fixture
        .store
        .write(|tx| Ok(maps.abandon_session(tx, "local", map, "main", lost.generation)?))?;
    stage
        .say(builder, "open Castle", "You are in Castle.")
        .await?;
    stage.close().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn failed_saves_leave_no_more_than_one_copy() -> Result {
    let stage = Stage::new().await?;
    let map = stage.fixture.create("Castle", Generator::Void)?;
    let project = stage.project(map)?;
    let held = project.edit(writer()).await?;
    // Past the size that a revision can hold, and another world each time.
    let filler = stage.session()?.join("instance/world/filler");
    std::fs::File::create(&filler)?.set_len((1 << 30) + 1)?;
    let other = stage.session()?.join("instance/world/other");
    for n in 0..3_u8 {
        std::fs::write(&other, [n])?;
        let error = project.save().await.unwrap_err();
        assert!(
            error.to_string().contains("world size limit exceeded"),
            "{error}"
        );
        assert_eq!(stage.checkpoints()?, 1);
    }
    std::fs::remove_file(filler)?;
    assert!(project.save().await?.is_some());
    assert_eq!(stage.checkpoints()?, 1);
    drop(held);
    stage.close().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn the_timer_of_the_host_saves_an_open_world() -> Result {
    let timing = Timing {
        interval: Duration::from_secs(1),
        ..Timing::default()
    };
    let stage = Stage::timed(Fixture::new()?, timing).await?;
    let map = stage.fixture.create("Castle", Generator::Void)?;
    let builder = stage.crowd.join("Creator", writer());
    stage
        .say(builder, "open Castle", "You are in Castle.")
        .await?;
    let area = Selection::new([0, 70, 0], [1, 70, 0]);
    stage.fill(builder, area, "stone").await?;
    // Nobody asks for a save. The index knows when one had the edit.
    let branch = ("local".into(), map.to_string(), "main".into());
    timeout(WAIT, async {
        loop {
            let rows = stage
                .fixture
                .store
                .read(|tx| atoll_store::edits::list(tx, &branch))
                .unwrap();
            if rows.iter().any(|(_, row)| row.published) {
                break;
            }
            sleep(Duration::from_millis(100)).await;
        }
    })
    .await?;
    let fixture = stage.kill().await;
    MapStore::new(fixture.store.clone()).retire_writers("local")?;
    assert_eq!(fixture.state(map, area).await?, Some(STONE));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn the_ninth_project_is_refused_with_the_limit() -> Result {
    let stage = Stage::new().await?;
    let mut held = Vec::new();
    for n in 0..8 {
        let map = stage
            .fixture
            .create(&format!("Plot {n}"), Generator::Void)?;
        held.push(stage.project(map)?.edit(writer()).await?);
    }
    stage.fixture.create("Castle", Generator::Void)?;
    let builder = stage.crowd.join("Creator", writer());
    stage
        .say(builder, "open Castle", "8 build projects are open")
        .await?;
    drop(held);
    stage.close().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn plans_open_two_worlds_per_account_and_none_without_edit_access() -> Result {
    let stage = Stage::new().await?;
    let area = Selection::new([0, 70, 0], [1, 70, 0]);
    let mut maps = Vec::new();
    for name in ["One", "Two", "Three", "Closed"] {
        maps.push(stage.fixture.create(name, Generator::Void)?);
    }
    let [one, two, three, closed] = maps[..] else {
        return Err("four maps".into());
    };
    let store = MapStore::new(stage.fixture.store.clone());
    use MapAction::Read;
    stage.fixture.allow(closed, &[Read], &[Read])?;
    for admit in [false, true] {
        let error = stage.prepare(closed, area, admit).await.unwrap_err();
        assert_eq!(error.code, ErrorCode::Forbidden);
    }
    assert_eq!(store.writer_generation("local", closed, "main")?, None);

    stage.prepare(one, area, false).await?;
    stage.prepare(two, area, false).await?;
    let error = stage.prepare(three, area, false).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    assert!(error.message.contains("because of your plans"), "{error:?}");
    assert_eq!(store.writer_generation("local", three, "main")?, None);
    // The same world again is no further one, and an edit that starts is a use.
    stage.prepare(two, area, false).await?;
    let run = stage.prepare(one, area, true).await?.run.ok_or("no run")?;
    assert!(stage.prepare(three, area, false).await.is_err());
    assert!(matches!(stage.run(run).await?, RunState::Done { .. }));
    stage.prepare(three, area, false).await?;
    stage.close().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn refused_applies_open_two_worlds_per_account() -> Result {
    let stage = Stage::new().await?;
    let area = Selection::new([0, 70, 0], [1, 70, 0]);
    let one = stage.fixture.create("One", Generator::Void)?;
    let two = stage.fixture.create("Two", Generator::Void)?;
    let three = stage.fixture.create("Three", Generator::Void)?;
    // An apply is prepared before its plan is looked up, and cancelled when
    // the plan is stale or does not exist. The last one finds its world open.
    for map in [one, two, one] {
        let run = stage.prepare(map, area, true).await?.run.ok_or("no run")?;
        stage.host.cancel(&writer(), run)?;
    }
    let error = stage.prepare(three, area, true).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    let store = MapStore::new(stage.fixture.store.clone());
    assert_eq!(store.writer_generation("local", three, "main")?, None);
    stage.close().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn an_edit_admitted_before_the_host_stops_no_longer_waits_afterwards() -> Result {
    let stage = Stage::new().await?;
    let map = stage.fixture.create("Castle", Generator::Void)?;
    let area = Selection::new([0, 70, 0], [1, 70, 0]);
    let run = stage.prepare(map, area, true).await?.run.ok_or("no run")?;
    assert!(stage.host.waits(run));
    // Nothing else tells the host that `serve` has ended. The operation asks
    // `waits` in the transaction that would write the record.
    stage.task.abort();
    timeout(WAIT, async {
        while stage.host.waits(run) {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await?;
    let error = stage.prepare(map, area, true).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::Unavailable);
    stage.close().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_builder_barred_from_a_region_gets_no_wand() -> Result {
    let stage = Stage::new().await?;
    let map = stage.fixture.create("Castle", Generator::Void)?;
    use MapAction::{Edit, Read};
    stage.fixture.allow(map, &[Read, Edit], &[Read])?;
    let builder = stage.crowd.join("Creator", writer());
    stage
        .say(builder, "open Castle", "You are in Castle.")
        .await?;
    stage
        .say(builder, "wand", "only for builders who may build by hand")
        .await?;
    // Bulk edits beside the region work.
    let area = Selection::new([20, 70, 0], [21, 70, 0]);
    stage.fill(builder, area, "stone").await?;
    stage.close().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn visitors_without_a_lobby_are_told_once_and_hold_nobody_up() -> Result {
    let stage = Stage::new().await?;
    stage.fixture.create("Castle", Generator::Void)?;
    let builder = stage.crowd.join("Creator", writer());
    let watcher = stage
        .crowd
        .join("Reader", Principal::new("viewer", ["maps.read"]));
    stage
        .say(builder, "open Castle", "You are in Castle.")
        .await?;
    stage.say(watcher, "open Castle", "as a visitor").await?;
    stage.say(builder, "leave", "Back to the lobby").await?;
    timeout(WAIT, async {
        while stage.crowd.bots.lock().unwrap().len() > 1 {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await?;
    stage.crowd.full.store(true, SeqCst);
    let grace = Duration::from_secs(60);
    // The builder's visit ends a moment after their client has left. So the
    // clock moves on with every look.
    let mut clock = Instant::now();
    timeout(WAIT, async {
        while stage.crowd.count(watcher, "The last builder has left") == 0 {
            clock += grace;
            stage.host.send_visitors_home(clock, grace);
            sleep(Duration::from_millis(50)).await;
        }
    })
    .await?;
    for _ in 0..3 {
        clock += grace;
        stage.host.send_visitors_home(clock, grace);
        sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(stage.crowd.count(watcher, "The last builder has left"), 1);
    // The next try succeeds once a lobby is there.
    stage.crowd.full.store(false, SeqCst);
    timeout(WAIT, async {
        while !stage.crowd.bots.lock().unwrap().is_empty() {
            clock += grace;
            stage.host.send_visitors_home(clock, grace);
            sleep(Duration::from_millis(50)).await;
        }
    })
    .await?;
    stage.close().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_lobby_that_does_not_answer_holds_up_no_other_project() -> Result {
    let stage = Stage::new().await?;
    let mut watchers = Vec::new();
    for (name, builder, project) in [("Stuck", "Creator", "Castle"), ("Reader", "Mason", "Tower")] {
        stage.fixture.create(project, Generator::Void)?;
        let builder = stage.crowd.join(builder, writer());
        let viewer = Principal::new(name, ["maps.read"]);
        let watcher = stage.crowd.join(name, viewer);
        let open = format!("open {project}");
        let inside = format!("You are in {project}.");
        stage.say(builder, &open, &inside).await?;
        stage.say(watcher, &open, "as a visitor").await?;
        stage.say(builder, "leave", "Back to the lobby").await?;
        watchers.push(watcher);
    }
    let [stuck, watcher] = watchers[..] else {
        return Err("two visitors".into());
    };
    *stage.crowd.stuck.lock().unwrap() = Some(stuck);
    let grace = Duration::from_secs(60);
    let mut clock = Instant::now();
    timeout(WAIT, async {
        while stage.crowd.bots.lock().unwrap().contains_key(&watcher)
            || stage.crowd.count(stuck, "The last builder has left") == 0
        {
            clock += grace;
            stage.host.send_visitors_home(clock, grace);
            sleep(Duration::from_millis(50)).await;
        }
    })
    .await?;
    // The one without an answer was asked to go, and is still there.
    assert_eq!(stage.crowd.count(stuck, "The last builder has left"), 1);
    assert!(stage.crowd.bots.lock().unwrap().contains_key(&stuck));
    *stage.crowd.stuck.lock().unwrap() = None;
    stage.close().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_save_keeps_the_world_open_and_survives_a_kill() -> Result {
    let stage = Stage::new().await?;
    let map = stage.fixture.create("Castle", Generator::Void)?;
    let builder = stage.crowd.join("Creator", writer());
    stage
        .say(builder, "open Castle", "You are in Castle.")
        .await?;
    let saved = Selection::new([0, 70, 0], [1, 70, 0]);
    let clock = Selection::new([0, 71, 0], [1, 71, 0]);
    let lost = Selection::new([0, 72, 0], [1, 72, 0]);
    stage.fill(builder, saved, "stone").await?;
    stage.say(builder, "save", "Saved.").await?;
    // The save on the clock continues from the first one.
    stage.fill(builder, clock, "stone").await?;
    let interval = Duration::from_secs(300);
    let now = Instant::now();
    stage.host.save_due(now, interval).await;
    stage.host.save_due(now + interval, interval).await;
    stage.fill(builder, lost, "stone").await?;

    let stage = Stage::on(stage.kill().await).await?;
    let builder = stage.crowd.join("Creator", writer());
    let project = ProjectRef {
        map,
        branch: "main".into(),
    };
    // Reading the history needs no open world.
    let (host, target) = (stage.host.clone(), project.clone());
    let history = tokio::task::spawn_blocking(move || host.history(&writer(), &target)).await??;
    assert_eq!(history.iter().map(|e| e.number).collect::<Vec<_>>(), [1, 2]);
    assert!(stage.host.servers().borrow().is_empty());
    stage
        .say(builder, "open Castle", "You are in Castle.")
        .await?;
    let edit = stage
        .host
        .project(&writer(), &project)?
        .edit(writer())
        .await?;
    for (area, state) in [(saved, STONE), (clock, STONE), (lost, 0)] {
        let copied = edit
            .copy(area, Mask::Any, area.min(), Arc::default())
            .await?;
        assert_eq!(copied.get([0, 0, 0]).map(|cell| cell.state), Some(state));
    }
    drop(edit);
    stage.say(builder, "leave", "Back to the lobby").await?;
    stage.close().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_visitor_neither_opens_a_project_nor_keeps_it_open() -> Result {
    let stage = Stage::new().await?;
    let map = stage.fixture.create("Castle", Generator::Void)?;
    let builder = stage.crowd.join("Creator", writer());
    let watcher = stage
        .crowd
        .join("Reader", Principal::new("viewer", ["maps.read"]));
    stage
        .say(watcher, "open Castle", "Nobody builds in this project")
        .await?;
    stage
        .say(builder, "open Castle", "You are in Castle.")
        .await?;
    stage.say(watcher, "open Castle", "as a visitor").await?;
    let grace = Duration::from_secs(60);
    let now = Instant::now();
    stage.host.send_visitors_home(now, grace);
    stage.host.send_visitors_home(now + grace, grace);
    assert_eq!(stage.crowd.bots.lock().unwrap().len(), 2);

    stage.say(builder, "leave", "Back to the lobby").await?;
    // The answer comes before the builder has left. The clock moves on with
    // every look, because the builder may leave between any two of them.
    let mut clock = now + grace;
    let emptied = timeout(WAIT, async {
        while !stage.crowd.bots.lock().unwrap().is_empty() {
            clock += grace;
            stage.host.send_visitors_home(clock, grace);
            sleep(Duration::from_millis(50)).await;
        }
    })
    .await;
    if emptied.is_err() {
        let edit = stage.project(map)?.edit(writer()).await?;
        return Err(format!(
            "the engine lists {:?}, and the players read {:?}",
            edit.engine.online_players(),
            stage.crowd.told.lock().unwrap()
        )
        .into());
    }
    stage
        .crowd
        .hears(watcher, "The last builder has left")
        .await?;
    assert!(stage.crowd.bots.lock().unwrap().is_empty());
    let fixture = {
        assert_eq!(stage.host.close().await, Ok(()));
        stage.kill().await
    };
    let maps = MapStore::new(fixture.store.clone());
    assert_eq!(maps.writer_generation("local", map, "main")?, None);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_world_near_the_largest_size_takes_undo_but_no_new_edit() -> Result {
    let stage = Stage::new().await?;
    let map = stage.fixture.create("Castle", Generator::Void)?;
    let builder = stage.crowd.join("Creator", writer());
    stage
        .say(builder, "open Castle", "You are in Castle.")
        .await?;
    let area = Selection::new([0, 70, 0], [1, 70, 0]);
    stage.fill(builder, area, "stone").await?;
    let filler = stage.session()?.join("instance/world/filler");
    std::fs::File::create(&filler)?.set_len(1000 << 20)?;
    stage
        .say(builder, "fill dirt", "largest size that can be saved")
        .await?;
    stage.say(builder, "undo", "Edit 1 undone").await?;
    std::fs::remove_file(filler)?;
    stage.say(builder, "fill dirt", "Done: 2 changes").await?;

    // Two edits of one caller may wait for their start. A third takes no
    // place from them, and one that is only checked needs none.
    let project = ProjectRef {
        map,
        branch: "main".into(),
    };
    let prepare = async |admit| {
        let (host, target) = (stage.host.clone(), project.clone());
        let action = BuildAction::Edit {
            edit: BuildEdit::Fill {
                area: Area {
                    from: area.min(),
                    to: area.max(),
                },
                pattern: "glass".into(),
                mask: None,
            },
            file: None,
            seed: 0,
        };
        tokio::task::spawn_blocking(move || host.prepare(&writer(), &target, action, admit))
            .await
            .unwrap()
    };
    let first = prepare(true).await?.run.ok_or("no run")?;
    let second = prepare(true).await?.run.ok_or("no run")?;
    assert_eq!(prepare(true).await.unwrap_err().code, ErrorCode::Conflict);
    assert!(prepare(false).await?.run.is_none());
    for run in [first, second] {
        assert!(matches!(stage.host.run(&writer(), run)?, RunState::Waiting));
        stage.host.cancel(&writer(), run)?;
    }
    stage.say(builder, "leave", "Back to the lobby").await?;
    stage.close().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_host_opens_no_more_worlds_than_its_limit() -> Result {
    let fixture = Fixture::new()?;
    let slots = Slots::new(1);
    let project = |map| {
        Project::hosted(
            fixture.store.clone(),
            fixture.root.path().join("instances"),
            "local".into(),
            map,
            "main".into(),
            Physics::default(),
            GRACE,
            Hosting {
                slots: Some(slots.clone()),
                ..Hosting::default()
            },
        )
    };
    let first = project(fixture.create("First", Generator::Void)?);
    let second = project(fixture.create("Second", Generator::Void)?);
    let visit = first.visit(writer(), id("Creator")).await?;
    let refused = second.visit(writer(), id("Creator")).await.err();
    assert!(
        matches!(refused, Some(Error::Full { limit: 1 })),
        "{refused:?}"
    );
    drop(visit);
    let now = Instant::now();
    first.evict_idle(now).await?;
    first.evict_idle(now + GRACE).await?;
    second.visit(writer(), id("Creator")).await?;
    Ok(())
}
