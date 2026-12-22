//! Placed sounds on managed servers: control assigns templates and a published
//! map, the node starts the real server processes, the proxy applies the pack,
//! and a bot hears what the server's own schedule plays.

use std::collections::BTreeMap;

use atoll_kraken::builtin::MESSAGE;
use atoll_pack::{
    compiler::{CompileOptions, CompiledPack, Target, compile},
    host::PackHost,
};
use atoll_pumpkin::{Engine, EngineConfig, WorldKind};
use atoll_types::{ContentId, ReleaseId};
use atoll_wire::{packs::Status, sounds::SoundPacket};
use atoll_world::MapId;

use super::*;

const TARGET: Target = Target::Java26_4_1;
const OGG: &[u8] = include_bytes!("../../../atoll-pack/tests/fixtures/short.ogg");
/// Pack scope shared by the publisher and the proxy.
const SCOPE: &str = "sounds";

/// One sound per place, each audible everywhere in it.
fn release_pack(store: &Store, shore: &Value, hill: &Value, map: MapId) -> Result<CompiledPack> {
    let recording = store.blobs().put(OGG)?;
    let mut entries = Vec::new();
    for (name, place) in [
        ("shore", json!({"kind":"template", "template":shore})),
        ("hill", json!({"kind":"template", "template":hill})),
        ("tower", json!({"kind":"map", "map":map})),
    ] {
        let sound = ContentId::generate();
        entries.push(json!({
            "id":sound, "schema_version":1, "key":format!("harbor:{name}"),
            "definition":{"kind":"sound", "data":{"variants":[{"source":{"kind":"file",
                "asset":{"path":"harbor:waves.ogg", "hash":recording}}}]}}
        }));
        entries.push(json!({
            "id":ContentId::generate(), "schema_version":1, "key":format!("harbor:at_{name}"),
            "definition":{"kind":"sound_emitter", "data":{
                "sound":sound, "place":place, "area":{"kind":"everywhere"}, "interval_ticks":20}}
        }));
    }
    let content = serde_json::from_value(json!({
        "assets":{"harbor:waves.ogg":recording}, "entries":entries
    }))?;
    Ok(compile(
        &content,
        store.blobs(),
        CompileOptions::new(TARGET),
    )?)
}

fn copy_tree(from: &Path, to: &Path) -> Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

/// Create the group of one server, provision its instance and wait for it.
async fn start(
    host: &mut Host,
    kind: &str,
    name: &str,
    template: &Value,
    cache: &Path,
) -> Result<Assignment> {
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
    let private = host.place_key(&assignment)?;
    copy_tree(cache, &private.join("kraken-cache-v1"))?;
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

    // The release names the map, and the published map pins the registry of
    // the release.
    let mut pack = None;
    let map = native_map::publish(&host.store, runtime, &writer.join("world"), |map| {
        let built = release_pack(&host.store, shore, hill, map)?;
        let registry = host.store.blobs().put(&built.registry)?;
        pack = Some((built, registry));
        Ok(Some(registry))
    })?;
    let (pack, registry) = pack.context("no pack was built")?;
    let staging = host.data.path().join("staging");
    let pin = support::provision_with_artifacts(
        host.store.clone(),
        network,
        &staging,
        &[],
        BTreeMap::from([("registry".to_owned(), registry)]),
    )
    .await?;
    let cache = staging.join("kraken-cache-v1");
    let packs = PackHost::new(host.store.clone());
    packs.stage(SCOPE, pin.release, &pack)?;
    packs.publish(SCOPE, pin.release, TARGET)?;

    let content = format!(
        "{TRUST_PROXY}\n[content]\nconsumer = \"hub\"\nenvironment = \"dev\"\n\
         projection = \"{}\"\nrequired_entry = \"{}\"\nschema = \"{MESSAGE}\"\n",
        pin.projection, pin.entry
    );
    let manifest = |distro: &str, extra: &str, release: ReleaseId| -> Result<Value> {
        let settings = format!(
            "[server]\ndistro = \"{distro}\"\nonline_mode = false\napril_fools = false\n\
             view_distance = 2\nsimulation_distance = 2\n{extra}\n{content}"
        );
        Ok(json!({
            "runtime_digest":runtime, "configuration":host.store.blobs().put(settings.as_bytes())?,
            "protocol":PROTOCOL_VERSION, "content_release":release, "distro":distro,
            "capacity":{"players":8, "matches":u32::from(distro == "arena")},
            "resources":{"steady":budget(1), "startup":budget(1)}
        }))
    };
    let lobby = manifest("lobby", "", pin.release)?;
    let arena = manifest(
        "arena",
        "[server.arena]\nmatches = 1\npinned_radius = 1",
        pin.release,
    )?;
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
    let proxy = PackConfig::new(packs, SCOPE, Default::default());
    let mut address = None;
    let mut proxy = Some(proxy);
    for (name, template) in [("shore", shore), ("hill", hill)] {
        start(&mut host, "lobby", name, template, &cache).await?;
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
    let assignment = start(&mut host, "arena", "tower", tower, &cache).await?;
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
