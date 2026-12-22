//! Sounds in a running engine, observed as the packets a stock client plays.
//! The schedule runs on a manual clock. Absence is shown by a later marker
//! that arrives as the very next sound packet.

use std::{collections::BTreeMap, error::Error, sync::Arc, time::Duration};

use atoll_content::{ContentId, ContentSet, Recording, SoundChannel, SoundRegistry, SoundRequest};
use atoll_pumpkin::{
    Distro, Engine, MatchTemplate, RunningEngine, SoundClock, SoundContent, SoundWorld, Sounds,
};
use atoll_testkit::{Bot, BotEvent, BotOptions, run_scenario};
use atoll_types::{PlayerId, ReleaseId};
use atoll_wire::sounds::{SoundPacket, SoundPlace};
use serde_json::{Value, json};
use tokio::time::{sleep, timeout};

use crate::arena::offline_uuid;

type Result<T = ()> = std::result::Result<T, Box<dyn Error>>;
const WAIT: Duration = Duration::from_secs(20);
/// Template of the server, unless a scenario starts several.
pub(crate) const TEMPLATE: &str = "tpl_00000000000000000000000001";
/// Ten ticks, twenty ticks and one tick long.
const BELL: usize = 1;
pub(crate) const TRACK: usize = 2;
const MARKER: usize = 3;

pub(crate) fn id(n: usize) -> ContentId {
    format!("cnt_{n:026}")
        .parse()
        .unwrap_or_else(|_| unreachable!())
}

fn install(server: &RunningEngine, emitters: Vec<Value>) -> Result<Sounds> {
    install_for(server, emitters, None, TEMPLATE)
}

/// With a release, only viewers whose proxy reports its pack hear anything.
pub(crate) fn install_for(
    server: &RunningEngine,
    emitters: Vec<Value>,
    release: Option<ReleaseId>,
    template: &str,
) -> Result<Sounds> {
    let mut assets = BTreeMap::new();
    let mut recordings = BTreeMap::new();
    let mut entries = Vec::new();
    for (n, name, digit, duration_ms) in [
        (BELL, "bell", "a", 500),
        (TRACK, "track", "b", 1000),
        (MARKER, "marker", "c", 50),
    ] {
        let path = format!("harbor:sounds/{name}.ogg");
        let hash = digit.repeat(64);
        recordings.insert(
            hash.parse()?,
            Recording {
                duration_ms,
                channels: 1,
            },
        );
        entries.push(
            json!({"id":id(n),"key":format!("harbor:{name}"),"schema_version":1,
            "definition":{"kind":"sound","data":{"variants":[
                {"source":{"kind":"file","asset":{"path":path,"hash":hash},"stream":n == TRACK}}
            ]}}}),
        );
        assets.insert(path, hash);
    }
    for (i, mut data) in emitters.into_iter().enumerate() {
        if data.get("place").is_none() {
            data["place"] = json!({"kind":"template","template":TEMPLATE});
        }
        entries.push(
            json!({"id":id(10 + i),"key":format!("harbor:emitter/{i}"),"schema_version":1,
            "definition":{"kind":"sound_emitter","data":data}}),
        );
    }
    let content: ContentSet = serde_json::from_value(json!({"assets":assets,"entries":entries}))?;
    Ok(server.install_sounds(SoundContent {
        registry: Arc::new(SoundRegistry::compile(&content, &recordings)?),
        release,
        direct_pack: release.is_none(),
        template: Some(template.parse()?),
        seed: 7,
        clock: SoundClock::Manual,
    })?)
}

async fn join(server: &RunningEngine, name: &str) -> Result<Bot> {
    let bot = Bot::connect(
        server.local_addr(),
        BotOptions {
            observe_sounds: true,
            ..BotOptions::named(name)
        },
    )
    .await?;
    settle(server, name, None).await?;
    Ok(bot)
}

/// Wait until the server has the player, and at this X if given.
async fn settle(server: &RunningEngine, name: &str, x: Option<f64>) -> Result {
    timeout(WAIT, async {
        while !server
            .online_players()
            .iter()
            .any(|p| p.name == name && x.is_none_or(|x| (p.x - x).abs() < 0.01))
        {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await?;
    Ok(())
}

/// The next packet about a sound of the release.
async fn heard(bot: &mut Bot) -> Result<SoundPacket> {
    let ours = |e: &BotEvent| match e {
        BotEvent::Heard(SoundPacket::Play { name, .. }) => name.starts_with("harbor:"),
        BotEvent::Heard(SoundPacket::Stop { name, .. }) => {
            name.as_ref().is_none_or(|name| name.starts_with("harbor:"))
        }
        _ => false,
    };
    match bot.wait_for(ours, WAIT).await? {
        BotEvent::Heard(packet) => Ok(packet),
        _ => unreachable!(),
    }
}

async fn plays(bot: &mut Bot, event: &str, on: &str, at: SoundPlace) -> Result {
    let packet = heard(bot).await?;
    assert!(
        matches!(&packet, SoundPacket::Play { name, channel, place, .. }
            if name == event && channel == on && *place == at),
        "expected {event} on {on} at {at:?}, got {packet:?}"
    );
    Ok(())
}

async fn stops(bot: &mut Bot, event: &str, on: &str) -> Result {
    assert_eq!(
        heard(bot).await?,
        SoundPacket::Stop {
            name: Some(event.into()),
            channel: Some(on.into()),
        }
    );
    Ok(())
}

/// Nothing arrived since the last packet read from this bot.
async fn silent(sounds: &Sounds, bot: &mut Bot) -> Result {
    let request = SoundRequest::new(id(MARKER), SoundChannel::Ui);
    sounds.play(&[PlayerId(bot.uuid())], &request)?;
    let own = SoundPlace::Entity(bot.entity_id());
    plays(bot, "harbor:marker", "ui", own).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn playbacks_reach_only_their_audience_and_stop_independently() -> Result {
    run_scenario(async |server| -> Result {
        let mut near = join(server, "Near").await?;
        let mut far = join(server, "Far").await?;
        server.run_console_command("gamemode spectator @a").await?;
        let start = near.position();
        far.move_to(start[0] + 20.0, start[1], start[2]).await?;
        settle(server, "Far", Some(start[0] + 20.0)).await?;
        let sounds = install(server, Vec::new())?;

        // One shot at a position, 16 blocks audible.
        let place = start.map(|v| v.floor() + 1.0);
        let bell = SoundRequest::new(id(BELL), SoundChannel::Blocks);
        sounds.play_at(SoundWorld::Default, place, bell)?;
        plays(
            &mut near,
            "harbor:bell",
            "blocks",
            SoundPlace::Position(place),
        )
        .await?;
        silent(&sounds, &mut far).await?;

        // A private sound, twice on one channel and once on another.
        let viewer = PlayerId(near.uuid());
        let own = SoundPlace::Entity(near.entity_id());
        let track = SoundRequest::new(id(TRACK), SoundChannel::Voice);
        let first = sounds.play(&[viewer], &track)?;
        let second = sounds.play(&[viewer], &track)?;
        let other = sounds.play(
            &[viewer],
            &SoundRequest {
                channel: SoundChannel::Records,
                ..track
            },
        )?;
        for channel in ["voice", "voice", "records"] {
            plays(&mut near, "harbor:track", channel, own).await?;
        }
        // The client cannot stop one of two instances, so the first waits.
        sounds.stop(first)?;
        silent(&sounds, &mut near).await?;
        sounds.stop(second)?;
        stops(&mut near, "harbor:track", "voice").await?;
        silent(&sounds, &mut near).await?;
        sounds.stop(other)?;
        stops(&mut near, "harbor:track", "records").await?;
        silent(&sounds, &mut far).await?;

        near.disconnect().await?;
        far.disconnect().await?;
        Ok(())
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn overlapping_regions_share_a_track_per_viewer_on_a_manual_clock() -> Result {
    run_scenario(async |server| -> Result {
        let mut a = join(server, "Alpha").await?;
        let mut b = join(server, "Beta").await?;
        server.run_console_command("gamemode spectator @a").await?;
        let [x, y, z] = a.position();
        let region = |sound: usize, channel: &str, from: f64, to: f64| {
            json!({"sound":id(sound),"channel":channel,"area":{"kind":"region",
                "min":[x + from, y - 20.0, z - 20.0],"max":[x + to, y + 20.0, z + 20.0]}})
        };
        b.move_to(x + 3.0, y, z).await?;
        settle(server, "Beta", Some(x + 3.0)).await?;
        let sounds = install(
            server,
            vec![
                region(TRACK, "ambient", -1.0, 4.0),
                region(TRACK, "ambient", 2.0, 8.0),
                region(TRACK, "music", -1.0, 8.0),
            ],
        )?;
        let own = [&a, &b].map(|bot| SoundPlace::Entity(bot.entity_id()));

        // B stands in the overlap and still hears one ambient instance.
        sounds.advance(1)?;
        for (bot, own) in [(&mut a, own[0]), (&mut b, own[1])] {
            plays(bot, "harbor:track", "ambient", own).await?;
            plays(bot, "harbor:track", "music", own).await?;
        }
        // The track lasts twenty ticks, then both channels repeat.
        sounds.advance(19)?;
        silent(&sounds, &mut a).await?;
        silent(&sounds, &mut b).await?;
        sounds.advance(1)?;
        for (bot, own) in [(&mut a, own[0]), (&mut b, own[1])] {
            plays(bot, "harbor:track", "ambient", own).await?;
            plays(bot, "harbor:track", "music", own).await?;
        }
        // A walks through the overlap into the second region: no packet.
        for step in [3.0, 6.0] {
            a.move_to(x + step, y, z).await?;
            settle(server, "Alpha", Some(x + step)).await?;
            sounds.advance(1)?;
            silent(&sounds, &mut a).await?;
        }
        // Leaving everything stops both channels, for A only.
        a.move_to(x + 10.0, y, z).await?;
        settle(server, "Alpha", Some(x + 10.0)).await?;
        sounds.advance(1)?;
        let mut stopped = [heard(&mut a).await?, heard(&mut a).await?].map(|packet| match packet {
            SoundPacket::Stop { channel, .. } => channel,
            SoundPacket::Play { .. } => None,
        });
        stopped.sort();
        assert_eq!(stopped, [Some("ambient".into()), Some("music".into())]);
        silent(&sounds, &mut a).await?;
        silent(&sounds, &mut b).await?;

        a.disconnect().await?;
        b.disconnect().await?;
        Ok(())
    })
    .await
}

/// Two matches of different maps and the server's own world share a dimension
/// name and coordinates. Each place plays its own sound only.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn matches_play_the_sounds_of_their_map_and_the_own_world_its_own() -> Result {
    let dir = tempfile::tempdir()?;
    let mut config = Distro::Arena.settings();
    config.data_dir = dir.path().to_owned();
    config.port = 0;
    config.online_mode = false;
    config.april_fools = false;
    config.view_distance = 2;
    config.simulation_distance = 2;
    let server = Engine::start(config).await?;
    // Two revisions of one published map, and two maps known by name only.
    let published = "map_01J00000000000000000000000";
    for (name, map, map_id) in [
        ("Harbor", "harbor", None),
        ("Quarry", "quarry", None),
        ("First", "revision-1", Some(published)),
        ("Second", "revision-2", Some(published)),
    ] {
        let id = server
            .create_match(MatchTemplate {
                map: map.into(),
                map_id: map_id.map(Into::into),
                revision: 1,
                snapshot: None,
            })
            .await?
            .id;
        server.place_player(offline_uuid(name), id)?;
    }
    let mut harbor = join(&server, "Harbor").await?;
    let mut quarry = join(&server, "Quarry").await?;
    let mut first = join(&server, "First").await?;
    let mut second = join(&server, "Second").await?;
    let mut waiting = join(&server, "Waiting").await?;
    let everywhere = |sound: usize, place: Value| json!({"sound":id(sound),"place":place,"area":{"kind":"everywhere"}});
    let sounds = install(
        &server,
        vec![
            everywhere(TRACK, json!({"kind":"map","map":"harbor"})),
            everywhere(BELL, json!({"kind":"template","template":TEMPLATE})),
            everywhere(TRACK, json!({"kind":"map","map":published})),
        ],
    )?;
    sounds.advance(1)?;
    for bot in [&mut harbor, &mut first, &mut second] {
        let own = SoundPlace::Entity(bot.entity_id());
        plays(bot, "harbor:track", "ambient", own).await?;
    }
    let own = SoundPlace::Entity(waiting.entity_id());
    plays(&mut waiting, "harbor:bell", "ambient", own).await?;
    for bot in [
        &mut harbor,
        &mut quarry,
        &mut first,
        &mut second,
        &mut waiting,
    ] {
        silent(&sounds, bot).await?;
    }
    for bot in [harbor, quarry, first, second, waiting] {
        bot.disconnect().await?;
    }
    server.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_release_plays_in_every_group_of_its_template() -> Result {
    let other = "tpl_00000000000000000000000002";
    // One server each: staging and production run the same template.
    for (name, template, hears) in [
        ("Staging", TEMPLATE, true),
        ("Production", TEMPLATE, true),
        ("Survival", other, false),
    ] {
        run_scenario(async |server| -> Result {
            let mut bot = join(server, name).await?;
            let emitter = json!({"sound":id(TRACK),"area":{"kind":"everywhere"}});
            let sounds = install_for(server, vec![emitter], None, template)?;
            sounds.advance(1)?;
            if hears {
                let own = SoundPlace::Entity(bot.entity_id());
                plays(&mut bot, "harbor:track", "ambient", own).await?;
            }
            silent(&sounds, &mut bot).await?;
            bot.disconnect().await?;
            Ok(())
        })
        .await?;
    }
    Ok(())
}
