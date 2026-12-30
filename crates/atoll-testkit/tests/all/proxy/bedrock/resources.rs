//! Exercise the published pair through the public listener, not a local ZIP.
use super::*;
use atoll_content::{ContentId, ContentSet};
use atoll_pack::{
    compiler::{CompileOptions, CompiledPack, Target, compile_release},
    host::PackHost,
};
use atoll_proxy::packs::PackConfig;
use atoll_types::ReleaseId;

const JAVA: Target = Target::Java26_4_1;

fn id(n: u8) -> Result<ContentId> {
    Ok(format!("cnt_{n:026}").parse()?)
}

fn content(store: &Store) -> Result<ContentSet> {
    let ghost = store.blobs().put(include_bytes!(
        "../../../../../atoll-game-sdk/examples/ghost-house/look/ghost.bbmodel"
    ))?;
    let pixels = store.blobs().put(include_bytes!(
        "../../../../../atoll-game-sdk/examples/ghost-house/look/textures/item/runner.png"
    ))?;
    let icon = store
        .blobs()
        .put(br#"{"parent":"minecraft:item/generated","textures":{"layer0":"demo:item/blue"}}"#)?;
    let base = store
        .blobs()
        .put(br#"{"parent":"minecraft:block/cube_all"}"#)?;
    Ok(serde_json::from_value(json!({
        "assets":{"demo:ghost.bbmodel":ghost,"demo:textures/item/blue.png":pixels,"demo:token.json":icon,"demo:base.json":base},
        "entries":[
            {"id":id(0)?,"key":"atoll:token","schema_version":1,"definition":{"kind":"item","data":{
                "display_name":[{"text":"Token"}],"model":{"path":"demo:token.json","hash":icon},"material":"minecraft:paper"
            }}},
            {"id":id(1)?,"key":"atoll:light","schema_version":1,"definition":{"kind":"block","data":{
                "model":{"path":"demo:base.json","hash":base},"carrier":"note_block","collision":"full","hardness":0.5,
                "light":13,"textures":{"all":{"path":"demo:textures/item/blue.png","hash":pixels}},"item":id(0)?,
                "properties":{"facing":["east","north"]},
                "variants":[{"when":{"facing":"north"}},{"when":{"facing":"east"},"rotation":{"y":90}}]
            }}},
            {"id":id(2)?,"key":"atoll:ghost","schema_version":1,"definition":{"kind":"rig","data":{
                "model":{"path":"demo:ghost.bbmodel","hash":ghost}
            }}}
        ]
    }))?)
}

struct Visit<'a> {
    pair: Pair,
    lobby: &'a Server,
    address: SocketAddr,
    pack: &'a CompiledPack,
}

async fn mixed(required: bool, web: bool, check: impl AsyncFnOnce(Visit<'_>) -> Result) -> Result {
    let root = tempfile::tempdir()?;
    let store = Store::open(root.path().join("control"))?;
    let (node, first, second) = assignments(&store)?;
    let key = secret()?;
    let mut lobby = Server::start(&root.path().join("lobby"), &key, first, 0).await?;
    let mut game = Server::start(&root.path().join("game"), &key, second, 32).await?;
    game.backend.lobby = false;
    let release = ReleaseId::generate();
    let pack = compile_release(
        &content(&store)?,
        store.blobs(),
        CompileOptions {
            required,
            ..CompileOptions::new(JAVA)
        },
        &Default::default(),
    )?;
    let host = PackHost::new(store.clone());
    host.stage("test", release, &pack)?;
    host.publish("test", release, JAVA)?;
    for server in [&mut lobby, &mut game] {
        server.backend.release = Some(release.to_string());
        let (items, _) = pack.manifest.registries(&pack.registry)?;
        server
            .engine
            .install_item_release(Some(release), Arc::new(items), "en")
            .await?;
    }
    timeout(WAIT, report(&node, &store, [&lobby, &game])).await??;
    let directory = StaticDirectory::new(vec![lobby.backend.clone(), game.backend.clone()])?;
    let packs = if web {
        PackConfig::new(host, "test", "https://packs.example".parse()?)
    } else {
        PackConfig::game_port(host, "test")
    };
    let proxy = Proxy::new(
        offline(),
        key,
        Arc::new(directory),
        Arc::new(Sessions::default()),
    )
    .await?
    .with_authority(Authority::managed(store.clone(), node.network))
    .with_packs(packs)?;
    let (edge, address) = listen(proxy, root.path()).await?;
    let run = async {
        let pair = Pair::join(&edge, address, &lobby).await?;
        check(Visit {
            pair,
            lobby: &lobby,
            address,
            pack: &pack,
        })
        .await
    };
    let refresh = async {
        loop {
            sleep(control::RUNTIME_LEASE / 3).await;
            report(&node, &store, [&lobby, &game]).await?;
        }
    };
    let result = tokio::select! {
        result = timeout(Duration::from_secs(120), run) => result.unwrap_or_else(|e| Err(e.into())),
        result = refresh => result,
    };
    drop(edge);
    timeout(WAIT, game.engine.shutdown()).await??;
    timeout(WAIT, lobby.engine.shutdown()).await??;
    result
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn both_editions_receive_the_same_release_and_require_the_same_choice() -> Result {
    for required in [true, false] {
        mixed(required, true, async |mut visit| {
            let pair = &mut visit.pair;
            let java = pair
                .java
                .wait_for(|event| matches!(event, BotEvent::PackPush { .. }), WAIT)
                .await?;
            let BotEvent::PackPush { pack, .. } = java else {
                return Err("missing Java offer".into());
            };
            assert_eq!(pack.required, required);
            assert_eq!(pack.sha1, visit.pack.manifest.sha1);
            let meta = visit
                .pack
                .manifest
                .bedrock
                .as_ref()
                .context("missing companion")?;
            {
                let state = pair.bed.state();
                let packs = &state.packs;
                assert_eq!(packs.required, required);
                assert_eq!(packs.stack.len(), 1);
                assert_eq!(packs.stack[0].uuid, meta.uuid);
                assert_eq!(
                    packs.stack[0].url,
                    format!("https://packs.example/packs/{}.zip", meta.pack.blake3)
                );
                assert_eq!(
                    packs.archives[&packs.stack[0].id()].as_ref(),
                    visit
                        .pack
                        .bedrock
                        .as_ref()
                        .context("missing ZIP")?
                        .zip
                        .as_slice()
                );
            }
            let refused = bedrock::Bot::connect(
                visit.address,
                bedrock::BotOptions {
                    packs: bedrock::PackPolicy::Refuse,
                    ..bedrock::BotOptions::named("Refuse")
                },
            )
            .await;
            if required {
                assert!(
                    matches!(refused, Err(bedrock::Error::Disconnected(ref reason))
                    if reason == "This server requires a custom resource pack")
                );
            } else {
                let guest = refused?;
                assert!(guest.state().packs.stack.is_empty());
                assert!(
                    !guest
                        .state()
                        .item_names
                        .values()
                        .any(|name| name == "atoll:token")
                );
                guest.disconnect().await?;
            }
            pair.together(visit.lobby).await
        })
        .await?;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_game_port_alone_delivers_the_published_bytes() -> Result {
    mixed(true, false, async |mut visit| {
        let packs = visit.pair.bed.state().packs.clone();
        let pack = packs.stack.first().context("no applied pack")?;
        assert!(pack.url.is_empty());
        assert_eq!(
            packs.archives[&pack.id()].as_ref(),
            visit
                .pack
                .bedrock
                .as_ref()
                .context("missing ZIP")?
                .zip
                .as_slice()
        );
        visit.pair.together(visit.lobby).await
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_opening_world_registers_the_same_release_for_both_players() -> Result {
    mixed(true, true, async |mut visit| {
        visit.pair.together(visit.lobby).await?;
        let index = &visit.pack.bedrock.as_ref().context("missing index")?.index;
        let token = &index.entries[&id(0)?];
        let ghost = &index.entities[&id(2)?];
        {
            let state = visit.pair.bed.state();
            assert_eq!(
                state.item_names[&i16::try_from(token.number)?],
                "atoll:token"
            );
            assert_eq!(
                state.actor_names[&i32::try_from(ghost.runtime_id)?],
                ghost.identifier
            );
            let block = &state.block_definitions["atoll:light"];
            for key in [
                "atoll:facing",
                "permutations",
                "minecraft:light_emission",
                "minecraft:collision_box",
            ] {
                assert!(
                    block
                        .windows(key.len())
                        .any(|bytes| bytes == key.as_bytes()),
                    "{key}"
                );
            }
        }
        let engine = &visit.lobby.engine;
        let bed = engine
            .pack_gate(atoll_types::PlayerId(visit.pair.player))
            .context("missing Bedrock gate")?;
        assert!(bed.base_usable(bed.release));
        timeout(WAIT, async {
            loop {
                if engine
                    .pack_gate(atoll_types::PlayerId(visit.pair.java.uuid()))
                    .is_some_and(|gate| gate.base_usable(bed.release))
                {
                    break;
                }
                sleep(Duration::from_millis(20)).await;
            }
        })
        .await?;
        Ok(())
    })
    .await
}
