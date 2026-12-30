//! An unticked server lets a test hold back one chunk indefinitely and stop
//! between any two cues, even two which are due on the same tick.
#![allow(clippy::unwrap_used)]

use std::{error::Error, num::NonZero};

use pumpkin_config::{AdvancedConfiguration, BasicConfiguration, TelemetryConfig};
use pumpkin_core::{
    data::VanillaData,
    net::{
        ClientPlatform, GameProfile, PacketRateLimiter, PlayerConfig,
        java::{JavaClient, pending::PendingConnection},
    },
};
use pumpkin_util::{GameMode, math::vector2::Vector2};
use pumpkin_world::{chunk::ChunkData, cylindrical_chunk_iterator::Cylindrical};
use serde_json::json;
use tokio::io::DuplexStream;

use super::*;

type Result<T = ()> = std::result::Result<T, Box<dyn Error>>;

pub(crate) fn viewer(server: &Arc<Server>) -> Result<(Arc<Player>, DuplexStream)> {
    viewer_in(server, &server.worlds.load()[0])
}

pub(crate) fn viewer_in(
    server: &Arc<Server>,
    world: &Arc<pumpkin_core::world::World>,
) -> Result<(Arc<Player>, DuplexStream)> {
    viewer_named_in(server, world, "Viewer")
}

pub(crate) fn viewer_named_in(
    server: &Arc<Server>,
    world: &Arc<pumpkin_core::world::World>,
    name: &str,
) -> Result<(Arc<Player>, DuplexStream)> {
    let (transport, peer) = tokio::io::duplex(1 << 20);
    let (read, write) = tokio::io::split(transport);
    let pending = PendingConnection::from_transport(
        Box::new(read),
        Box::new(write),
        "127.0.0.1:23100".parse()?,
        0,
        PacketRateLimiter::new(false, 0., 0.),
        Arc::downgrade(server),
    );
    let profile = GameProfile {
        id: Uuid::new_v4(),
        name: name.into(),
        properties: Default::default(),
        profile_actions: None,
    };
    let mut java = JavaClient::from_pending(pending, profile.clone(), PlayerConfig::default());
    java.connection_state.store(ConnectionState::Play);
    java.start_outgoing_packet_task();
    let player = Arc::new(Player::new(
        Arc::new(ClientPlatform::Java(java)),
        profile,
        PlayerConfig::default(),
        world,
        GameMode::Creative,
    ));
    player.client.set_player(player.clone());
    player.set_client_loaded(true);
    world.add_player(&player)?;
    Ok((player, peer))
}

struct Fixture {
    _dir: tempfile::TempDir,
    peer: DuplexStream,
    server: Arc<Server>,
    player: Arc<Player>,
    runtime: Arc<Runtime>,
    scene: ContentId,
}

const START: Vector2<i32> = Vector2::new(0, 0);
const NEXT: Vector2<i32> = Vector2::new(1, 0);

impl Fixture {
    async fn new() -> Result<Self> {
        let dir = tempfile::tempdir()?;
        let basic = BasicConfiguration {
            default_level_name: dir.path().join("world").to_string_lossy().into_owned(),
            allow_end: false,
            allow_nether: false,
            ..Default::default()
        };
        let mut advanced = AdvancedConfiguration::default();
        advanced.networking.bedrock.online_mode = false;
        let server = Server::new(
            basic,
            advanced,
            TelemetryConfig::default(),
            VanillaData::default(),
            vec![],
        )
        .await?;
        let (player, peer) = viewer(&server)?;
        player
            .watched_section
            .store(Cylindrical::new(START, NonZero::new(3).ok_or("view")?));
        player
            .living_entity
            .entity
            .set_pos(pumpkin_util::math::vector3::Vector3::new(14., 65., 1.));
        for p in [START, NEXT] {
            player
                .world()
                .level
                .loaded_chunks
                .insert(p, ChunkData::empty_sync(p.x, p.y));
        }
        player
            .chunk_sender
            .lock()
            .unwrap()
            .mark_sent_out_of_band(START);
        let scene = ContentId::generate();
        let data = serde_json::from_value(json!({
            "duration_ticks": 24, "cancellation": "skippable",
            "tracks": [
                {"kind":"camera","cues":[
                    {"tick":0,"value":{"position":[0,1,0],"yaw":0,"pitch":0}},
                    {"tick":8,"value":{"position":[3,2,0],"yaw":30,"pitch":0}},
                    {"tick":21,"value":{"position":[4,2,0],"yaw":40,"pitch":0}}
                ]},
                {"kind":"text","cues":[{"tick":0,"value":[{"text":"Passage"}]}]},
                {"kind":"fade","cues":[{"tick":0,"value":{
                    "fade_in_ticks":2,"stay_ticks":1,"fade_out_ticks":2
                }}]}
            ]
        }))?;
        let catalog = Catalog::new(SceneContent {
            scenes: [(scene, ("port:passage".parse()?, data))].into(),
            ..Default::default()
        })?;
        let runtime = Arc::new(Runtime {
            actors: Actors::new(&mut Default::default())?,
            services: Default::default(),
            arena: None,
            state: Mutex::new(State {
                catalog: Some(Arc::new(catalog)),
                ..State::default()
            }),
        });
        hooks::install(&server, &runtime);
        Ok(Self {
            _dir: dir,
            peer,
            server,
            player,
            runtime,
            scene,
        })
    }

    fn id(&self) -> Uuid {
        self.player.gameprofile.id
    }

    fn schedule(&self, starts: serde_json::Value) -> Result {
        let data = serde_json::from_value(json!({
            "duration_ticks": 12, "cancellation": "skippable",
            "starts": starts, "origin": [10, 64, 0],
            "tracks": [{"kind":"text","cues":[{"tick":0,"value":[{"text":"Look up"}]}]}]
        }))?;
        self.runtime.state().catalog = Some(Arc::new(Catalog::new(SceneContent {
            scenes: [(self.scene, ("port:gate".parse()?, data))].into(),
            ..Default::default()
        })?));
        Ok(())
    }

    fn start(&self) -> Result<Uuid> {
        let mut state = self.runtime.state();
        state.play(&self.runtime, &self.server, self.id(), self.scene)?;
        Ok(state.playing[&self.id()].owner)
    }

    fn step(&self, owner: Uuid, now: u64) -> bool {
        self.runtime.step(&self.server, now, self.id(), owner)
    }

    fn stop(&self, reason: SceneEnd) -> bool {
        self.runtime.state().end(&self.runtime, self.id(), reason)
    }

    fn clean(&self) {
        assert!(self.runtime.state().playing.is_empty());
        assert_eq!(self.player.get_camera_entity_id(), self.player.entity_id());
        assert_eq!(*self.player.title_owner.lock().unwrap(), None);
        assert_eq!(self.player.gamemode.load(), GameMode::Creative);
        assert_eq!(
            self.player.position(),
            pumpkin_util::math::vector3::Vector3::new(14., 65., 1.)
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn automatic_arrival_waits_for_loading_and_sneak_ends_it_once() -> Result {
    use pumpkin_core::plugin::player::player_input::PlayerInputEvent;
    use pumpkin_protocol::java::server::play::SPlayerInput;

    let f = Fixture::new().await?;
    f.schedule(json!({"arrival":"always"}))?;
    f.player.set_client_loaded(false);
    f.runtime.tick(&f.server);
    f.clean();
    f.player.set_client_loaded(true);
    f.runtime.tick(&f.server);
    f.runtime.tick(&f.server);
    assert_eq!(f.runtime.state().playing[&f.id()].origin, [10., 64., 0.]);
    assert!(f.player.title_owner.lock().unwrap().is_some());
    let input = PlayerInputEvent::new(f.player.clone(), format!("{:b}", SPlayerInput::SNEAK));
    assert!(
        f.server
            .plugin_manager
            .fire(&f.server, input)
            .await
            .cancelled
    );
    f.runtime.tick(&f.server);
    f.clean();
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn automatic_regions_sample_each_name_once_per_block_even_while_busy() -> Result {
    use atoll_content::{MAX_AUTOMATIC_SCENES, SceneStarts};
    use pumpkin_util::math::vector3::Vector3;

    let f = Fixture::new().await?;
    let calls = Arc::new(AtomicU32::new(0));
    let counted = calls.clone();
    let mut scheduler = starts::Scheduler::default();
    scheduler.bind("ab".repeat(32).parse()?, move |name, dimension, [x, ..]| {
        assert_eq!(dimension, "minecraft:overworld");
        counted.fetch_add(1, Relaxed);
        name == "gate" && x < 0.
    });
    let mut starts = BTreeMap::new();
    for _ in 0..MAX_AUTOMATIC_SCENES {
        starts.insert(
            ContentId::generate(),
            SceneStarts {
                enter: Some("gate".into()),
                ..Default::default()
            },
        );
    }
    let winner = *starts.keys().next().unwrap();
    starts.values_mut().next_back().unwrap().enter = Some("window".into());
    let sample = |s: &mut starts::Scheduler, x, available| {
        f.player
            .living_entity
            .entity
            .set_pos(Vector3::new(x, 65., 1.));
        s.sample(&f.player, &starts, &Default::default(), available, None)
    };
    assert_eq!(sample(&mut scheduler, 0.1, true), None);
    assert_eq!(sample(&mut scheduler, 0.9, true), None);
    assert_eq!(sample(&mut scheduler, 0.9, false), None);
    assert_eq!(calls.load(Relaxed), 2);
    // Busy viewers consume a crossing and cannot replay it by standing still.
    assert_eq!(sample(&mut scheduler, -0.1, false), None);
    assert_eq!(sample(&mut scheduler, -0.9, true), None);
    assert_eq!(calls.load(Relaxed), 4);
    assert_eq!(sample(&mut scheduler, 0.1, true), None);
    assert_eq!(sample(&mut scheduler, -0.1, true), Some(winner));
    assert_eq!(calls.load(Relaxed), 8);
    scheduler.reloaded();
    assert_eq!(sample(&mut scheduler, -0.1, true), None);
    assert_eq!(calls.load(Relaxed), 10);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn automatic_regions_are_edges_and_picture_preferences_cancel_and_suppress() -> Result {
    use pumpkin_core::plugin::player::player_command_preprocess::PlayerCommandPreprocessEvent;
    use pumpkin_util::math::vector3::Vector3;

    let f = Fixture::new().await?;
    f.runtime.services.listen_for_preferences(&f.server);
    let world = "ab".repeat(32);
    f.runtime
        .state()
        .starts
        .bind(world.parse()?, |name, dimension, [x, _, _]| {
            name == "gate" && dimension == "minecraft:overworld" && x >= 15.
        });
    f.schedule(json!({"map_revision": world, "enter":"gate"}))?;
    let walk = |x| {
        f.player
            .living_entity
            .entity
            .set_pos(Vector3::new(x, 65., 1.));
        f.runtime.tick(&f.server);
    };
    walk(14.);
    f.clean();
    walk(15.);
    assert!(f.stop(SceneEnd::Skipped));
    walk(15.);
    assert!(f.runtime.state().playing.is_empty());
    walk(14.);
    walk(15.);
    assert!(f.runtime.state().playing.is_empty());
    f.runtime.state().tick += 200;
    walk(15.); // A missed crossing is not queued.
    assert!(f.runtime.state().playing.is_empty());
    walk(14.);
    walk(15.);
    assert_eq!(f.runtime.state().playing.len(), 1);
    let off = PlayerCommandPreprocessEvent::new(f.player.clone(), "pictures off".into());
    assert!(f.server.plugin_manager.fire(&f.server, off).await.cancelled);
    walk(14.);
    f.clean();
    walk(15.);
    assert!(f.runtime.state().playing.is_empty());
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn automatic_scene_rest_is_per_player_and_survives_reload_and_skip() -> Result {
    let mut f = Fixture::new().await?;
    f.schedule(json!({"arrival":"always"}))?;
    f.runtime.tick(&f.server);
    assert!(f.stop(SceneEnd::Skipped));
    let skipped = f.runtime.state().tick;
    f.runtime.state().end_all(&f.runtime, SceneEnd::Reload);
    f.scene = ContentId::generate();
    f.schedule(json!({"arrival":"always","interval":{"min_ticks":1,"max_ticks":1}}))?;
    let (other, _peer) = viewer(&f.server)?;
    f.runtime.tick(&f.server);
    assert!(
        f.runtime
            .state()
            .playing
            .contains_key(&other.gameprofile.id)
    );
    assert!(!f.runtime.state().playing.contains_key(&f.id()));
    f.runtime.state().tick = skipped + 198;
    f.runtime.tick(&f.server);
    assert!(!f.runtime.state().playing.contains_key(&f.id()));
    f.runtime.tick(&f.server);
    assert!(f.runtime.state().playing.contains_key(&f.id()));

    // Replacing a running catalog ends the scene too. The new interval
    // cannot take the camera straight back.
    f.runtime.state().end_all(&f.runtime, SceneEnd::Reload);
    f.runtime.tick(&f.server);
    f.runtime.tick(&f.server);
    assert!(!f.runtime.state().playing.contains_key(&f.id()));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn automatic_intervals_are_shared_and_never_steal_a_manual_scene() -> Result {
    let f = Fixture::new().await?;
    let (other, _peer) = viewer(&f.server)?;
    f.schedule(json!({"interval":{"min_ticks":3, "max_ticks":3}}))?;
    f.runtime.tick(&f.server); // Draw the first deadline.
    let manual = f.start()?;
    f.runtime.tick(&f.server);
    f.runtime.tick(&f.server);
    assert_eq!(f.runtime.state().playing.len(), 1);
    f.runtime.tick(&f.server);
    let state = f.runtime.state();
    assert_eq!(state.playing[&f.id()].owner, manual);
    assert!(
        state.playing[&other.gameprofile.id]
            .automatic_until
            .is_some()
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn automatic_scene_releases_a_camera_even_if_its_timeline_stalls() -> Result {
    let f = Fixture::new().await?;
    // Let the first camera cue attach, then lose the destination chunk.
    f.player
        .chunk_sender
        .lock()
        .unwrap()
        .mark_sent_out_of_band(NEXT);
    let mut state = f.runtime.state();
    state.begin(&f.runtime, &f.server, f.player.clone(), f.scene, true)?;
    let owner = state.playing[&f.id()].owner;
    drop(state);
    while f.step(owner, 1) {}
    assert!(f.player.camera_target_id.load().is_some());
    f.player
        .chunk_sender
        .lock()
        .unwrap()
        .unload_chunk(&f.player.client, NEXT);
    while f.step(owner, 9) {}
    assert!(f.runtime.state().playing.contains_key(&f.id()));
    assert!(!f.step(owner, 401));
    f.clean();
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn seen_managed_arrivals_yield_to_the_next_scene_but_failures_do_not() -> Result {
    let f = Fixture::new().await?;
    let mut ids = [f.scene, ContentId::generate(), ContentId::generate()];
    ids.sort_unstable();
    let [first, second, fallback] = ids;
    let starts = [
        (first, serde_json::from_value(json!({"arrival":"once"}))?),
        (second, serde_json::from_value(json!({"arrival":"once"}))?),
        (
            fallback,
            serde_json::from_value(json!({"arrival":"always"}))?,
        ),
    ]
    .into();
    let release = ReleaseId::generate();
    for (answer, expected) in [
        (Some(SceneVisitDecision::Seen), Some(fallback)),
        (Some(SceneVisitDecision::First), Some(second)),
        (None, None),
    ] {
        let mut scheduler = starts::Scheduler::default();
        let mut visits = scheduler.visit_requests(Default::default());
        let mut sample =
            || scheduler.sample(&f.player, &starts, &Default::default(), true, Some(release));
        assert_eq!(sample(), None);
        let request = visits.try_recv()?;
        assert_eq!(request.scene, first);
        assert!(request.answer.send(SceneVisitDecision::Seen).is_ok());
        assert_eq!(sample(), None);
        let request = visits.try_recv()?;
        assert_eq!(request.scene, second);
        // Waiting for the second authority decision still blocks the fallback.
        assert_eq!(sample(), None);
        if let Some(decision) = answer {
            assert!(request.answer.send(decision).is_ok());
        } else {
            drop(request);
        }
        assert_eq!(sample(), expected);
        assert_eq!(sample(), None);
        assert!(visits.try_recv().is_err());
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn first_arrival_waits_for_a_matching_map_and_discards_late_grants() -> Result {
    let f = Fixture::new().await?;
    let mut scheduler = starts::Scheduler::default();
    let mut visits = scheduler.visit_requests(Default::default());
    let world = "aa".repeat(32);
    let starts = [(
        f.scene,
        serde_json::from_value(json!({
            "arrival":"once", "map_revision":world
        }))?,
    )]
    .into();
    let release = ReleaseId::generate();
    let due = Default::default();
    let sample =
        |s: &mut starts::Scheduler, player| s.sample(player, &starts, &due, true, Some(release));
    assert_eq!(sample(&mut scheduler, &f.player), None);
    assert!(visits.try_recv().is_err());
    scheduler.bind(world.parse()?, |_, _, _| false);
    let (second, _peer) = viewer(&f.server)?;
    assert_eq!(sample(&mut scheduler, &second), None);
    let request = visits.try_recv()?;
    assert_eq!(request.player, PlayerId(second.gameprofile.id));
    assert_eq!((request.scene, request.release), (f.scene, release));
    scheduler.reloaded();
    assert!(request.answer.send(SceneVisitDecision::First).is_err());
    assert_eq!(sample(&mut scheduler, &second), None);
    let (third, _peer) = viewer(&f.server)?;
    assert_eq!(sample(&mut scheduler, &third), None);
    assert!(
        visits
            .try_recv()?
            .answer
            .send(SceneVisitDecision::First)
            .is_ok()
    );
    assert_eq!(sample(&mut scheduler, &third), Some(f.scene));
    assert_eq!(sample(&mut scheduler, &third), None);
    assert!(visits.try_recv().is_err());

    let (busy, _peer) = viewer(&f.server)?;
    assert_eq!(sample(&mut scheduler, &busy), None);
    let request = visits.try_recv()?;
    assert_eq!(
        scheduler.sample(&busy, &starts, &due, false, Some(release)),
        None
    );
    assert!(request.answer.send(SceneVisitDecision::First).is_err());
    assert_eq!(sample(&mut scheduler, &busy), None);
    assert!(visits.try_recv().is_err());
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn each_phase_can_end_twice_without_a_stale_cue_or_second_release() -> Result {
    let f = Fixture::new().await?;
    for reason in [
        SceneEnd::Skipped,
        SceneEnd::Disconnected,
        SceneEnd::Death,
        SceneEnd::Transfer,
        SceneEnd::Replaced,
        SceneEnd::Reload,
        SceneEnd::Stopped,
    ] {
        for phase in 0..=7 {
            f.player
                .chunk_sender
                .lock()
                .unwrap()
                .unload_chunk(&f.player.client, NEXT);
            let owner = f.start()?;
            if phase >= 1 {
                // Both chunks exist. Without the second delivery, no camera or
                // simultaneous title may reach this client, even well past the end.
                assert!(!f.step(owner, 1));
                assert!(!f.step(owner, 80));
                assert!(f.player.camera_target_id.load().is_none());
                assert!(f.player.title_owner.lock().unwrap().is_none());
            }
            if phase >= 2 {
                f.player
                    .chunk_sender
                    .lock()
                    .unwrap()
                    .mark_sent_out_of_band(NEXT);
                assert!(f.step(owner, 81));
                assert!(f.player.camera_target_id.load().is_some());
                assert!(f.player.title_owner.lock().unwrap().is_none());
            }
            if phase >= 3 {
                assert!(f.step(owner, 81));
                assert_eq!(*f.player.title_owner.lock().unwrap(), Some(owner));
            }
            if phase >= 4 {
                assert!(f.step(owner, 81));
            }
            if phase >= 5 {
                assert!(!f.step(owner, 86));
                assert!(f.step(owner, 89));
            }
            if phase >= 6 {
                assert!(f.step(owner, 102));
            }
            if phase == 7 {
                assert!(!f.step(owner, 105));
            }
            assert_eq!(f.stop(reason), phase < 7, "{phase} {reason:?}");
            assert!(!f.stop(reason));
            assert!(!f.step(owner, 110));
            f.clean();
        }
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_replaced_game_ends_only_the_scenes_in_its_own_world() -> Result {
    let f = Fixture::new().await?;
    f.player
        .chunk_sender
        .lock()
        .unwrap()
        .mark_sent_out_of_band(NEXT);
    let owner = f.start()?;
    while f.step(owner, 1) {}
    assert!(f.player.camera_target_id.load().is_some());
    assert_eq!(*f.player.title_owner.lock().unwrap(), Some(owner));
    let end = |world| {
        f.runtime
            .state()
            .end_in(&f.runtime, world, SceneEnd::Reload)
    };
    assert_eq!(end(Uuid::new_v4()), 0);
    assert!(f.player.camera_target_id.load().is_some());
    assert_eq!(end(f.player.world().uuid), 1);
    f.clean();
    // The scenes of the release remain for the new guest.
    f.start()?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_airborne_scene_viewer_is_still_connected_after_one_hundred_ticks() -> Result {
    let f = Fixture::new().await?;
    let data = serde_json::from_value(json!({
        "duration_ticks": 120, "cancellation": "skippable",
        "tracks": [{"kind":"camera","cues":[
            {"tick":0,"value":{"position":[0,1,0],"yaw":0,"pitch":0}}
        ]}]
    }))?;
    f.runtime.state().catalog = Some(Arc::new(Catalog::new(SceneContent {
        scenes: [(f.scene, ("port:air".parse()?, data))].into(),
        ..Default::default()
    })?));
    f.player.set_gamemode(GameMode::Survival);
    f.player.set_allow_flight(false);
    f.server
        .management_hub
        .settings
        .allow_flight
        .store(false, Relaxed);
    let java = f.player.client.java().ok_or("missing client")?;
    java.client_is_floating.store(true, Relaxed);
    java.above_ground_tick_count.store(60, Relaxed);
    f.start()?;
    f.runtime.tick(&f.server);
    assert!(f.player.camera_target_id.load().is_some());
    assert!(!java.client_is_floating.load(Relaxed));
    assert_eq!(java.above_ground_tick_count.load(Relaxed), 0);
    // A movement update already in flight may race attachment.
    java.client_is_floating.store(true, Relaxed);
    for _ in 0..100 {
        f.player.tick(&f.server);
        f.runtime.tick(&f.server);
    }
    assert!(connected(&f.player));
    assert!(f.player.camera_target_id.load().is_some());
    assert!(!java.client_is_floating.load(Relaxed));
    assert_eq!(java.above_ground_tick_count.load(Relaxed), 0);
    assert!(f.stop(SceneEnd::Skipped));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn replacement_and_lost_target_discard_only_the_original_owner() -> Result {
    let f = Fixture::new().await?;
    f.player
        .chunk_sender
        .lock()
        .unwrap()
        .mark_sent_out_of_band(NEXT);
    let old = f.start()?;
    assert!(f.step(old, 1));
    let target = f.player.get_camera_entity_id();
    let new = f.start()?;
    assert!(!f.step(old, 1));
    assert!(f.step(new, 1));
    assert_ne!(target, f.player.get_camera_entity_id());
    assert!(f.step(new, 1));
    f.player.reset_camera();
    assert!(!f.step(new, 1));
    f.clean();

    let new = f.start()?;
    assert!(f.step(new, 1));
    assert!(f.step(new, 1));
    // Another spectator target and a newer title supersede the scene.
    f.player.set_camera_entity_id(target);
    let next = Uuid::new_v4();
    *f.player.take_title() = Some(next);
    assert!(!f.step(new, 1));
    assert!(!f.stop(SceneEnd::TargetLost));
    assert_eq!(f.player.get_camera_entity_id(), target);
    assert_eq!(*f.player.title_owner.lock().unwrap(), Some(next));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_command_during_or_between_fades_keeps_the_title() -> Result {
    let f = Fixture::new().await?;
    let content = SceneContent::default();
    let fade = atoll_content::Fade {
        fade_in_ticks: 2,
        stay_ticks: 1,
        fade_out_ticks: 2,
    };
    for during in [true, false] {
        let mut title = presentation::Title::default();
        let owner = Uuid::new_v4();
        title.fade(&f.player, owner, 1, fade)?;
        if during {
            drop(f.player.take_title());
        }
        title.expire(&f.player, owner, &content, 6);
        if !during {
            drop(f.player.take_title());
        }
        title.fade(&f.player, owner, 10, fade)?;
        assert!(f.player.title_owner.lock().unwrap().is_none());
        title.release(&f.player, owner, &content);
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn oversized_scene_text_is_skipped_before_any_title_packet() -> Result {
    let mut f = Fixture::new().await?;
    let data = serde_json::from_value(json!({
        "duration_ticks": 40, "cancellation": "skippable",
        "tracks": [{"kind":"text","cues":[
            {"tick":0,"value":[{"text":"x".repeat(65536)}]},
            {"tick":1,"value":[{"text":"Still connected"}]}
        ]}]
    }))?;
    f.runtime.state().catalog = Some(Arc::new(Catalog::new(SceneContent {
        scenes: [(f.scene, ("port:short".parse()?, data))].into(),
        ..Default::default()
    })?));
    let owner = f.start()?;
    assert!(f.step(owner, 1));
    assert_eq!(*f.player.title_owner.lock().unwrap(), None);
    assert!(f.step(owner, 2));
    use atoll_wire::hud::HudPacket;
    assert!(matches!(
        next_hud(&mut f.peer).await?.0,
        HudPacket::TitleTimes { .. }
    ));
    assert!(matches!(
        next_hud(&mut f.peer).await?.0,
        HudPacket::Subtitle(_)
    ));
    assert_eq!(
        next_hud(&mut f.peer).await?.0,
        HudPacket::Title("Still connected".into())
    );
    assert!(connected(&f.player));
    Ok(())
}

#[test]
fn legacy_scene_particle_counts_only_clamp_at_load() -> Result {
    let id = ContentId::generate();
    let data: Scene = serde_json::from_value(json!({
        "duration_ticks": 40, "cancellation": "skippable",
        "tracks": [{"kind":"particle","cues":[{"tick":0,"value":{
            "position":[0,1,0],"particle":"minecraft:flame","count":1025
        }}]}]
    }))?;
    assert_eq!(data.analyze().1[0].path, "/tracks/0/cues/0/value/count");
    let catalog = Catalog::new(SceneContent {
        scenes: [(id, ("port:old".parse()?, data))].into(),
        ..Default::default()
    })?;
    let Track::Particle { cues } = &catalog.scenes[&id].tracks[0] else {
        return Err("particle track missing".into());
    };
    assert_eq!(cues[0].value.count, 1024);
    Ok(())
}

#[test]
fn scene_event_backpressure_expires_and_closed_channels_fail_immediately() -> Result {
    let (send, receive) = mpsc::channel(1);
    let signal = || SceneEvent {
        player: PlayerId(Uuid::nil()),
        slot: MatchId(1),
        resets: 0,
        entity_id: 1,
        name: "arrival".into(),
    };
    let mut wait = None;
    assert!(enqueue_event(&send, signal(), &mut wait, 0)?);
    assert!(!enqueue_event(&send, signal(), &mut wait, 1)?);
    assert!(!enqueue_event(&send, signal(), &mut wait, 100)?);
    assert!(matches!(
        enqueue_event(&send, signal(), &mut wait, 101),
        Err(SceneError::EventQueue)
    ));
    drop(receive);
    assert!(matches!(
        enqueue_event(&send, signal(), &mut None, 1),
        Err(SceneError::EventQueue)
    ));
    Ok(())
}

async fn next_hud(peer: &mut DuplexStream) -> Result<(atoll_wire::hud::HudPacket, Vec<u8>)> {
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let frame = atoll_wire::read_frame(peer, None).await?;
            if let Some(packet) = atoll_wire::hud::decode(&frame)? {
                return Ok((packet, frame));
            }
        }
    })
    .await?
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn partial_title_commands_reset_scene_text_and_times_before_their_own_packet() -> Result {
    use atoll_wire::hud::HudPacket;
    use pumpkin_core::command::CommandSender;
    let mut f = Fixture::new().await?;
    f.player
        .chunk_sender
        .lock()
        .unwrap()
        .mark_sent_out_of_band(NEXT);
    for (command, expected) in [
        (
            "title Viewer subtitle Arrival",
            HudPacket::Subtitle("Arrival".into()),
        ),
        (
            "title Viewer times 1 2 3",
            HudPacket::TitleTimes {
                fade_in: 1,
                stay: 2,
                fade_out: 3,
            },
        ),
    ] {
        let owner = f.start()?;
        assert!(f.step(owner, 1));
        assert!(f.step(owner, 1));
        assert!(
            matches!(next_hud(&mut f.peer).await?.0, HudPacket::TitleTimes { stay, .. } if stay > 70)
        );
        assert!(matches!(
            next_hud(&mut f.peer).await?.0,
            HudPacket::Subtitle(_)
        ));
        assert!(matches!(
            next_hud(&mut f.peer).await?.0,
            HudPacket::Title(_)
        ));
        f.server
            .command_dispatcher
            .load()
            .handle_command(&CommandSender::Console.into_source(&f.server), command);
        assert_eq!(*f.player.title_owner.lock().unwrap(), None);
        let (packet, bytes) = next_hud(&mut f.peer).await?;
        assert_eq!(packet, HudPacket::ClearTitles);
        let mut payload = bytes.as_slice();
        atoll_wire::read_varint(&mut payload)?;
        assert_eq!(
            payload,
            &[1],
            "the reset bit restores the normal title times"
        );
        assert_eq!(next_hud(&mut f.peer).await?.0, expected);
        assert!(f.stop(SceneEnd::Stopped));
    }
    Ok(())
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.player.client.clear_player();
        self.server.stop();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_remote_first_view_streams_terrain_without_taking_the_character_with_it() -> Result {
    let f = Fixture::new().await?;
    let data = serde_json::from_value(json!({
        "duration_ticks": 40, "cancellation": "runtime_only",
        "tracks": [{"kind":"camera","cues":[
            {"tick":0,"value":{"position":[2048,2,0],"yaw":0,"pitch":0}}
        ]}]
    }))?;
    let catalog = Catalog::new(SceneContent {
        scenes: [(f.scene, ("port:remote".parse()?, data))].into(),
        ..Default::default()
    })?;
    f.runtime.state().catalog = Some(Arc::new(catalog));
    let remote = Vector2::new(128, 0);
    let home = f.player.position();
    let owner = f.start()?;
    assert!(!f.step(owner, 1));
    assert_eq!(f.player.watched_section.load().center, remote);
    assert_eq!(f.player.position(), home);
    assert!(f.player.camera_target_id.load().is_none());
    f.player.apply_client_input(&f.server, 0x20);
    assert_eq!(f.runtime.state().playing.len(), 1);
    // A vanished destination must not strand an unskippable viewer.
    assert!(!f.step(owner, 601));
    assert_eq!(f.player.watched_section.load().center, START);
    f.clean();

    let owner = f.start()?;
    assert!(!f.step(owner, 1));
    f.player
        .world()
        .level
        .loaded_chunks
        .insert(remote, ChunkData::empty_sync(128, 0));
    f.player
        .chunk_sender
        .lock()
        .unwrap()
        .mark_sent_out_of_band(remote);
    assert!(f.step(owner, 2));
    assert!(f.player.camera_target_id.load().is_some());
    assert_eq!(f.player.position(), home);
    assert!(f.stop(SceneEnd::Reload));
    assert!(!f.stop(SceneEnd::Reload));
    assert_eq!(f.player.watched_section.load().center, START);
    f.clean();

    // A server teleport moves the body before the client acknowledges it.
    // Releasing at that moment leaves the streaming center unchanged.
    let owner = f.start()?;
    assert!(!f.step(owner, 1));
    let ticket = || f.player.held_chunk_tickets.lock().unwrap().unwrap().2;
    assert_eq!(ticket(), START);
    let destination = pumpkin_util::math::vector3::Vector3::new(2049., 67., 1.);
    f.player.request_teleport(destination, 0., 0.);
    assert!(f.stop(SceneEnd::Stopped));
    assert_eq!(f.player.position(), destination);
    assert_eq!(f.player.watched_section.load().center, remote);
    assert_eq!(ticket(), remote);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fifty_remote_scene_skips_balance_every_chunk_watcher() -> Result {
    let f = Fixture::new().await?;
    let data = serde_json::from_value(json!({
        "duration_ticks": 40, "cancellation": "skippable",
        "tracks": [{"kind":"camera","cues":[
            {"tick":0,"value":{"position":[2048,2,0],"yaw":0,"pitch":0}}
        ]}]
    }))?;
    let catalog = Catalog::new(SceneContent {
        scenes: [(f.scene, ("port:remote".parse()?, data))].into(),
        ..Default::default()
    })?;
    f.runtime.state().catalog = Some(Arc::new(catalog));
    let distance = pumpkin_core::world::chunker::get_view_distance(&f.player);
    let home = Cylindrical::new(START, distance);
    let remote = Cylindrical::new(Vector2::new(128, 0), distance);
    f.player.watched_section.store(home);
    let level = f.player.world().level.clone();
    level.mark_chunks_as_newly_watched(&home.all_chunks_within().collect::<Vec<_>>());
    for _ in 0..50 {
        let owner = f.start()?;
        assert!(!f.step(owner, 1));
        assert_eq!(f.player.watched_section.load().center, remote.center);
        f.player.apply_client_input(&f.server, 0x20);
        assert_eq!(f.player.watched_section.load().center, START);
        f.clean();
    }
    // Drain every server task before measuring. No other viewer is present.
    f.server.shutdown_result().await?;
    for chunk in remote.all_chunks_within() {
        assert!(
            !level.is_chunk_watched(&chunk),
            "remote watcher at {chunk:?}"
        );
    }
    for chunk in home.all_chunks_within() {
        assert!(
            level.mark_chunk_as_not_watched(chunk),
            "expected exactly one watcher at {chunk:?}"
        );
    }
    Ok(())
}
