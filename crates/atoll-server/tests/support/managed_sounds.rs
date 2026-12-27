//! Placed sounds on managed servers, on the path of a published release: a
//! recording in the asset library, Kraken entries, the Java build, `node.content`
//! and real server processes. The proxy applies the pack, and a bot hears what
//! the server's own schedule plays.

use atoll_kraken::{
    DraftEdit, Kraken,
    builtin::{BindingCatalog, SOUND, SOUND_EMITTER, SOUND_EMITTER_VERSION, VERSION},
};
use atoll_pack::host::PackHost;
use atoll_pumpkin::{Engine, EngineConfig, WorldKind};
use atoll_types::{AccountId, ReleaseId};
use atoll_wire::{packs::Status, sounds::SoundPacket};
use atoll_world::MapId;

use super::*;

const OGG: &[u8] = include_bytes!("../../../atoll-pack/tests/fixtures/short.ogg");

/// Publish one sound per place, each audible everywhere in it, and its pack.
async fn publish(host: &Host, shore: &Value, hill: &Value, map: MapId) -> Result<ReleaseId> {
    let staff = host.reader();
    let upload: Value = staff
        .upload("asset", Some("waves.ogg"), OGG.to_vec())
        .await?;
    let recording = apply(
        &staff,
        "asset.register",
        json!({"upload":upload["upload"], "path":"harbor:waves.ogg", "used_as":"sound"}),
    )
    .await?;
    let cms = Kraken::new(host.store.clone(), host.network);
    cms.register_builtins(&BindingCatalog::default())?;
    let mut edits = Vec::new();
    for (name, place) in [
        ("shore", json!({"kind":"template", "template":shore})),
        ("hill", json!({"kind":"template", "template":hill})),
        ("tower", json!({"kind":"map", "map":map})),
    ] {
        let asset = json!({"path":recording["path"], "hash":recording["hash"]});
        let sound = cms.create(
            format!("harbor:{name}").parse()?,
            SOUND,
            VERSION,
            json!({"variants":[{"source":{"kind":"file", "asset":asset}}]}),
        )?;
        let emitter = cms.create(
            format!("harbor:at_{name}").parse()?,
            SOUND_EMITTER,
            SOUND_EMITTER_VERSION,
            json!({"sound":sound.id, "place":place, "area":{"kind":"everywhere"},
                "interval_ticks":20}),
        )?;
        edits.extend([sound, emitter].map(|row| DraftEdit::Pin(row.reference())));
    }
    let author = AccountId::generate();
    let draft = cms.create_draft("dev", "Harbor", author)?;
    let draft = cms.save_draft(draft.id, draft.edit_version, &edits)?;
    let candidate = cms.submit_draft(draft.id, draft.edit_version)?;
    let release = cms.publish(draft.id, candidate.digest, author)?.release;
    for step in ["pack.build", "pack.publish"] {
        apply(&staff, step, json!({"release":release})).await?;
    }
    Ok(release)
}

/// Create the group of one server, provision its instance and wait for it.
async fn start(host: &mut Host, kind: &str, name: &str, template: &Value) -> Result<Assignment> {
    let group = apply(
        &host.owner,
        "group.create",
        json!({
            "network_id":host.network, "name":name, "environment":"dev", "kind":kind,
            "template_id":template, "revision":1, "policy":{"fixed":{"replicas":1}}
        }),
    )
    .await?;
    host.group = json!({"network_id":host.network, "group_id":group["id"]});
    let assignment = host.instance().await?.assignment;
    host.place_key(&assignment)?;
    host.ready(&assignment).await?;
    Ok(assignment)
}

fn listener(name: &str) -> BotOptions {
    BotOptions {
        observe_sounds: true,
        pack_responses: vec![vec![Status::Loaded]; 3],
        ..BotOptions::named(name)
    }
}

/// Three starts of `expected`, and no other sound of the release up to then.
/// Every emitter has the same interval, so another one would start in between.
async fn hears_only(host: &mut Host, bot: &mut Bot, expected: &str) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut starts = 0;
    while starts < 3 {
        host.tick().await?;
        let event = bot
            .wait_for(
                |event| {
                    matches!(event, BotEvent::Heard(SoundPacket::Play { name, .. })
                        if name.starts_with("harbor:"))
                },
                Duration::from_millis(250),
            )
            .await;
        match event {
            Ok(BotEvent::Heard(SoundPacket::Play { name, .. })) => {
                ensure!(name == expected, "heard {name} instead of {expected}");
                starts += 1;
            }
            Ok(_) | Err(BotError::Timeout(_)) => {}
            Err(error) => return Err(error.into()),
        }
        ensure!(
            Instant::now() < deadline,
            "heard {expected} {starts} times only"
        );
    }
    Ok(())
}

#[allow(clippy::too_many_lines)]
pub(super) async fn placed_sounds() -> Result<()> {
    let (mut host, runtime) = install(3).await?;
    let network = host.network;
    let mut templates = Vec::new();
    for name in ["shore", "hill", "tower"] {
        let template = apply(
            &host.owner,
            "template.create",
            json!({"network_id":network, "name":name}),
        )
        .await?;
        templates.push(template["id"].clone());
    }
    let [shore, hill, tower] = templates.as_slice() else {
        bail!("three templates expected");
    };

    // The map needs world metadata that a server wrote.
    let writer = host.data.path().join("writer");
    let config = EngineConfig {
        data_dir: writer.clone(),
        port: 0,
        online_mode: false,
        april_fools: false,
        view_distance: 2,
        simulation_distance: 2,
        world: WorldKind::Flat,
        ..EngineConfig::default()
    };
    // The engine wants more than this program's single thread.
    tokio::task::spawn_blocking(move || {
        tokio::runtime::Runtime::new()?.block_on(async {
            Engine::start(config).await?.shutdown().await?;
            anyhow::Ok(())
        })
    })
    .await??;

    let map = native_map::publish(&host.store, runtime, &writer.join("world"))?;
    let release = publish(&host, shore, hill, map.id).await?;

    let manifest = |distro: &str, extra: &str| -> Result<Value> {
        let settings = format!(
            "[server]\ndistro = \"{distro}\"\nonline_mode = false\napril_fools = false\n\
             view_distance = 2\nsimulation_distance = 2\n{extra}\n{TRUST_PROXY}"
        );
        Ok(json!({
            "runtime_digest":runtime, "configuration":host.store.blobs().put(settings.as_bytes())?,
            "protocol":PROTOCOL_VERSION, "content_release":release, "distro":distro,
            "capacity":{"players":8, "matches":u32::from(distro == "arena")},
            "resources":{"steady":budget(1), "startup":budget(1)}
        }))
    };
    let lobby = manifest("lobby", "")?;
    let arena = manifest("arena", "[server.arena]\nmatches = 1\npinned_radius = 1")?;
    for template in [shore, hill] {
        apply(
            &host.owner,
            "template.publish",
            json!({"network_id":network, "template_id":template, "manifest":lobby}),
        )
        .await?;
    }
    apply(
        &host.owner,
        "map.template.publish",
        json!({
            "template":{"network_id":network, "template_id":tower, "manifest":arena},
            "sources":[{"map":map.id, "selector":{"release":map.release}}],
            "roster":{"players":4}
        }),
    )
    .await?;

    // The directory offers only the servers of the current group.
    let proxy = PackConfig::new(
        PackHost::new(host.store.clone()),
        format!("network:{network}"),
        Default::default(),
    );
    let mut address = None;
    let mut proxy = Some(proxy);
    for (name, template) in [("shore", shore), ("hill", hill)] {
        start(&mut host, "lobby", name, template).await?;
        let address = match address {
            Some(address) => address,
            None => *address.insert(host.open_edge(proxy.take()).await?),
        };
        host.tick().await?;
        let mut bot = Bot::connect(address, listener(&format!("At_{name}"))).await?;
        hears_only(&mut host, &mut bot, &format!("harbor:{name}")).await?;
        bot.disconnect().await?;
    }

    // The match world belongs to the map, whatever server runs it.
    let assignment = start(&mut host, "arena", "tower", tower).await?;
    apply(
        &host.owner,
        "queue.settings.set",
        json!({
            "network_id":network, "expected_revision":0, "policy":{"rooms":[{
                "host":"127.0.0.1", "group":assignment.group_id, "minimum":1, "shorten_at":1,
                "capacity":1, "countdown_seconds":0, "short_seconds":0,
                "matchmaking":{"revision":1, "teams":1, "team_size":1, "prepare_seconds":60,
                    "round_seconds":600}
            }]}
        }),
    )
    .await?;
    let instance = host.instance().await?;
    ensure!(
        instance.runtime.and_then(|report| report.map) == Some(map.revision),
        "the arena runs another map"
    );
    let address = address.context("no public listener")?;
    let mut bot = Bot::connect(address, listener("At_tower")).await?;
    host.handed_over(&mut bot).await?;
    hears_only(&mut host, &mut bot, "harbor:tower").await?;
    host.finish(vec![bot], &assignment).await
}
