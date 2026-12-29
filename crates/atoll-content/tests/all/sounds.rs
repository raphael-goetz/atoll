//! Emitters on a virtual clock: membership, sharing, chance and work per tick.
#![allow(clippy::unwrap_used)]

use std::{
    collections::BTreeMap,
    sync::{Arc, LazyLock},
};

use atoll_content::*;
use atoll_types::PlayerId;
use serde_json::{Value, json};

/// The place of every emitter and listener that names no other.
static HARBOR: LazyLock<SoundPlacement> = LazyLock::new(|| map("harbor"));
const OVERWORLD: &str = "minecraft:overworld";
/// One second and a half-second bell, as sound entries 1 and 2.
const TRACK: usize = 1;
const BELL: usize = 2;

fn id(n: usize) -> ContentId {
    format!("cnt_{n:026}").parse().unwrap()
}

fn map(name: &str) -> SoundPlacement {
    SoundPlacement::Map { map: name.into() }
}

fn player(n: u32) -> PlayerId {
    format!("00000000-0000-4000-8000-{n:012}").parse().unwrap()
}

fn entry(n: usize, name: &str, kind: &str, data: Value) -> Value {
    json!({"id":id(n),"key":format!("harbor:{name}"),"schema_version":1,
        "definition":{"kind":kind,"data":data}})
}

fn file(path: &str, digit: &str) -> Value {
    json!({"kind":"file","asset":{"path":path,"hash":digit.repeat(64)}})
}

fn content(mut emitters: Vec<Value>) -> ContentSet {
    for emitter in &mut emitters {
        if emitter.get("place").is_none() {
            emitter["place"] = json!(*HARBOR);
        }
    }
    let mut entries = vec![
        entry(
            TRACK,
            "track",
            "sound",
            json!({"variants":[{"source":file("harbor:sounds/track.ogg","a")}]}),
        ),
        entry(
            BELL,
            "bell",
            "sound",
            json!({"variants":[{"source":file("harbor:sounds/bell.ogg","b")}]}),
        ),
    ];
    entries.extend(
        emitters
            .into_iter()
            .enumerate()
            .map(|(i, data)| entry(10 + i, &format!("emitter/{i}"), "sound_emitter", data)),
    );
    serde_json::from_value(json!({
        "assets":{"harbor:sounds/track.ogg":"a".repeat(64),"harbor:sounds/bell.ogg":"b".repeat(64)},
        "entries":entries
    }))
    .unwrap()
}

fn recordings() -> BTreeMap<AssetHash, Recording> {
    [("a", 1000, 2), ("b", 500, 1)]
        .into_iter()
        .map(|(digit, duration_ms, channels)| {
            let recording = Recording {
                duration_ms,
                channels,
            };
            (digit.repeat(64).parse().unwrap(), recording)
        })
        .collect()
}

fn director(emitters: Vec<Value>, seed: u64) -> SoundDirector {
    let registry = SoundRegistry::compile(&content(emitters), &recordings()).unwrap();
    SoundDirector::new(Arc::new(registry), seed)
}

fn region(sound: usize, channel: &str, from: f64, to: f64) -> Value {
    json!({"sound":id(sound),"channel":channel,
        "area":{"kind":"region","min":[from,0,0],"max":[to,100,16]}})
}

fn at(viewer: PlayerId, x: f64) -> SoundListener<'static> {
    SoundListener {
        viewer,
        place: Some(&HARBOR),
        world: OVERWORLD,
        position: [x, 10.0, 8.0],
        biome: Some("plains"),
    }
}

/// Packets as `+event` and `-event`, in order.
fn names(commands: &[SoundCommand]) -> Vec<String> {
    commands
        .iter()
        .map(|command| match command {
            SoundCommand::Play { event, .. } => format!("+{event}"),
            SoundCommand::Stop { event, .. } => format!("-{event}"),
        })
        .collect()
}

#[test]
fn vanilla_events_wait_a_fresh_interval_and_stop_on_exit() {
    let mut storm = region(TRACK, "weather", 0.0, 10.0);
    storm["sound"] =
        json!({"event":"minecraft:entity.lightning_bolt.thunder","duration_ticks":160});
    storm["interval_ticks"] = json!(20);
    storm["max_interval_ticks"] = json!(40);
    storm["delay_first"] = json!(true);
    let schedule = |seed| {
        let mut director = director(vec![storm.clone()], seed);
        let listener = player(1);
        let mut previous = 1;
        let mut delays = Vec::new();
        for tick in 1..=240 {
            let out = director.advance(&[at(listener, 5.0), at(player(2), 15.0)]);
            if !out.is_empty() {
                assert_eq!(names(&out), ["+minecraft:entity.lightning_bolt.thunder"]);
                assert_eq!(out[0].viewer(), listener);
                delays.push(tick - previous);
                previous = tick;
            }
        }
        assert_eq!(
            names(&director.advance(&[at(listener, 15.0)])),
            ["-minecraft:entity.lightning_bolt.thunder"]
        );
        delays
    };
    let gaps = schedule(77);
    assert!(gaps.len() >= 5);
    assert!(gaps.iter().all(|gap| (20..=40).contains(gap)));
    assert!(gaps.windows(2).any(|pair| pair[0] != pair[1]));
    assert_eq!(gaps, schedule(77));
    assert_ne!(gaps, schedule(78));
}

#[test]
fn emitters_reject_unknown_events_and_invalid_durations_and_delays() {
    let mut crow = region(TRACK, "ambient", 0.0, 10.0);
    crow["sound"] = json!({"event":"minecraft:entity.parrot.imitate.phantom","duration_ticks":60});
    crow["interval_ticks"] = json!(500);
    crow["max_interval_ticks"] = json!(1200);
    assert!(content(vec![crow.clone()]).validate().is_empty());
    for (field, wrong, problem) in [
        (
            "/sound/event",
            json!("minecraft:no_such_bird"),
            "/sound/event",
        ),
        (
            "/sound/event",
            json!("demo:entity.parrot.imitate.phantom"),
            "/sound/event",
        ),
        ("/sound/duration_ticks", json!(0), "/sound/duration_ticks"),
        (
            "/sound/duration_ticks",
            json!(12001),
            "/sound/duration_ticks",
        ),
        ("/max_interval_ticks", json!(499), "/max_interval_ticks"),
        (
            "/max_interval_ticks",
            json!(1_728_001),
            "/max_interval_ticks",
        ),
        ("/interval_ticks", Value::Null, "/max_interval_ticks"),
    ] {
        let mut bad = crow.clone();
        *bad.pointer_mut(field).unwrap() = wrong;
        let errors = content(vec![bad]).validate();
        assert!(
            errors.iter().any(|e| e.path.ends_with(problem)),
            "{errors:?}"
        );
    }
}

#[test]
fn leaving_one_region_keeps_the_same_track_of_the_other() {
    let mut director = director(
        vec![
            region(TRACK, "ambient", 0.0, 20.0),
            region(TRACK, "ambient", 10.0, 30.0),
        ],
        1,
    );
    let (a, b) = (player(1), player(2));
    // Tick 1: both enter, B into the overlap. Each hears the track once.
    let out = director.advance(&[at(a, 5.0), at(b, 15.0)]);
    assert_eq!(names(&out), ["+harbor:track", "+harbor:track"]);
    assert_eq!((out[0].viewer(), out[1].viewer()), (a, b));
    assert_eq!((director.active(a), director.active(b)), (1, 2));
    // A walks into the overlap. The second region joins the running track.
    assert!(director.advance(&[at(a, 15.0), at(b, 15.0)]).is_empty());
    assert_eq!(director.active(a), 2);
    // Both leave the first region. The second one still needs the track.
    assert!(director.advance(&[at(a, 25.0), at(b, 25.0)]).is_empty());
    // It repeats after 20 ticks for both, once each.
    for tick in 4..=20 {
        let out = director.advance(&[at(a, 25.0), at(b, 25.0)]);
        assert!(out.is_empty(), "tick {tick}: {out:?}");
    }
    let out = director.advance(&[at(a, 25.0), at(b, 25.0)]);
    assert_eq!(names(&out), ["+harbor:track", "+harbor:track"]);
    // A leaves the last region. Only A gets the stop.
    let out = director.advance(&[at(a, 40.0), at(b, 25.0)]);
    assert_eq!(names(&out), ["-harbor:track"]);
    assert_eq!(out[0].viewer(), a);
    assert_eq!((director.active(a), director.active(b)), (0, 1));
}

#[test]
fn a_scene_skips_an_audible_event_only_on_the_same_channel_and_viewer() {
    let mut director = director(vec![], 1);
    let (a, b) = (player(1), player(2));
    let track = SoundRequest::new(id(TRACK), SoundChannel::Records);
    let (game, _) = director.play(&[a], &track).unwrap();
    assert_eq!(director.play_scene(a, &track).unwrap(), (None, vec![]));
    assert_eq!(director.active(a), 1);
    let voice = SoundRequest::new(id(TRACK), SoundChannel::Voice);
    assert_eq!(
        names(&director.play_scene(a, &voice).unwrap().1),
        ["+harbor:track"]
    );
    assert_eq!(
        names(&director.play_scene(b, &track).unwrap().1),
        ["+harbor:track"]
    );
    assert_eq!(names(&director.stop(game)), ["-harbor:track"]);
    assert_eq!(
        names(&director.play_scene(a, &track).unwrap().1),
        ["+harbor:track"]
    );
}

#[test]
fn ending_all_scene_cues_respects_a_shared_channel_and_other_viewers() {
    let mut director = director(vec![], 1);
    let (a, b) = (player(1), player(2));
    let track = SoundRequest::new(id(TRACK), SoundChannel::Records);
    let bell = SoundRequest::new(id(BELL), SoundChannel::Records);
    let (game, _) = director.play(&[a], &track).unwrap();
    let (first, _) = director.play(&[a, b], &track).unwrap();
    let (second, _) = director.play(&[a], &bell).unwrap();
    let (third, _) = director.play(&[a], &bell).unwrap();
    let ids = [first, second, third];
    assert_eq!(names(&director.stop_many_for(ids, a)), ["-harbor:bell"]);
    assert!(director.stop_many_for(ids, a).is_empty());
    assert_eq!((director.active(a), director.active(b)), (1, 1));
    assert_eq!(names(&director.stop_for(game, a)), ["-harbor:track"]);
    assert_eq!(names(&director.stop_many_for(ids, b)), ["-harbor:track"]);
}

#[test]
fn the_same_sound_on_another_channel_stops_on_its_own() {
    let mut director = director(
        vec![
            region(TRACK, "ambient", 0.0, 20.0),
            region(TRACK, "weather", 0.0, 10.0),
        ],
        1,
    );
    let a = player(1);
    assert_eq!(director.advance(&[at(a, 5.0)]).len(), 2);
    let out = director.advance(&[at(a, 15.0)]);
    assert_eq!(
        out,
        [SoundCommand::Stop {
            viewer: a,
            event: "harbor:track".parse().unwrap(),
            channel: SoundChannel::Weather,
        }]
    );
}

#[test]
fn an_instance_kept_alive_by_another_use_is_stopped_when_that_use_ends() {
    let point = |x: f64, repeat: bool| {
        json!({"sound":id(BELL),"repeat":repeat,
            "area":{"kind":"point","position":[x,10,8],"radius":6}})
    };
    let mut director = director(vec![point(0.0, false), point(8.0, false)], 1);
    let a = player(1);
    // Two positions, two instances of ten ticks. The second starts at tick 6.
    assert_eq!(names(&director.advance(&[at(a, 0.0)])), ["+harbor:bell"]);
    for _ in 0..4 {
        assert!(director.advance(&[at(a, 0.0)]).is_empty());
    }
    let out = director.advance(&[at(a, 4.0)]);
    assert!(
        matches!(&out[..], [SoundCommand::Play { origin: SoundOrigin::At([x, ..]), .. }] if *x == 8.0)
    );
    // The second one ends at tick 7 while the first is audible until tick 11.
    assert!(director.advance(&[at(a, 0.0)]).is_empty());
    for _ in 8..=10 {
        assert!(director.advance(&[at(a, 0.0)]).is_empty());
    }
    // Then nothing needs the event, and the rest of the second one is cut.
    assert_eq!(names(&director.advance(&[at(a, 0.0)])), ["-harbor:bell"]);
}

#[test]
fn one_music_emitter_plays_and_requested_music_replaces_it() {
    let mut low = region(TRACK, "music", 0.0, 20.0);
    low["priority"] = json!(1);
    let mut high = region(BELL, "music", 10.0, 20.0);
    high["priority"] = json!(2);
    let mut director = director(vec![low, high], 1);
    let a = player(1);
    assert_eq!(names(&director.advance(&[at(a, 5.0)])), ["+harbor:track"]);
    assert_eq!(
        names(&director.advance(&[at(a, 15.0)])),
        ["+harbor:bell", "-harbor:track"]
    );
    assert_eq!(
        names(&director.advance(&[at(a, 5.0)])),
        ["+harbor:track", "-harbor:bell"]
    );
    let mut request = SoundRequest::new(id(BELL), SoundChannel::Music);
    request.repeat = true;
    let (playback, out) = director.play(&[a], &request).unwrap();
    assert_eq!(names(&out), ["+harbor:bell"]);
    assert_eq!(names(&director.advance(&[at(a, 5.0)])), ["-harbor:track"]);
    assert_eq!(names(&director.stop(playback)), ["-harbor:bell"]);
    assert_eq!(names(&director.advance(&[at(a, 5.0)])), ["+harbor:track"]);
}

#[test]
fn a_private_playback_reaches_its_audience_only_and_stops_independently() {
    let mut director = director(vec![region(BELL, "ambient", 0.0, 20.0)], 1);
    let (a, b) = (player(1), player(2));
    let here = [at(a, 5.0), at(b, 5.0)];
    assert_eq!(director.advance(&here).len(), 2);
    let mut request = SoundRequest::new(id(TRACK), SoundChannel::Voice);
    request.repeat = true;
    let (playback, out) = director.play(&[a, a], &request).unwrap();
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].viewer(), a);
    // The private loop and the region of ten ticks run side by side. B never
    // hears the private sound.
    let mut heard = Vec::new();
    for _ in 0..20 {
        heard.extend(director.advance(&here));
    }
    let private: Vec<_> = heard
        .iter()
        .filter(|c| names(std::slice::from_ref(*c)) == ["+harbor:track"])
        .map(SoundCommand::viewer)
        .collect();
    assert_eq!(private, [a]);
    assert_eq!(names(&heard).len(), 5);
    let out = director.stop(playback);
    assert_eq!(names(&out), ["-harbor:track"]);
    assert_eq!(out[0].viewer(), a);
    assert!(director.stop(playback).is_empty());

    request.volume = 0.0;
    assert_eq!(
        director.play(&[a], &request).unwrap_err(),
        SoundError::Request
    );
    let unknown = SoundRequest::new(id(99), SoundChannel::Ui);
    assert_eq!(
        director.play(&[a], &unknown).unwrap_err(),
        SoundError::Unknown
    );
}

#[test]
fn chance_depends_on_the_seed_and_not_on_other_viewers() {
    let mut drip = region(BELL, "ambient", 0.0, 20.0);
    drip["chance"] = json!(0.5);
    drip["interval_ticks"] = json!(10);
    let run = |seed: u64, viewers: &[u32]| {
        let mut director = director(vec![drip.clone()], seed);
        let mut starts = Vec::new();
        for tick in 1..=1000_u32 {
            let listeners: Vec<_> = viewers.iter().map(|n| at(player(*n), 5.0)).collect();
            for command in director.advance(&listeners) {
                assert!(matches!(command, SoundCommand::Play { .. }));
                if command.viewer() == player(1) {
                    assert_eq!(tick % 10, 1);
                    starts.push((tick, command));
                }
            }
        }
        starts
    };
    let alone = run(7, &[1]);
    assert_eq!(alone, run(7, &[1]));
    assert_eq!(alone, run(7, &[2, 1, 3]));
    assert_ne!(alone, run(8, &[1]));
    // 100 attempts at one half. The bound is six standard deviations.
    assert!((20..=80).contains(&alone.len()), "{}", alone.len());
}

#[test]
fn a_viewer_who_was_absent_starts_afresh_without_a_stop() {
    let mut director = director(vec![region(TRACK, "ambient", 0.0, 20.0)], 1);
    let a = player(1);
    assert_eq!(director.advance(&[at(a, 5.0)]).len(), 1);
    assert!(director.advance(&[]).is_empty());
    assert_eq!(director.active(a), 0);
    assert_eq!(names(&director.advance(&[at(a, 5.0)])), ["+harbor:track"]);
}

#[test]
fn a_new_schedule_stops_shared_events_once_and_never_reuses_playback_ids() {
    let mut sounds = director(vec![region(TRACK, "ambient", 0.0, 20.0)], 1);
    let viewer = player(1);
    let mut request = SoundRequest::new(id(TRACK), SoundChannel::Ambient);
    request.repeat = true;
    let (old, _) = sounds.play(&[viewer], &request).unwrap();
    assert!(sounds.advance(&[at(viewer, 5.)]).is_empty());
    assert_eq!(sounds.active(viewer), 2);

    let next = director(vec![region(BELL, "ambient", 0.0, 20.0)], 2);
    let stops = sounds.replace(next.snapshot(), 2);
    assert_eq!(names(&stops), ["-harbor:track"]);
    assert_eq!(sounds.active(viewer), 0);
    assert!(sounds.advance(&[]).is_empty());
    assert_eq!(names(&sounds.advance(&[at(viewer, 5.)])), ["+harbor:bell"]);
    let (new, _) = sounds.play(&[viewer], &request).unwrap();
    assert_ne!(old, new);
    assert!(sounds.stop(old).is_empty());
    assert_eq!(names(&sounds.stop(new)), ["-harbor:track"]);
    assert_eq!(sounds.work().stopped, 2);
}

#[test]
fn a_hold_stops_everything_and_keeps_only_repeating_playbacks() {
    let mut director = director(vec![region(BELL, "ambient", 0.0, 20.0)], 1);
    let a = player(1);
    let mut request = SoundRequest::new(id(TRACK), SoundChannel::Music);
    request.repeat = true;
    let (music, _) = director.play(&[a], &request).unwrap();
    director
        .play(&[a], &SoundRequest::new(id(TRACK), SoundChannel::Voice))
        .unwrap();
    assert_eq!(names(&director.advance(&[at(a, 5.0)])), ["+harbor:bell"]);
    // Tick 1. Both channels of the track and the bell stop. A sound played
    // during the hold waits for its end at tick 4.
    let mut stopped = names(&director.hold(a, 3, true));
    stopped.sort();
    assert_eq!(stopped, ["-harbor:bell", "-harbor:track", "-harbor:track"]);
    let late = SoundRequest::new(id(BELL), SoundChannel::Ui);
    assert!(director.play(&[a], &late).unwrap().1.is_empty());
    // Missing from a tick of the hold does not end it.
    assert!(director.advance(&[]).is_empty());
    assert!(director.advance(&[at(a, 5.0)]).is_empty());
    let mut again = names(&director.advance(&[at(a, 5.0)]));
    again.sort();
    assert_eq!(again, ["+harbor:bell", "+harbor:bell", "+harbor:track"]);
    assert_eq!(names(&director.stop(music)), ["-harbor:track"]);
    // Without `keep` the viewer only hears emitters afterwards.
    director.play(&[a], &request).unwrap();
    assert_eq!(director.hold(a, 1, false).len(), 3);
    assert_eq!(names(&director.advance(&[at(a, 5.0)])), ["+harbor:bell"]);
    assert_eq!(director.active(a), 1);
}

#[test]
fn biomes_dimensions_and_everywhere_select_their_viewers() {
    let mut nether = json!({"sound":id(TRACK),"area":{"kind":"everywhere"}});
    nether["world"] = json!("minecraft:the_nether");
    let mut director = director(
        vec![
            json!({"sound":id(BELL),"area":{"kind":"biome","biome":"minecraft:plains"}}),
            nether,
        ],
        1,
    );
    let a = player(1);
    assert_eq!(names(&director.advance(&[at(a, 5.0)])), ["+harbor:bell"]);
    let desert = SoundListener {
        biome: Some("minecraft:desert"),
        ..at(a, 5.0)
    };
    assert_eq!(names(&director.advance(&[desert])), ["-harbor:bell"]);
    let below = SoundListener {
        world: "the_nether",
        biome: None,
        ..desert
    };
    assert_eq!(names(&director.advance(&[below])), ["+harbor:track"]);
}

#[test]
fn a_placed_sound_plays_in_its_own_map_or_template_only() {
    let template = |n: u32| SoundPlacement::Template {
        template: format!("tpl_{n:026}").parse().unwrap(),
    };
    let everywhere = |sound: usize, place: &SoundPlacement| json!({"sound":id(sound),"place":place,"area":{"kind":"everywhere"}});
    let (harbor, quarry) = (map("harbor"), map("quarry"));
    let (lobby, survival) = (template(1), template(2));
    let release = vec![everywhere(TRACK, &harbor), everywhere(BELL, &lobby)];
    let mut director = director(release, 1);
    // The same dimension and coordinates in two matches of different maps, two
    // lobbies of one template, a survival server and a server that does not know
    // its template.
    let places = [
        Some(&harbor),
        Some(&quarry),
        Some(&lobby),
        Some(&lobby),
        Some(&survival),
        None,
    ];
    let listeners: Vec<_> = (1..)
        .zip(places)
        .map(|(n, place)| SoundListener {
            place,
            ..at(player(n), 5.0)
        })
        .collect();
    let out = director.advance(&listeners);
    assert_eq!(
        names(&out),
        ["+harbor:track", "+harbor:bell", "+harbor:bell"]
    );
    let viewers: Vec<_> = out.iter().map(SoundCommand::viewer).collect();
    assert_eq!(viewers, [player(1), player(3), player(4)]);
}

#[test]
fn a_placed_sound_names_exactly_one_place() {
    let mut emitter = region(TRACK, "ambient", 0.0, 20.0);
    emitter["place"] = json!({"kind":"map","map":"Not a map"});
    for wrong in [
        "Not a map",
        "",
        "map_81J00000000000000000000000",
        "map_01J0000000000000000000000U",
        "map_01J000",
    ] {
        emitter["place"]["map"] = json!(wrong);
        let findings = content(vec![emitter.clone()]).validate();
        assert_eq!(findings.len(), 1, "{wrong}: {findings:?}");
        assert_eq!(findings[0].path, "/entries/2/definition/data/place/map");
    }
    for right in ["harbor", "map_01J0000000000000000000000Z"] {
        emitter["place"]["map"] = json!(right);
        assert!(content(vec![emitter.clone()]).validate().is_empty());
    }
    let template = "tpl_00000000000000000000000001";
    emitter["place"] = json!({"kind":"template","template":template});
    assert!(content(vec![emitter.clone()]).validate().is_empty());
    for place in [
        json!(null),
        json!({"kind":"network"}),
        json!({"kind":"group","group":"grp_00000000000000000000000001"}),
        json!({"kind":"map","map":"harbor","template":template}),
    ] {
        emitter["place"] = place;
        assert!(serde_json::from_value::<SoundEmitter>(emitter.clone()).is_err());
    }
    emitter.as_object_mut().unwrap().remove("place");
    assert!(serde_json::from_value::<SoundEmitter>(emitter).is_err());
}

#[test]
fn work_per_tick_does_not_grow_with_distant_emitters() {
    let run = |distant: u32| {
        let mut emitters = vec![
            region(TRACK, "ambient", 0.0, 64.0),
            json!({"sound":id(BELL),"interval_ticks":15,
                "area":{"kind":"point","position":[40,10,8],"radius":12}}),
        ];
        emitters.extend((0..distant).map(|n| {
            json!({"sound":id(BELL),"area":{"kind":"point",
                "position":[1000 + 40 * n, 10, 8],"radius":16}})
        }));
        let mut director = director(emitters, 3);
        let mut packets = Vec::new();
        for tick in 0..200_u32 {
            packets.extend(director.advance(&[at(player(1), f64::from(tick % 80))]));
        }
        (director.work(), packets)
    };
    let (alone, packets) = run(0);
    assert!(alone.candidates > 0 && alone.due > 0 && alone.stopped > 0);
    // At most both nearby emitters are checked in one tick.
    assert!(alone.candidates <= 2 * 200);
    for distant in [100, 2000] {
        let (work, same) = run(distant);
        assert_eq!(work, alone, "{distant} distant emitters");
        assert_eq!(same, packets);
    }
}

#[test]
fn lengths_follow_pitch_nested_events_and_reject_unmeasured_recordings() {
    let mut set = content(vec![
        json!({"sound":id(BELL),"pitch":0.5,"area":{"kind":"everywhere"}}),
    ]);
    set.entries.push(
        serde_json::from_value(entry(
            3,
            "alarm",
            "sound",
            json!({"variants":[
                {"source":{"kind":"event","sound":id(TRACK)},"pitch":2.0,"volume":3.0},
                {"source":file("harbor:sounds/bell.ogg","b")}
            ]}),
        ))
        .unwrap(),
    );
    let registry = SoundRegistry::compile(&set, &recordings()).unwrap();
    let alarm = registry.sound(id(3)).unwrap();
    assert_eq!(alarm.key.as_str(), "harbor:alarm");
    assert_eq!((alarm.duration_ms, alarm.range), (500.0, 48.0));
    assert!(alarm.stereo && !registry.sound(id(BELL)).unwrap().stereo);
    assert_eq!((alarm.ticks(1.0), alarm.ticks(2.0)), (10, 5));
    let emitter = registry.emitters().next().unwrap();
    assert_eq!((emitter.duration, emitter.interval), (20, 20));
    assert_eq!(
        SoundRegistry::compile(&set, &BTreeMap::new()).unwrap_err(),
        SoundError::Recording
    );
}

#[test]
fn emitters_are_checked_at_the_authored_field() {
    let valid = region(TRACK, "ambient", 0.0, 20.0);
    for (field, value, path) in [
        ("chance", json!(0), "/chance"),
        ("chance", json!(1.5), "/chance"),
        ("volume", json!(0), "/volume"),
        ("pitch", json!(3), "/pitch"),
        ("interval_ticks", json!(9), "/interval_ticks"),
        (
            "area",
            json!({"kind":"point","position":[0,0,0],"radius":0.5}),
            "/area/radius",
        ),
        (
            "area",
            json!({"kind":"region","min":[0,0,0],"max":[16,0,16]}),
            "/area/max/1",
        ),
        (
            "area",
            json!({"kind":"region","min":[0,0,0],"max":[2000,1,16]}),
            "/area/max/0",
        ),
    ] {
        let mut emitter = valid.clone();
        emitter[field] = value;
        let findings = content(vec![emitter]).validate();
        assert_eq!(findings.len(), 1, "{field}: {findings:?}");
        assert_eq!(
            findings[0].path,
            format!("/entries/2/definition/data{path}")
        );
        assert_eq!(findings[0].code, DiagnosticCode::InvalidRange);
    }
    let mut wrong = valid;
    wrong["sound"] = json!(id(10));
    let findings = content(vec![wrong]).validate();
    assert!(
        findings
            .iter()
            .any(|d| d.code == DiagnosticCode::WrongReferenceKind)
    );
}

fn everywhere(sound: usize) -> Value {
    json!({"sound":id(sound),"area":{"kind":"everywhere"}})
}

#[test]
fn adjacent_sound_regions_do_not_share_a_boundary_chunk() {
    for edge in [-16.0, 0.0, 16.0] {
        let right = region(BELL, "ambient", edge, edge + 16.0);
        let mut emitters = vec![right; MAX_SOUNDS_PER_CHUNK];
        emitters.push(region(BELL, "ambient", edge - 16.0, edge));
        SoundRegistry::compile(&content(emitters.clone()), &recordings()).unwrap();

        // A fraction of a block across the boundary really does overlap.
        emitters[MAX_SOUNDS_PER_CHUNK]["area"]["max"][0] = json!(edge + 0.5);
        assert!(matches!(
            SoundRegistry::compile(&content(emitters), &recordings()),
            Err(SoundError::Crowded { .. })
        ));
    }
}

#[test]
fn a_crowded_chunk_is_refused_with_its_place_and_count() {
    let compile = |emitters| SoundRegistry::compile(&content(emitters), &recordings());
    // Ten in the whole map, ten in a biome and twelve in chunks 4 to 5.
    let mut emitters: Vec<_> = (0..10).map(|_| everywhere(TRACK)).collect();
    emitters.extend(
        (0..10)
            .map(|_| json!({"sound":id(BELL),"area":{"kind":"biome","biome":"minecraft:plains"}})),
    );
    emitters.extend((0..12).map(|_| region(BELL, "ambient", 64.0, 90.0)));
    compile(emitters.clone()).unwrap();
    let mut nether = region(BELL, "ambient", 80.0, 90.0);
    nether["world"] = json!("minecraft:the_nether");
    emitters.push(nether);
    let error = compile(emitters.clone()).unwrap_err();
    assert_eq!(
        error,
        SoundError::Crowded {
            place: map("harbor"),
            chunk: "chunk 5, 0".into(),
            count: 33,
            limit: MAX_SOUNDS_PER_CHUNK,
        }
    );
    assert_eq!(
        error.to_string(),
        "33 placed sounds reach chunk 5, 0 of map harbor. The limit is 32"
    );
    // Another place or a distant chunk does not count.
    emitters.pop();
    emitters.push(region(BELL, "ambient", 640.0, 650.0));
    let mut quarry = everywhere(TRACK);
    quarry["place"] = json!(map("quarry"));
    emitters.push(quarry);
    compile(emitters).unwrap();
    let error = compile((0..33).map(|_| everywhere(TRACK)).collect()).unwrap_err();
    assert!(error.to_string().contains("every chunk of map harbor"));
}

#[test]
fn the_total_area_of_a_release_is_bounded() {
    // 65 by 65 chunks each, far enough apart not to overlap.
    let large = |n: u32| {
        let x = 2048 * n + 1;
        json!({"sound":id(TRACK),"area":{"kind":"region","min":[x,0,1],"max":[x + 1024,1,1025]}})
    };
    let compile = |n| SoundRegistry::compile(&content((0..n).map(large).collect()), &recordings());
    compile(31).unwrap();
    assert_eq!(
        compile(32).unwrap_err(),
        SoundError::Chunks {
            count: 32 * 65 * 65,
            limit: MAX_SOUND_CHUNKS,
        }
    );
}

#[test]
fn starts_per_tick_are_bounded_and_the_rest_follow() {
    let point = json!({"sound":id(BELL),"repeat":false,
        "area":{"kind":"point","position":[0,10,8],"radius":6}});
    let mut placed = director(vec![point; 20], 1);
    let a = player(1);
    assert_eq!(placed.advance(&[at(a, 0.0)]).len(), MAX_SOUND_STARTS);
    assert_eq!(placed.advance(&[at(a, 0.0)]).len(), 20 - MAX_SOUND_STARTS);
    assert!(placed.advance(&[at(a, 0.0)]).is_empty());
    assert_eq!(placed.work().due, 20);
    // Sounds that follow the viewer share one instance and one packet.
    let mut shared = director((0..32).map(|_| everywhere(TRACK)).collect(), 1);
    assert_eq!(shared.advance(&[at(a, 0.0)]).len(), 1);
    assert_eq!((shared.active(a), shared.work().due), (32, 32));
}

#[test]
fn a_recording_longer_than_its_interval_overlaps_itself() {
    let mut emitter = region(TRACK, "ambient", 0.0, 20.0);
    emitter["interval_ticks"] = json!(10);
    let mut director = director(vec![emitter], 1);
    let a = player(1);
    let mut starts = 0;
    for _ in 0..20 {
        starts += director.advance(&[at(a, 5.0)]).len();
    }
    assert_eq!(starts, 2);
}

#[test]
fn crossing_the_edge_of_an_emitter_does_not_stack_copies() {
    let fountain = |x: f64, radius: u32| {
        json!({"sound":id(TRACK),
            "area":{"kind":"point","position":[x,10,8],"radius":radius}})
    };
    let mut director = director(vec![fountain(0.0, 30), fountain(40.0, 20)], 1);
    let a = player(1);
    // At 15 only the first is in reach, at 25 both are.
    let spot = |tick: u32| if tick % 2 == 1 { 15.0 } else { 25.0 };
    for tick in 1..=2 {
        assert_eq!(
            names(&director.advance(&[at(a, spot(tick))])),
            ["+harbor:track"]
        );
    }
    for tick in 3..=20 {
        assert!(director.advance(&[at(a, spot(tick))]).is_empty(), "{tick}");
    }
    // The first recording ends and starts once more. Until then nothing else
    // needs the event, so the rest of the second one is cut first.
    assert_eq!(
        names(&director.advance(&[at(a, spot(21))])),
        ["-harbor:track", "+harbor:track"]
    );
    assert_eq!(
        names(&director.advance(&[at(a, spot(22))])),
        ["+harbor:track"]
    );
    // One stop silences both.
    assert_eq!(names(&director.advance(&[at(a, 500.0)])), ["-harbor:track"]);
}

#[test]
fn another_region_joins_an_instance_that_rings_on() {
    let pier = json!({"sound":id(TRACK),
        "area":{"kind":"point","position":[50,10,8],"radius":60}});
    let regions = [(0.0, 20.0), (40.0, 60.0)].map(|(from, to)| region(TRACK, "ambient", from, to));
    let mut director = director([vec![pier], regions.to_vec()].concat(), 1);
    let a = player(1);
    let started = director.advance(&[at(a, 10.0)]);
    assert_eq!(names(&started), ["+harbor:track", "+harbor:track"]);
    // Between the regions the point keeps the first region's copy ringing. The
    // second region takes it over instead of adding a third.
    assert!(director.advance(&[at(a, 30.0)]).is_empty());
    for tick in 3..=20 {
        assert!(director.advance(&[at(a, 50.0)]).is_empty(), "{tick}");
    }
    // Both copies end after 20 ticks. The point and the second region go on.
    let again = director.advance(&[at(a, 50.0)]);
    assert_eq!(names(&again), ["+harbor:track", "+harbor:track"]);
    let follows = |commands: &[SoundCommand]| {
        commands
            .iter()
            .filter(|c| {
                matches!(
                    c,
                    SoundCommand::Play {
                        origin: SoundOrigin::Follow,
                        ..
                    }
                )
            })
            .count()
    };
    assert_eq!((follows(&started), follows(&again)), (1, 1));
    assert_eq!(names(&director.advance(&[at(a, 500.0)])), ["-harbor:track"]);
}
