//! Real Java clients and an unticked server so no damage, item-use or
//! metadata packet can race a simulated tick.

use std::{error::Error, num::NonZero, time::Duration};

mod collision;
mod condition;
mod items;
mod round_blocks;
mod view;
use atoll_wire::hud::HudPacket;
use pumpkin_config::{AdvancedConfiguration, BasicConfiguration, TelemetryConfig};
use pumpkin_core::{data::VanillaData, server::Server};
use pumpkin_data::{
    damage::DamageType,
    packet::{CURRENT_MC_VERSION, PacketId, clientbound::play as client},
};
use pumpkin_protocol::{ClientPacket, RawPacket, java::client::play::CActionBar};
use pumpkin_util::{GameMode, math::vector2::Vector2, text::TextComponent};
use pumpkin_world::{chunk::ChunkData, cylindrical_chunk_iterator::Cylindrical};
use tokio::io::DuplexStream;

use super::*;

type Result<T = ()> = std::result::Result<T, Box<dyn Error>>;

struct Fixture {
    _dir: tempfile::TempDir,
    server: Arc<Server>,
    world: Arc<World>,
    game: Arc<GamePlayers>,
}

struct Bot {
    player: Arc<Player>,
    peer: DuplexStream,
}

impl Drop for Bot {
    fn drop(&mut self) {
        self.player.client.clear_player();
    }
}

impl Fixture {
    async fn new() -> Result<Self> {
        Self::with_services(&crate::arena::presentation::Services::default()).await
    }

    async fn with_services(services: &crate::arena::presentation::Services) -> Result<Self> {
        let fixture = Self::without_policy().await?;
        fixture
            .game
            .install(&fixture.world, Arc::new(GamePresentation::new(services)));
        assert!(fixture.game.tick(&fixture.world, Some((1, 0))).is_empty());
        Ok(fixture)
    }

    async fn without_policy() -> Result<Self> {
        let dir = tempfile::tempdir()?;
        let basic = BasicConfiguration {
            default_level_name: dir.path().join("arena").to_string_lossy().into_owned(),
            allow_end: false,
            allow_nether: false,
            // Only match rules should restrict use in the fixture chunk.
            spawn_protection: 0,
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
        Ok(Self::with_server(dir, server))
    }

    fn with_server(dir: tempfile::TempDir, server: Arc<Server>) -> Self {
        let world = Arc::clone(&server.worlds.load()[0]);
        world
            .level
            .loaded_chunks
            .insert(Vector2::new(0, 0), ChunkData::empty_sync(0, 0));
        // Respawn sends the centre chunk before the teleport. Keep it
        // inside our one loaded chunk even on a newly seeded world.
        world.level_info.rcu(|info| {
            let mut info = (**info).clone();
            info.spawn_x = 4;
            info.spawn_y = 65;
            info.spawn_z = 4;
            info
        });
        let game = Arc::new(GamePlayers::default());
        Self {
            _dir: dir,
            server,
            world,
            game,
        }
    }

    fn bot(&self, x: f64) -> Result<Bot> {
        self.bot_in(&self.world, x)
    }

    fn bot_in(&self, world: &Arc<World>, x: f64) -> Result<Bot> {
        let (player, peer) = crate::scenes::tests::viewer_in(&self.server, world)?;
        let chunk = Vector2::new(0, 0);
        player
            .watched_section
            .store(Cylindrical::new(chunk, NonZero::new(3).ok_or("view")?));
        player
            .living_entity
            .entity
            .set_pos(Vector3::new(x, 65., 4.));
        lock(&player.chunk_sender).mark_sent_out_of_band(chunk);
        assert!(player.set_observer_gamemode(GameMode::Survival));
        world.add_arriving_player(&player);
        world.pair_new_player_with_tracked_entities(&player);
        Ok(Bot { player, peer })
    }

    fn apply(&self, action: PlayerAction) {
        assert!(self.game.apply(&self.world, action));
    }
}

#[derive(Default)]
struct Observed {
    killed: bool,
    chat: bool,
    closed: Vec<i32>,
    selected: Vec<i32>,
    corrections: Vec<atoll_wire::PositionSync>,
    moves: Vec<atoll_wire::PlayPacket>,
    sounds: Vec<String>,
    spawned: Vec<i32>,
    glow: Vec<(i32, bool)>,
    cooldowns: Vec<i32>,
    removed: Vec<i32>,
}

impl Bot {
    async fn click_respawn(&mut self, server: &Arc<Server>) -> Result {
        use pumpkin_data::packet::serverbound::play::CLIENT_COMMAND;
        use pumpkin_protocol::{VarInt, java::server::play::SClientCommand};
        self.input(
            server,
            CLIENT_COMMAND,
            SClientCommand::new(VarInt(SClientCommand::PERFORM_RESPAWN)),
        )?;
        self.ack_respawn(server).await
    }

    async fn ack_respawn(&mut self, server: &Arc<Server>) -> Result {
        use pumpkin_data::packet::serverbound::play::PLAYER_LOADED;
        use pumpkin_protocol::java::server::play::SPlayerLoaded;

        self.ack_teleport(server).await?;
        self.input(server, PLAYER_LOADED, SPlayerLoaded)?;
        assert_eq!(self.player.position(), Vector3::new(4.5, 65., 4.5));
        assert!(!self.player.is_awaiting_teleport());
        assert!(!self.player.living_entity.is_dead_or_dying());
        assert!(self.player.has_client_loaded());
        Ok(())
    }

    async fn ack_teleport(&mut self, server: &Arc<Server>) -> Result {
        use pumpkin_protocol::{
            MultiVersionJavaPacket, VarInt, java::server::play::SConfirmTeleport,
        };
        let sync = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let frame = atoll_wire::read_frame(&mut self.peer, None).await?;
                if atoll_wire::is_position_sync(&frame)
                    && let atoll_wire::PlayPacket::PositionSync(sync) =
                        atoll_wire::decode_play(&frame)?
                {
                    return Result::<_>::Ok(sync);
                }
            }
        })
        .await??;
        let ([x, y, z], yaw, pitch) = sync.resolve([0.; 3], 0., 0.);
        self.input(
            server,
            PacketId(SConfirmTeleport::to_id(CURRENT_MC_VERSION)),
            SConfirmTeleport {
                teleport_id: VarInt(sync.teleport_id),
                position: Vector3::new(x, y, z),
                yaw,
                pitch,
            },
        )
    }

    fn step(&self, server: &Arc<Server>, position: Vector3<f64>) -> Result {
        use pumpkin_data::packet::serverbound::play::MOVE_PLAYER_POS;
        use pumpkin_protocol::java::server::play::SPlayerPosition;
        self.input(
            server,
            MOVE_PLAYER_POS,
            SPlayerPosition {
                position,
                collision: 1,
            },
        )
    }

    fn id(&self) -> Uuid {
        self.player.gameprofile.id
    }

    fn input(&self, server: &Arc<Server>, packet: PacketId, command: impl ClientPacket) -> Result {
        let mut data = Vec::new();
        command.write_packet_data(&mut data, &CURRENT_MC_VERSION)?;
        let packet = RawPacket {
            id: packet.0,
            payload: data.into(),
        };
        self.player
            .client
            .java()
            .ok_or("no Java client")?
            .handle_play_packet(&self.player, server, &packet)
            .map_err(|_| "Java packet refused")?;
        Ok(())
    }

    async fn read(&mut self) -> Result<Observed> {
        let marker = "boundary";
        self.player
            .try_send_client_packet(&CActionBar::new(&TextComponent::text(marker)));
        tokio::time::timeout(Duration::from_secs(10), async {
            let mut observed = Observed::default();
            loop {
                let frame = atoll_wire::read_frame(&mut self.peer, None).await?;
                if atoll_wire::is_position_sync(&frame)
                    && let atoll_wire::PlayPacket::PositionSync(sync) = atoll_wire::decode_play(&frame)?
                {
                    observed.corrections.push(sync);
                }
                if let Some(atoll_wire::sounds::SoundPacket::Play { name, .. }) = atoll_wire::sounds::decode(&frame)? {
                    observed.sounds.push(name);
                }
                if matches!(atoll_wire::hud::decode(&frame)?, Some(HudPacket::ActionBar(text)) if text == marker) {
                    return Ok(observed);
                }
                let mut packet = frame.as_slice();
                match PacketId(atoll_wire::read_varint(&mut packet)?) {
                    client::PLAYER_COMBAT_KILL => observed.killed = true,
                    client::SYSTEM_CHAT => observed.chat = true,
                    client::ADD_ENTITY => observed.spawned.push(atoll_wire::read_varint(&mut packet)?),
                    client::ENTITY_POSITION_SYNC | client::MOVE_ENTITY_POS | client::MOVE_ENTITY_POS_ROT => {
                        observed.moves.push(atoll_wire::decode_play(&frame)?);
                    }
                    client::CONTAINER_CLOSE => observed.closed.push(atoll_wire::read_varint(&mut packet)?),
                    client::SET_HELD_SLOT => observed.selected.push(atoll_wire::read_varint(&mut packet)?),
                    client::SET_ENTITY_DATA => {
                        let entity = atoll_wire::read_varint(&mut packet)?;
                        if let [0, 0, flags, 255] = packet {
                            observed.glow.push((entity, flags & 64 != 0));
                        }
                    }
                    client::REMOVE_ENTITIES => {
                        if let atoll_wire::PlayPacket::EntitiesRemoved(ids) = atoll_wire::decode_play(&frame)? {
                            observed.removed.extend(ids);
                        }
                    }
                    client::COOLDOWN => {
                        let len = usize::try_from(atoll_wire::read_varint(&mut packet)?)?;
                        packet = packet.get(len..).ok_or("short cooldown")?;
                        observed.cooldowns.push(atoll_wire::read_varint(&mut packet)?);
                    }
                    _ => {}
                }
            }
        }).await?
    }
}

#[test]
fn restarting_between_ticks_drops_the_old_rounds_entire_backlog() {
    let mut inputs = Inputs::default();
    let click = MatchInput::BlockUsed {
        player: Uuid::new_v4(),
        pos: [1, 2, 3],
    };
    assert!(inputs.drain(Some((1, 0))).is_empty());
    for next in [(2, 0), (2, 1)] {
        for _ in 0..BACKLOG {
            inputs.push(click.clone());
        }
        inputs.reserve(Uuid::new_v4(), None, 25.0);
        assert!(inputs.drain(Some(next)).is_empty());
        inputs.push(click.clone());
        assert_eq!(inputs.drain(Some(next)), std::slice::from_ref(&click));
    }
}

#[test]
fn ordinary_clicks_and_reservations_keep_capture_order_when_they_fit() {
    let mut inputs = Inputs::default();
    assert!(inputs.drain(Some((1, 0))).is_empty());
    let player = Uuid::new_v4();
    let bystander = Uuid::new_v4();
    let click = |player| MatchInput::BlockUsed {
        player,
        pos: [1, 2, 3],
    };
    inputs.push(click(player));
    inputs.push(click(bystander));
    inputs.reserve(player, Some(bystander), 21.);
    inputs.push(click(player));
    inputs.leave(bystander);
    assert_eq!(
        inputs.drain(Some((1, 0))),
        [
            click(player),
            MatchInput::Hit {
                player,
                attacker: Some(bystander),
                damage: 21.
            },
            MatchInput::Down {
                player,
                attacker: Some(bystander)
            },
            click(player),
        ]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn departure_keeps_damage_on_the_old_connection_but_discards_clicks() -> Result {
    let f = Fixture::new().await?;
    let victim = f.bot(4.)?;
    let source = f.bot(5.)?;
    let player = victim.id();
    let attacker = Some(source.id());
    f.apply(PlayerAction::Intercept { enabled: true });
    f.game.state().inputs.push(MatchInput::BlockUsed {
        player,
        pos: [0; 3],
    });
    assert!(f.game.hit(&victim.player, Some(&source.player), 25., true));
    f.game.departed(&f.world, &victim.player);
    f.game.departed(&f.world, &source.player);
    // A replacement body can already be in the world's player list.
    f.game.state().inputs.sessions.insert(player, -1);
    let (events, sessions, pending) = f.game.capture(&f.world, Some((1, 0)), true);
    assert!(!pending);
    assert_eq!(sessions[&player], victim.player.entity_id());
    assert_eq!(sessions[&source.id()], source.player.entity_id());
    assert_eq!(
        events,
        [
            MatchInput::Hit {
                player,
                attacker,
                damage: 25.
            },
            MatchInput::Down { player, attacker },
        ]
    );
    assert!(f.game.state().inputs.departing.is_empty());
    assert!(f.game.tick(&f.world, Some((1, 0))).is_empty());
    Ok(())
}

#[test]
fn combat_keeps_its_order_and_a_down_discards_the_victims_overtaken_click() {
    let owner = Some((1, 0));
    let mut inputs = Inputs::default();
    inputs.drain(owner);
    let player = Uuid::new_v4();
    let other = Uuid::new_v4();
    let click = |player, x| MatchInput::BlockUsed {
        player,
        pos: [x, 64, 0],
    };
    inputs.push(click(player, 1));
    inputs.hit(player, Some(other), 1., false);
    inputs.hit(other, Some(player), 2., false);
    let normal: Vec<_> = (0..16).map(|x| click(Uuid::new_v4(), x)).collect();
    for event in &normal {
        inputs.push(event.clone());
    }
    inputs.reserve(player, Some(other), 8.);
    inputs.push(click(player, 2));
    let mut got = inputs.drain(owner);
    got.extend(inputs.drain(owner));
    assert_eq!(
        got[..2],
        [
            MatchInput::Hit {
                player,
                attacker: Some(other),
                damage: 1.
            },
            MatchInput::Hit {
                player: other,
                attacker: Some(player),
                damage: 2.
            },
        ]
    );
    assert_eq!(
        got[2],
        MatchInput::Hit {
            player,
            attacker: Some(other),
            damage: 8.
        }
    );
    assert_eq!(
        got[3],
        MatchInput::Down {
            player,
            attacker: Some(other)
        }
    );
    assert_eq!(&got[4..20], normal.as_slice());
    assert_eq!(&got[20..], [click(player, 2)]);
    assert!(inputs.shares.is_empty());
}

#[test]
fn eight_double_clicks_cannot_delay_a_hit_or_displace_it_from_a_full_queue() {
    let owner = Some((1, 0));
    for clicks in [8, BACKLOG / 2] {
        let mut inputs = Inputs::default();
        inputs.drain(owner);
        for i in 0..clicks {
            let player = Uuid::from_u128(1 + (i % 8) as u128);
            inputs.push(MatchInput::BlockUsed {
                player,
                pos: [0; 3],
            });
            inputs.push(MatchInput::ItemUsed {
                player,
                item: "minecraft:stick".into(),
                slot: 1,
            });
        }
        let player = Uuid::from_u128(9);
        let attacker = Some(Uuid::from_u128(1));
        inputs.hit(player, attacker, 1., false);
        inputs.hit(player, None, 2., false);
        assert!(inputs.ordinary.len() <= BACKLOG);
        let first = inputs.drain(owner);
        assert_eq!(first.len(), INPUTS_PER_TICK);
        assert_eq!(
            first[..2],
            [
                MatchInput::Hit {
                    player,
                    attacker,
                    damage: 1.
                },
                MatchInput::Hit {
                    player,
                    attacker: None,
                    damage: 2.
                },
            ]
        );
        assert!(!inputs.combat_pending());
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_full_batch_reports_combat_until_the_last_pair_can_be_delivered() -> Result {
    let f = Fixture::new().await?;
    let owner = Some((1, 0));
    let victim = Uuid::new_v4();
    {
        let mut state = f.game.state();
        for _ in 0..INPUTS_PER_TICK - 1 {
            state.inputs.hit(Uuid::new_v4(), None, 2., false);
        }
        state.inputs.reserve(victim, None, 21.);
    }
    let (hits, _, pending) = f.game.capture(&f.world, owner, true);
    assert_eq!(hits.len(), INPUTS_PER_TICK - 1);
    assert!(pending);
    let (none, _, pending) = f.game.capture(&f.world, owner, false);
    assert!(none.is_empty() && pending);
    let (pair, _, pending) = f.game.capture(&f.world, owner, true);
    assert!(!pending);
    assert_eq!(
        pair,
        [
            MatchInput::Hit {
                player: victim,
                attacker: None,
                damage: 21.
            },
            MatchInput::Down {
                player: victim,
                attacker: None
            },
        ]
    );
    Ok(())
}

#[test]
fn an_input_flood_cannot_lose_a_reserved_death_or_grow_another_queue() {
    let mut inputs = Inputs::default();
    assert!(inputs.drain(Some((1, 0))).is_empty());
    let player = Uuid::new_v4();
    for _ in 0..1000 {
        inputs.push(MatchInput::BlockUsed {
            player,
            pos: [1, 2, 3],
        });
    }
    assert_eq!(inputs.ordinary.len(), PLAYER_SHARE);
    let other = Uuid::new_v4();
    let quiet = MatchInput::BlockUsed {
        player: other,
        pos: [0; 3],
    };
    inputs.push(quiet.clone());
    let clicks = inputs.drain(Some((1, 0)));
    assert_eq!(clicks.len(), PLAYER_SHARE + 1);
    assert_eq!(clicks.last(), Some(&quiet));
    for _ in 0..BACKLOG / PLAYER_SHARE {
        let producer = Uuid::new_v4();
        for _ in 0..PLAYER_SHARE {
            inputs.push(MatchInput::ItemUsed {
                player: producer,
                slot: 2,
                item: "minecraft:stick".into(),
            });
        }
    }
    inputs.push(quiet.clone());
    assert_eq!(inputs.ordinary.len(), BACKLOG);
    inputs.reserve(player, None, 42.);
    let batch = inputs.drain(Some((1, 0)));
    assert_eq!(batch.len(), INPUTS_PER_TICK);
    assert!(matches!(
        batch[..2],
        [MatchInput::Hit { damage: 42., .. }, MatchInput::Down { .. }]
    ));
    let mut remaining = Vec::new();
    while !inputs.ordinary.is_empty() {
        let events = inputs.drain(Some((1, 0)));
        assert!(!events.is_empty() && events.len() <= INPUTS_PER_TICK);
        remaining.extend(events);
    }
    assert_eq!(remaining.last(), Some(&quiet));
    assert!(inputs.shares.is_empty());
    inputs.leave(player);
    assert!(inputs.drain(Some((1, 0))).is_empty());
    assert!(Inputs::default().drain(Some((1, 0))).is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_full_click_queue_preserves_a_real_lethal_hit_and_one_down() -> Result {
    let f = Fixture::new().await?;
    let attacker = f.bot(4.)?;
    let victim = f.bot(5.)?;
    let player = victim.id();
    let source = Some(attacker.id());
    {
        let mut state = f.game.state();
        for i in 0..BACKLOG / PLAYER_SHARE {
            let player = if i == 0 {
                attacker.id()
            } else {
                Uuid::new_v4()
            };
            for _ in 0..PLAYER_SHARE {
                state.inputs.push(MatchInput::BlockUsed {
                    player,
                    pos: [1, 2, 3],
                });
            }
        }
        assert_eq!(state.inputs.ordinary.len(), BACKLOG);
    }
    assert!(victim.player.damage_with_context(
        victim.player.as_ref(),
        40.,
        DamageType::PLAYER_ATTACK,
        None,
        Some(attacker.player.as_ref()),
        Some(attacker.player.as_ref())
    ));
    let batch = f.game.tick(&f.world, Some((1, 0)));
    assert_eq!(batch.len(), INPUTS_PER_TICK);
    assert_eq!(
        &batch[..2],
        &[
            MatchInput::Hit {
                player,
                attacker: source,
                damage: 40.
            },
            MatchInput::Down {
                player,
                attacker: source
            },
        ]
    );
    assert!(f.game.state().inputs.downs.is_empty());
    assert!(f.game.state().inputs.pending_lethal.is_empty());
    Ok(())
}

#[test]
fn simultaneous_deaths_wait_their_turn_without_splitting_pairs() {
    let owner = Some((1, 0));
    let mut inputs = Inputs::default();
    inputs.drain(owner);
    let victims: Vec<_> = (0..INPUTS_PER_TICK + 1).map(|_| Uuid::new_v4()).collect();
    for (index, &player) in victims.iter().enumerate() {
        if index % 2 == 0 {
            inputs.hit(player, None, 25., true);
            inputs.died(player, None);
        } else {
            inputs.reserve(player, None, 25.);
        }
    }
    let mut received = Vec::new();
    while !inputs.downs.is_empty() {
        let batch = inputs.drain(owner);
        assert!(!batch.is_empty() && batch.len() <= INPUTS_PER_TICK);
        for pair in batch.chunks(2) {
            let [
                MatchInput::Hit { player, .. },
                MatchInput::Down { player: victim, .. },
            ] = pair
            else {
                panic!("split lethal pair: {pair:?}");
            };
            assert_eq!(player, victim);
            received.push(*player);
        }
    }
    assert_eq!(received, victims);
    assert!(inputs.drain(owner).is_empty());
}

#[test]
fn a_death_confirmed_after_delivery_does_not_repeat_the_hit_or_invent_a_totem_death() {
    let mut inputs = Inputs::default();
    let owner = Some((1, 0));
    inputs.drain(owner);
    let player = Uuid::new_v4();
    let saved = Uuid::new_v4();
    inputs.hit(saved, None, 30., true);
    inputs.hit(player, None, 40., true);
    assert!(matches!(
        inputs.drain(owner).as_slice(),
        [MatchInput::Hit { .. }, MatchInput::Hit { .. }]
    ));
    inputs.died(player, None);
    assert_eq!(
        inputs.drain(owner),
        [MatchInput::Down {
            player,
            attacker: None
        }]
    );
    assert!(inputs.drain(owner).is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn client_respawn_outside_an_arena_keeps_the_original_mining_state() -> Result {
    use std::sync::atomic::Ordering::Relaxed;
    let f = Fixture::without_policy().await?;
    let mut bot = f.bot(4.)?;
    bot.player.kill();
    bot.player.mining.store(true, Relaxed);
    bot.click_respawn(&f.server).await?;
    assert!(bot.player.mining.load(Relaxed));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_spawn_chunk_retries_during_the_same_round() -> Result {
    use pumpkin_config::PumpkinConfig;
    use pumpkin_core::{
        plugin::{
            BoxFuture, EventPriority, EventRwHandler,
            player::player_spawn_location::PlayerSpawnLocationEvent,
        },
        server::host::{PreparedServer, ServerPaths},
    };
    use pumpkin_world::level::MissingChunkPolicy;
    use std::sync::atomic::AtomicBool;

    // Keep the original centre loaded. Redirect just the first request
    // after the normal spawn search to a chunk the map does not contain.
    struct FirstSpawn(AtomicBool);
    impl EventRwHandler<PlayerSpawnLocationEvent> for FirstSpawn {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PlayerSpawnLocationEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if self.0.swap(false, Relaxed) {
                    event.spawn_pos.x = 36.5;
                }
            })
        }
    }
    let dir = tempfile::tempdir()?;
    let paths = ServerPaths::under(dir.path());
    let basic = BasicConfiguration {
        allow_end: false,
        allow_nether: false,
        ..Default::default()
    };
    crate::world::prepare(&paths.world, &basic, crate::WorldKind::Void)?;
    let mut advanced = AdvancedConfiguration::default();
    advanced.networking.bedrock.online_mode = false;
    let config = PumpkinConfig {
        basic,
        advanced,
        telemetry: TelemetryConfig::default(),
    };
    let server = PreparedServer::new(config, paths, None, Default::default(), vec![])?
        .with_storage(Default::default(), MissingChunkPolicy::Reject)
        .load_worlds()
        .await?;
    let f = Fixture::with_server(dir, server);
    f.game.install(&f.world, Arc::default());
    let owner = Some((1, 0));
    f.game.tick(&f.world, owner);
    let mut bot = f.bot(4.)?;
    f.server
        .plugin_manager
        .register_blocking::<PlayerSpawnLocationEvent, _>(
            Arc::new(FirstSpawn(AtomicBool::new(true))),
            EventPriority::Normal,
            None,
        );
    bot.player.kill();
    bot.player.request_respawn();
    tokio::time::timeout(Duration::from_secs(10), async {
        while bot.player.is_respawning() {
            tokio::task::yield_now().await;
        }
    })
    .await?;
    assert!(bot.player.needs_respawn_retry());
    assert!(bot.player.living_entity.is_dead_or_dying());
    f.game.tick(&f.world, owner);
    bot.ack_respawn(&f.server).await?;
    assert!(!bot.player.needs_respawn_retry());
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn leaving_in_the_respawn_event_does_not_retrack_the_dead_body() -> Result {
    use pumpkin_core::plugin::{
        BoxFuture, EventPriority, EventRwHandler, player::player_respawn::PlayerRespawnEvent,
    };
    struct Leave;
    impl EventRwHandler<PlayerRespawnEvent> for Leave {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PlayerRespawnEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                assert!(
                    event
                        .previous_world
                        .remove_player(&event.player, false)
                        .await
                        .is_some()
                );
            })
        }
    }
    let f = Fixture::new().await?;
    let bot = f.bot(4.)?;
    f.server
        .plugin_manager
        .register_blocking::<PlayerRespawnEvent, _>(Arc::new(Leave), EventPriority::Normal, None);
    bot.player.kill();
    bot.player.request_respawn();
    tokio::time::timeout(Duration::from_secs(10), async {
        while bot.player.is_respawning() {
            tokio::task::yield_now().await;
        }
    })
    .await?;
    assert!(f.world.get_player_by_uuid(bot.id()).is_none());
    assert!(
        f.world
            .entity_tracker
            .get_tracked_entity(bot.player.entity_id())
            .is_none()
    );
    assert!(!bot.player.needs_respawn_retry());
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn deferred_kit_and_move_pay_together_when_the_client_is_ready() -> Result {
    use pumpkin_data::item::Item;
    use pumpkin_inventory::Inventory as _;
    let f = Fixture::new().await?;
    let mut bot = f.bot(4.)?;
    let presentation = f.game.presentation.get().ok_or("presentation")?;
    let owner = Some((1, 0));
    bot.player.set_client_loaded(false);
    bot.player
        .request_teleport(Vector3::new(4.5, 65., 4.5), 0., 0.);
    assert!(f.game.equip(
        &f.world,
        bot.id(),
        vec![(2, ItemStack::new(1, &Item::STICK))]
    ));
    assert!(f.game.teleport(&f.world, bot.id(), [8., 65., 8.]));
    assert!(presentation.reserve(1023));
    bot.ack_respawn(&f.server).await?;
    f.game.tick(&f.world, owner);
    assert!(bot.player.inventory.get_stack(2).is_empty());
    assert_eq!(bot.player.position(), Vector3::new(4.5, 65., 4.5));
    presentation.begin_tick(1);
    // A newer kit supersedes the queued one, even after the handshake.
    assert!(f.game.equip(
        &f.world,
        bot.id(),
        vec![(2, ItemStack::new(1, &Item::TORCH))]
    ));
    f.game.tick(&f.world, owner);
    assert_eq!(bot.player.inventory.get_stack(2).item, &Item::TORCH);
    assert_eq!(bot.player.position(), Vector3::new(8., 65., 8.));
    assert!(presentation.reserve(1022));
    assert!(!presentation.reserve(1));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ending_a_round_cancels_the_waiting_kit_and_move_before_cleanup() -> Result {
    use pumpkin_data::item::Item;
    use pumpkin_inventory::inventory::Inventory as _;
    let f = Fixture::new().await?;
    let mut bot = f.bot(4.)?;
    bot.player.set_client_loaded(false);
    bot.player
        .request_teleport(Vector3::new(4.5, 65., 4.5), 0., 0.);
    let round = Arc::new(());
    let lease = Arc::downgrade(&round);
    let audience = || crate::arena::Audience {
        world: &f.world,
        sessions: None,
        delivery: Some(&lease),
    };
    assert!(f.game.teleport(audience(), bot.id(), [8., 65., 8.]));
    assert!(f.game.equip(
        audience(),
        bot.id(),
        vec![(2, ItemStack::new(1, &Item::STICK))]
    ));
    assert!(
        f.game
            .state()
            .get(&bot.player)
            .is_some_and(|a| a.kit.is_some() && a.start.is_some())
    );
    drop(round);
    bot.ack_respawn(&f.server).await?;
    f.game.tick(&f.world, Some((2, 0)));
    assert_eq!(bot.player.position(), Vector3::new(4.5, 65., 4.5));
    assert!(bot.player.inventory.get_stack(2).is_empty());
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_deaths_at_cleanup_and_between_rounds_resume_without_a_click() -> Result {
    let f = Fixture::new().await?;
    use pumpkin_data::item::Item;
    use pumpkin_inventory::Inventory as _;
    for (owner, clear) in [(Some((1, 0)), true), (Some((1, 0)), false), (None, false)] {
        let mut bot = f.bot(4.)?;
        let player = bot.id();
        f.game.tick(&f.world, owner);
        bot.player.kill();
        assert!(bot.read().await?.killed);
        assert!(f.game.pending_downs().is_empty());
        assert!(!f.game.may_interact(&bot.player));
        for action in [
            PlayerAction::Watch {
                player,
                enabled: true,
            },
            PlayerAction::Revive {
                player,
                at: [4., 65., 4.],
            },
            PlayerAction::Health {
                player,
                current: 10.,
                maximum: 20.,
            },
            PlayerAction::Heal { player, amount: 1. },
        ] {
            assert!(!f.game.apply(&f.world, action));
        }
        assert_eq!(bot.player.living_entity.health.load(), 0.);
        assert!(!bot.player.is_spectator());
        let inputs = f.game.tick(&f.world, owner);
        assert_eq!(
            inputs.iter().any(|e| matches!(e, MatchInput::Down { .. })),
            owner.is_some()
        );
        if clear {
            f.game.clear(&f.world, None);
            // An immediate next round may queue its start while the engine is
            // still finding a spawn. No respawn command is sent by this client.
            assert!(f.game.teleport(&f.world, player, [9., 65., 9.]));
            assert!(
                f.game
                    .equip(&f.world, player, vec![(2, ItemStack::new(1, &Item::STICK))])
            );
            f.game.clear(&f.world, None);
            assert!(f.game.state().get(&bot.player).is_none());
            assert!(f.game.teleport(&f.world, player, [7., 65., 7.]));
            assert!(
                f.game
                    .equip(&f.world, player, vec![(1, ItemStack::new(1, &Item::TORCH))])
            );
        } else if owner.is_some() {
            // No owned changes, no clear, no start teleport and no idle tick.
            f.game.tick(&f.world, Some((2, 0)));
        }
        bot.ack_respawn(&f.server).await?;
        tokio::time::timeout(Duration::from_secs(10), async {
            while bot.player.is_respawning() {
                tokio::task::yield_now().await;
            }
        })
        .await?;
        f.game.tick(&f.world, Some((2, 0)));
        if clear {
            assert_eq!(bot.player.position(), Vector3::new(7., 65., 7.));
            assert_eq!(bot.player.inventory.get_stack(1).item, &Item::TORCH);
            assert!(bot.player.inventory.get_stack(2).is_empty());
        }
        assert!(f.game.may_interact(&bot.player));
        assert_eq!(bot.player.living_entity.health.load(), 20.);
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn damage_uses_the_side_table_and_a_reserved_death_has_no_death_screen() -> Result {
    let f = Fixture::new().await?;
    let attacker = f.bot(4.)?;
    let mut victim = f.bot(5.)?;
    let player = victim.id();
    let source = attacker.id();
    f.apply(PlayerAction::Side {
        player: source,
        team: 1,
    });
    f.apply(PlayerAction::Side { player, team: 2 });
    f.apply(PlayerAction::Allow {
        from: 1,
        to: 2,
        damage: false,
    });
    f.apply(PlayerAction::Intercept { enabled: true });
    let target = Arc::clone(&victim.player);
    let strike = || {
        target.damage_with_context(
            target.as_ref(),
            40.,
            DamageType::PLAYER_ATTACK,
            None,
            Some(attacker.player.as_ref()),
            Some(attacker.player.as_ref()),
        )
    };
    assert!(!strike());
    assert!(f.game.tick(&f.world, Some((1, 0))).is_empty());
    assert_eq!(target.living_entity.health.load(), 20.);
    f.apply(PlayerAction::Allow {
        from: 1,
        to: 2,
        damage: true,
    });
    assert!(strike());
    assert!(!strike());
    assert_eq!(target.living_entity.health.load(), 1.);
    assert_eq!(
        f.game.pending_downs().get(&player),
        Some(&target.entity_id())
    );
    assert!(target.is_movement_locked());
    assert!(!f.game.may_interact(&target));
    assert_eq!(
        f.game.tick(&f.world, Some((1, 0))),
        [
            MatchInput::Hit {
                player,
                attacker: Some(source),
                damage: 40.
            },
            MatchInput::Down {
                player,
                attacker: Some(source)
            }
        ]
    );
    assert!(!victim.read().await?.killed);
    f.apply(PlayerAction::Revive {
        player,
        at: [6., 65., 4.],
    });
    assert_eq!(target.living_entity.health.load(), 20.);
    assert!(!target.is_movement_locked());
    assert!(f.game.may_interact(&target));
    assert_eq!(target.position(), Vector3::new(6., 65., 4.));
    assert!(f.game.pending_downs().is_empty());
    f.game.clear(&f.world, None);
    assert!(f.game.state().actors.is_empty());
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_busy_guest_keeps_the_engine_batch_until_it_has_room() -> Result {
    let f = Fixture::new().await?;
    let player = f.bot(4.)?;
    let click = MatchInput::BlockUsed {
        player: player.id(),
        pos: [4, 65, 4],
    };
    let owner = Some((1, 0));
    f.game.state().inputs.push(click.clone());
    assert!(f.game.poll(&f.world, owner, false).is_empty());
    assert_eq!(
        f.game.tick(&f.world, owner).as_slice(),
        std::slice::from_ref(&click)
    );
    f.game.state().inputs.push(click);
    assert!(f.game.poll(&f.world, Some((2, 0)), false).is_empty());
    assert!(f.game.tick(&f.world, Some((2, 0))).is_empty());
    Ok(())
}
