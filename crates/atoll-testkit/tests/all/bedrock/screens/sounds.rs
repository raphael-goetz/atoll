use super::*;
use crate::sounds::{TEMPLATE, TRACK, id, install_for};
use atoll_content::{SoundChannel, SoundOrigin, SoundRequest};
use atoll_wire::sounds::{SoundPacket, SoundPlace};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sound_at_a_block_and_music_that_follows_and_stops() -> Result<()> {
    scenario(play).await
}

async fn play(server: &RunningEngine, address: SocketAddr) -> Result<()> {
    let (mut java, bed) = join(server, address).await?;
    let sounds =
        install_for(server, vec![], None, TEMPLATE).map_err(|e| anyhow::anyhow!(e.to_string()))?;
    let listeners = [PlayerId(java.uuid()), PlayerId(bed.uuid())];
    let at = java.position().map(|x| x.floor() + 0.5);
    sounds.play(
        &listeners,
        &SoundRequest {
            origin: SoundOrigin::At(at),
            volume: 0.75,
            pitch: 1.25,
            ..SoundRequest::new(id(1), SoundChannel::Blocks)
        },
    )?;
    java.wait_for(
        |e| {
            matches!(e, BotEvent::Heard(SoundPacket::Play {
        name, channel, place: SoundPlace::Position(p), volume:0.75, pitch:1.25, ..
    }) if name == "harbor:bell" && channel == "blocks" && *p == at)
        },
        WAIT,
    )
    .await?;
    bed.wait_until(
        |s| {
            s.sounds.iter().any(|e| {
                e.name == "harbor:bell"
                    && e.position == at.map(|x| x as f32)
                    && e.attached.is_none()
                    && e.volume == 0.75
                    && e.pitch == 1.25
            })
        },
        WAIT,
    )
    .await?;
    let track = sounds.play(
        &listeners,
        &SoundRequest::new(id(TRACK), SoundChannel::Music),
    )?;
    let own = java.entity_id();
    let bed_entity = bed.entity_id() as u64;
    java.wait_for(
        |e| {
            matches!(e, BotEvent::Heard(SoundPacket::Play {
        name, channel, place: SoundPlace::Entity(entity), ..
    }) if name == "harbor:track" && channel == "music" && *entity == own)
        },
        WAIT,
    )
    .await?;
    bed.wait_until(
        |s| {
            s.sounds
                .iter()
                .any(|e| e.name == "harbor:track" && e.attached == Some(bed_entity))
        },
        WAIT,
    )
    .await?;
    sounds.stop(track)?;
    java.wait_for(
        |e| {
            matches!(e, BotEvent::Heard(SoundPacket::Stop {
        name:Some(name),channel:Some(channel)
    }) if name == "harbor:track" && channel == "music")
        },
        WAIT,
    )
    .await?;
    bed.wait_until(
        |s| {
            s.stopped_sounds
                .iter()
                .any(|e| e.as_deref() == Some("harbor:track"))
        },
        WAIT,
    )
    .await?;
    Ok(())
}
