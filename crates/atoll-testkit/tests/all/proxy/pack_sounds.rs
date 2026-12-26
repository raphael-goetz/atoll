//! Sounds of a release behind the proxy's private pack report.

use atoll_content::{SoundChannel, SoundRequest};
use atoll_wire::sounds::SoundPacket;
use serde_json::json;

use super::*;
use crate::sounds::{TEMPLATE, TRACK, id, install_for};

fn listener(name: &str, pack_responses: Vec<Vec<Status>>) -> BotOptions {
    BotOptions {
        observe_sounds: true,
        ..script(name, pack_responses)
    }
}

/// Starts of the release's sounds that arrive before this chat message.
async fn starts_before(bot: &mut Bot, message: &str) -> Result<usize> {
    let mut starts = 0;
    bot.wait_for(
        |event| {
            if let BotEvent::Heard(SoundPacket::Play { name, .. }) = event
                && name.starts_with("harbor:")
            {
                starts += 1;
            }
            matches!(event, BotEvent::Chat { text, .. } if text.contains(message))
        },
        WAIT,
    )
    .await?;
    Ok(starts)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_a_viewer_with_the_release_applied_gets_its_sounds() -> Result {
    forwarded(async |server, key| {
        let root = tempfile::tempdir()?;
        let store = Store::open(root.path())?;
        let release = publish_base(&store, true)?;
        let other = publish(&store, true, "other", None)?;
        let sounds = install_for(
            server,
            vec![json!({"sound":id(TRACK),"area":{"kind":"everywhere"}})],
            Some(release),
            TEMPLATE,
        )?;

        // One edge per case: no packs at all, another release, this release.
        let plain = start(
            server.local_addr(),
            key.clone(),
            offline(),
            Arc::new(Sessions::default()),
        )
        .await?;
        let (wrong, _wrong_directory, _) = serve(
            key.clone(),
            &store,
            vec![backend("lobby", server, other)],
            Default::default(),
            WAIT,
        )
        .await?;
        let (right, _right_directory, _) = serve(
            key,
            &store,
            vec![backend("lobby", server, release)],
            Default::default(),
            WAIT,
        )
        .await?;
        let mut without = Bot::connect(plain.addr, listener("Without", vec![])).await?;
        let loaded = vec![vec![Status::Loaded]];
        let mut outdated = Bot::connect(wrong.addr, listener("Outdated", loaded.clone())).await?;
        let mut current = Bot::connect(right.addr, listener("Current", loaded)).await?;
        gate(server, &outdated, |g| g.base_usable(other)).await?;
        gate(server, &current, |g| g.base_usable(release)).await?;
        timeout(WAIT, async {
            while server.online_players().len() != 3 {
                sleep(Duration::from_millis(5)).await;
            }
        })
        .await?;
        assert!(server.pack_gate(PlayerId(without.uuid())).is_none());

        // One start by the emitter and one by an explicit playback for all.
        sounds.advance(1)?;
        let audience = [&without, &outdated, &current].map(|bot| PlayerId(bot.uuid()));
        sounds.play(&audience, &SoundRequest::new(id(TRACK), SoundChannel::Ui))?;
        current.chat("after the sounds").await?;
        for (bot, expected) in [(&mut without, 0), (&mut outdated, 0), (&mut current, 2)] {
            assert_eq!(starts_before(bot, "after the sounds").await?, expected);
        }
        let work = sounds.work();
        assert_eq!((work.viewers, work.started), (1, 2));
        // A live change stops both previous playbacks and starts only the
        // emitter for the viewer who has the new pack.
        let switched = sounds.clone();
        server
            .commands()
            .try_enqueue(move |_| switched.replace(other, switched.registry(), 2))?
            .wait()
            .await?;
        for _ in 0..2 {
            current
                .wait_for(
                    |event| matches!(event, BotEvent::Heard(SoundPacket::Stop { name: Some(name), .. }) if name == "harbor:track"),
                    WAIT,
                )
                .await?;
        }
        sounds.advance(1)?;
        current.chat("after the change").await?;
        for (bot, expected) in [(&mut without, 0), (&mut outdated, 1), (&mut current, 0)] {
            assert_eq!(starts_before(bot, "after the change").await?, expected);
        }
        let work = sounds.work();
        assert_eq!((work.started, work.stopped), (3, 2));
        for bot in [without, outdated, current] {
            bot.disconnect().await?;
        }
        Ok(())
    })
    .await
}
