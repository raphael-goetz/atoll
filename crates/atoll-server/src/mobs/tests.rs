use atoll_pumpkin::{Distro, Engine};
use atoll_types::{ContentId, instances::console_command};

use super::*;
use crate::actors::tests::{Released, provision};

fn deliver(engine: &RunningEngine, content: &Content, command: &Command) -> Result<bool> {
    let line = format!("{PREFIX}{}", serde_json::to_string(command)?);
    handle(engine, Some(content), console_command(&line)?)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_released_mob_is_spawned_and_cleared_through_the_relay() -> Result<()> {
    let Released { content, rig, mob } = provision().await?;
    let root = tempfile::tempdir()?;
    let mut config = Distro::Lobby.settings();
    config.data_dir = root.path().join("engine");
    config.port = 0;
    config.online_mode = false;
    let engine = Engine::start(config).await?;
    let place = [1.5, 64., -2.5];
    let spawn = |release, kind, registry| Command::Spawn(release, kind, registry, place, 90);
    let good = spawn(content.release, mob, content.digest);
    assert!(deliver(&engine, &content, &good).is_err(), "not installed");
    assert!(reload(engine.mobs(), Some(&content)).is_err());
    install(&engine, Some(&content))?;
    let mobs = engine.mobs().context("no mobs")?;

    assert!(!handle(&engine, Some(&content), "list")?);
    assert!(handle(&engine, Some(&content), PREFIX.trim_end()).is_err());
    assert!(handle(&engine, Some(&content), &format!("{PREFIX}{{")).is_err());
    for wrong in [
        spawn(ReleaseId::generate(), mob, content.digest),
        spawn(content.release, mob, BlobId::digest(b"wrong")),
        spawn(content.release, rig, content.digest),
        spawn(content.release, ContentId::generate(), content.digest),
    ] {
        assert!(deliver(&engine, &content, &wrong).is_err(), "{wrong:?}");
    }
    assert!(mobs.list().is_empty());

    assert!(deliver(&engine, &content, &good)?);
    let [golem] = &mobs.list()[..] else {
        anyhow::bail!("expected one mob");
    };
    assert_eq!((golem.kind, golem.position), (mob, place));
    assert_eq!((golem.yaw, golem.health), (90., 20.));
    assert_eq!(engine.actors().hitbox_entities(golem.actor)?.len(), 1);

    deliver(&engine, &content, &Command::Clear(Some(rig)))?;
    assert_eq!(mobs.list().len(), 1);

    // Neither a removed kind nor a changed body may slip through a live update.
    let mut next = Content {
        release: ReleaseId::generate(),
        digest: BlobId::digest(b"next"),
        mobs: content.mobs.clone(),
    };
    assert!(reload(engine.mobs(), None).is_err());
    next.mobs
        .mobs
        .get_mut(&mob)
        .context("no kind")?
        .1
        .stats
        .max_health = 10.;
    assert!(reload(engine.mobs(), Some(&next)).is_err());
    assert_eq!(mobs.list(), std::slice::from_ref(golem));
    next.mobs
        .mobs
        .get_mut(&mob)
        .context("no kind")?
        .1
        .stats
        .max_health = 20.;
    let switch = reload(engine.mobs(), Some(&next))?;
    let actors = engine.actors();
    let (previous, release) = (content.release, next.release);
    engine
        .commands()
        .try_enqueue(move |_| {
            switch();
            actors.repin(previous, release);
        })?
        .wait()
        .await?;
    assert_eq!(mobs.list(), std::slice::from_ref(golem));
    assert!(deliver(&engine, &next, &good).is_err());
    deliver(&engine, &next, &spawn(next.release, mob, next.digest))?;
    assert_eq!(mobs.list().len(), 2);
    deliver(&engine, &next, &Command::Clear(None))?;
    assert!(mobs.list().is_empty());
    engine.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn saved_mobs_can_be_cleared_when_the_release_has_none() -> Result<()> {
    let Released { content, mob, .. } = provision().await?;
    let root = tempfile::tempdir()?;
    let start = async || {
        let mut config = Distro::Build.settings();
        config.data_dir = root.path().join("engine");
        config.port = 0;
        config.online_mode = false;
        Engine::start(config).await
    };
    let clear = |engine: &RunningEngine| {
        let line = format!("{PREFIX}{}", serde_json::to_string(&Command::Clear(None))?);
        handle(engine, None, console_command(&line)?)
    };

    // A world that never had a mob needs no runtime for them.
    let engine = start().await?;
    install(&engine, None)?;
    assert!(engine.mobs().is_none() && tally(&engine).is_none());
    assert!(clear(&engine).is_err());
    engine.shutdown().await?;

    let engine = start().await?;
    install(&engine, Some(&content))?;
    let place = [1.5, 80., -2.5];
    let spawn = Command::Spawn(content.release, mob, content.digest, place, 90);
    assert!(deliver(&engine, &content, &spawn)?);
    engine.shutdown().await?;

    // They wait for their kind through a run without mobs.
    let saved = BTreeMap::from([(mob, MobTally { live: 0, saved: 1 })]);
    for _ in 0..2 {
        let engine = start().await?;
        install(&engine, None)?;
        assert_eq!(tally(&engine), Some(saved.clone()));
        engine.shutdown().await?;
    }
    let engine = start().await?;
    install(&engine, None)?;
    assert!(clear(&engine)?);
    assert_eq!(tally(&engine), Some(BTreeMap::new()));
    engine.shutdown().await?;

    let engine = start().await?;
    install(&engine, Some(&content))?;
    assert_eq!(tally(&engine), Some(BTreeMap::new()));
    engine.shutdown().await?;
    Ok(())
}
