#[allow(clippy::wildcard_imports)]
use super::*;
use pumpkin_protocol::codec::var_int::VarInt;
use pumpkin_util::math::vector3::Vector3;

use pumpkin_util::math::wrap_degrees;
use pumpkin_util::version::JavaMinecraftVersion;

fn accept_teleport(
    pending: &mut Option<(VarInt, Vector3<f64>)>,
    id: VarInt,
    last_id: i32,
) -> Result<Option<Vector3<f64>>, &'static str> {
    if id.0 != last_id
        || pending
            .as_ref()
            .is_some_and(|(expected, _)| *expected != id)
    {
        return Ok(None);
    }
    pending
        .take()
        .map(|(_, position)| Some(position))
        .ok_or("Send Teleport confirm, but we did not teleport")
}

impl JavaClient {
    pub fn handle_confirm_teleport(&self, player: &Player, confirm: &SConfirmTeleport) {
        // Before `awaiting_teleport`, as in `commit_teleport`.
        let sender = player.lock_chunk_sender();
        let moved = {
            let mut pending = player
                .awaiting_teleport
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            match accept_teleport(
                &mut pending,
                confirm.teleport_id,
                player.teleport_id_count.load(Ordering::Relaxed),
            ) {
                Ok(None) => return,
                Ok(Some(position))
                    if !confirm.position.x.is_nan()
                        && !confirm.position.y.is_nan()
                        && !confirm.position.z.is_nan()
                        && confirm.yaw.is_finite()
                        && confirm.pitch.is_finite() =>
                {
                    let entity = player.get_entity();
                    let last_pos = entity.pos.load();
                    entity.set_pos(position);
                    // Older clients only acknowledge the id and supply no rotation.
                    if self.version.load() >= JavaMinecraftVersion::V_26_3 {
                        entity.set_rotation(wrap_degrees(confirm.yaw), wrap_degrees(confirm.pitch));
                    }
                    player.is_changing_dimension.store(false, Ordering::Relaxed);
                    Some((last_pos, position))
                }
                _ => None,
            }
        };
        let Some((last_pos, position)) = moved else {
            drop(sender);
            self.try_kick(&TextComponent::translate_cross(
                translation::java::MULTIPLAYER_DISCONNECT_INVALID_PLAYER_MOVEMENT,
                translation::java::MULTIPLAYER_DISCONNECT_INVALID_PLAYER_MOVEMENT,
                [],
            ));
            return;
        };
        // P335: a push since the teleport is undone here. Viewers saw the push.
        let on_ground = player.get_entity().on_ground.load(Ordering::Relaxed);
        player.broadcast_client_move(sender, last_pos, position, on_ground, false);
        // Vanilla `handlePlayerPositionChange` -> `getChunkSource().move(player)`.
        // Without it the view only follows the next client move, which never comes
        // while the client stands in chunks it does not have.
        if let Some(player) = player.world().get_player_by_uuid(player.gameprofile.id) {
            chunker::update_position(&player);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mismatched_acks_are_ignored_and_matching_acks_require_a_pending_teleport() {
        let destination = Vector3::new(5.5, 64.0, 0.5);
        let mut pending = Some((VarInt(3), destination));
        for id in [1, 2, 4] {
            assert_eq!(accept_teleport(&mut pending, VarInt(id), 3), Ok(None));
            assert_eq!(pending, Some((VarInt(3), destination)));
        }
        assert_eq!(
            accept_teleport(&mut pending, VarInt(3), 3),
            Ok(Some(destination))
        );
        assert!(pending.is_none());
        assert_eq!(accept_teleport(&mut pending, VarInt(2), 3), Ok(None));
        assert!(accept_teleport(&mut pending, VarInt(3), 3).is_err());
    }
}

#[cfg(test)]
mod view_tests {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    use arc_swap::ArcSwap;
    use pumpkin_config::{AdvancedConfiguration, BasicConfiguration, TelemetryConfig};
    use std::time::Duration;

    use pumpkin_data::Block;
    use pumpkin_data::dimension::Dimension;
    use pumpkin_data::packet::CURRENT_MC_VERSION;
    use pumpkin_protocol::java::client::play::{
        CDisguisedChatMessage, CGameEvent, CKeepAlive, CPlayerChatMessage, CPlayerInfoUpdate,
        CPlayerPosition, CRemovePlayerInfo, CRespawn, GameEvent, InitChat, PlayerAction,
        PlayerInfoFlags,
    };
    use pumpkin_protocol::java::packet_decoder::TCPNetworkDecoder;
    use pumpkin_protocol::java::server::play::{SChatMessage, SClientCommand, SConfirmTeleport};
    use pumpkin_protocol::packet::MultiVersionJavaPacket;
    use pumpkin_protocol::ser::{NetworkReadExt, NetworkReadSliceExt};
    use pumpkin_protocol::{ConnectionState, codec::var_int::VarInt};
    use pumpkin_util::{
        GameMode,
        math::{position::BlockPos, vector2::Vector2, vector3::Vector3},
        text::TextComponent,
    };
    use pumpkin_world::{chunk::ChunkData, world::BlockFlags};
    use uuid::Uuid;

    use crate::{
        data::VanillaData,
        entity::{EntityBase, player::Player},
        net::{
            ClientPlatform, GameProfile, PacketRateLimiter, PlayerConfig,
            chat::{
                FilterMask, OutgoingChatMessage, PlayerChatMessage, SignedMessageBody,
                SignedMessageLink,
            },
            java::{JavaClient, pending::PendingConnection},
        },
        plugin::{
            BoxFuture, EventRwHandler, Payload,
            api::events::{
                EventPriority,
                entity::entity_portal::EntityPortalEvent,
                player::{
                    player_change_world::PlayerChangeWorldEvent, player_leave::PlayerLeaveEvent,
                },
            },
            server::packet::PacketSentEvent,
        },
        server::Server,
        world::{World, chunker},
    };

    type TestResult<T> = Result<T, Box<dyn std::error::Error>>;

    type Peer = tokio::io::DuplexStream;

    /// A server with one logged-in Java player. The directory holds the world and the
    /// other end of the connection reads what the client would receive.
    async fn java_player_with_peer() -> TestResult<(
        tempfile::TempDir,
        Arc<Server>,
        Arc<World>,
        Arc<Player>,
        Peer,
    )> {
        java_player_in(&Dimension::OVERWORLD).await
    }

    /// [`java_player_with_peer`] in the world of `dimension`.
    async fn java_player_in(
        dimension: &Dimension,
    ) -> TestResult<(
        tempfile::TempDir,
        Arc<Server>,
        Arc<World>,
        Arc<Player>,
        Peer,
    )> {
        let directory = tempfile::tempdir()?;
        let basic = BasicConfiguration {
            default_level_name: directory
                .path()
                .join("world")
                .to_string_lossy()
                .into_owned(),
            allow_nether: *dimension == Dimension::THE_NETHER,
            allow_end: *dimension != Dimension::OVERWORLD,
            ..Default::default()
        };
        let mut advanced = AdvancedConfiguration::default();
        advanced.networking.bedrock.online_mode = false;
        advanced.networking.java.view_distance = std::num::NonZeroU8::new(2).unwrap();
        advanced.networking.java.simulation_distance = std::num::NonZeroU8::new(2).unwrap();
        let server = Server::new(
            basic,
            advanced,
            TelemetryConfig::default(),
            VanillaData::default(),
            vec![],
        )
        .await?;
        let world = server.get_loaded_world(dimension).ok_or("No world")?;
        let (player, peer) = join_test_player(&server, &world, "TeleportTest")?;
        Ok((directory, server, world, player, peer))
    }

    fn join_test_player(
        server: &Arc<Server>,
        world: &Arc<World>,
        name: &str,
    ) -> TestResult<(Arc<Player>, Peer)> {
        let (transport, peer) = tokio::io::duplex(1 << 20);
        let (read, write) = tokio::io::split(transport);
        let pending = PendingConnection::from_transport(
            Box::new(read),
            Box::new(write),
            "127.0.0.1:25565".parse()?,
            0,
            PacketRateLimiter::new(false, 0.0, 0.0),
            Arc::downgrade(server),
        );
        let profile = GameProfile {
            id: Uuid::new_v4(),
            name: name.into(),
            properties: ArcSwap::from_pointee(vec![]),
            profile_actions: None,
        };
        let mut client =
            JavaClient::from_pending(pending, profile.clone(), PlayerConfig::default());
        client.connection_state.store(ConnectionState::Play);
        client.start_outgoing_packet_task();
        let player = Arc::new(Player::new(
            Arc::new(ClientPlatform::Java(client)),
            profile,
            PlayerConfig::default(),
            world,
            GameMode::Creative,
        ));
        if let ClientPlatform::Java(client) = player.client.as_ref() {
            client.set_player(player.clone());
        }
        world.add_player(&player)?;
        Ok((player, peer))
    }

    type Decoder = TCPNetworkDecoder<tokio::io::BufReader<Peer>>;

    /// The id and payload of every packet the client gets until the keep-alive marker
    /// sent after them.
    async fn received_packets(
        player: &Player,
        decoder: &mut Decoder,
    ) -> TestResult<Vec<(i32, Vec<u8>)>> {
        const MARKER: i64 = 0x7e1e_9047;
        let ClientPlatform::Java(java) = player.client.as_ref() else {
            return Err("not a Java client".into());
        };
        java.try_send_packet(&CKeepAlive::new(MARKER));
        let keep_alive_id = CKeepAlive::to_id(CURRENT_MC_VERSION);
        let mut packets = Vec::new();
        loop {
            let packet =
                tokio::time::timeout(Duration::from_secs(10), decoder.get_raw_packet()).await??;
            if packet.id == keep_alive_id && packet.payload.as_ref().get_i64_be()? == MARKER {
                return Ok(packets);
            }
            packets.push((packet.id, packet.payload.to_vec()));
        }
    }

    /// The id and payload of every packet the client gets up to the first with `id`.
    async fn packets_through(decoder: &mut Decoder, id: i32) -> TestResult<Vec<(i32, Vec<u8>)>> {
        let mut packets = Vec::new();
        loop {
            let packet =
                tokio::time::timeout(Duration::from_secs(10), decoder.get_raw_packet()).await??;
            packets.push((packet.id, packet.payload.to_vec()));
            if packet.id == id {
                return Ok(packets);
            }
        }
    }

    /// The teleport id and target of every position packet the client gets until the
    /// keep-alive marker sent after them.
    async fn received_teleports(
        player: &Player,
        peer: Peer,
    ) -> TestResult<Vec<(i32, Vector3<f64>)>> {
        let position_id = CPlayerPosition::to_id(CURRENT_MC_VERSION);
        let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
        let mut teleports = Vec::new();
        for (id, payload) in received_packets(player, &mut decoder).await? {
            if id == position_id {
                let mut payload = payload.as_slice();
                let id = payload.get_var_int()?.0;
                let x = payload.get_f64_be()?;
                let y = payload.get_f64_be()?;
                let z = payload.get_f64_be()?;
                teleports.push((id, Vector3::new(x, y, z)));
            }
        }
        Ok(teleports)
    }

    /// Waits up to ten seconds for `done`.
    async fn wait_for(mut done: impl FnMut() -> bool) -> TestResult<()> {
        for _ in 0..1000 {
            if done() {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        Err("timed out".into())
    }

    struct Listener<F>(F);

    impl<E: Payload, F: Fn(&mut E) + Send + Sync> EventRwHandler<E> for Listener<F> {
        fn handle<'a>(&'a self, _server: &'a Arc<Server>, event: &'a mut E) -> BoxFuture<'a, ()> {
            Box::pin(async move { (self.0)(event) })
        }
    }

    fn listen<E: Payload + Send + Sync + 'static>(
        server: &Server,
        handler: impl Fn(&mut E) + Send + Sync + 'static,
    ) {
        server.plugin_manager.register_blocking(
            Arc::new(Listener(handler)),
            EventPriority::Normal,
            None,
        );
    }

    fn in_list(players: &[Arc<Player>], player: &Player) -> bool {
        players
            .iter()
            .any(|p| p.gameprofile.id == player.gameprofile.id)
    }

    const PORTAL: BlockPos = BlockPos::new(0, 63, 0);

    /// The player steps into the End's exit portal on two ticks.
    fn enter_exit_portal(server: &Server, player: &Arc<Player>) {
        enter_portal_in_the_end(server, player, &Block::END_PORTAL);
    }

    fn enter_portal_in_the_end(server: &Server, player: &Arc<Player>, portal: &Block) {
        let end = player.world();
        end.level
            .loaded_chunks
            .insert(Vector2::new(0, 0), ChunkData::empty_sync(0, 0));
        end.set_block_state(&PORTAL, portal.default_state.id, BlockFlags::empty());
        let overworld = server.get_world_from_dimension(&Dimension::OVERWORLD);
        // The transfer checks the destination chunk before sending the respawn packet.
        let spawn = overworld.get_spawn_location().0.chunk_position();
        overworld
            .level
            .loaded_chunks
            .insert(spawn, ChunkData::empty_sync(spawn.x, spawn.y));
        for _ in 0..2 {
            player
                .get_entity()
                .try_use_portal(player.as_ref(), overworld.clone(), PORTAL);
        }
    }

    fn perform_respawn(player: &Arc<Player>) -> TestResult<()> {
        let ClientPlatform::Java(java) = player.client.as_ref() else {
            return Err("not a Java client".into());
        };
        java.handle_client_status(
            player,
            &SClientCommand {
                action_id: VarInt(SClientCommand::PERFORM_RESPAWN),
            },
        );
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_first_end_exit_rolls_the_credits_out_of_the_level_until_they_end() -> TestResult<()>
    {
        let (_directory, server, end, player, peer) = java_player_in(&Dimension::THE_END).await?;
        let overworld = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
        let portal_events = Arc::new(AtomicUsize::new(0));
        listen(&server, {
            let portal_events = portal_events.clone();
            move |event: &mut EntityPortalEvent| {
                assert_eq!(event.portal_pos, PORTAL);
                portal_events.fetch_add(1, Ordering::Relaxed);
            }
        });
        let win_game = |packets: &[(i32, Vec<u8>)]| {
            packets
                .iter()
                .filter(|(id, payload)| {
                    *id == CGameEvent::to_id(CURRENT_MC_VERSION)
                        && payload.first() == Some(&(GameEvent::WinGame as u8))
                })
                .count()
        };
        let respawns = |packets: &[(i32, Vec<u8>)]| {
            packets
                .iter()
                .filter(|(id, _)| *id == CRespawn::to_id(CURRENT_MC_VERSION))
                .count()
        };

        // Stepping into the portal fires the event and rolls the credits, once.
        enter_exit_portal(&server, &player);
        assert_eq!(portal_events.load(Ordering::Relaxed), 1);
        assert!(player.won_game.load(Ordering::Relaxed));
        assert!(player.seen_credits.load(Ordering::Relaxed));
        assert!(player.get_entity().portal_manager.lock().unwrap().is_none());
        // Out of the level, but still online.
        assert!(!in_list(&end.players.load(), &player));
        assert!(in_list(&end.players_in_credits.load(), &player));
        assert!(server.get_player_by_uuid(player.gameprofile.id).is_some());
        assert!(in_list(&server.get_all_players(), &player));
        server.broadcast_server_links(&[]);
        let packets = received_packets(&player, &mut decoder).await?;
        assert!(packets.iter().any(|(id, _)| *id
            == pumpkin_protocol::java::client::play::CPlayServerLinks::to_id(CURRENT_MC_VERSION)));
        assert_eq!(win_game(&packets), 1);
        assert_eq!(respawns(&packets), 0);

        // The client closes the credits.
        perform_respawn(&player)?;
        let mut packets =
            packets_through(&mut decoder, CRespawn::to_id(CURRENT_MC_VERSION)).await?;
        assert!(Arc::ptr_eq(&player.world(), &overworld));
        assert!(end.players_in_credits.load().is_empty());
        assert!(!player.won_game.load(Ordering::Relaxed));
        packets.extend(received_packets(&player, &mut decoder).await?);
        assert_eq!(win_game(&packets), 0);
        assert_eq!(respawns(&packets), 1);
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_nether_portal_in_the_end_rolls_no_credits() -> TestResult<()> {
        let (_directory, server, _end, player, _peer) = java_player_in(&Dimension::THE_END).await?;

        enter_portal_in_the_end(&server, &player, &Block::NETHER_PORTAL);
        assert!(!player.won_game.load(Ordering::Relaxed));
        assert!(!player.seen_credits.load(Ordering::Relaxed));
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_cancelled_credits_packet_exits_the_end_without_waiting_for_respawn() -> TestResult<()>
    {
        let (_directory, server, end, player, _peer) = java_player_in(&Dimension::THE_END).await?;
        listen(&server, |event: &mut PacketSentEvent| {
            if event.packet_id == CGameEvent::to_id(CURRENT_MC_VERSION) {
                event.cancelled = true;
            }
        });

        enter_exit_portal(&server, &player);
        let overworld = server.get_world_from_dimension(&Dimension::OVERWORLD);
        wait_for(|| in_list(&overworld.players.load(), &player)).await?;
        assert!(!player.seen_credits.load(Ordering::Relaxed));
        assert!(!player.won_game.load(Ordering::Relaxed));
        assert!(end.players_in_credits.load().is_empty());
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_cancelled_entity_portal_event_rolls_no_credits() -> TestResult<()> {
        let (_directory, server, end, player, _peer) = java_player_in(&Dimension::THE_END).await?;
        listen(&server, |event: &mut EntityPortalEvent| {
            event.cancelled = true;
        });

        enter_exit_portal(&server, &player);
        assert!(!player.won_game.load(Ordering::Relaxed));
        assert!(!player.seen_credits.load(Ordering::Relaxed));
        assert!(in_list(&end.players.load(), &player));
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_player_kept_in_the_end_after_the_credits_is_back_in_the_level() -> TestResult<()> {
        let (_directory, server, end, player, _peer) = java_player_in(&Dimension::THE_END).await?;
        listen(&server, |event: &mut PlayerChangeWorldEvent| {
            event.cancelled = true;
        });

        enter_exit_portal(&server, &player);
        assert!(in_list(&end.players_in_credits.load(), &player));
        perform_respawn(&player)?;
        wait_for(|| in_list(&end.players.load(), &player)).await?;
        assert!(Arc::ptr_eq(&player.world(), &end));
        assert!(end.players_in_credits.load().is_empty());
        assert!(!player.won_game.load(Ordering::Relaxed));
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_player_leaving_during_the_credits_leaves_the_game() -> TestResult<()> {
        let (_directory, server, end, player, _peer) = java_player_in(&Dimension::THE_END).await?;
        let left = Arc::new(AtomicUsize::new(0));
        listen(&server, {
            let left = left.clone();
            move |_: &mut PlayerLeaveEvent| {
                left.fetch_add(1, Ordering::Relaxed);
            }
        });

        enter_exit_portal(&server, &player);
        assert!(end.remove_player(&player, true).await.is_some());
        assert_eq!(left.load(Ordering::Relaxed), 1);
        assert!(end.players_in_credits.load().is_empty());
        assert!(server.get_player_by_uuid(player.gameprofile.id).is_none());
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn chat_and_tab_list_span_dimensions() -> TestResult<()> {
        let (_directory, server, end, sender, _peer) = java_player_in(&Dimension::THE_END).await?;
        let overworld = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (viewer, peer) = join_test_player(&server, &overworld, "OverworldViewer")?;
        let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
        let java = sender.client.java().ok_or("a Java client")?;
        let message = "across dimensions";
        java.handle_chat_message(
            &server,
            &sender,
            SChatMessage {
                message,
                timestamp: 0,
                salt: 0,
                signature: None,
                message_count: VarInt(0),
                acknowledged: &[],
                checksum: 0,
            },
        )
        .await;
        sender.set_tab_list_latency(42);

        let chat_id = CDisguisedChatMessage::to_id(CURRENT_MC_VERSION);
        let update_id = CPlayerInfoUpdate::to_id(CURRENT_MC_VERSION);
        let packets = received_packets(&viewer, &mut decoder).await?;
        assert_eq!(
            packets
                .iter()
                .filter(|(id, payload)| {
                    *id == chat_id
                        && payload
                            .windows(message.len())
                            .any(|bytes| bytes == message.as_bytes())
                })
                .count(),
            1
        );
        let mut updates = packets.iter().filter(|(id, _)| *id == update_id);
        let (_, payload) = updates
            .next()
            .ok_or("cross-dimension tab update was missing")?;
        let mut payload = payload.as_slice();
        assert_eq!(payload.get_u8()?, PlayerInfoFlags::UPDATE_LATENCY.bits());
        assert_eq!(payload.get_var_int()?.0, 1);
        assert_eq!(payload.get_uuid()?, sender.gameprofile.id);
        assert_eq!(payload.get_var_int()?.0, 42);
        assert!(updates.next().is_none());

        // Removing the entity for a transfer leaves the online player's tab entry intact.
        let remove_id = CRemovePlayerInfo::to_id(CURRENT_MC_VERSION);
        end.remove_player(&sender, false)
            .await
            .ok_or("sender left the End early")?;
        sender.get_entity().set_world(overworld.clone());
        overworld.add_player(&sender)?;
        overworld.add_arriving_player(&sender);
        assert!(
            received_packets(&viewer, &mut decoder)
                .await?
                .iter()
                .all(|(id, _)| *id != update_id && *id != remove_id)
        );

        overworld
            .remove_player(&sender, true)
            .await
            .ok_or("sender left early")?;
        let packets = received_packets(&viewer, &mut decoder).await?;
        let (_, payload) = packets
            .iter()
            .find(|(id, _)| *id == remove_id)
            .ok_or("disconnect did not remove the tab entry")?;
        let mut payload = payload.as_slice();
        assert_eq!(payload.get_var_int()?.0, 1);
        assert_eq!(payload.get_uuid()?, sender.gameprofile.id);
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn signed_chat_packs_the_senders_history_for_a_cross_dimension_recipient()
    -> TestResult<()> {
        const CACHED: [u8; 256] = [1; 256];
        const UNCACHED: [u8; 256] = [2; 256];
        const SIGNATURE: [u8; 256] = [3; 256];
        const MESSAGE: &str = "signed chat across dimensions";

        let (_directory, server, _end, sender, _peer) = java_player_in(&Dimension::THE_END).await?;
        let overworld = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (viewer, peer) = join_test_player(&server, &overworld, "OverworldViewer")?;
        viewer
            .signature_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .cache_signatures(&[Box::from(CACHED)]);
        let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
        server.initialize_scoreboard(&viewer);
        overworld
            .remove_player(&viewer, false)
            .await
            .ok_or("viewer was not in the overworld")?;

        let sender_id = sender.gameprofile.id;
        let session_id = Uuid::new_v4();
        server.broadcast_player_info(
            &sender,
            &CPlayerInfoUpdate::new(
                PlayerInfoFlags::INITIALIZE_CHAT.bits(),
                &[pumpkin_protocol::java::client::play::Player {
                    uuid: sender_id,
                    actions: &[PlayerAction::InitializeChat(Some(InitChat {
                        session_id,
                        expires_at: i64::MAX,
                        public_key: Box::from([4; 1]),
                        signature: Box::from([5; 1]),
                    }))],
                }],
            ),
        );

        let message = PlayerChatMessage::new(
            SignedMessageLink::new(0, sender_id, session_id),
            Some(Box::from(SIGNATURE)),
            SignedMessageBody::new(
                MESSAGE.into(),
                0,
                0,
                vec![Box::from(CACHED), Box::from(UNCACHED)],
            ),
            None,
            FilterMask::PassThrough,
        );
        // A deadlock on the synchronous delivery path must time out the test.
        let (sent, delivered) = tokio::sync::oneshot::channel();
        let _delivery_thread = std::thread::spawn(move || {
            server.broadcast_chat_message(
                &message,
                Player::is_text_filtering_enabled,
                Some(&sender),
                (pumpkin_data::world::RAW + 1).into(),
                &TextComponent::empty(),
                None,
            );
            let _ = sent.send(());
        });
        tokio::time::timeout(Duration::from_secs(10), delivered).await??;

        let packet_id = CPlayerChatMessage::to_id(CURRENT_MC_VERSION);
        let packets = received_packets(&viewer, &mut decoder).await?;
        let mut chat_packets = packets.iter().filter(|(id, _)| {
            *id == packet_id || *id == CPlayerInfoUpdate::to_id(CURRENT_MC_VERSION)
        });
        let (id, session) = chat_packets
            .next()
            .ok_or("chat session announcement was missing")?;
        assert_eq!(*id, CPlayerInfoUpdate::to_id(CURRENT_MC_VERSION));
        let mut session = session.as_slice();
        assert_eq!(session.get_u8()?, PlayerInfoFlags::INITIALIZE_CHAT.bits());
        assert_eq!(session.get_var_int()?.0, 1);
        assert_eq!(session.get_uuid()?, sender_id);
        assert!(session.get_bool()?);
        assert_eq!(session.get_uuid()?, session_id);
        let (id, data) = chat_packets
            .next()
            .ok_or("cross-dimension signed chat was missing")?;
        assert_eq!(*id, packet_id);
        let mut data = data.as_slice();
        assert_eq!(data.get_var_int()?.0, 0);
        assert_eq!(data.get_uuid()?, sender_id);
        assert_eq!(data.get_var_int()?.0, 0);
        assert!(data.get_bool()?);
        assert_eq!(data.read_slice_borrowed(SIGNATURE.len())?, SIGNATURE);
        assert_eq!(data.get_str()?.as_ref(), MESSAGE);
        let _timestamp = data.get_i64_be()?;
        let _salt = data.get_i64_be()?;
        assert_eq!(data.get_var_int()?.0, 2);
        assert_eq!(data.get_var_int()?.0, 1);
        assert_eq!(data.get_var_int()?.0, 0);
        assert_eq!(data.read_slice_borrowed(UNCACHED.len())?, UNCACHED);
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn concurrent_chat_uses_consecutive_recipient_packet_indices() -> TestResult<()> {
        const SENDERS: usize = 4;
        const MESSAGES_PER_SENDER: i32 = 8;
        let (_directory, _server, _world, viewer, peer) = java_player_with_peer().await?;
        let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
        let barrier = Arc::new(std::sync::Barrier::new(SENDERS));
        let mut deliveries = Vec::new();
        for _ in 0..SENDERS {
            let barrier = barrier.clone();
            let viewer = viewer.clone();
            let (done, delivery) = tokio::sync::oneshot::channel();
            deliveries.push(delivery);
            std::thread::spawn(move || {
                let sender = Uuid::new_v4();
                barrier.wait();
                for _ in 0..MESSAGES_PER_SENDER {
                    let message = OutgoingChatMessage::create(PlayerChatMessage::unsigned(
                        sender,
                        "concurrent chat".into(),
                    ));
                    message.send_to_player(
                        &viewer,
                        false,
                        (pumpkin_data::world::RAW + 1).into(),
                        &TextComponent::empty(),
                        None,
                    );
                }
                let _ = done.send(());
            });
        }
        for delivery in deliveries {
            tokio::time::timeout(Duration::from_secs(10), delivery).await??;
        }
        let chat_id = CPlayerChatMessage::to_id(CURRENT_MC_VERSION);
        let indices = received_packets(&viewer, &mut decoder)
            .await?
            .into_iter()
            .filter(|(id, _)| *id == chat_id)
            .map(|(_, data)| Ok(data.as_slice().get_var_int()?.0))
            .collect::<TestResult<Vec<_>>>()?;
        assert_eq!(
            indices,
            (0..SENDERS as i32 * MESSAGES_PER_SENDER).collect::<Vec<_>>()
        );
        Ok(())
    }

    // Run the real transition and read concurrently. The writer fires the
    // hook after encoding the centre and before recording its delivery.
    async fn check_arrival(
        server: &Arc<Server>,
        player: &Arc<Player>,
        world: &Arc<World>,
        peer: Peer,
        move_body: bool,
        transition: impl std::future::Future<Output = ()>,
    ) -> TestResult<()> {
        use pumpkin_data::packet::clientbound::play::{
            CHUNK_BATCH_FINISHED, LEVEL_CHUNK_WITH_LIGHT,
        };
        use pumpkin_protocol::java::server::play::SChunkBatch;

        let java = player.client.java().ok_or("not a Java client")?;
        java.version.store(CURRENT_MC_VERSION);
        let spawn = world.get_spawn_location().0.chunk_position();
        let remote = Vector2::new(256, 256);
        let far = remote.add_raw(1, 0);
        for pos in [spawn, remote, far] {
            world
                .level
                .loaded_chunks
                .insert(pos, ChunkData::empty_sync(pos.x, pos.y));
        }
        let target = Vector3::new(4096.5, 72.0, 4096.5);
        let seen = Arc::new(AtomicUsize::new(0));
        let arm = seen.clone();
        let chunk_id = LEVEL_CHUNK_WITH_LIGHT.to_id(CURRENT_MC_VERSION);
        // An observer running on an earlier login packet would defer the
        // centre send entirely. Arm it inside the first terrain hook.
        listen::<crate::plugin::api::events::world::chunk_send::ChunkSend>(server, move |event| {
            if arm.load(Ordering::Relaxed) != 0 {
                return;
            }
            let Some(server) = event.world.server.upgrade() else {
                return;
            };
            let count = arm.clone();
            listen::<PacketSentEvent>(&server, move |event| {
                if event.packet_id == chunk_id && count.fetch_add(1, Ordering::Relaxed) == 0 {
                    if move_body {
                        event.player.request_teleport(target, 0.0, 0.0);
                    } else {
                        event.player.set_view_center(Some(remote));
                    }
                }
            });
        });

        let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
        let run = async {
            transition.await;
            assert!(java.try_send_packet(&CKeepAlive::new(4321)));
        };
        let ((), packets) = tokio::time::timeout(Duration::from_secs(30), async {
            tokio::join!(
                run,
                packets_through(&mut decoder, CKeepAlive::to_id(CURRENT_MC_VERSION))
            )
        })
        .await?;
        assert!(seen.load(Ordering::Relaxed) > 0);
        assert!(Arc::ptr_eq(&player.world(), world));
        assert!(in_list(&world.players.load(), player));
        assert!(
            world
                .entity_tracker
                .get_tracked_entity(player.entity_id())
                .is_some()
        );
        assert!(player.living_entity.health.load() > 0.0);
        assert!(!player.living_entity.dead.load(Ordering::Relaxed));
        assert!(player.has_played_before.load(Ordering::Relaxed));

        let mut positions = 0;
        for (id, data) in packets? {
            if id == CHUNK_BATCH_FINISHED.to_id(CURRENT_MC_VERSION) {
                java.handle_chunk_batch(
                    player,
                    &SChunkBatch {
                        chunks_per_tick: 16.0,
                    },
                );
            }
            if id == CPlayerPosition::to_id(CURRENT_MC_VERSION) {
                positions += 1;
                let mut bytes = data.as_slice();
                let teleport = bytes.get_var_int()?.0;
                let to = Vector3::new(
                    bytes.get_f64_be()?,
                    bytes.get_f64_be()?,
                    bytes.get_f64_be()?,
                );
                assert_eq!(to, player.position());
                assert_eq!(to == target, move_body);
                confirm(player, teleport, to)?;
            }
        }
        assert_eq!(positions, 1);
        assert!(player.awaiting_teleport.lock().unwrap().is_none());
        assert!(!player.is_changing_dimension.load(Ordering::Relaxed));
        assert_eq!(player.watched_section.load().center, remote);
        let coords = [far.x.to_be_bytes(), far.y.to_be_bytes()].concat();
        tokio::time::timeout(Duration::from_secs(30), async {
            loop {
                player.tick(server);
                for (id, data) in received_packets(player, &mut decoder).await? {
                    if id == chunk_id && data.starts_with(&coords) {
                        return Ok::<_, Box<dyn std::error::Error>>(());
                    }
                    if id == CHUNK_BATCH_FINISHED.to_id(CURRENT_MC_VERSION) {
                        java.handle_chunk_batch(
                            player,
                            &SChunkBatch {
                                chunks_per_tick: 16.0,
                            },
                        );
                    }
                }
                tokio::task::yield_now().await;
            }
        })
        .await??;
        assert!(!java.is_closed());
        java.close();
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn login_finishes_when_movement_or_a_camera_overtakes_the_centre() -> TestResult<()> {
        use crate::plugin::api::events::player::player_join::PlayerJoinEvent;

        for move_body in [true, false] {
            let (_dir, server, world, player, peer) = java_player_with_peer().await?;
            let joins = Arc::new(AtomicUsize::new(0));
            let count = joins.clone();
            listen::<PlayerJoinEvent>(&server, move |_| {
                count.fetch_add(1, Ordering::Relaxed);
            });
            check_arrival(
                &server,
                &player,
                &world,
                peer,
                move_body,
                world.spawn_java_player(&server.basic_config, &player, &server),
            )
            .await?;
            assert_eq!(joins.load(Ordering::Relaxed), 1);
            server.shutdown().await;
        }
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_unavailable_replacement_destination_ends_login_with_a_reason() -> TestResult<()> {
        use crate::plugin::api::events::world::chunk_send::ChunkSend;
        use pumpkin_protocol::java::client::play::CPlayDisconnect;

        let (_dir, server, world, player, peer) = java_player_with_peer().await?;
        let java = player.client.java().ok_or("not a Java client")?;
        java.version.store(CURRENT_MC_VERSION);
        let spawn = world.get_spawn_location().0.chunk_position();
        world
            .level
            .loaded_chunks
            .insert(spawn, ChunkData::empty_sync(spawn.x, spawn.y));
        let moving = Arc::downgrade(&player);
        listen::<ChunkSend>(&server, move |event| {
            // The original chunk is valid, but no fetch can supply the new one.
            event.world.level.stop_fetches.cancel();
            if let Some(player) = moving.upgrade() {
                player.request_teleport(Vector3::new(4096.5, 72.0, 0.5), 0.0, 0.0);
            }
        });
        let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
        let disconnect = CPlayDisconnect::to_id(CURRENT_MC_VERSION);
        let ((), packets) = tokio::time::timeout(Duration::from_secs(30), async {
            tokio::join!(
                world.spawn_java_player(&server.basic_config, &player, &server),
                packets_through(&mut decoder, disconnect)
            )
        })
        .await?;
        let reason = b"Could not load the destination chunk.";
        assert!(packets?.iter().any(|(id, data)| {
            *id == disconnect && data.windows(reason.len()).any(|part| part == reason)
        }));
        assert!(java.is_closed());
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn a_stalled_arrival_yields_to_a_move_or_disconnects_at_the_deadline() -> TestResult<()> {
        use pumpkin_protocol::java::client::play::CPlayDisconnect;

        for redirected in [true, false] {
            let (_dir, server, world, player, peer) = java_player_with_peer().await?;
            let java = player.client.java().ok_or("not a Java client")?;
            java.version.store(CURRENT_MC_VERSION);
            // Keep the real fetch listener and tickets, but give the scheduler
            // no chance to reply before we move or advance the clock.
            world.level.chunk_loading.lock().unwrap().sender = Arc::default();
            let stalled = Vector2::new(256, 0);
            player.request_teleport(Vector3::new(4096.5, 72.0, 0.5), 0.0, 0.0);
            tokio::time::pause();
            let mut arrival = Box::pin(player.follow_arrival(None, None));
            tokio::select! {
                biased;
                _ = &mut arrival => panic!("missing terrain did not hold the arrival"),
                () = std::future::ready(()) => {}
            }
            let fetching = || {
                world
                    .level
                    .chunk_loading
                    .lock()
                    .unwrap()
                    .high_priority
                    .contains(&stalled)
            };
            assert!(fetching());
            if redirected {
                world
                    .level
                    .loaded_chunks
                    .insert(Vector2::new(0, 0), ChunkData::empty_sync(0, 0));
                player.request_teleport(Vector3::new(0.5, 72.0, 0.5), 0.0, 0.0);
            } else {
                tokio::time::advance(Duration::from_secs(31)).await;
            }
            assert_eq!(
                tokio::time::timeout(Duration::from_secs(1), arrival).await?,
                redirected
            );
            assert!(!fetching());
            tokio::time::resume();
            if redirected {
                assert!(!java.is_closed());
                java.close();
            } else {
                let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
                let disconnect = CPlayDisconnect::to_id(CURRENT_MC_VERSION);
                let reason = b"Could not load the destination chunk.";
                assert!(packets_through(&mut decoder, disconnect).await?.iter().any(
                    |(id, data)| {
                        *id == disconnect && data.windows(reason.len()).any(|part| part == reason)
                    }
                ));
                assert!(java.is_closed());
            }
            server.shutdown().await;
        }
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn respawn_finishes_when_movement_or_a_camera_overtakes_the_centre() -> TestResult<()> {
        use crate::plugin::api::events::player::player_respawn::PlayerRespawnEvent;

        for move_body in [true, false] {
            let (_dir, server, world, player, peer) = java_player_with_peer().await?;
            world.add_arriving_player(&player);
            player.has_played_before.store(true, Ordering::Relaxed);
            player.living_entity.health.store(0.0);
            player.living_entity.dead.store(true, Ordering::Relaxed);
            player.set_view_center(Some(Vector2::new(-256, -256)));
            let respawns = Arc::new(AtomicUsize::new(0));
            let count = respawns.clone();
            listen::<PlayerRespawnEvent>(&server, move |event| {
                event.player.set_view_center(None);
                count.fetch_add(1, Ordering::Relaxed);
            });
            check_arrival(
                &server,
                &player,
                &world,
                peer,
                move_body,
                world.respawn_player(&player, false),
            )
            .await?;
            assert_eq!(respawns.load(Ordering::Relaxed), 1);
            server.shutdown().await;
        }
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn transfer_finishes_when_movement_or_a_camera_overtakes_the_centre() -> TestResult<()> {
        use crate::plugin::api::events::player::player_changed_world::PlayerChangedWorldEvent;

        for move_body in [true, false] {
            let (_dir, server, old, player, peer) = java_player_in(&Dimension::THE_END).await?;
            old.add_arriving_player(&player);
            player.has_played_before.store(true, Ordering::Relaxed);
            let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
            let spawn = world.get_spawn_location().0.to_centered_f64();
            let transfers = Arc::new(AtomicUsize::new(0));
            let count = transfers.clone();
            listen::<PlayerChangedWorldEvent>(&server, move |_| {
                count.fetch_add(1, Ordering::Relaxed);
            });
            check_arrival(
                &server,
                &player,
                &world,
                peer,
                move_body,
                player.teleport_world(world.clone(), spawn, None, None),
            )
            .await?;
            assert!(!in_list(&old.players.load(), &player));
            assert_eq!(transfers.load(Ordering::Relaxed), 1);
            server.shutdown().await;
        }
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_late_respawn_cannot_register_the_player_back_in_the_middle_world() -> TestResult<()>
    {
        late_respawn(false).await?;
        late_respawn(true).await
    }

    async fn late_respawn(cancel: bool) -> TestResult<()> {
        use crate::plugin::api::events::player::player_changed_world::PlayerChangedWorldEvent;
        use tokio::sync::Notify;

        struct PauseRespawn(Notify, Notify, bool);
        impl EventRwHandler<PacketSentEvent> for PauseRespawn {
            fn handle<'a>(
                &'a self,
                _: &'a Arc<Server>,
                event: &'a mut PacketSentEvent,
            ) -> BoxFuture<'a, ()> {
                Box::pin(async move {
                    if event.packet_id == CRespawn::to_id(CURRENT_MC_VERSION)
                        && event.player.world().dimension == Dimension::OVERWORLD
                    {
                        self.0.notify_one();
                        self.1.notified().await;
                        event.cancelled = self.2;
                    }
                })
            }
        }

        let (_dir, server, first, player, peer) = java_player_in(&Dimension::THE_NETHER).await?;
        let java = player.client.java().ok_or("not a Java client")?;
        java.version.store(CURRENT_MC_VERSION);
        first.add_arriving_player(&player);
        let middle = server
            .get_loaded_world(&Dimension::OVERWORLD)
            .ok_or("no middle world")?;
        let last = server
            .get_loaded_world(&Dimension::THE_END)
            .ok_or("no last world")?;
        let target = Vector3::new(0.5, 72.0, 0.5);
        for world in [&middle, &last] {
            world
                .level
                .loaded_chunks
                .insert(Vector2::new(0, 0), ChunkData::empty_sync(0, 0));
        }
        let pause = Arc::new(PauseRespawn(Notify::new(), Notify::new(), cancel));
        server
            .plugin_manager
            .register_blocking(pause.clone(), EventPriority::Normal, None);
        let changes = Arc::new(AtomicUsize::new(0));
        let count = changes.clone();
        listen::<PlayerChangedWorldEvent>(&server, move |event| {
            assert_eq!(event.to_world.dimension, Dimension::THE_END);
            count.fetch_add(1, Ordering::Relaxed);
        });
        let second = async {
            pause.0.notified().await;
            player
                .teleport_world(last.clone(), target, None, None)
                .await;
            pause.1.notify_one();
        };
        tokio::time::timeout(Duration::from_secs(30), async {
            tokio::join!(
                player.teleport_world(middle.clone(), target, None, None),
                second
            );
        })
        .await?;
        for world in [&first, &middle, &last] {
            let current = Arc::ptr_eq(world, &last);
            assert_eq!(in_list(&world.players.load(), &player), current);
            assert_eq!(
                world
                    .entity_tracker
                    .get_tracked_entity(player.entity_id())
                    .is_some(),
                current
            );
        }
        assert_eq!(changes.load(Ordering::Relaxed), 1);
        assert!(!java.is_closed());
        let positions = received_teleports(&player, peer).await?;
        assert_eq!(positions.len(), 1);
        assert_eq!(positions[0].1, target);
        confirm(&player, positions[0].0, target)?;
        assert!(!player.is_changing_dimension.load(Ordering::Relaxed));
        java.close();
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_refused_current_respawn_ends_the_transfer_with_a_reason() -> TestResult<()> {
        use pumpkin_protocol::java::client::play::CPlayDisconnect;

        let (_dir, server, first, player, peer) = java_player_in(&Dimension::THE_END).await?;
        let java = player.client.java().ok_or("not a Java client")?;
        java.version.store(CURRENT_MC_VERSION);
        first.add_arriving_player(&player);
        let next = server.get_world_from_dimension(&Dimension::OVERWORLD);
        next.level
            .loaded_chunks
            .insert(Vector2::new(0, 0), ChunkData::empty_sync(0, 0));
        listen::<PacketSentEvent>(&server, |event| {
            if event.packet_id == CRespawn::to_id(CURRENT_MC_VERSION) {
                event.cancelled = true;
            }
        });
        player
            .teleport_world(next, Vector3::new(0.5, 72.0, 0.5), None, None)
            .await;
        let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
        let disconnect = CPlayDisconnect::to_id(CURRENT_MC_VERSION);
        let reason = b"Could not send the change of world.";
        assert!(
            packets_through(&mut decoder, disconnect)
                .await?
                .iter()
                .any(|(id, data)| {
                    *id == disconnect && data.windows(reason.len()).any(|part| part == reason)
                })
        );
        assert!(java.is_closed());
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_failed_older_transfer_cannot_kick_while_the_newer_one_loads() -> TestResult<()> {
        let (_dir, server, first, player, peer) = java_player_in(&Dimension::THE_NETHER).await?;
        let java = player.client.java().ok_or("not a Java client")?;
        java.version.store(CURRENT_MC_VERSION);
        first.add_arriving_player(&player);
        let middle = server
            .get_loaded_world(&Dimension::THE_END)
            .ok_or("no End")?;
        let last = server
            .get_loaded_world(&Dimension::OVERWORLD)
            .ok_or("no overworld")?;
        let target = Vector3::new(4096.5, 72.0, 0.5);
        let pos = Vector2::new(256, 0);
        let mut older = Box::pin(player.teleport_world(middle.clone(), target, None, None));
        let mut newer = Box::pin(player.teleport_world(last.clone(), target, None, None));
        // Poll each to its actual fetch ticket, then supply the two storage
        // replies in order. Neither request has detached the player yet.
        for (request, world) in [(&mut older, &middle), (&mut newer, &last)] {
            world.level.chunk_loading.lock().unwrap().sender = Arc::default();
            tokio::select! {
                biased;
                () = request => panic!("transfer did not wait for terrain"),
                () = std::future::ready(()) => {}
            }
            assert!(world.level.is_chunk_retained(&pos));
        }
        middle
            .level
            .chunk_listener
            .fail_single_chunk_listeners(pos, "read failed");
        older.await;
        assert!(!java.is_closed());
        assert!(Arc::ptr_eq(&player.world(), &first));
        let chunk = ChunkData::empty_sync(pos.x, pos.y);
        last.level.loaded_chunks.insert(pos, chunk.clone());
        last.level.chunk_listener.process_new_chunk(pos, &chunk);
        newer.await;
        assert!(Arc::ptr_eq(&player.world(), &last));
        let positions = received_teleports(&player, peer).await?;
        assert_eq!(positions.len(), 1);
        confirm(&player, positions[0].0, target)?;
        java.close();
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn moving_in_a_transfer_hook_keeps_the_old_world_and_new_coordinates() -> TestResult<()> {
        let (_dir, server, old, player, peer) = java_player_in(&Dimension::THE_END).await?;
        player
            .client
            .java()
            .ok_or("not a Java client")?
            .version
            .store(CURRENT_MC_VERSION);
        old.add_arriving_player(&player);
        let destination = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let target = Vector3::new(32.5, 65.0, 0.5);
        listen::<PlayerChangeWorldEvent>(&server, move |event| {
            event.player.request_teleport(target, 0.0, 0.0);
        });
        player
            .teleport_world(
                destination.clone(),
                Vector3::new(0.5, 72.0, 0.5),
                None,
                None,
            )
            .await;
        assert!(Arc::ptr_eq(&old, &player.world()));
        assert!(in_list(&old.players.load(), &player));
        assert!(!in_list(&destination.players.load(), &player));
        let positions = received_teleports(&player, peer).await?;
        assert_eq!(positions.len(), 1);
        assert_eq!(positions[0].1, target);
        confirm(&player, positions[0].0, target)?;
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_spectator_keeps_the_centre_while_waiting_for_an_old_world_ack() -> TestResult<()> {
        use pumpkin_protocol::java::{
            client::play::{CChunkBatchEnd, CChunkData},
            server::play::SChunkBatch,
        };
        let (_dir, server, old, player, peer) = java_player_in(&Dimension::THE_END).await?;
        let java = player.client.java().ok_or("not a Java client")?;
        java.version.store(CURRENT_MC_VERSION);
        old.add_arriving_player(&player);
        player.has_played_before.store(true, Ordering::Relaxed);
        let first = player.get_entity().chunk_pos.load();
        old.level
            .loaded_chunks
            .insert(first, ChunkData::empty_sync(first.x, first.y));
        let next = server.get_world_from_dimension(&Dimension::OVERWORLD);
        player.gamemode.store(GameMode::Spectator);
        next.level_info.rcu(|info| {
            let mut info = (**info).clone();
            info.game_rules.spectators_generate_chunks = false;
            info
        });
        let second = first.add_raw(47, 0);
        let target = Vector3::new(
            f64::from(second.x * 16) + 0.5,
            65.0,
            f64::from(second.y * 16) + 0.5,
        );
        next.level
            .loaded_chunks
            .insert(second, ChunkData::empty_sync(second.x, second.y));
        let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
        let data = CChunkData::to_id(CURRENT_MC_VERSION);
        let end = CChunkBatchEnd::to_id(CURRENT_MC_VERSION);
        let run = async {
            old.send_center_chunk(&player, 0).await;
            player
                .teleport_world(next.clone(), target, None, None)
                .await;
            assert!(java.try_send_packet(&CKeepAlive::new(4321)));
        };
        let ((), before) = tokio::time::timeout(Duration::from_secs(30), async {
            tokio::join!(
                run,
                packets_through(&mut decoder, CKeepAlive::to_id(CURRENT_MC_VERSION))
            )
        })
        .await?;
        let before = before?;
        assert_eq!(before.iter().filter(|(id, _)| *id == data).count(), 1);
        assert_eq!(before.iter().filter(|(id, _)| *id == end).count(), 1);
        assert!(Arc::ptr_eq(&player.world(), &next));
        {
            let sender = player.lock_chunk_sender();
            assert_eq!(sender.in_flight_batches, 1);
            assert!(sender.pending_chunks.contains(&second));
        }
        // A watcher alone cannot keep a chunk resident. The disabled
        // spectator view must own just the one pending arrival ticket.
        {
            let loading = next.level.chunk_loading.lock().unwrap();
            assert_eq!(loading.ticket[&second].len(), 1);
            assert!(!loading.ticket.contains_key(&second.add_raw(1, 0)));
        }
        java.handle_chunk_batch(
            &player,
            &SChunkBatch {
                chunks_per_tick: 16.0,
            },
        );
        player.tick(&server);
        let after = received_packets(&player, &mut decoder).await?;
        assert!(after.iter().any(|(id, bytes)| {
            *id == data
                && bytes.starts_with(&[second.x.to_be_bytes(), second.y.to_be_bytes()].concat())
        }));
        assert_eq!(after.iter().filter(|(id, _)| *id == end).count(), 1);
        assert_eq!(player.lock_chunk_sender().in_flight_batches, 1);
        assert!(player.lock_chunk_sender().is_chunk_ready(&second));
        assert!(
            !next
                .level
                .chunk_loading
                .lock()
                .unwrap()
                .ticket
                .contains_key(&second)
        );
        java.close();
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn movement_before_queueing_sends_no_obsolete_centre_or_batch() -> TestResult<()> {
        use crate::{plugin::api::events::world::chunk_send::ChunkSend, world::CenterSend};
        use pumpkin_protocol::java::client::play::{CChunkBatchEnd, CChunkBatchStart, CChunkData};

        let (_dir, server, world, player, peer) = java_player_with_peer().await?;
        let java = player.client.java().ok_or("not a Java client")?;
        java.version.store(CURRENT_MC_VERSION);
        let centre = player.get_entity().chunk_pos.load();
        world
            .level
            .loaded_chunks
            .insert(centre, ChunkData::empty_sync(centre.x, centre.y));
        let moving = Arc::downgrade(&player);
        listen::<ChunkSend>(&server, move |_| {
            if let Some(player) = moving.upgrade() {
                player.request_teleport(Vector3::new(2048.5, 75.0, 0.5), 0.0, 0.0);
            }
        });
        assert_eq!(
            world.send_center_chunk(&player, 0).await,
            CenterSend::Superseded
        );
        let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
        let packets = received_packets(&player, &mut decoder).await?;
        assert!(
            packets
                .iter()
                .any(|(id, _)| *id == CPlayerPosition::to_id(CURRENT_MC_VERSION))
        );
        let terrain = [
            CChunkBatchStart::to_id(CURRENT_MC_VERSION),
            CChunkData::to_id(CURRENT_MC_VERSION),
            CChunkBatchEnd::to_id(CURRENT_MC_VERSION),
        ];
        assert!(packets.iter().all(|(id, _)| !terrain.contains(id)));
        assert_eq!(player.lock_chunk_sender().in_flight_batches, 0);
        java.close();
        server.shutdown().await;
        Ok(())
    }

    fn confirm(player: &Player, teleport_id: i32, position: Vector3<f64>) -> TestResult<()> {
        let ClientPlatform::Java(java) = player.client.as_ref() else {
            return Err("not a Java client".into());
        };
        java.handle_confirm_teleport(
            player,
            &SConfirmTeleport {
                teleport_id: VarInt(teleport_id),
                position,
                yaw: 0.0,
                pitch: 0.0,
            },
        );
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn confirmation_applies_the_clients_relative_view() -> TestResult<()> {
        let (_directory, _server, _world, player, _peer) = java_player_with_peer().await?;
        let target = Vector3::new(5.5, 64.0, 0.5);
        let client = player.client.java().ok_or("not a Java client")?;
        let id = player.start_teleport(target);
        client.handle_confirm_teleport(
            &player,
            &SConfirmTeleport {
                teleport_id: VarInt(id),
                position: target,
                yaw: 270.0,
                pitch: 25.0,
            },
        );
        assert_eq!(player.rotation(), (-90.0, 25.0));
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_teleport_moves_the_view_once_confirmed_without_a_client_move() -> TestResult<()> {
        // A dropped peer closes the client, which then keeps its old view.
        let (_directory, _server, world, player, _peer) = java_player_with_peer().await?;
        player.get_entity().set_pos(Vector3::new(0.5, 100.0, 0.5));
        chunker::update_position(&player);
        assert_eq!(player.watched_section.load().center, Vector2::new(0, 0));

        // `/tp 1000 100 1000`: chunks there were never sent, so the client cannot move.
        let target = Vector3::new(1000.5, 100.0, 1000.5);
        player.teleport(target, None, None, world);
        assert_eq!(player.watched_section.load().center, Vector2::new(0, 0));

        confirm(
            &player,
            player.teleport_id_count.load(Ordering::Relaxed),
            target,
        )?;
        assert!(player.awaiting_teleport.lock().unwrap().is_none());
        assert_eq!(player.watched_section.load().center, Vector2::new(62, 62));
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_teleport_overtaken_by_a_newer_one_leaves_the_client_at_the_newer_one()
    -> TestResult<()> {
        let (_directory, _server, _world, player, peer) = java_player_with_peer().await?;
        let older = Vector3::new(10.5, 100.0, 10.5);
        let newer = Vector3::new(20.5, 100.0, 20.5);

        // The newer teleport starts and queues its packet before the older one's goes out.
        let older_id = player.start_teleport(older);
        let newer_id = player.start_teleport(newer);
        player.send_teleport_packet(&CPlayerPosition::new(
            newer_id.into(),
            newer,
            Vector3::new(0.0, 0.0, 0.0),
            0.0,
            0.0,
            Vec::new(),
        ));
        player.send_teleport_packet(&CPlayerPosition::new(
            older_id.into(),
            older,
            Vector3::new(0.0, 0.0, 0.0),
            0.0,
            0.0,
            Vec::new(),
        ));

        // The older position must not reach the client after the newer one.
        let teleports = received_teleports(&player, peer).await?;
        let &(last_id, last_position) = teleports.last().ok_or("no position packet")?;
        assert_eq!(last_position, newer);
        assert!(teleports.iter().all(|&(_, position)| position == newer));

        // Only the confirmation of the last packet the client got ends the teleport.
        confirm(&player, older_id, older)?;
        assert!(player.awaiting_teleport.lock().unwrap().is_some());
        confirm(&player, last_id, newer)?;
        assert!(player.awaiting_teleport.lock().unwrap().is_none());
        assert_eq!(player.get_entity().pos.load(), newer);
        Ok(())
    }
}
