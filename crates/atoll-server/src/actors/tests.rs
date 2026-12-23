use atoll_kraken::builtin::MESSAGE;
use atoll_pack::{
    compiler::{CompileOptions, Target, compile},
    host::PackHost,
};
use atoll_pumpkin::{Distro, Engine, RunningEngine};
use atoll_store::{BlobId, Storage, Store};
use atoll_types::{NetworkId, instances::console_command};
use serde_json::json;

use super::*;
use crate::content::{self, support};

const MODEL: &str = "demo:guide.bbmodel";

/// A rig and a mob on it, as the managed runtime has them.
pub(crate) struct Released {
    pub(crate) content: Arc<Content>,
    pub(crate) rig: ContentId,
    pub(crate) mob: ContentId,
}

// Compile a real visible bone with a looping transform. The node stages the
// registry next to the release. The view has no artifact at all: neither the
// registry nor the Blockbench file, as on a real installation.
pub(crate) async fn provision() -> Result<Released> {
    let root = tempfile::tempdir()?;
    let data = root.path().join("instance");
    let store = Store::open(root.path().join("publisher"))?;
    let blobs = store.blobs();
    let mut image = Vec::new();
    let mut writer = png::Encoder::new(&mut image, 2, 2).write_header()?;
    writer.write_image_data(&[0, 1, 2, 3])?;
    writer.finish()?;
    let texture = blobs.put(&image)?;
    let model = blobs.put(&serde_json::to_vec(&json!({
        "meta":{"format_version":"5.0"}, "resolution":{"width":16,"height":16},
        "textures":[{"id":"skin","name":"skin.png","relative_path":"textures/skin.png"}],
        "outliner":[{"uuid":"arm","name":"arm","origin":[0,0,0],"children":["cube"]}],
        "elements":[{"uuid":"cube","from":[0,0,0],"to":[2,2,2],
            "faces":{"north":{"texture":0,"uv":[0,0,16,16]}}}],
        "animations":[{"name":"wave","length":1,"loop":"loop","animators":{"arm":{
            "type":"bone", "keyframes":[
                {"time":0,"channel":"rotation","data_points":[{"x":0,"y":0,"z":0}]},
                {"time":1,"channel":"rotation","data_points":[{"x":0,"y":0,"z":30}]}
            ]
        }}}]
    }))?)?;
    let (id, mob) = (ContentId::generate(), ContentId::generate());
    let set = serde_json::from_value(json!({
        "assets":{(MODEL):model,"demo:textures/skin.png":texture},
        "entries":[{"id":id,"schema_version":1,"key":"demo:guide",
            "definition":{"kind":"rig","data":{"model":{"path":MODEL,"hash":model}}}},
            {"id":mob,"schema_version":1,"key":"demo:golem","definition":{"kind":"mob","data":{
                "model":id, "animations":{"idle":"wave"},
                "stats":{"max_health":20.0,"movement_speed":0.2,"attack_damage":2.0},
                "hitboxes":[{"min":[-0.5,0.0,-0.5],"max":[0.5,1.0,0.5],"bone":"arm"}]}}}]
    }))?;
    let target = Target::Java26_4_1;
    let pack = compile(&set, blobs, CompileOptions::new(target))?;
    let pin = support::provision(store.clone(), NetworkId::generate(), &data, &[]).await?;
    let host = PackHost::new(store);
    host.stage("local", pin.release, &pack)?;
    let hosted = host.publish("local", pin.release, target)?;
    let settings = serde_json::from_value(json!({
        "consumer":"hub", "environment":"dev", "projection":pin.projection,
        "required_entry":pin.entry, "schema":MESSAGE
    }))?;
    let active = content::load(
        Some(settings),
        &data,
        &Default::default(),
        Some(pin.release),
    )
    .await?
    .context("no verified release")?;
    assert_eq!(active.release, hosted.release);
    let pinned = (active.view, active.release);
    let content = crate::mobs::load(Some(&pinned), Some(&pack.registry))?.context("no content")?;
    assert_eq!(content.digest, hosted.registry);
    Ok(Released {
        content,
        rig: id,
        mob,
    })
}

async fn deliver(commands: &mut Commands, actors: &Actors, command: Command) -> Result<()> {
    let line = format!("{PREFIX}{}", serde_json::to_string(&command)?);
    ensure!(
        commands.handle(actors, console_command(&line)?).await?,
        "actor command escaped"
    );
    Ok(())
}

// A pair of pre-tick barriers guarantees a tick-end pass, even when the
// command was delivered immediately after the previous pass.
async fn tick(engine: &RunningEngine) -> Result<()> {
    for _ in 0..2 {
        engine.commands().try_enqueue(|_| ())?.wait().await?;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn managed_actor_commands_run_on_the_pinned_release() -> Result<()> {
    let Released { content, rig, .. } = provision().await?;
    let (release, registry) = (content.release, content.digest);
    let position = [1., 64., 1.];
    let spec = resolve(&content, release, registry, rig, position)?;
    assert_eq!(spec.release, Some(release));
    assert_eq!(spec.clips[0].name, "wave");
    let mut commands = Commands::new(Some(content));
    let root = tempfile::tempdir()?;
    let mut config = Distro::Lobby.settings();
    config.data_dir = root.path().join("engine");
    config.port = 0;
    config.online_mode = false;
    let engine = Engine::start(config).await?;
    let actors = engine.actors();
    let actor = 42;
    let spawn = |release, registry| Command::Spawn(actor, release, rig, registry, position);
    let play = |name: &str| Command::Play {
        actor,
        clip: name.into(),
    };
    assert!(!commands.handle(&actors, "list").await?);
    assert!(commands.handle(&actors, PREFIX.trim_end()).await.is_err());
    assert!(
        commands
            .handle(&actors, &format!("{PREFIX}{{"))
            .await
            .is_err()
    );
    assert!(
        deliver(
            &mut commands,
            &actors,
            spawn(ReleaseId::generate(), registry)
        )
        .await
        .is_err()
    );
    assert!(
        deliver(
            &mut commands,
            &actors,
            spawn(release, BlobId::digest(b"wrong"))
        )
        .await
        .is_err()
    );
    assert!(actors.list().is_empty());
    deliver(&mut commands, &actors, spawn(release, registry)).await?;
    assert!(
        deliver(&mut commands, &actors, spawn(release, registry))
            .await
            .is_err()
    );
    let id = commands.lookup(actor)?;
    assert_eq!(actors.list(), [id]);
    assert_eq!(actors.display_entities(id)?.len(), 1);
    assert!(
        deliver(&mut commands, &actors, play("missing"))
            .await
            .is_err()
    );
    deliver(&mut commands, &actors, play("wave")).await?;
    tick(&engine).await?;
    assert_eq!(actors.state(id)?.as_deref(), Some("wave"));
    deliver(&mut commands, &actors, Command::Stop { actor }).await?;
    tick(&engine).await?;
    assert_eq!(actors.state(id)?, None);
    deliver(&mut commands, &actors, Command::Remove { actor }).await?;
    assert!(actors.list().is_empty());
    assert!(deliver(&mut commands, &actors, play("wave")).await.is_err());
    engine.shutdown().await?;
    Ok(())
}
