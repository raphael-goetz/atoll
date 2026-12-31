//! Exercise the published pair through the public listener, not a local ZIP.
use super::*;
use atoll_content::{ContentId, ContentSet};
use atoll_pack::offer::Response;
use atoll_pack::{
    compiler::{CompileOptions, CompiledPack, Target, compile_release},
    host::PackHost,
};
use atoll_proxy::packs::{Change as PackChange, PackConfig, PackEvent};
use atoll_pumpkin::items::{ItemActionKind, ItemEvent, ItemListener};
use atoll_types::{PlayerId, ReleaseId};
use atoll_wire::items::ItemPacket;
use tokio::sync::mpsc;

const JAVA: Target = Target::Java26_4_1;

fn id(n: u8) -> Result<ContentId> {
    Ok(format!("cnt_{n:026}").parse()?)
}

fn content(store: &Store) -> Result<ContentSet> {
    let ghost = store.blobs().put(include_bytes!(
        "../../../../../atoll-game-sdk/examples/ghost-house/look/ghost.bbmodel"
    ))?;
    let pixels = store.blobs().put(include_bytes!(
        "../../../../../atoll-game-sdk/examples/ghost-house/look/textures/item/key.png"
    ))?;
    let tune = store.blobs().put(include_bytes!(
        "../../../../../atoll-pack/tests/fixtures/short.ogg"
    ))?;
    let icon = store
        .blobs()
        .put(br#"{"parent":"minecraft:item/generated","textures":{"layer0":"demo:item/blue"}}"#)?;
    let base = store
        .blobs()
        .put(br#"{"parent":"minecraft:block/cube_all"}"#)?;
    Ok(serde_json::from_value(json!({
        "assets":{"demo:ghost.bbmodel":ghost,"demo:textures/item/blue.png":pixels,
            "demo:textures/block/blue.png":pixels,"demo:token.json":icon,"demo:base.json":base,"demo:tune.ogg":tune},
        "entries":[
            {"id":id(0)?,"key":"atoll:token","schema_version":1,"definition":{"kind":"item","data":{
                "display_name":[{"text":"Token"}],"lore":[[{"text":"Lights the way."}]],"model":{"path":"demo:token.json","hash":icon},"material":"minecraft:paper"
            }}},
            {"id":id(1)?,"key":"atoll:light","schema_version":1,"definition":{"kind":"block","data":{
                "model":{"path":"demo:base.json","hash":base},"carrier":"note_block","collision":"full","hardness":0.5,
                "light":13,"textures":{"all":{"path":"demo:textures/block/blue.png","hash":pixels}},"item":id(0)?,
                "orientation":"facing","properties":{"facing":["east","north","south","west"]},
                "variants":[{"when":{"facing":"north"}},{"when":{"facing":"east"},"rotation":{"y":90}},
                    {"when":{"facing":"south"},"rotation":{"y":180}},{"when":{"facing":"west"},"rotation":{"y":270}}]
            }}},
            {"id":id(2)?,"key":"atoll:ghost","schema_version":1,"definition":{"kind":"rig","data":{
                "model":{"path":"demo:ghost.bbmodel","hash":ghost}
            }}},
            {"id":id(3)?,"key":"atoll:cap","schema_version":1,"definition":{"kind":"item","data":{
                "display_name":[{"text":"Cap"}],"model":{"path":"demo:token.json","hash":icon},
                "material":"minecraft:paper","components":{"max_stack_size":1,"equippable":{"slot":"head"}}
            }}},
            {"id":id(4)?,"key":"demo:icons","schema_version":1,"definition":{"kind":"font","data":{
                "glyphs":{"coin":{"kind":"bitmap","source":{"path":"demo:textures/item/blue.png","hash":pixels},"height":8,"ascent":7}}
            }}},
            {"id":id(5)?,"key":"demo:prize","schema_version":1,"definition":{"kind":"hud","data":{
                "surface":"title","elements":[{"parts":[{"kind":"text","packaged":"Bonus "},
                    {"kind":"icon","glyph":{"font":id(4)?,"glyph":"coin"},"y":1}]}]
            }}},
            {"id":id(6)?,"key":"demo:tune","schema_version":1,"definition":{"kind":"sound","data":{
                "variants":[{"source":{"kind":"file","asset":{"path":"demo:tune.ogg","hash":tune},"stream":true}}]
            }}}
        ]
    }))?)
}

fn publish_pack(store: &Store, required: bool) -> Result<(ReleaseId, CompiledPack, PackHost)> {
    let release = ReleaseId::generate();
    // Retain a different slot on the phone so a test cannot pass just by
    // forwarding Java private characters unchanged.
    let mut previous = atoll_pack::compiler::bedrock::BedrockAllocations::default();
    previous
        .glyphs
        .insert(id(4)?, [("coin".into(), '\u{f8fe}')].into());
    let pack = compile_release(
        &content(store)?,
        store.blobs(),
        CompileOptions {
            required,
            ..CompileOptions::new(JAVA)
        },
        &previous,
    )?;
    let host = PackHost::new(store.clone());
    host.stage("test", release, &pack)?;
    host.publish("test", release, JAVA)?;
    Ok((release, pack, host))
}

struct Visit<'a> {
    pair: Pair,
    lobby: &'a Server,
    game: &'a Server,
    seats: &'a Authority,
    edge: &'a Edge,
    publish: &'a mut DirectoryPublisher,
    reports: mpsc::UnboundedReceiver<PackEvent>,
    address: SocketAddr,
    pack: &'a CompiledPack,
    base: Option<String>,
}

async fn mixed(required: bool, web: bool, check: impl AsyncFnOnce(Visit<'_>) -> Result) -> Result {
    mixed_in(required, web, Distro::Lobby.settings(), check).await
}

/// Exercise the same signed release, gates and public listener as the item tests.
pub(crate) async fn screen_visit(
    profile: Distro,
    check: impl AsyncFnOnce(
        &RunningEngine,
        &mut Bot,
        &bedrock::Bot,
        Uuid,
        &CompiledPack,
        ReleaseId,
    ) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    // Both clients need the release gate here. Java needs a web offer to open it.
    mixed_in(true, true, profile.settings(), async |mut visit| {
        let engine = &visit.lobby.engine;
        ready(engine, &visit.pair).await?;
        let pair = &mut visit.pair;
        let release = engine
            .pack_gate(PlayerId(pair.player))
            .context("missing pack")?
            .release;
        check(
            engine,
            &mut pair.java,
            &pair.bed,
            pair.player,
            visit.pack,
            release,
        )
        .await?;
        Ok(())
    })
    .await
    .map_err(|e| anyhow::anyhow!(e.to_string()))
}

async fn mixed_in(
    required: bool,
    web: bool,
    settings: EngineConfig,
    check: impl AsyncFnOnce(Visit<'_>) -> Result,
) -> Result {
    let writable = settings.lobby.is_none();
    let root = tempfile::tempdir()?;
    let store = Store::open(root.path().join("control"))?;
    let (node, first, second) = assignments(&store)?;
    let key = secret()?;
    let lobby = Server::start_in(&root.path().join("lobby"), &key, first, 0, settings).await?;
    let game = Server::start(&root.path().join("game"), &key, second, 32).await?;
    let (release, pack, host) = publish_pack(&store, required)?;
    for server in [&lobby, &game] {
        let (items, blocks) = pack.manifest.registries(&pack.registry)?;
        let items = Arc::new(items);
        if writable && server.backend.instance == lobby.backend.instance {
            server.engine.install_blocks(atoll_pumpkin::BlockContent {
                registry: Arc::new(blocks),
                items: Arc::clone(&items),
                states: atoll_pack::compiler::carrier_state,
                release: Some(release),
                direct_pack: false,
                locale: "en".into(),
            })?;
        }
        server
            .engine
            .install_item_release(Some(release), items, "en")
            .await?;
    }
    timeout(WAIT, report(&node, &store, [&lobby, &game])).await??;
    let (mut publish, directory) =
        DirectoryPublisher::new(Snapshot::new(1, vec![lobby.backend.clone()])?);
    let listener = if web {
        Some(TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?)
    } else {
        None
    };
    let base = listener
        .as_ref()
        .map(TcpListener::local_addr)
        .transpose()?
        .map(|addr| format!("http://{addr}"));
    let router = atoll_api::packs::router(host.clone(), Default::default());
    let downloads = async move {
        let Some(listener) = listener else {
            return std::future::pending::<Result>().await;
        };
        axum::serve(
            listener,
            router.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await?;
        Err("pack host stopped early".into())
    };
    let mut packs = if let Some(base) = &base {
        PackConfig::new(host, "test", base.parse()?)
    } else {
        PackConfig::game_port(host, "test")
    };
    // Keep the advertised assignments identical to the control plane's
    // unpinned test templates. The whole lobby group shares one real pack.
    packs.lobby_pack = Some((lobby.backend.group.context("missing lobby group")?, release));
    let (events, reports) = mpsc::unbounded_channel();
    packs.observe = Some(Arc::new(move |event| {
        let _ = events.send(event);
    }));
    let seats = Authority::managed(store.clone(), node.network);
    let proxy = Proxy::new(
        offline(),
        key,
        Arc::new(directory),
        Arc::new(Sessions::default()),
    )
    .await?
    .with_authority(seats.clone())
    .with_packs(packs)?;
    let (proxy, api) = authenticated(proxy, &node, &store, root.path()).await?;
    let (edge, address) = listen(proxy, root.path()).await?;
    let run = async {
        let pair = Pair::join(&edge, address, &lobby, "en_US").await?;
        check(Visit {
            pair,
            lobby: &lobby,
            game: &game,
            edge: &edge,
            publish: &mut publish,
            reports,
            seats: &seats,
            address,
            pack: &pack,
            base,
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
        result = downloads => result,
    };
    drop(edge);
    api.abort();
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
            let base = visit.base.as_deref().context("missing web host")?;
            let url = format!("{base}/packs/{}.zip", meta.pack.blake3);
            let zip = visit
                .pack
                .bedrock
                .as_ref()
                .context("missing ZIP")?
                .zip
                .as_slice();
            {
                let state = pair.bed.state();
                let packs = &state.packs;
                assert_eq!(packs.required, required);
                assert_eq!(packs.stack.len(), 1);
                assert_eq!(packs.stack[0].uuid, meta.uuid);
                assert_eq!(packs.stack[0].url, url);
                assert_eq!(packs.archives[&packs.stack[0].id()].as_ref(), zip);
            }
            let served = reqwest::get(&url)
                .await?
                .error_for_status()?
                .bytes()
                .await?;
            assert_eq!(served.as_ref(), zip);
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
        ready(engine, &visit.pair).await?;
        seated(visit.edge, visit.seats, visit.lobby).await?;
        let names = visit.pair.bed.state().item_names.clone();
        visit.publish.replace(Snapshot::new(
            2,
            vec![visit.lobby.backend.clone(), visit.game.backend.clone()],
        )?)?;
        visit
            .pair
            .travel(visit.edge, visit.seats, visit.lobby, visit.game)
            .await?;
        ready(&visit.game.engine, &visit.pair).await?;
        // A second ItemRegistry or a reconnect would replace this table.
        assert!(Arc::ptr_eq(&names, &visit.pair.bed.state().item_names));
        let next = visit
            .game
            .engine
            .pack_gate(PlayerId(visit.pair.player))
            .context("missing game gate")?;
        assert_eq!(next.session, bed.session);
        assert!(next.base_usable(bed.release));
        Ok(())
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_delayed_lobby_choice_cannot_select_the_games_first_button() -> Result {
    use atoll_pumpkin::{MenuEventKind, MenuStack, MenuView};
    let list = |title: &str| MenuView {
        title: json!({"text":title}),
        rows: 1,
        list: false,
        slots: vec![MenuStack {
            item: "minecraft:paper".into(),
            index: 0,
            count: 1,
            model: None,
            name: json!({"text":"Join"}),
            lines: Vec::new(),
            action: Some(1),
        }],
    };
    mixed(true, true, async |mut visit| {
        visit.pair.together(visit.lobby).await?;
        ready(&visit.lobby.engine, &visit.pair).await?;
        seated(visit.edge, visit.seats, visit.lobby).await?;
        let viewer = PlayerId(visit.pair.player);
        let (lobby, _events) = visit.lobby.engine.install_menus();
        lobby.open(viewer, &list("Lobby"))?;
        visit
            .pair
            .bed
            .wait_until(|s| s.form.is_some(), WAIT)
            .await?;
        let old = visit
            .pair
            .bed
            .state()
            .form
            .as_ref()
            .context("missing lobby form")?
            .id;
        visit.publish.replace(Snapshot::new(
            2,
            vec![visit.lobby.backend.clone(), visit.game.backend.clone()],
        )?)?;
        visit
            .pair
            .travel(visit.edge, visit.seats, visit.lobby, visit.game)
            .await?;
        ready(&visit.game.engine, &visit.pair).await?;
        let phone = &visit.pair.bed;
        assert!(phone.state().form.is_none());
        let (game, mut events) = visit.game.engine.install_menus();
        game.open(viewer, &list("Game"))?;
        phone.wait_until(|s| s.form.is_some(), WAIT).await?;
        let current = phone.state().form.as_ref().context("missing game form")?.id;
        assert_ne!(old, current);
        phone.answer_form(old, Some(&json!(0))).await?;
        phone.answer_form(current, None).await?;
        let first = timeout(WAIT, events.recv())
            .await?
            .context("no game form close")?;
        assert_eq!((first.player, first.kind), (viewer, MenuEventKind::Closed));
        Ok(())
    })
    .await
}

struct Uses(mpsc::UnboundedSender<ItemEvent>);
impl ItemListener for Uses {
    fn on_item(&self, event: &ItemEvent) {
        let _ = self.0.send(event.clone());
    }
}

async fn ready(engine: &RunningEngine, pair: &Pair) -> Result {
    timeout(WAIT, async {
        loop {
            if let Some(gate) = engine.pack_gate(PlayerId(pair.player))
                && gate.base_usable(gate.release)
                && engine
                    .pack_gate(PlayerId(pair.java.uuid()))
                    .is_some_and(|java| java.base_usable(gate.release))
            {
                break;
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn moved_items_keep_their_identity_and_both_clients_use_the_same_item() -> Result {
    mixed(true, true, async |mut visit| {
        let pair = &mut visit.pair;
        pair.together(visit.lobby).await?;
        let engine = &visit.lobby.engine;
        ready(engine, pair).await?;
        let (sender, mut uses) = mpsc::unbounded_channel();
        engine.subscribe_items(Arc::new(Uses(sender)));
        let token = id(0)?;
        let java = engine.give_item(pair.java.uuid(), token, 3).await?;
        let bed = engine.give_item(pair.player, token, 3).await?;
        assert_eq!(bed.stack, java.stack);
        assert!(java.stack.component("minecraft:item_model").is_some());
        pair.java
            .wait_for(
                |event| match event {
                    BotEvent::Item(
                        ItemPacket::Slot {
                            stack: Some(stack), ..
                        }
                        | ItemPacket::Inventory {
                            stack: Some(stack), ..
                        },
                    ) => stack == &java.stack,
                    BotEvent::Item(ItemPacket::Content { slots, .. }) => {
                        slots.iter().flatten().any(|s| s == &java.stack)
                    }
                    _ => false,
                },
                WAIT,
            )
            .await?;
        pair.bed
            .wait_until(
                |s| {
                    s.inventory()
                        .first()
                        .is_some_and(|i| s.item_name(i) == Some("atoll:token") && i.count == 3)
                },
                WAIT,
            )
            .await?;
        let item = pair.bed.state().inventory()[0].clone();
        assert!(
            item.display_name
                .as_deref()
                .is_some_and(|n| n.contains("Token"))
        );
        assert!(
            item.lore
                .iter()
                .any(|line| line.contains("Lights the way."))
        );
        assert!(item.net_id.is_some());
        pair.bed
            .move_stack(bedrock::Slot::Inventory(0), bedrock::Slot::Inventory(2), 2)
            .await?;
        pair.bed
            .wait_until(
                |s| {
                    s.inventory().get(2).is_some_and(|moved| {
                        moved.id == item.id && moved.count == 2 && s.inventory()[0].count == 1
                    })
                },
                WAIT,
            )
            .await?;
        let moved = engine.inventory(pair.player)?;
        assert_eq!(
            moved[&2].component("minecraft:custom_data"),
            java.stack.component("minecraft:custom_data")
        );
        // Replay the old hand in a now-empty slot. A correction must arrive
        // before any action can reach the game.
        pair.bed.select_hotbar(1).await?;
        let mut updates = pair.bed.events().resubscribe();
        pair.bed.use_previous_hand(&item).await?;
        timeout(WAIT, async {
            while !matches!(updates.recv().await?, bedrock::Event::Inventory(0)) {}
            Ok::<_, tokio::sync::broadcast::error::RecvError>(())
        })
        .await??;
        assert!(uses.try_recv().is_err());
        assert!(!engine.inventory(pair.player)?.contains_key(&1));
        pair.bed.select_hotbar(2).await?;
        pair.bed.tap_in_input().await?;
        pair.java.use_item(0, 1).await?;
        let mut both = async |action| {
            let mut players = std::collections::BTreeSet::from([pair.player, pair.java.uuid()]);
            while !players.is_empty() {
                let event = timeout(WAIT, uses.recv()).await?.context("no item event")?;
                assert_eq!(event.item, token);
                assert_eq!(event.action, action);
                assert_eq!(event.refused, None);
                assert!(players.remove(&event.player), "duplicate item action");
            }
            Result::Ok(())
        };
        both(ItemActionKind::Use).await?;
        pair.bed.interact(pair.java.entity_id()).await?;
        pair.java.interact(pair.entity).await?;
        both(ItemActionKind::Use).await?;
        pair.bed.attack(pair.java.entity_id()).await?;
        pair.java.attack(pair.entity).await?;
        both(ItemActionKind::Hit).await?;
        assert_eq!(engine.inventory(pair.player)?, moved);
        assert_eq!(
            engine.inventory(pair.java.uuid())?.get(&0),
            Some(&java.stack)
        );
        Ok(())
    })
    .await
}

async fn java_block(bot: &mut Bot, at: [i32; 3], expected: u16) -> Result {
    bot.wait_for(
        |event| {
            matches!(event, BotEvent::BlocksChanged { states, .. }
                if states.contains(&(at, expected)))
        },
        WAIT,
    )
    .await
    .with_context(|| format!("Java sees block state {expected} at {at:?}"))?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn turning_and_mining_a_light_changes_one_cell_for_both_players() -> Result {
    let settings = EngineConfig {
        world: atoll_pumpkin::WorldKind::Flat,
        ..Default::default()
    };
    mixed_in(true, true, settings, async |mut visit| {
        let pair = &mut visit.pair;
        let engine = &visit.lobby.engine;
        ready(engine, pair).await?;
        // A platform above the flat world and outside spawn protection.
        let [x, _, z] = pair.java.position().map(|n| n.floor() as i32);
        let x = x + 32;
        let north = [x, 99, z];
        let east = [x + 2, 99, z + 2];
        let base = [x, 99, z + 2];
        let at = [x, 100, z + 2];
        // A live update for the support can arrive before the first column.
        // That column replaces earlier updates, so receive it before editing.
        pair.bed
            .wait_until(|s| s.terrain.block(at) == Some(bedrock::Terrain::AIR), WAIT)
            .await
            .context("Bedrock received the platform chunk before the first edit")?;
        for [a, b, c] in [north, east, base] {
            engine
                .load_chunk(a.div_euclid(16), c.div_euclid(16), true)
                .await?;
            engine
                .run_console_command(&format!("setblock {a} {b} {c} minecraft:stone strict"))
                .await?;
        }
        let (sender, mut uses) = mpsc::unbounded_channel();
        engine.subscribe_items(Arc::new(Uses(sender)));
        let token = id(0)?;
        engine.give_item(pair.player, token, 2).await?;
        pair.bed.select_hotbar(0).await?;
        for (stand, yaw, direction, hash, count) in [
            (north, 0., "north", 3_332_230_907, 2),
            (east, 90., "east", 1_332_411_056, 1),
        ] {
            // Aim at the centre of the base from two blocks away on each turn.
            let px = f64::from(stand[0]) + 0.5;
            let pz = f64::from(stand[2]) + 0.5;
            let platform = format!("tp @a {px} 100 {pz}");
            engine.run_console_command(&platform).await?;
            pair.java
                .wait_for(
                    |event| matches!(event, BotEvent::PositionSync { position, .. }
                        if *position == [px, 100., pz]),
                    WAIT,
                )
                .await?;
            pair.bed
                .wait_until(
                    |s| {
                        (s.position[0] - px).abs() < 0.1
                            && (s.position[1] - 100.).abs() < 0.1
                            && (s.position[2] - pz).abs() < 0.1
                            && s.terrain.block(stand) == Some(2_150_698_529)
                            && s.terrain.block(base) == Some(2_150_698_529)
                            && s.inventory().get(usize::from(s.selected)).is_some_and(|i| {
                                i.count == count && s.item_name(i) == Some("atoll:token")
                            })
                    },
                    WAIT,
                )
                .await
                .with_context(|| format!("standing {direction} of the base with {count} tokens"))?;
            pair.bed.look(yaw, 39.).await?;
            pair.bed.use_item_on(base, 0).await?;
            let event = timeout(WAIT, uses.recv())
                .await
                .with_context(|| {
                    let state = pair.bed.state();
                    format!(
                        "No {direction} placement at {at:?} from {:?}, cell {:?}, update {:?}, server {:?}",
                        state.position, state.terrain.block(at), state.terrain.block_update(at),
                        engine.placed_blocks()
                    )
                })?
                .context("item listener closed during placement")?;
            assert_eq!(event.player, pair.player);
            assert_eq!(event.item, token);
            assert_eq!(event.action, ItemActionKind::Use);
            assert_eq!(event.refused, None);
            let placed = engine.placed_blocks();
            assert_eq!(placed.len(), 1);
            assert_eq!(placed[0].position, at);
            assert_eq!(placed[0].logical.properties["facing"], direction);
            let carrier = engine.loaded_block_state(at).context("missing carrier")?;
            assert_ne!(carrier, 0);
            pair.bed
                .wait_until(|s| s.terrain.block(at) == Some(hash), WAIT)
                .await
                .with_context(|| format!(
                    "Bedrock expects {direction} light {hash} at {at:?}, got {:?} for Java carrier {carrier}",
                    pair.bed.state().terrain.block(at)
                ))?;
            java_block(&mut pair.java, at, carrier).await?;
            if count == 2 {
                // This viewer missed the live edit. Only the subchunk palette
                // can supply the oriented block now.
                let late = bedrock::Bot::connect(
                    visit.address,
                    bedrock::BotOptions {
                        packs: bedrock::PackPolicy::Cached,
                        ..bedrock::BotOptions::named("Late")
                    },
                )
                .await?;
                late.wait_until(|s| s.terrain.block(at) == Some(hash), WAIT)
                    .await.context("the initial chunk carries the placed state")?;
                late.disconnect().await?;
            }
            // Aim at the light's top face, one block above the original hit.
            // After teleport the placement input supplied the downward motion.
            // This input confirms the floor collision before we start mining.
            pair.bed.look(yaw, 17.).await?;
            // Finishing without a matching start must correct the prediction
            // to the custom state, including its orientation.
            let before = pair.bed.state().terrain.block_update(at);
            pair.bed.finish_break(at).await?;
            pair.bed.wait_until(|s| s.terrain.block_update(at) > before, WAIT)
                .await.context("Bedrock receives the correction for an unstarted break")?;
            assert_eq!(pair.bed.state().terrain.block(at), Some(hash));
            assert_eq!(engine.loaded_block_state(at), Some(carrier));
            let mut events = pair.bed.events().resubscribe();
            pair.bed.break_block(at, 0).await?;
            // Start the clock when the server reports BlockStartBreak.
            timeout(WAIT, async {
                while !matches!(events.recv().await?, bedrock::Event::Level(3600)) {}
                Ok::<_, broadcast::error::RecvError>(())
            })
            .await.context("Bedrock receives the start of mining")??;
            // The authored bare-hand duration is 0.5 * 30 ticks.
            let start = engine.sample_runtime_metrics().await?.tick_count;
            timeout(WAIT, async {
                while engine.sample_runtime_metrics().await?.tick_count < start + 16 {
                    sleep(Duration::from_millis(25)).await;
                }
                Ok::<_, atoll_pumpkin::EngineError>(())
            })
            .await??;
            pair.bed.finish_break(at).await?;
            pair.bed
                .wait_until(|s| s.terrain.block(at) == Some(bedrock::Terrain::AIR), WAIT)
                .await
                .context("Bedrock sees the mined light disappear")?;
            java_block(&mut pair.java, at, 0).await?;
            assert!(engine.placed_blocks().is_empty());
        }
        Ok(())
    })
    .await
}

async fn pack_report(
    reports: &mut mpsc::UnboundedReceiver<PackEvent>,
    expected: Response,
) -> Result<PackEvent> {
    Ok(timeout(WAIT, async {
        while let Some(event) = reports.recv().await {
            if matches!(event.change, PackChange::Response(_, response) if response == expected) {
                return Some(event);
            }
        }
        None
    })
    .await?
    .context("pack observer closed")?)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failed_and_interrupted_downloads_release_their_own_seats() -> Result {
    mixed(true, true, async |mut visit| {
        visit.pair.together(visit.lobby).await?;
        ready(&visit.lobby.engine, &visit.pair).await?;
        seated(visit.edge, visit.seats, visit.lobby).await?;
        // Only watch subsequent guests.
        while visit.reports.try_recv().is_ok() {}
        let guest = |name, policy| {
            bedrock::Bot::connect(
                visit.address,
                bedrock::BotOptions {
                    packs: policy,
                    ..bedrock::BotOptions::named(name)
                },
            )
        };
        let mut slow = Box::pin(guest("Slow", bedrock::PackPolicy::PauseDownload));
        let waiting = tokio::select! {
            _ = &mut slow => return Err("interrupted download ended early".into()),
            report = pack_report(&mut visit.reports, Response::Accepted) => report?,
        };
        // A second phone can finish a cache hit on the fourth seat while
        // the first still has an outstanding offer.
        let cached = tokio::select! {
            _ = &mut slow => return Err("waiting phone left before the cache hit".into()),
            result = guest("Cached", bedrock::PackPolicy::Cached) => result?,
        };
        assert_eq!(cached.state().packs.stack.len(), 1);
        assert!(cached.state().packs.archives.is_empty());
        assert!(
            cached
                .state()
                .item_names
                .values()
                .any(|name| name == "atoll:token")
        );
        drop(slow);
        let gone = pack_report(&mut visit.reports, Response::Discarded).await?;
        assert_eq!(waiting.offer.session, gone.offer.session);
        cached.disconnect().await?;
        seated(visit.edge, visit.seats, visit.lobby).await?;
        let failed = guest("Broken", bedrock::PackPolicy::FailDownload).await;
        assert!(
            matches!(failed, Err(bedrock::Error::Disconnected(ref reason))
                if reason == "Server resource pack couldn't be applied")
        );
        let broken = pack_report(&mut visit.reports, Response::FailedDownload).await?;
        assert_ne!(broken.offer.session, gone.offer.session);
        seated(visit.edge, visit.seats, visit.lobby).await?;
        visit.pair.walk(visit.lobby, 2.).await
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn both_players_can_wear_a_cap_and_java_can_pick_up_the_bedrock_drop() -> Result {
    use atoll_content::EquipmentSlot;
    use atoll_pumpkin::items::GivenStack;
    use bedrock::Slot::{Armor, Inventory};

    let settings = EngineConfig {
        world: atoll_pumpkin::WorldKind::Flat,
        ..Default::default()
    };
    mixed_in(true, true, settings, async |mut visit| {
        let pair = &mut visit.pair;
        let engine = &visit.lobby.engine;
        ready(engine, pair).await?;
        let java = pair.java.uuid();
        let other = pair.java.entity_id();
        let cap = id(3)?;
        engine
            .item_giver()
            .give_all(
                java,
                &[GivenStack {
                    item: cap,
                    count: 1,
                    slot: None,
                    worn: Some(EquipmentSlot::Head),
                }],
            )
            .await?;
        pair.bed
            .wait_until(
                |s| {
                    s.armor
                        .get(&other)
                        .and_then(|gear| gear.first())
                        .and_then(|head| s.item_name(head))
                        == Some("atoll:cap")
                },
                WAIT,
            )
            .await
            .context("Bedrock sees the cap on the Java player")?;
        let worn = engine.give_item(pair.player, cap, 1).await?.stack;
        pair.bed
            .wait_until(
                |s| s.inventory().first().and_then(|i| s.item_name(i)) == Some("atoll:cap"),
                WAIT,
            )
            .await?;
        let equip = pair.bed.move_stack(Inventory(0), Armor(0), 1).await?;
        pair.bed
            .wait_for(
                |e| matches!(e, bedrock::Event::StackResponse(r) if r.contains(&(equip, 0))),
                WAIT,
            )
            .await?;
        assert_eq!(engine.inventory(pair.player)?.get(&39), Some(&worn));
        assert_eq!(engine.inventory(java)?.get(&39), Some(&worn));
        pair.bed
            .wait_until(
                |s| {
                    s.containers
                        .get(&120)
                        .and_then(|gear| gear.first())
                        .and_then(|i| s.item_name(i))
                        == Some("atoll:cap")
                },
                WAIT,
            )
            .await?;

        let token = engine.give_item(pair.player, id(0)?, 2).await?.stack;
        pair.bed
            .wait_until(
                |s| {
                    s.inventory()
                        .first()
                        .is_some_and(|i| i.count == 2 && s.item_name(i) == Some("atoll:token"))
                },
                WAIT,
            )
            .await?;
        let denied = pair.bed.swap_slots(Inventory(0), Armor(0)).await?;
        pair.bed
            .wait_for(
                |e| matches!(e, bedrock::Event::StackResponse(r) if r.contains(&(denied, 1))),
                WAIT,
            )
            .await?;
        let before = engine.inventory(pair.player)?;
        assert_eq!(before.get(&39), Some(&worn));
        assert_eq!(before.get(&0), Some(&token));

        pair.bed.look(0., 0.).await?;
        pair.bed.drop_stack(2).await?;
        pair.bed
            .wait_until(
                |s| {
                    s.entities.values().any(|e| {
                        e.kind == "minecraft:item"
                            && e.item.as_ref().is_some_and(|i| {
                                i.count == 2 && s.item_name(i) == Some("atoll:token")
                            })
                    })
                },
                WAIT,
            )
            .await
            .context("Bedrock sees its own dropped stack")?;
        // Follow the moving stack until the engine's pickup delay expires.
        timeout(WAIT, async {
            loop {
                if engine.inventory(java)?.values().any(|i| i == &token)
                    && engine.item_entities().is_empty()
                {
                    return Result::Ok(());
                }
                if let Some(([x, y, z], _)) =
                    engine.item_entities().iter().find(|(_, s)| s == &token)
                {
                    pair.java.move_to(*x, *y, *z).await?;
                }
                sleep(Duration::from_millis(50)).await;
            }
        })
        .await??;
        assert!(engine.item_entities().is_empty());
        assert_eq!(engine.inventory(pair.player)?.len(), 1);
        pair.bed
            .wait_until(
                |s| {
                    s.entities
                        .get(&other)
                        .and_then(|e| e.item.as_ref())
                        .is_some_and(|i| i.count == 2 && s.item_name(i) == Some("atoll:token"))
                },
                WAIT,
            )
            .await
            .context("Bedrock sees the same stack now in the Java player's hand")?;
        Ok(())
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn replacing_a_destination_release_cancels_its_pending_download() -> Result {
    mixed(true, true, async |mut visit| {
        visit.pair.together(visit.lobby).await?;
        ready(&visit.lobby.engine, &visit.pair).await?;
        while visit.reports.try_recv().is_ok() {}
        let mut slow = Box::pin(bedrock::Bot::connect(
            visit.address,
            bedrock::BotOptions {
                packs: bedrock::PackPolicy::PauseDownload,
                ..bedrock::BotOptions::named("Waiting")
            },
        ));
        let pending = tokio::select! {
            _ = &mut slow => return Err("download ended before the release changed".into()),
            report = pack_report(&mut visit.reports, Response::Accepted) => report?,
        };
        let mut replacement = visit.lobby.backend.clone();
        replacement.release = Some(ReleaseId::generate().to_string());
        visit
            .publish
            .replace(Snapshot::new(2, vec![replacement])?)?;
        assert!(
            matches!(timeout(WAIT, slow).await?, Err(bedrock::Error::Disconnected(ref reason))
                if reason == "Backend unavailable")
        );
        let discarded = pack_report(&mut visit.reports, Response::Discarded).await?;
        assert_eq!(pending.offer.session, discarded.offer.session);
        Ok(())
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_waiting_room_sends_the_network_tables_before_a_lobby_exists() -> Result {
    let root = tempfile::tempdir()?;
    let store = Store::open(root.path().join("control"))?;
    let (release, pack, host) = publish_pack(&store, true)?;
    let mut packs = PackConfig::game_port(host, "test");
    packs.lobby_pack = Some((atoll_types::GroupId::generate(), release));
    let seats = Authority::standalone();
    let proxy = Proxy::new(
        offline(),
        secret()?,
        Arc::new(StaticDirectory::new(Vec::new())?),
        Arc::new(Sessions::default()),
    )
    .await?
    .with_authority(seats.clone())
    .with_packs(packs)?;
    let (edge, address) = listen(proxy, root.path()).await?;
    let java = Bot::connect(edge.addr, BotOptions::named("First")).await?;
    let phone = bedrock::Bot::connect(address, bedrock::BotOptions::named("Second")).await?;
    until(|| seats.inspect_queues().is_ok_and(|q| q.queued == 2))
        .await
        .map_err(|error| {
            format!("Waiting for both clients to enter the packed waiting room failed ({error})")
        })?;
    let before = seats.inspect_queues()?.tickets;
    let index = &pack.bedrock.as_ref().context("missing companion")?.index;
    {
        let state = phone.state();
        assert_eq!(state.packs.stack.len(), 1);
        assert_eq!(
            state.item_names[&i16::try_from(index.entries[&id(0)?].number)?],
            "atoll:token"
        );
        assert!(state.block_definitions.contains_key("atoll:light"));
        assert!(state.actor_names.values().any(|name| name == "atoll:ghost"));
    }
    phone.disconnect().await?;
    java.disconnect().await?;
    // Both clients left without /cancel. Their places stay in reconnect
    // grace, which lasts as long as the test's entire wait budget.
    until(|| {
        seats
            .inspect_queues()
            .is_ok_and(|q| q.retained == 2 && q.queued == 0 && q.connecting == 0)
    })
    .await
    .map_err(|error| format!("Waiting for both reconnect places failed ({error})"))?;
    let after = seats.inspect_queues()?.tickets;
    assert_eq!(after.len(), 2);
    for (old, retained) in before.iter().zip(&after) {
        assert_eq!(old.ticket, retained.ticket);
        assert_eq!(old.sequence, retained.sequence);
        assert!(retained.detached);
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_move_out_of_the_packed_lobby_reloads_before_using_different_tables() -> Result {
    mixed(true, true, async |mut visit| {
        visit.pair.together(visit.lobby).await?;
        ready(&visit.lobby.engine, &visit.pair).await?;
        seated(visit.edge, visit.seats, visit.lobby).await?;
        let Pair {
            java,
            mut bed,
            player,
            ..
        } = visit.pair;
        let mut game = visit.game.backend.clone();
        // Only the lobby group has a pack override. The game has no pin.
        game.lobby = false;
        visit.publish.replace(Snapshot::new(
            2,
            vec![visit.lobby.backend.clone(), game.clone()],
        )?)?;
        let transfer = async {
            let pin = bed.server_key();
            let event = bed
                .wait_for(
                    |event| matches!(event, bedrock::Event::Transfer { .. }),
                    WAIT,
                )
                .await?;
            assert_eq!(
                event,
                bedrock::Event::Transfer {
                    host: visit.address.ip().to_string(),
                    port: visit.address.port(),
                    reload_world: true,
                }
            );
            bed.disconnect().await?;
            until(|| {
                visit
                    .seats
                    .inspect()
                    .is_ok_and(|s| s.held == 0 && s.occupied == 1)
            })
            .await?;
            let next = bedrock::Bot::connect(
                visit.address,
                bedrock::BotOptions {
                    server_key: Some(pin),
                    ..bedrock::BotOptions::named("Walker")
                },
            )
            .await?;
            Result::<_>::Ok(next)
        };
        let (switched, joined) =
            tokio::join!(visit.edge.switches.switch(player, &game.replica), transfer);
        let next = joined?;
        switched?;
        assert!(next.state().packs.stack.is_empty());
        assert!(!next.state().block_definitions.contains_key("atoll:light"));
        assert!(
            visit
                .game
                .engine
                .online_players()
                .iter()
                .any(|p| p.uuid == player)
        );
        assert!(
            visit
                .lobby
                .engine
                .pack_gate(PlayerId(java.uuid()))
                .is_some()
        );
        next.disconnect().await?;
        java.disconnect().await?;
        Ok(())
    })
    .await
}
