use pumpkin_protocol::bedrock::{
    client::{
        BuildPlatform, CDisconnect, CPlayStatus, CResourcePackStackPacket, PlayerListEntry, Skin,
    },
    server::{
        SClientCacheBlobStatus, SClientCacheStatus, SCommandRequest, SLogin, SPlayerAuthInput,
        SRequestNetworkSettings, SResourcePackChunkRequest, SResourcePackClientResponse,
        SSetLocalPlayerAsInitialized, SSubClientLogin, SText,
    },
};

use super::*;

#[test]
fn a_backend_cannot_redirect_the_public_connection() -> io::Result<()> {
    let packet = transfer("game.example", 19132)?;
    assert!(World::default().observe(&packet).is_err());
    Ok(())
}

fn dimension_ack(entity: u64) -> io::Result<Vec<u8>> {
    let mut packet = vec![SPlayerAction::PACKET_ID as u8];
    VarULong(entity).write(&mut packet)?;
    VarInt(PlayerActionType::ChangeDimensionAck as i32).write(&mut packet)?;
    BlockPos::new(0, 0, 0).write(&mut packet)?;
    BlockPos::new(0, 0, 0).write(&mut packet)?;
    VarInt(0).write(&mut packet)?;
    Ok(packet)
}

fn list_entry(id: u128) -> PlayerListEntry {
    PlayerListEntry {
        uuid: Uuid::from_u128(id),
        entity_unique_id: VarLong(id as i64),
        username: format!("bot{id}"),
        xuid: String::new(),
        platform_chat_id: String::new(),
        build_platform: BuildPlatform::Unknown,
        skin: Skin::steve(),
        is_teacher: false,
        is_host: false,
        is_sub_client: false,
        player_color: [0; 4],
    }
}

fn add_actor(id: i64) -> io::Result<Vec<u8>> {
    encode(&CAddActor {
        target_actor_id: VarLong(id),
        target_runtime_id: VarULong(id as u64),
        actor_type: "minecraft:cow".into(),
        position: Vector3::default(),
        velocity: Vector3::default(),
        rotation: Default::default(),
        y_head_rotation: 0.0,
        y_body_rotation: 0.0,
        attributes_list: Vec::new(),
        actor_data: Default::default(),
        synced_properties: Default::default(),
        actor_links: Vec::new(),
        passenger_of_block: None,
    })
}

#[test]
fn refused_destination_preserves_play_then_same_dimension_move_clears_the_world() -> io::Result<()>
{
    let mut world = World::default();
    let lobby = limbo_spawn(375);
    world.observe(&encode(&limbo::start_game(lobby)?)?)?;
    assert_eq!(world.spawn(), Some(lobby));
    world.observe(&camera::presets()?)?;
    world.observe(&camera::point([5., 70., 4.], 0., 90., 20)?)?;
    world.observe(&camera::fade([5, 80, 5])?)?;
    world.observe(&audio::play(
        "atoll:music",
        [5., 70., 4.],
        1.,
        1.,
        Some(lobby.entity),
    )?)?;
    world.observe(&add_actor(17)?)?;
    world.observe(&add_actor(18)?)?;
    world.observe(&encode(&CRemoveActor::new(VarLong(18)))?)?;
    world.observe(&encode(&CPlayerList {
        action: CPlayerList::ACTION_ADD,
        entries: vec![list_entry(9), list_entry(10)],
    })?)?;
    world.observe(&encode(&CPlayerList {
        action: CPlayerList::ACTION_REMOVE,
        entries: vec![list_entry(9)],
    })?)?;
    world.observe(&encode(&CContainerOpen {
        container_id: 3,
        container_type: 1,
        position: BlockPos::new(5, 64, 15),
        target_entity_id: VarLong(-1),
    })?)?;
    world.observe(&encode(&CBossEvent::show(VarLong(-2), "Round", 1.0, 0, 0))?)?;
    world.observe(&encode(&CSetDisplayObjective {
        display_slot_name: "sidebar".into(),
        objective_name: "kills".into(),
        objective_display_name: "Kills".into(),
        criteria_name: "dummy".into(),
        sort_order: VarInt(0),
    })?)?;
    let mut effect = CMobEffect {
        target_runtime_id: VarULong(lobby.entity),
        event_id: CMobEffect::EVENT_ADD,
        effect_id: VarInt(2),
        effect_amplifier: VarInt(0),
        show_particles: false,
        effect_duration_ticks: VarInt(0),
        tick: VarULong(0),
        ambient: false,
    };
    world.observe(&encode(&effect)?)?;

    // A prepared backend with a different local entity cannot take this seat.
    assert!(world.leave(limbo_spawn(lobby.entity + 1)).is_err());
    assert!(!world.switching());
    assert_eq!(world.spawn(), Some(lobby));
    let arena = Spawn {
        mode: GameType::Adventure,
        position: [42.5, 74.62, 1.5],
        pitch: -45.0,
        yaw: 90.0,
        rain: 1.0,
        ..lobby
    };
    let clear = world.leave(arena)?;
    assert!(world.switching());
    assert_ne!(world.spawn().unwrap().dimension, lobby.dimension);
    assert!(clear.contains(&camera::fade([0; 3])?));
    assert!(clear.contains(&camera::clear()?));
    assert!(clear.contains(&audio::stop(None)?));
    assert!(clear.contains(&encode(&CRemoveActor::new(VarLong(17)))?));
    assert!(!clear.contains(&encode(&CRemoveActor::new(VarLong(18)))?));
    assert!(clear.contains(&encode(&CPlayerList {
        action: CPlayerList::ACTION_REMOVE,
        entries: vec![list_entry(10)],
    })?));
    assert!(clear.contains(&encode(&SContainerClose {
        container_id: 3,
        container_type: 1,
        server_initiated_close: true,
    })?));
    assert!(clear.contains(&encode(&CBossEvent::hide(VarLong(-2)))?));
    assert!(clear.contains(&encode(&CRemoveObjective {
        objective_name: "kills".into()
    })?));
    effect.event_id = CMobEffect::EVENT_REMOVE;
    assert!(clear.contains(&encode(&effect)?));
    assert!(clear.contains(&weather(STOP_RAIN, 0.0)?));
    assert!(clear.contains(&weather(STOP_THUNDER, 0.0)?));
    assert!(clear.contains(&encode(&CSetTime::new(0))?));
    assert_eq!(split(clear.last().unwrap())?.0, CChangeDimension::PACKET_ID);
    for packet in &clear {
        assert!(!initial_only(packet)?);
    }

    assert!(world.acknowledge(&initialize(lobby.entity)?)?.is_empty());
    assert!(world.acknowledge(&dimension_ack(999)?)?.is_empty());
    let ack = dimension_ack(lobby.entity)?;
    assert_eq!(world.acknowledge(&ack)?, [arena.change()?]);
    assert!(world.switching());
    let arrive = world.acknowledge(&ack)?;
    assert!(!world.switching());
    assert_eq!(world.spawn(), Some(arena));
    assert!(arrive.contains(&weather(START_RAIN, 1.0)?));
    assert!(arrive.contains(&encode(&CSetPlayerGameType {
        player_game_type: GameType::Adventure
    })?));
    assert!(world.acknowledge(&ack)?.is_empty());
    let returning = world.leave(lobby)?;
    assert!(!returning.contains(&encode(&CRemoveActor::new(VarLong(17)))?));
    world.acknowledge(&ack)?;
    world.acknowledge(&ack)?;
    assert_eq!(world.spawn(), Some(lobby));
    assert!(!world.switching());
    Ok(())
}

#[test]
fn live_dimension_changes_update_the_starting_point_of_the_next_move() -> io::Result<()> {
    let mut world = World::default();
    let lobby = limbo_spawn(42);
    world.observe(&encode(&limbo::start_game(lobby)?)?)?;
    let nether = Spawn {
        dimension: 1,
        ..lobby
    };
    world.observe(&nether.change()?)?;
    assert_eq!(world.spawn(), Some(nether));
    assert_eq!(world.leave(lobby)?.last(), Some(&lobby.change()?));
    let mut invalid = dimension_ack(42)?;
    invalid.pop();
    assert!(world.acknowledge(&invalid).is_err());
    assert!(world.switching());
    world.acknowledge(&dimension_ack(42)?)?;
    assert!(!world.switching());
    assert_eq!(world.spawn(), Some(lobby));
    Ok(())
}

#[test]
fn waiting_room_accepts_only_complete_client_echoes() -> io::Result<()> {
    let token = 0xfeab_0123_4567_89ab;
    let mut challenge = keep_alive(token)?;
    assert_eq!(latency(&challenge), Some((token, true)));
    *challenge.last_mut().unwrap() = 0;
    assert_eq!(latency(&challenge), Some((token, false)));
    challenge.push(0);
    assert_eq!(latency(&challenge), None);
    assert_eq!(latency(&initialize(123)?), None);
    Ok(())
}

#[test]
fn waiting_room_negotiates_once_and_sends_terrain_before_spawn() -> io::Result<()> {
    let [success, packs]: [Vec<u8>; 2] = login()?.try_into().unwrap();
    assert_eq!(success, encode(&CPlayStatus::LoginSuccess)?);
    assert_eq!(split(&packs)?.0, 6);
    assert_eq!(pack_response(&[8, 2, 0])?, Some(false));
    assert_eq!(
        split(&pack_stack()?)?.0,
        CResourcePackStackPacket::PACKET_ID
    );
    assert_eq!(pack_response(&[8, 3, 0])?, Some(true));
    for malformed in [
        &[8, 0, 0][..],
        &[8, 3],
        &[8, 3, 0, 1],
        &[8, 255, 255, 255, 255, 15, 0],
    ] {
        assert!(pack_response(malformed).is_err());
    }
    let mut world = World::default();
    let initial = limbo(345)?;
    for packet in &initial {
        world.observe(packet)?;
    }
    assert_eq!(world.spawn(), Some(limbo_spawn(345)));
    assert!(
        initial
            .iter()
            .any(|packet| split(packet).unwrap().0 == CItemRegistry::PACKET_ID)
    );
    assert_eq!(radius(&request_radius(8)?), Some(8));
    let chunks = limbo_chunks()?;
    assert!(spawned(chunks.last().unwrap()));
    assert!(
        chunks
            .iter()
            .any(|packet| packet.starts_with(&[58, 0, 0, 0, 0]))
    );
    assert!(initialized(&initialize(345)?, 345));
    assert!(!initialized(&initialize(345)?, 344));
    assert!(disconnected(&encode(&CDisconnect::new(
        0,
        "Leaving".into()
    ))?));
    Ok(())
}

#[test]
fn malformed_input_and_kicks_are_terminal_but_shutdown_can_recover() -> io::Result<()> {
    for (reason, public) in [
        (43, "You are already connected to this game server."),
        (45, "This game server does not allow you to join."),
        (55, "The game server refused your connection."),
    ] {
        let packet = encode(&CDisconnect::new(reason, "Private diagnostic".into()))?;
        assert_eq!(player_refusal(&packet), Some(public));
    }
    for reason in [48, 49, 50, 55, 56, 57, 90] {
        assert!(player_kick(&encode(&CDisconnect::new(
            reason,
            String::new()
        ))?));
    }
    for reason in [25, 32, 66, 68] {
        assert!(!player_kick(&encode(&CDisconnect::new(
            reason,
            "Bad packet".into()
        ))?));
    }
    assert!(!player_kick(&request_radius(8)?));
    Ok(())
}

#[test]
fn an_authenticated_link_only_carries_play_input() -> io::Result<()> {
    for id in [
        SLogin::PACKET_ID,
        SRequestNetworkSettings::PACKET_ID,
        SSubClientLogin::PACKET_ID,
        SResourcePackClientResponse::PACKET_ID,
        SResourcePackChunkRequest::PACKET_ID,
        SClientCacheStatus::PACKET_ID,
        SClientCacheBlobStatus::PACKET_ID,
        SText::PACKET_ID,
        SCommandRequest::PACKET_ID,
        SSetLocalPlayerAsInitialized::PACKET_ID,
        SPlayerAuthInput::PACKET_ID | (1 << 10),
        SPlayerAuthInput::PACKET_ID | (1 << 12),
    ] {
        let mut bytes = Vec::new();
        VarUInt(id as u32).write(&mut bytes)?;
        assert!(!play_input(&bytes));
    }
    assert!(play_input(&request_radius(2)?));
    let mut oversized = request_radius(2)?;
    oversized.resize(crate::bedrock::link::MAX_INPUT + 1, 0);
    assert!(!play_input(&oversized));
    assert!(play_input(&dimension_ack(42)?));
    assert!(play_input(&keep_alive(7)?));
    let mut request = vec![SCommandRequest::PACKET_ID as u8];
    "/cancel".write(&mut request)?;
    let origin = request.len();
    "player".write(&mut request)?;
    Uuid::nil().write(&mut request)?;
    "".write(&mut request)?;
    0i64.write(&mut request)?;
    false.write(&mut request)?;
    "".write(&mut request)?;
    assert_eq!(command(&request)?, Some("/cancel"));
    assert!(!play_input(&request));
    let tail = &request[origin..];
    for (text, valid) in [
        (format!("/g {}", "🎲".repeat(127)), true),
        (format!("/g {}", "🎲".repeat(128)), false),
        ("/msg Player first\nsecond".into(), false),
        ("/me §aHello".into(), false),
    ] {
        let mut line = vec![SCommandRequest::PACKET_ID as u8];
        text.as_str().write(&mut line)?;
        line.extend_from_slice(tail);
        assert_eq!(command(&line).is_ok(), valid);
    }
    let own = run_command("quests")?;
    assert_eq!(command(&own)?, Some("/quests"));
    assert!(edge_command(&own) && !play_input(&own));
    let mut claimed = vec![SCommandRequest::PACKET_ID as u8];
    "/quests".write(&mut claimed)?;
    claimed.extend_from_slice(tail);
    assert_eq!(command(&claimed)?, Some("/quests"));
    assert!(!edge_command(&claimed));
    request.push(0);
    assert!(command(&request).is_err());
    Ok(())
}
