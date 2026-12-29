//! Exercise the real Java writer. A later action bar marks the end of each
//! observation window, so even the negative assertions need no timing guesses.

use std::{collections::BTreeMap, error::Error, time::Duration};

use atoll_content::{ContentSet, Recording, SoundRegistry};
use atoll_types::{
    ContentId, PlayerId,
    play::{
        Bar, BarColor, Category, PropBody, PropChange, PropTransform, Restrictions, TitleCard,
        Weather,
    },
};
use atoll_wire::{
    PlayPacket,
    effects::Effect,
    hud::HudPacket,
    sounds::{SoundPacket, SoundPlace},
};
use pumpkin_data::{
    item::Item,
    item_stack::ItemStack,
    packet::{CURRENT_MC_VERSION, PacketId, clientbound::play as packet},
};
use pumpkin_protocol::{
    ConnectionState, ServerPacket,
    java::client::play::{CActionBar, CParticle},
};
use pumpkin_util::{
    math::{position::BlockPos, vector3::Vector3},
    text::TextComponent,
};
use serde_json::json;
use tokio::io::DuplexStream;

use super::*;
use crate::{
    Distro, Engine, HudContent, MatchTemplate, RunningEngine, SceneContent, SoundClock,
    SoundContent, scenes::tests::viewer_in,
};

type Result<T = ()> = std::result::Result<T, Box<dyn Error>>;

struct Fixture {
    _dir: tempfile::TempDir,
    engine: RunningEngine,
    world: Arc<World>,
    game: Arc<GamePresentation>,
}

impl Fixture {
    async fn new() -> Result<Self> {
        let dir = tempfile::tempdir()?;
        let mut config = Distro::Arena.settings();
        config.data_dir = dir.path().join("arena");
        config.port = 0;
        config.online_mode = false;
        let engine = Engine::start(config).await?;
        let id = engine
            .create_match(MatchTemplate {
                map: "courtyard".into(),
                map_id: None,
                revision: 1,
                snapshot: None,
            })
            .await?
            .id;
        let arena = engine.arena()?;
        let world = arena.world(id)?;
        let game = Arc::clone(&lock(&arena.matches)[&id].presentation);
        Ok(Self {
            _dir: dir,
            engine,
            world,
            game,
        })
    }

    fn send(&self, cue: Presentation) -> bool {
        self.game.apply(&self.world, cue)
    }

    fn release(&self) -> Result<Sounds> {
        let hash = "a".repeat(64);
        let assets: ContentSet = serde_json::from_value(json!({
            "assets": {"port:sounds/bell.ogg": hash},
            "entries": [{
                "id": ContentId::generate(), "key": "port:bell", "schema_version": 1,
                "definition": {"kind":"sound","data":{"variants":[
                    {"source":{"kind":"file","asset":{"path":"port:sounds/bell.ogg","hash":hash},"stream":false}}
                ]}}
            }]
        }))?;
        let recordings = BTreeMap::from([(
            hash.parse()?,
            Recording {
                duration_ms: 500,
                channels: 1,
            },
        )]);
        Ok(self.engine.install_sounds(SoundContent {
            registry: Arc::new(SoundRegistry::compile(&assets, &recordings)?),
            release: None,
            direct_pack: true,
            template: None,
            seed: 1,
            clock: SoundClock::Manual,
        })?)
    }
}

#[derive(Default, Debug)]
struct Output {
    blocks: Vec<atoll_wire::blocks::BlockPosition>,
    hud: Vec<HudPacket>,
    audio: Vec<SoundPacket>,
    dust: Vec<(Vector3<f64>, i32)>,
    bolts: Vec<i32>,
    removed: Vec<i32>,
    displays: Vec<(i32, Uuid, [f64; 3])>,
    metadata: Vec<(i32, atoll_wire::DisplayData)>,
}

async fn collect(player: &Player, peer: &mut DuplexStream) -> Result<Output> {
    let marker = "end-of-observation";
    player.try_send_client_packet(&CActionBar::new(&TextComponent::text(marker)));
    tokio::time::timeout(Duration::from_secs(10), async {
        let mut output = Output::default();
        loop {
            let frame = atoll_wire::read_frame(peer, None).await?;
            if let Some(line) = atoll_wire::hud::decode(&frame)? {
                if matches!(&line, HudPacket::ActionBar(text) if text == marker) {
                    return Ok(output);
                }
                output.hud.push(line);
            }
            if let Some(sound) = atoll_wire::sounds::decode(&frame)? {
                output.audio.push(sound);
            }
            let mut body = frame.as_slice();
            match PacketId(atoll_wire::read_varint(&mut body)?) {
                PacketId(atoll_wire::blocks::BLOCK_UPDATE) => {
                    output
                        .blocks
                        .push(atoll_wire::blocks::decode_block_update(body)?.0);
                }
                packet::LEVEL_PARTICLES => {
                    let dust = CParticle::read(&mut body, &CURRENT_MC_VERSION)?;
                    if dust.particle_id.0
                        == i32::from(pumpkin_data::particle::Particle::Dust.to_id())
                    {
                        assert_eq!(dust.offset, Vector3::new(0.25, 0.25, 0.25));
                        assert_eq!(dust.data, &[0, 0x11, 0x22, 0x33, 0x3f, 0x80, 0, 0]);
                        output.dust.push((dust.position, dust.particle_count));
                    }
                }
                packet::SET_ENTITY_DATA => {
                    if let PlayPacket::DisplayData { entity_id, data } =
                        atoll_wire::decode_play(&frame)?
                    {
                        output.metadata.push((entity_id, data));
                    }
                }
                packet::ADD_ENTITY => {
                    if let PlayPacket::DisplaySpawned {
                        entity_id,
                        uuid,
                        position,
                    } = atoll_wire::decode_play(&frame)?
                    {
                        output.displays.push((entity_id, uuid, position));
                    }
                    if let Some(Effect::Spawned {
                        entity_id,
                        kind: "lightning_bolt",
                    }) = atoll_wire::effects::decode(&frame)?
                    {
                        output.bolts.push(entity_id);
                    }
                }
                packet::REMOVE_ENTITIES => {
                    if let PlayPacket::EntitiesRemoved(ids) = atoll_wire::decode_play(&frame)? {
                        output.removed.extend(ids);
                    }
                }
                _ => {}
            }
        }
    })
    .await?
}

fn lantern(viewer: Option<Uuid>, item: &str) -> Presentation {
    Presentation::Prop {
        slot: 31,
        viewer,
        change: PropChange::Show(PropBody {
            item: item.into(),
            at: [1., 64., -1.],
            yaw: 0.,
            pitch: 0.,
            scale: 2.,
            full_bright: true,
            transform: PropTransform::Head,
        }),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn plain_arena_notices_recover_on_the_next_engine_tick() -> Result {
    let f = Fixture::new().await?;
    let id = f.engine.arena()?.match_of(f.world.uuid).ok_or("match")?;
    let (a, _peer) = viewer_in(&f.engine.server, &f.world)?;
    let game = Arc::clone(&f.game);
    let queue = f.engine.commands();
    let (first, exhausted) = queue
        .try_enqueue(move |ctx| {
            let sent = ctx.broadcast_to_match(id, "first");
            let filled = game.reserve(1023);
            let (_, pinned) = ctx.pin_match(id)?;
            Some((sent, filled, pinned.broadcast_to_match(id, "full")))
        })?
        .wait()
        .await?;
    assert_eq!(exhausted, Some((1, true, 0)));
    let (next, sent) = queue
        .try_enqueue(move |ctx| ctx.broadcast_to_match(id, "next"))?
        .wait()
        .await?;
    assert!(next > first);
    assert_eq!(sent, 1);
    a.client.clear_player();
    f.engine.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_custom_block_correction_cannot_cross_a_transfer() -> Result {
    let f = Fixture::new().await?;
    let (player, mut peer) = viewer_in(&f.engine.server, &f.world)?;
    let staging = Arc::clone(&f.engine.server.worlds.load()[0]);
    // Transfer after the adapter's initial world check and first correction,
    // just as it takes the second predicted block from the pair.
    let target = BlockPos::new(9, 64, 8);
    let positions = [BlockPos::new(8, 64, 8), target]
        .into_iter()
        .inspect(|pos| {
            if *pos == target {
                player.change_world_chunks(&f.world.level, &staging);
            }
        });
    crate::blocks::resync(&player, &f.world, positions, pumpkin_util::Hand::Right);
    assert!(Arc::ptr_eq(&player.world(), &staging));
    assert_eq!(collect(&player, &mut peer).await?.blocks, [[8, 64, 8]]);
    assert!(f.world.remove_player(&player, false).await.is_some());
    player.client.clear_player();
    f.engine.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn actual_viewers_and_late_prop_pairing_share_one_boundary() -> Result {
    let f = Fixture::new().await?;
    let (a, mut first) = viewer_in(&f.engine.server, &f.world)?;
    let (b, mut second) = viewer_in(&f.engine.server, &f.world)?;
    let glide = Presentation::Prop {
        slot: 31,
        viewer: None,
        change: PropChange::Glide {
            to: [3., 65., 1.],
            yaw: 0.,
            pitch: 0.,
            ticks: 5,
        },
    };
    // Leave room for two spawns with metadata and one public glide.
    assert!(f.game.reserve(1018));
    assert!(f.send(lantern(None, "minecraft:lantern")));
    assert!(f.send(glide.clone()));
    assert!(!f.send(glide.clone()));
    assert!(!f.send(Presentation::ActionBar {
        viewer: Some(a.gameprofile.id),
        text: "too late".into()
    }));
    let (c, mut late) = viewer_in(&f.engine.server, &f.world)?;
    f.game.tick(&f.world);
    assert!(collect(&c, &mut late).await?.displays.is_empty());
    assert_eq!(collect(&a, &mut first).await?.metadata.len(), 2);
    assert_eq!(collect(&b, &mut second).await?.metadata.len(), 2);
    f.game.begin_tick(1);
    f.game.tick(&f.world);
    assert_eq!(collect(&c, &mut late).await?.displays.len(), 1);
    assert!(f.send(glide));
    for player in [a, b, c] {
        player.client.clear_player();
    }
    f.engine.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn props_follow_their_audience_and_glide_in_one_packet() -> Result {
    let f = Fixture::new().await?;
    let (a, mut first) = viewer_in(&f.engine.server, &f.world)?;
    let (b, mut second) = viewer_in(&f.engine.server, &f.world)?;
    let staging = Arc::clone(&f.engine.server.worlds.load()[0]);
    let (outside, mut other) = viewer_in(&f.engine.server, &staging)?;
    let private = Some(a.gameprofile.id);
    assert!(f.send(lantern(private, "minecraft:lantern")));
    let seen = collect(&a, &mut first).await?;
    assert_eq!(seen.displays.len(), 1);
    let (old, uuid, origin) = seen.displays[0];
    assert_eq!(game_prop_slot(uuid), Some(31));
    assert_eq!(origin, [1., 64., -1.]);
    let [(entity, initial)] = seen.metadata.as_slice() else {
        return Err("missing initial pose".into());
    };
    assert_eq!(*entity, old);
    assert_eq!(initial.scale, Some([2.; 3]));
    assert_eq!(initial.item.as_deref(), Some("minecraft:lantern"));
    assert_eq!(initial.item_transform, Some(5));
    assert_eq!(initial.brightness, Some((15 << 4) | (15 << 20)));
    assert!(collect(&b, &mut second).await?.displays.is_empty());

    // A refused show must not publish a half-constructed display.
    assert!(!f.send(lantern(None, "minecraft:air")));
    assert!(!f.send(lantern(None, &ContentId::generate().to_string())));
    assert_eq!(f.game.props().get(&31), Some(&private));
    assert!(collect(&a, &mut first).await?.removed.is_empty());
    assert!(collect(&b, &mut second).await?.displays.is_empty());
    assert!(f.send(lantern(None, "minecraft:torch")));
    let replaced = collect(&a, &mut first).await?;
    assert_eq!(replaced.removed, [old]);
    assert_eq!(replaced.displays, collect(&b, &mut second).await?.displays);
    let new = replaced.displays[0].0;
    assert_ne!(old, new);
    assert!(f.send(Presentation::Prop {
        viewer: None,
        slot: 31,
        change: PropChange::Glide {
            to: [4., 65., 8.],
            yaw: 90.,
            pitch: -45.,
            ticks: 59
        },
    }));
    f.game.tick(&f.world);
    let glide = collect(&a, &mut first).await?;
    assert!(glide.displays.is_empty());
    assert_eq!(glide.metadata, collect(&b, &mut second).await?.metadata);
    let [(entity, moved)] = glide.metadata.as_slice() else {
        return Err("expected one glide".into());
    };
    assert_eq!(*entity, new);
    assert_eq!(moved.translation, Some([3., 1., 9.]));
    assert_eq!(moved.duration, Some(59));
    assert!(moved.item.is_none());
    assert_ne!(moved.left_rotation, initial.left_rotation);

    let (late, mut third) = viewer_in(&f.engine.server, &f.world)?;
    f.game.tick(&f.world);
    let joined = collect(&late, &mut third).await?;
    assert_eq!(joined.displays, replaced.displays);
    assert_eq!(joined.metadata[0].1.duration, Some(0));
    assert_eq!(joined.metadata[0].1.translation, moved.translation);
    assert_eq!(
        joined.metadata[0].1.item.as_deref(),
        Some("minecraft:torch")
    );
    late.set_client_loaded(false);
    f.game.tick(&f.world);
    assert_eq!(collect(&late, &mut third).await?.removed, [new]);
    late.set_client_loaded(true);
    f.game.tick(&f.world);
    assert_eq!(collect(&late, &mut third).await?.metadata, joined.metadata);
    f.game.end_round(&f.world);
    f.game.clear(&f.world, None);
    assert_eq!(collect(&a, &mut first).await?.removed, [new]);
    assert_eq!(collect(&b, &mut second).await?.removed, [new]);
    assert_eq!(collect(&late, &mut third).await?.removed, [new]);
    let unseen = collect(&outside, &mut other).await?;
    assert!(unseen.displays.is_empty() && unseen.metadata.is_empty() && unseen.removed.is_empty());

    assert!(f.send(lantern(private, "minecraft:lantern")));
    let private_id = collect(&a, &mut first).await?.displays[0].0;
    assert!(f.world.remove_player(&a, false).await.is_some());
    f.game.clear(&f.world, private);
    assert_eq!(collect(&a, &mut first).await?.removed, [private_id]);
    // Reset retires the presentation even if the guest has already stopped.
    assert!(f.send(lantern(None, "minecraft:lantern")));
    let retired = collect(&b, &mut second).await?.displays[0].0;
    f.game.retire(&f.world);
    assert!(!f.send(lantern(None, "minecraft:lantern")));
    f.game.tick(&f.world);
    f.game.clear(&f.world, None);
    let last = collect(&b, &mut second).await?;
    assert_eq!(last.removed, [retired]);
    assert!(last.displays.is_empty());
    for player in [a, b, late, outside] {
        player.client.clear_player();
    }
    f.engine.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn props_follow_the_socket_pack_and_retire_with_the_item() -> Result {
    let f = Fixture::new().await?;
    let (player, mut peer) = viewer_in(&f.engine.server, &f.world)?;
    let sessions = [(player.gameprofile.id, player.entity_id().wrapping_add(1))].into();
    let stale = crate::arena::Audience {
        world: &f.world,
        sessions: Some(&sessions),
        delivery: None,
    };
    assert!(!f.game.apply(
        stale,
        lantern(Some(player.gameprofile.id), "minecraft:lantern")
    ));
    assert!(collect(&player, &mut peer).await?.displays.is_empty());
    let id = ContentId::generate();
    let release = Some(atoll_types::ReleaseId::generate());
    let set = serde_json::from_value(json!({
        "assets": {"demo:coin.json": "a".repeat(64)},
        "entries": [
            {"id": id, "key": "demo:coin", "schema_version": 1,
                "definition": {"kind": "item", "data": {
                    "display_name": [{"text": "Coin"}], "material": "minecraft:paper",
                    "model": {"path": "demo:coin.json", "hash": "a".repeat(64)}}}}
        ]
    }))?;
    let selectors = BTreeMap::from([(id, "demo:coin".parse()?)]);
    let registry = Arc::new(
        atoll_content::ItemRegistry::compile(&set, &selectors)
            .map_err(|error| format!("{error:?}"))?,
    );
    f.engine
        .install_item_release(release, registry, "en")
        .await?;
    assert!(!f.send(lantern(None, &ContentId::generate().to_string())));
    let item = id.to_string();
    assert!(f.send(lantern(None, &item)));
    let full = collect(&player, &mut peer).await?;
    assert_eq!(full.metadata[0].1.item.as_deref(), Some(item.as_str()));
    assert_eq!(full.metadata[0].1.item_model.as_deref(), Some("demo:coin"));
    assert!(f.send(Presentation::Prop {
        slot: 31,
        viewer: None,
        change: PropChange::Glide {
            to: [12., 65., 8.],
            yaw: 45.,
            pitch: 0.,
            ticks: 40,
        },
    }));
    let glide = collect(&player, &mut peer).await?;
    assert_eq!(glide.metadata[0].1.duration, Some(40));
    crate::packs::install(&f.engine.server)?;
    f.game.tick(&f.world);
    let fallback = collect(&player, &mut peer).await?;
    assert!(fallback.displays.is_empty());
    assert_eq!(fallback.metadata.len(), 1);
    assert_eq!(fallback.metadata[0].0, full.displays[0].0);
    assert_eq!(fallback.metadata[0].1.duration, None);
    assert_eq!(fallback.metadata[0].1.translation, None);
    assert_eq!(fallback.metadata[0].1.item.as_deref(), Some(item.as_str()));
    assert_eq!(
        fallback.metadata[0].1.item_model.as_deref(),
        Some(crate::items::RETIRED_MODEL)
    );
    f.engine.install_item_release(release, None, "en").await?;
    f.game.tick(&f.world);
    assert_eq!(
        collect(&player, &mut peer).await?.removed,
        [full.displays[0].0]
    );
    player.client.clear_player();
    f.engine.shutdown().await?;
    Ok(())
}

fn title(viewer: Uuid) -> Presentation {
    Presentation::Title {
        viewer: Some(viewer),
        card: Some(TitleCard {
            text: "Round".into(),
            subtitle: "Ready".into(),
            fade_in: 1,
            stay: 4,
            fade_out: 2,
        }),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn long_titles_release_the_screen_at_the_first_round_deadline() -> Result {
    use atoll_types::play::ROUND_END_CUE_TICKS;
    let f = Fixture::new().await?;
    let (a, mut peer) = viewer_in(&f.engine.server, &f.world)?;
    let mut long = title(a.gameprofile.id);
    if let Presentation::Title {
        card: Some(card), ..
    } = &mut long
    {
        card.stay = 12_000;
    }
    assert!(f.send(long));
    f.game.end_round(&f.world);
    for _ in 1..ROUND_END_CUE_TICKS {
        f.game.tick(&f.world);
    }
    assert!(lock(&a.title_owner).is_some());
    f.game.end_round(&f.world);
    f.game.tick(&f.world);
    assert!(lock(&a.title_owner).is_none());
    assert_eq!(
        collect(&a, &mut peer).await?.hud.last(),
        Some(&HudPacket::ClearTitles)
    );
    a.client.clear_player();
    f.engine.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn round_end_restores_rules_now_and_expires_only_the_old_displays() -> Result {
    use atoll_types::play::ROUND_END_CUE_TICKS;
    use std::sync::atomic::Ordering::Relaxed;

    let f = Fixture::new().await?;
    let (a, mut peer) = viewer_in(&f.engine.server, &f.world)?;
    let viewer = Some(a.gameprofile.id);
    let bar = |slot| Presentation::BossBar {
        viewer,
        slot,
        value: Some(Bar {
            text: "Final".into(),
            color: BarColor::Purple,
            progress: 1.,
        }),
    };
    let sound = |name: &str| Presentation::Play {
        viewer,
        name: name.into(),
        at: None,
        volume: 1.,
        pitch: 1.,
        channel: Category::Ambient,
    };
    assert!(f.send(Presentation::Restrict(Restrictions {
        no_hunger: true,
        ..Default::default()
    })));
    assert!(f.send(title(a.gameprofile.id)));
    assert!(f.send(bar(0)));
    assert!(f.send(bar(1)));
    assert!(f.send(sound("block.note_block.bell")));
    assert!(f.send(sound("block.note_block.pling")));
    assert!(!f.game.rules.hunger.load(Relaxed));
    f.game.end_round(&f.world);
    assert!(f.game.rules.hunger.load(Relaxed));
    let opening = collect(&a, &mut peer).await?;
    assert!(opening.hud.contains(&HudPacket::Title("Round".into())));
    assert!(!opening.hud.contains(&HudPacket::ClearTitles));
    assert_eq!(opening.audio.len(), 2);
    let bars: Vec<_> = opening
        .hud
        .into_iter()
        .filter_map(|p| match p {
            HudPacket::BossAdded { uuid, .. } => Some(uuid),
            _ => None,
        })
        .collect();
    assert_eq!(bars.len(), 2);
    for _ in 0..6 {
        f.game.tick(&f.world);
    }
    assert!(lock(&a.title_owner).is_some());
    f.game.tick(&f.world);
    assert!(lock(&a.title_owner).is_none());
    assert!(f.send(bar(1)));
    assert!(f.send(sound("block.note_block.pling")));
    for _ in 7..ROUND_END_CUE_TICKS {
        f.game.tick(&f.world);
    }
    let expired = collect(&a, &mut peer).await?;
    assert_eq!(
        expired.hud,
        [HudPacket::ClearTitles, HudPacket::BossRemoved(bars[0])]
    );
    assert!(
        matches!(expired.audio.as_slice(), [_, SoundPacket::Stop { name: Some(name), .. }] if name.ends_with("bell"))
    );
    f.game.clear(&f.world, None);
    let closed = collect(&a, &mut peer).await?;
    assert_eq!(closed.hud, [HudPacket::BossRemoved(bars[1])]);
    assert!(
        matches!(closed.audio.as_slice(), [SoundPacket::Stop { name: Some(name), .. }] if name.ends_with("pling"))
    );
    a.client.clear_player();
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn private_and_shared_cues_have_separate_cleanup_for_each_connection() -> Result {
    let f = Fixture::new().await?;
    let (a, mut first) = viewer_in(&f.engine.server, &f.world)?;
    let (b, mut second) = viewer_in(&f.engine.server, &f.world)?;
    let viewer = Some(a.gameprofile.id);
    // Services installed after the match was opened must still be found.
    let sounds = f.release()?;
    let huds = f.engine.install_huds(HudContent {
        release: None,
        direct_pack: true,
        registry: Arc::default(),
    })?;
    let at = [1., 64., 2.];
    let play = |viewer, name: &str, at| Presentation::Play {
        viewer,
        name: name.into(),
        at,
        volume: 0.75,
        pitch: 1.25,
        channel: Category::Ambient,
    };
    assert!(!f.send(play(Some(Uuid::new_v4()), "block.note_block.bell", None)));
    assert!(!f.send(play(viewer, "port:missing", None)));
    assert!(f.send(play(viewer, "block.note_block.bell", None)));
    assert!(f.send(play(None, "port:bell", Some(at))));
    assert!(f.send(Presentation::Dust {
        viewer,
        start: at,
        end: Some([3., 66., 4.]),
        count: 3,
        spread: 0.25,
        color: 0x112233,
    }));
    assert!(f.send(title(a.gameprofile.id)));
    assert!(f.send(Presentation::ActionBar {
        viewer,
        text: "Take cover".into()
    }));
    let bar = |text: &str| Presentation::BossBar {
        viewer,
        slot: 2,
        value: Some(Bar {
            text: text.into(),
            color: BarColor::Purple,
            progress: 0.5,
        }),
    };
    assert!(f.send(bar("Time")));
    assert!(f.send(bar("Last minute")));
    assert!(f.send(Presentation::Lightning { at }));

    let one = collect(&a, &mut first).await?;
    let two = collect(&b, &mut second).await?;
    assert_eq!(
        one.dust,
        [
            (Vector3::new(1., 64., 2.), 1),
            (Vector3::new(2., 65., 3.), 1),
            (Vector3::new(3., 66., 4.), 1),
        ]
    );
    assert!(two.dust.is_empty() && two.hud.is_empty(), "{two:?}");
    assert_eq!(one.bolts.len(), 1);
    assert_eq!(two.bolts.len(), 1);
    assert!(matches!(one.audio.as_slice(), [
        SoundPacket::Play { name, channel, place: SoundPlace::Entity(entity), volume: 0.75, pitch: 1.25, .. },
        SoundPacket::Play { name: release, place: SoundPlace::Position(pos), .. }
    ] if name == "minecraft:block.note_block.bell" && channel == "ambient" && *entity == a.entity_id() && release == "port:bell" && *pos == at));
    assert!(
        matches!(two.audio.as_slice(), [SoundPacket::Play { name, .. }] if name == "port:bell")
    );
    let [
        HudPacket::TitleTimes {
            fade_in: 1,
            stay: 4,
            fade_out: 2,
        },
        HudPacket::Subtitle(sub),
        HudPacket::Title(line),
        HudPacket::ActionBar(action),
        HudPacket::BossAdded {
            uuid,
            title: original,
        },
        HudPacket::BossTitle {
            uuid: updated,
            title: next,
        },
    ] = one.hud.as_slice()
    else {
        return Err(format!("unexpected HUD {:?}", one.hud).into());
    };
    assert_eq!(uuid, updated);
    assert_eq!(
        [sub, line, action, original, next].map(String::as_str),
        ["Ready", "Round", "Take cover", "Time", "Last minute"]
    );

    // A transfer detaches this player without a network leave event. Its
    // old world must release the socket before the guest's next boundary.
    assert!(f.world.remove_player(&a, false).await.is_some());
    assert_eq!(sounds.active(PlayerId(a.gameprofile.id)), 0);
    assert!(lock(&a.title_owner).is_none());
    // The following roster diff must not replay the cleanup.
    f.game.clear(&f.world, viewer);
    let ended = collect(&a, &mut first).await?;
    assert_eq!(
        ended.hud,
        [
            HudPacket::ClearTitles,
            HudPacket::ActionBar(String::new()),
            HudPacket::BossRemoved(*uuid),
        ]
    );
    assert_eq!(ended.audio.len(), 2);
    assert!(
        ended
            .audio
            .iter()
            .all(|packet| matches!(packet, SoundPacket::Stop { .. }))
    );
    assert!(ended.removed.contains(&one.bolts[0]));
    assert_eq!(sounds.active(PlayerId(a.gameprofile.id)), 0);
    assert_eq!(sounds.active(PlayerId(b.gameprofile.id)), 1);
    assert_eq!(huds.viewer_count(), 0);
    f.game.tick(&f.world);
    f.game.tick(&f.world);
    f.game.clear(&f.world, None);
    f.game.clear(&f.world, None);
    let ended = collect(&b, &mut second).await?;
    assert_eq!(
        ended.audio,
        [SoundPacket::Stop {
            name: Some("port:bell".into()),
            channel: Some("ambient".into())
        }]
    );
    assert!(ended.removed.contains(&two.bolts[0]));
    assert!(lock(&f.game.state).viewers.is_empty());
    a.client.clear_player();
    b.client.clear_player();
    f.engine.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn delayed_departure_leaves_the_new_players_hold_and_private_prop_alone() -> Result {
    use atoll_types::play::PlayerAction;
    let f = Fixture::new().await?;
    let id = f.engine.arena()?.match_of(f.world.uuid).ok_or("match")?;
    let (a, _peer) = viewer_in(&f.engine.server, &f.world)?;
    let player = a.gameprofile.id;
    let entity = a.entity_id();
    let socket = Arc::clone(&a);
    let (_, states) = f
        .engine
        .commands()
        .try_enqueue(move |ctx| {
            let actions = ctx.game_actions(id)?;
            let observed = || {
                (
                    socket.is_movement_locked(),
                    actions.props().contains_key(&31),
                )
            };
            actions.player(PlayerAction::Hold {
                player,
                still: true,
            });
            actions.present(lantern(Some(player), "minecraft:lantern"));
            actions.clear_departed(player, entity.wrapping_add(1));
            let after_stale = observed();
            actions.clear_departed(player, entity);
            Some((after_stale, observed()))
        })?
        .wait()
        .await?;
    assert_eq!(states, Some(((true, true), (false, false))));
    a.client.clear_player();
    f.engine.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn configuration_retires_a_competitor_before_world_removal() -> Result {
    let f = Fixture::new().await?;
    let id = f.engine.arena()?.match_of(f.world.uuid).ok_or("match")?;
    let (a, _peer) = viewer_in(&f.engine.server, &f.world)?;
    let player = Arc::clone(&a);
    let (_, counts) = f
        .engine
        .commands()
        .try_enqueue(move |ctx| {
            let java = player.client.java()?;
            let playing = ctx.match_players(id)?.len();
            java.connection_state.store(ConnectionState::Config);
            let switching = ctx.match_players(id)?.len();
            java.connection_state.store(ConnectionState::Play);
            Some((playing, switching))
        })?
        .wait()
        .await?;
    assert_eq!(counts, Some((1, 0)));
    assert!(f.world.get_player_by_uuid(a.gameprofile.id).is_some());
    a.client.clear_player();
    f.engine.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reconfiguration_drops_claims_without_writing_play_packets() -> Result {
    let f = Fixture::new().await?;
    let (a, mut peer) = viewer_in(&f.engine.server, &f.world)?;
    let id = a.gameprofile.id;
    let viewer = Some(id);
    let notice = Presentation::ActionBar {
        viewer,
        text: "Changing map".into(),
    };

    // Installing the HUD after the first cue must not strand that cue.
    assert!(f.send(notice.clone()));
    let huds = f.engine.install_huds(HudContent {
        release: None,
        direct_pack: true,
        registry: Arc::default(),
    })?;
    f.game.clear(&f.world, viewer);
    assert_eq!(
        collect(&a, &mut peer).await?.hud,
        [
            HudPacket::ActionBar("Changing map".into()),
            HudPacket::ActionBar(String::new())
        ]
    );

    let sounds = f.release()?;
    assert!(f.send(Presentation::Play {
        viewer,
        name: "port:bell".into(),
        at: None,
        volume: 1.,
        pitch: 1.,
        channel: Category::Ambient,
    }));
    assert!(f.send(title(id)));
    assert!(f.send(notice));
    assert!(f.send(Presentation::BossBar {
        viewer,
        slot: 1,
        value: Some(Bar {
            text: "Time".into(),
            color: BarColor::Red,
            progress: 1.
        }),
    }));
    assert!(f.send(Presentation::Lightning { at: [0., 64., 0.] }));
    assert!(f.send(lantern(viewer, "minecraft:lantern")));
    let opening = collect(&a, &mut peer).await?;
    assert_eq!(opening.displays.len(), 1);
    assert_eq!(opening.bolts.len(), 1);
    assert_eq!(sounds.active(PlayerId(id)), 1);
    assert_eq!(huds.viewer_count(), 1);
    let java = a.client.java().ok_or("missing client")?;
    java.connection_state.store(ConnectionState::Config);
    f.game.tick(&f.world);
    java.connection_state.store(ConnectionState::Play);
    assert_eq!(sounds.active(PlayerId(id)), 0);
    assert_eq!(huds.viewer_count(), 0);
    assert!(lock(&a.title_owner).is_none());
    let released = collect(&a, &mut peer).await?;
    assert!(
        released.hud.is_empty() && released.audio.is_empty(),
        "{released:?}"
    );
    assert!(released.removed.is_empty(), "{released:?}");
    a.client.clear_player();
    f.engine.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn automatic_scenes_reach_staging_but_the_game_owns_its_match() -> Result {
    let f = Fixture::new().await?;
    let (inside, _peer) = viewer_in(&f.engine.server, &f.world)?;
    let staging = Arc::clone(&f.engine.server.worlds.load()[0]);
    let (outside, _other) = viewer_in(&f.engine.server, &staging)?;
    let scene = ContentId::generate();
    let data = serde_json::from_value(json!({
        "duration_ticks":400,"cancellation":"skippable",
        "starts":{"arrival":"always","interval":{"min_ticks":1,"max_ticks":1}},
        "tracks":[{"kind":"text","cues":[{"tick":0,"value":[{"text":"Outside"}]}]}]
    }))?;
    f.engine.install_scenes(SceneContent {
        scenes: [(scene, ("port:arrival".parse()?, data))].into(),
        ..Default::default()
    })?;
    tokio::time::timeout(Duration::from_secs(10), async {
        while lock(&outside.title_owner).is_none() {
            f.engine.commands().try_enqueue(|_| ())?.wait().await?;
        }
        Ok::<(), crate::CommandError>(())
    })
    .await??;
    assert!(lock(&inside.title_owner).is_none());
    assert!(!f.engine.stop_scene(inside.gameprofile.id));
    f.engine.play_scene(inside.gameprofile.id, scene)?;
    assert!(f.engine.stop_scene(inside.gameprofile.id));
    inside.client.clear_player();
    outside.client.clear_player();
    f.engine.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scene_takeover_survives_game_expiry_and_cleanup() -> Result {
    let f = Fixture::new().await?;
    let (a, mut peer) = viewer_in(&f.engine.server, &f.world)?;
    let id = a.gameprofile.id;
    assert!(f.send(title(id)));
    let borrowed = *lock(&a.title_owner);
    assert!(borrowed.is_some());
    let scene = ContentId::generate();
    let data = serde_json::from_value(json!({
        "duration_ticks": 1200, "cancellation": "runtime_only",
        "tracks": [{"kind":"text","cues":[{"tick":0,"value":[{"text":"Scene title"}]}]}]
    }))?;
    f.engine.install_scenes(SceneContent {
        scenes: [(scene, ("port:scene".parse()?, data))].into(),
        ..Default::default()
    })?;
    f.engine.play_scene(id, scene)?;
    tokio::time::timeout(Duration::from_secs(10), async {
        while *lock(&a.title_owner) == borrowed {
            f.engine.commands().try_enqueue(|_| ())?.wait().await?;
        }
        Ok::<(), crate::CommandError>(())
    })
    .await??;
    let scene_owner = *lock(&a.title_owner);
    assert!(scene_owner.is_some());
    assert!(!f.send(title(id)));
    for _ in 0..7 {
        f.game.tick(&f.world);
    }
    f.game.clear(&f.world, None);
    assert_eq!(*lock(&a.title_owner), scene_owner);
    let output = collect(&a, &mut peer).await?;
    assert_eq!(
        output.hud.last(),
        Some(&HudPacket::Title("Scene title".into()))
    );
    assert!(f.engine.stop_scene(id));
    assert_eq!(*lock(&a.title_owner), None);
    assert_eq!(collect(&a, &mut peer).await?.hud, [HudPacket::ClearTitles]);
    a.client.clear_player();
    f.engine.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restrictions_apply_only_to_the_match_and_end_with_the_round() -> Result {
    let f = Fixture::new().await?;
    let (player, _peer) = viewer_in(&f.engine.server, &f.world)?;
    let base_time = f.world.get_time_of_day();
    let base_sky = (f.world.is_raining(), f.world.is_thundering());
    let base_rules = f.world.level_info.load().game_rules.clone();
    let staging = Arc::clone(&f.engine.server.worlds.load()[0]);
    let staging_rules = staging.level_info.load().game_rules.clone();
    let limits = Restrictions {
        no_hunger: true,
        no_healing: true,
        no_drops: true,
        no_breaking: true,
        no_placing: false,
    };
    assert!(f.send(Presentation::Restrict(limits)));
    assert!(f.send(Presentation::Sky {
        time: 18_000,
        climate: Weather::Thunder
    }));
    assert_eq!(f.world.get_time_of_day(), 18_000);
    assert!(f.world.is_raining() && f.world.is_thundering());
    let policy = f.world.player_policy.get().ok_or("missing policy")?;
    assert!(!policy.hunger() && !policy.allow_drops());
    assert!(!policy.may_break() && policy.may_place());
    let info = f.world.level_info.load();
    assert!(info.game_rules.keep_inventory && !info.game_rules.block_drops);
    assert!(!info.game_rules.natural_health_regeneration);
    assert_eq!(staging.level_info.load().game_rules, staging_rules);
    let pos = BlockPos::new(info.spawn_x + 1, 64, info.spawn_z + 1);
    drop(info);

    let world = Arc::clone(&f.world);
    let miner = Arc::clone(&player);
    let (_, (food, health, broken, dropped)) = f
        .engine
        .commands()
        .try_enqueue(move |_| {
            use pumpkin_data::Block;
            use pumpkin_world::world::BlockFlags;
            let hunger = &miner.hunger_manager;
            miner.set_health(10.0);
            hunger.set_saturation(5.0);
            hunger.set_exhaustion(8.0);
            hunger.tick_timer.store(9);
            hunger.tick(&miner);
            world.set_block_state(&pos, Block::STONE.default_state.id, BlockFlags::NOTIFY_ALL);
            let broken = miner.break_block(&world, &pos)
                || world.get_block_state_id(&pos) != Block::STONE.default_state.id;
            let before = world.entities.load().len();
            world.drop_stack(&pos, ItemStack::new(1, &Item::APPLE));
            (
                hunger.saturation.load(),
                miner.living_entity.health.load(),
                broken,
                world.entities.load().len() != before,
            )
        })?
        .wait()
        .await?;
    assert_eq!((food, health, broken, dropped), (5.0, 10.0, false, false));

    // Replacing a restriction must refer to the original rules, not the
    // previous guest setting. One player leaving does not change the sky.
    assert!(f.send(Presentation::Restrict(Restrictions {
        no_placing: true,
        ..Default::default()
    })));
    assert!(policy.hunger() && policy.allow_drops());
    assert!(policy.may_break() && !policy.may_place());
    assert_eq!(f.world.level_info.load().game_rules, base_rules);
    f.game.clear(&f.world, Some(player.gameprofile.id));
    assert_eq!(f.world.get_time_of_day(), 18_000);
    f.game.clear(&f.world, None);
    assert_eq!(f.world.get_time_of_day(), base_time);
    assert_eq!((f.world.is_raining(), f.world.is_thundering()), base_sky);
    assert!(policy.may_place());
    f.world.set_time_of_day(9_000);
    f.game.clear(&f.world, None);
    assert_eq!(
        f.world.get_time_of_day(),
        9_000,
        "a second clear has no claim"
    );
    assert!(f.send(Presentation::Restrict(limits)));
    f.game.retire(&f.world);
    // An action captured by an earlier tick cannot repopulate a closed world.
    assert!(!f.send(Presentation::Restrict(limits)));
    assert!(!f.send(title(player.gameprofile.id)));
    assert!(policy.hunger() && policy.allow_drops() && policy.may_break());
    assert!(lock(&player.title_owner).is_none());
    player.client.clear_player();
    f.engine.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn title_pictures_are_private_timed_and_respect_the_viewer() -> Result {
    use atoll_content::{HudRegistry, RegisteredFont, RegisteredHud};
    use pumpkin_core::plugin::player::player_command_preprocess::PlayerCommandPreprocessEvent;

    let f = Fixture::new().await?;
    let (a, mut first) = viewer_in(&f.engine.server, &f.world)?;
    let (b, mut second) = viewer_in(&f.engine.server, &f.world)?;
    let id = ContentId::generate();
    let font: RegisteredFont = serde_json::from_value(json!({
        "id": id, "key": "hall:signs", "glyphs": {
            "mask": {"character": "\u{e000}", "advance": 9, "glyph": {
                "kind": "bitmap", "height": 8, "ascent": 7,
                "source": {"path":"hall:textures/font/mask.png","hash":"a".repeat(64)}
            }}
        }
    }))?;
    let panel: RegisteredHud = serde_json::from_value(json!({
        "id": ContentId::generate(), "key":"hall:panel", "hud": {
            "surface":"title", "width":9,
            "layers":[{"x":0,"y":0,"glyph":{"font":id,"glyph":"mask"}}]
        }
    }))?;
    let registry = Arc::new(HudRegistry::for_preview(panel, [font])?);
    let content = |direct_pack| HudContent {
        release: None,
        direct_pack,
        registry: Arc::clone(&registry),
    };
    let huds = f.engine.install_huds(content(true))?;
    let picture = |viewer| Presentation::Picture {
        viewer,
        hud: "hall:panel".into(),
        fallback: "Caught".into(),
        ticks: 2,
    };
    let viewer = Some(a.gameprofile.id);
    assert!(f.send(picture(viewer)));
    assert!(!f.send(picture(viewer)));
    let output = collect(&a, &mut first).await?;
    assert!(
        output
            .hud
            .iter()
            .any(|line| matches!(line, HudPacket::Title(s) if s.contains('\u{e000}')))
    );
    assert!(collect(&b, &mut second).await?.hud.is_empty());
    f.game.tick(&f.world);
    assert!(lock(&a.title_owner).is_some());
    f.game.tick(&f.world);
    assert!(lock(&a.title_owner).is_none());
    let event = PlayerCommandPreprocessEvent::new(Arc::clone(&b), "pictures off".into());
    let event = f
        .engine
        .server
        .plugin_manager
        .fire(&f.engine.server, event)
        .await;
    assert!(event.cancelled);
    assert!(f.send(picture(Some(b.gameprofile.id))));
    assert!(
        collect(&b, &mut second)
            .await?
            .hud
            .contains(&HudPacket::ActionBar("Caught".into()))
    );
    assert!(lock(&b.title_owner).is_none());
    huds.replace(content(false));
    for _ in 2..100 {
        f.game.tick(&f.world);
    }
    assert!(f.send(picture(viewer)));
    assert!(
        collect(&a, &mut first)
            .await?
            .hud
            .contains(&HudPacket::ActionBar("Caught".into()))
    );
    assert!(lock(&a.title_owner).is_none());
    a.client.clear_player();
    b.client.clear_player();
    f.engine.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn long_picture_alternatives_expire_and_yield_to_newer_lines() -> Result {
    use atoll_types::play::ROUND_END_CUE_TICKS;
    let f = Fixture::new().await?;
    let (a, mut first) = viewer_in(&f.engine.server, &f.world)?;
    let (b, mut second) = viewer_in(&f.engine.server, &f.world)?;
    assert!(f.send(Presentation::Picture {
        viewer: None,
        hud: "hall:panel".into(),
        fallback: "A shadow".into(),
        ticks: 200,
    }));
    assert!(f.send(Presentation::ActionBar {
        viewer: Some(b.gameprofile.id),
        text: "Run".into(),
    }));
    f.game.end_round(&f.world);
    for _ in 1..ROUND_END_CUE_TICKS {
        f.game.tick(&f.world);
    }
    let shadow = HudPacket::ActionBar("A shadow".into());
    let cleared = HudPacket::ActionBar(String::new());
    let seen = collect(&a, &mut first).await?;
    assert!(seen.hud.len() > 1 && seen.hud.iter().all(|packet| packet == &shadow));
    assert_eq!(
        collect(&b, &mut second).await?.hud,
        [shadow, HudPacket::ActionBar("Run".into()), cleared.clone()]
    );
    f.game.end_round(&f.world);
    f.game.tick(&f.world);
    assert_eq!(collect(&a, &mut first).await?.hud, [cleared]);
    a.client.clear_player();
    b.client.clear_player();
    f.engine.shutdown().await?;
    Ok(())
}
