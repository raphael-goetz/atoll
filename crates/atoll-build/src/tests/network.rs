//! Builders who only have what a player has: commands, the wand and what the
//! server tells them.

use std::{
    collections::HashMap,
    sync::{Mutex, OnceLock, Weak},
};

use atoll_ops::build::{
    Area, BuildAction, BuildEdit, BuildHost, Placement, ProjectRef, RUN_TOPIC, RunRequest, RunState,
};
use atoll_store::WriteTransaction;
use atoll_types::{ApiError, ErrorCode, InstanceId};
use tokio::sync::Notify;

use super::*;
use crate::{BuildNetwork, Pending, Players, Settings};

/// Connects a bot wherever the host sends its player.
#[derive(Default)]
struct Crowd {
    host: OnceLock<Weak<BuildNetwork>>,
    staff: Mutex<HashMap<Uuid, (String, Principal)>>,
    bots: Mutex<HashMap<Uuid, Bot>>,
    told: Mutex<Vec<(Uuid, String)>>,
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
            let bot = self.bots.lock().unwrap().remove(&player);
            bot.unwrap().disconnect().await.is_ok()
        })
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

struct Stage {
    fixture: Fixture,
    crowd: Arc<Crowd>,
    host: Arc<BuildNetwork>,
    task: tokio::task::JoinHandle<()>,
}

impl Stage {
    async fn new() -> Result<Self> {
        let fixture = Fixture::new()?;
        let crowd = Arc::new(Crowd::default());
        let settings = Settings {
            root: fixture.root.path().join("instances"),
            scope: "local".into(),
            forwarding: None,
        };
        let host = BuildNetwork::new(fixture.store.clone(), settings, crowd.clone());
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
        assert!(self.host.close().await, "a world is still open");
        Ok(())
    }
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
        tokio::task::spawn_blocking(move || host.prepare(&writer(), &target, action)).await??;
    // East of the origin becomes south of it.
    assert_eq!(prepared.effect.area, Some([[100, 70, 102], [100, 70, 104]]));
    assert_eq!((prepared.effect.blocks, prepared.effect.displays), (2, 1));
    assert!(matches!(
        stage.host.run(&writer(), prepared.run)?,
        RunState::Waiting
    ));
    let outsider = Principal::new("other", ["maps.read", "maps.write"]);
    assert_eq!(
        stage.host.run(&outsider, prepared.run).unwrap_err().code,
        ErrorCode::NotFound
    );
    // Only the committed request starts it, and a repeated one changes nothing.
    let run = prepared.run;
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
