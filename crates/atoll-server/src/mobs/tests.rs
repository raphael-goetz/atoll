use atoll_pumpkin::{Distro, Engine};
use atoll_types::{ContentId, instances::console_command};

use super::*;
use crate::actors::tests::{Released, provision};

fn deliver(engine: &RunningEngine, content: &Content, command: &Command) -> Result<bool> {
    let line = format!("{PREFIX}{}", serde_json::to_string(command)?);
    handle(engine, Some(content), &console_command(&line)?)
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
    deliver(&engine, &content, &Command::Clear(None))?;
    assert!(mobs.list().is_empty());
    engine.shutdown().await?;
    Ok(())
}
