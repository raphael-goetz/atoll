use crate::bedrock::codec::WritePacket;

use super::*;

fn receive(state: &mut State, id: u32, bytes: &[u8]) -> Result<Option<Event>> {
    state.observe(id, &mut Reader::new(bytes))
}

#[test]
fn teleport_changes_feet_and_facing_but_a_remote_move_does_not() -> Result<()> {
    let mut state = State::default();
    let mut spawn = vec![2, 1, 4]; // unique and runtime ID 1, adventure
    spawn.vec3([1.5, 65.62, 3.5]);
    spawn.extend([0; 8 + 10]); // angles, seed and biome
    spawn.extend([0; 18]); // level settings through education product ID
    spawn.extend(0.25f32.to_le_bytes());
    spawn.extend(0.5f32.to_le_bytes());
    receive(&mut state, 11, &spawn)?;
    assert_eq!((state.entity_id, state.gamemode), (1, 2));
    assert!((state.position[1] - 64.0).abs() < 0.00001);
    assert_eq!((state.rain, state.thunder), (0.25, 0.5));

    let mut movement = vec![1];
    movement.vec3([-8.5, 9.62, 7.0]);
    movement.vec3([30.0, -90.0, -90.0]);
    movement.push(2);
    receive(&mut state, 19, &movement)?;
    assert!(state.teleported);
    assert_eq!((state.pitch, state.yaw), (30.0, -90.0));
    let local = state.position;
    assert!((local[1] - 8.0).abs() < 0.00001);

    let mut other = Vec::new();
    other.uuid(Uuid::from_u128(2));
    other.string("Walker");
    other.extend([2, 0]);
    other.vec3([4.0, 9.62, 8.0]);
    other.extend([0; 12 + 12 + 8]); // velocity, angles, empty item
    other.extend([0, 1, 0, 7, 7, 64]); // survival, flags with invisibility (signed 32)
    receive(&mut state, 12, &other)?;
    let mut delta = vec![2, 0, 1];
    delta.extend(12.62f32.to_le_bytes());
    delta.extend([0, 0, 0, 1, 192]); // only Y and head yaw changed
    receive(&mut state, 111, &delta)?;
    let actor = &state.entities[&2];
    assert_eq!(actor.name, "Walker");
    assert!(actor.invisible);
    assert_eq!(actor.head_yaw, -90.);
    assert_eq!(actor.position[0], 4.0);
    assert!((actor.position[1] - 11.0).abs() < 0.00001);
    assert_eq!(state.position, local);
    receive(&mut state, 14, &[4])?;
    assert!(!state.entities.contains_key(&2));
    Ok(())
}

#[test]
fn list_entries_are_independent_of_actor_tracking() -> Result<()> {
    let mut state = State::default();
    let mut packet = vec![2];
    for (number, name) in [(1, "First"), (2, "Second")] {
        packet.extend([1, 0]);
        packet.uuid(Uuid::from_u128(number));
        packet.signed_long(number as i64);
        packet.string(name);
        packet.extend([0; 3 + 4]); // account strings and platform
        packet.extend([0; 2 + 8]);
        packet.bytes(&[1, 2, 3, 4]);
        packet.push(1); // one animation
        packet.extend([0; 8 + 1 + 1 + 4 + 1]);
        packet.extend([0; 8 + 6 + 5 + 2 + 5 + 2 + 7]); // cape through player color
    }
    receive(&mut state, 63, &packet)?;
    assert_eq!(state.players.len(), 2);
    let mut remove = vec![1, 0, 1];
    remove.uuid(Uuid::from_u128(1));
    receive(&mut state, 63, &remove)?;
    assert_eq!(state.players.len(), 1);
    assert_eq!(state.players[&Uuid::from_u128(2)], "Second");
    assert!(state.entities.is_empty());
    Ok(())
}

#[test]
fn inventory_retains_wire_identity_across_slot_updates_and_window_changes() -> Result<()> {
    let mut state = State::default();
    let mut registry = vec![2];
    registry.string("test:first");
    registry.extend([1, 0, 1, 0, 10, 0, 9, 1, b'a', 3, 4, 2, 4, 0]); // list of two ints
    registry.string("test:second");
    registry.extend([2, 0, 0, 0, 10, 0, 0]);
    receive(&mut state, 162, &registry)?;

    let descriptor = [2, 0, 6, 0, 0, 1, 30, 0, 2, 0, 0];
    let mut contents = vec![0, 1];
    contents.extend(descriptor);
    contents.extend([0; 2 + 8]); // container name and empty storage item
    receive(&mut state, 49, &contents)?;
    assert_eq!(state.held(0), descriptor);
    let stack = &state.inventory()[0];
    assert_eq!(state.item_name(stack), Some("test:second"));
    assert_eq!(stack.net_id, Some(15));
    assert_eq!(stack.count, 6);
    let mut slot = vec![0, 0, 1, 12, 1, 7, 0, 0, 0, 0];
    slot.extend([0; 8]);
    receive(&mut state, 50, &slot)?;
    assert_eq!(state.held(0), [0; 8]);
    assert!(receive(&mut state, 50, &[0, 128, 32]).is_err());
    assert_eq!(state.inventory().len(), 1);

    receive(&mut state, 46, &[7, 0, 2, 4, 6])?;
    receive(&mut state, 47, &[6, 0, 1])?;
    assert_eq!(state.window.map(|w| w.position), Some([1, 2, 3]));
    receive(&mut state, 47, &[7, 0, 1])?;
    assert!(state.window.is_none());
    Ok(())
}

#[test]
fn attributes_and_motion_are_scoped_to_their_actor() -> Result<()> {
    let mut state = State {
        entity_id: 5,
        ..State::default()
    };
    let mut packet = vec![5, 2];
    for (name, value) in [("minecraft:movement", 0.1_f32), ("minecraft:health", 12.5)] {
        packet.extend([0; 8]);
        packet.extend(value.to_le_bytes());
        packet.extend([0; 12]);
        packet.string(name);
        packet.extend([1, 0, 0]);
        packet.extend([0; 13]);
    }
    assert_eq!(receive(&mut state, 29, &packet)?, Some(Event::Health(12.5)));
    packet[0] = 9;
    assert_eq!(receive(&mut state, 29, &packet)?, None);
    let mut motion = vec![5];
    motion.vec3([0.3, 0.5, -0.3]);
    receive(&mut state, 40, &motion)?;
    assert_eq!(state.velocity, [0.3, 0.5, -0.3]);
    Ok(())
}

#[test]
fn sidebar_removal_is_scoped_and_form_json_is_preserved() -> Result<()> {
    let mut state = State::default();
    let mut rows = vec![2];
    for name in ["points", "rank"] {
        rows.var(3);
        rows.string("changefakeplayer");
        rows.signed_long(-4);
        rows.string(name);
        rows.extend(12i32.to_le_bytes());
        rows.string("Blue");
    }
    receive(&mut state, 108, &rows)?;
    let mut display = Vec::new();
    for field in ["sidebar", "points", "Score", "dummy"] {
        display.string(field);
    }
    display.signed(1);
    receive(&mut state, 107, &display)?;
    assert_eq!(
        state.sidebar.as_ref().map(|s| s.title.as_str()),
        Some("Score")
    );
    let mut remove = vec![1, 0];
    remove.string("remove");
    remove.signed_long(-4);
    remove.push(1);
    remove.string("points");
    receive(&mut state, 108, &remove)?;
    assert!(state.scores["points"].is_empty());
    assert_eq!(state.scores["rank"][&-4].value, 12);

    let mut form = vec![7];
    form.string(r#"{"type":"form","buttons":[{"text":"Play"}]}"#);
    let Some(Event::Form(form)) = receive(&mut state, 100, &form)? else {
        return Err(Error::Invalid("missing form"));
    };
    assert_eq!(form.id, 7);
    assert_eq!(form.content["buttons"][0]["text"], "Play");
    assert!(matches!(
        receive(&mut state, 310, &[])?,
        Some(Event::FormsClosed)
    ));
    assert!(state.form.is_none());
    Ok(())
}

#[test]
fn only_a_new_main_title_reports_the_caught_picture() -> Result<()> {
    let mut state = State::default();
    let mut times = Vec::new();
    times.signed(5);
    times.string("");
    for ticks in [0, 16, 0] {
        times.signed(ticks);
    }
    receive(&mut state, 88, &times)?;
    for action in [2, 3, 4, 2, 6] {
        let mut packet = Vec::new();
        packet.signed(action);
        packet.string("\u{e200}");
        let event = receive(&mut state, 88, &packet)?;
        assert_eq!(
            matches!(event, Some(Event::Title { text, times: Some([0, 16, 0]) }) if text == "\u{e200}"),
            matches!(action, 2 | 6)
        );
    }
    Ok(())
}

#[test]
fn changing_a_bar_does_not_replace_its_other_fields_or_touch_titles() -> Result<()> {
    let mut state = State::default();
    for (action, text) in [(2, "Round two"), (3, "Ready"), (4, "Go")] {
        let mut packet = Vec::new();
        packet.signed(action);
        packet.string(text);
        receive(&mut state, 88, &packet)?;
    }
    for (action, name, health) in [(0, "Round", 1.0_f32), (4, "", 0.25), (5, "Final", 0.)] {
        let mut packet = Vec::new();
        packet.signed_long(-50);
        packet.push(action);
        packet.string(name);
        packet.string("");
        packet.extend(health.to_le_bytes());
        packet.extend([2, 1]);
        receive(&mut state, 74, &packet)?;
    }
    let bar = &state.bars[&-50];
    assert_eq!(bar.title, "Final");
    assert_eq!(bar.progress, 0.25);
    assert_eq!((bar.color, bar.overlay), (2, 1));
    assert_eq!(state.titles.title, "Round two");
    assert_eq!(state.titles.subtitle, "Ready");
    assert_eq!(state.titles.actionbar, "Go");
    receive(&mut state, 88, &[2, 0])?; // Reset
    assert_eq!(state.titles, Titles::default());
    assert!(state.bars.contains_key(&-50));
    Ok(())
}

#[test]
fn sounds_keep_world_coordinates_and_explicit_playback_locations() -> Result<()> {
    let mut state = State::default();
    let mut named = Vec::new();
    named.string("test.chime");
    for coordinate in [-12, 520, 6] {
        named.signed(coordinate);
    }
    named.extend(0.75_f32.to_le_bytes());
    named.extend(1.25_f32.to_le_bytes());
    named.signed(0); // No client repeat.
    named.extend([1, 0, 0, 0, 1]); // Bypass range, no handle or timings, attached.
    named.long(782);
    receive(&mut state, 86, &named)?;
    let mut level = Vec::new();
    level.string("step");
    level.vec3([1., 2., 3.]);
    level.signed(-1);
    level.string("");
    level.extend([0; 10]);
    level.push(1);
    level.vec3([4., 5., 6.]);
    receive(&mut state, 123, &level)?;
    assert_eq!(state.sounds[0].name, "test.chime");
    assert_eq!(state.sounds[0].position, [-1.5, 65., 0.75]);
    assert_eq!(state.sounds[0].volume, 0.75);
    assert_eq!(state.sounds[0].pitch, 1.25);
    assert_eq!(state.sounds[0].attached, Some(782));
    assert_eq!(state.sounds[1].position, [4., 5., 6.]);
    assert_eq!(state.sounds[1].attached, None);

    let mut stop = Vec::new();
    stop.string("test.chime");
    stop.extend([0, 0]);
    receive(&mut state, 87, &stop)?;
    receive(&mut state, 87, &[0, 1, 0])?;
    assert_eq!(state.stopped_sounds[0].as_deref(), Some("test.chime"));
    assert_eq!(state.stopped_sounds[1], None);
    Ok(())
}
