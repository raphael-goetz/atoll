//! Published artifacts through the real Java proxy, including the private
//! per-connection gate on the far side of the forwarding link.

use std::{collections::BTreeMap, sync::Mutex};

use atoll_content::ContentSet;
use atoll_pack::{
    compiler::{CompileOptions, LayerAssets, OptionalLayer, Overlay, Target, compile},
    host::{PackHost, PublicBaseUrl},
    offer::{Action, Phase, Response},
};
use atoll_proxy::packs::{Change, PackConfig, PackEvent};
use atoll_store::{Storage, Store};
use atoll_types::{PlayerId, ReleaseId};
use atoll_wire::{
    pack_gate::Snapshot as Gate,
    packs::{Push, Status},
};

use super::*;

#[path = "pack_items.rs"]
mod items;
#[path = "pack_sounds.rs"]
mod sounds;
#[path = "pack_waiting.rs"]
mod waiting;

const TARGET: Target = Target::Java26_4_1;
const PROMPT: &str = "Load the island resources?";

pub(super) fn publish_base(store: &Store, required: bool) -> Result<ReleaseId> {
    publish(store, required, "plain", None)
}

// A language entry changes the base ZIP. A vanilla sound alias changes
// only the optional audio ZIP, with no synthetic hashes or hand-built manifest.
pub(super) fn publish(
    store: &Store,
    required: bool,
    label: &str,
    audio: Option<&str>,
) -> Result<ReleaseId> {
    let release = ReleaseId::generate();
    let mut files = BTreeMap::from([(
        "assets/test/lang/en_us.json".into(),
        serde_json::to_vec(&serde_json::json!({"test.label": label}))?,
    )]);
    let mut layers = Vec::new();
    if let Some(name) = audio {
        files.insert(
            "assets/test/sounds.json".into(),
            serde_json::to_vec(&serde_json::json!({
                "bell": {"sounds":[{"name":name, "type":"event"}]}
            }))?,
        );
        layers.push(OptionalLayer {
            name: "audio".into(),
            dependencies: vec!["base".into()],
            assets: LayerAssets::Audio,
        });
    }
    let build = compile(
        &ContentSet::default(),
        store.blobs(),
        CompileOptions {
            overlays: &[Overlay {
                files,
                ..Overlay::default()
            }],
            required,
            layers: &layers,
            ..CompileOptions::new(TARGET)
        },
    )?;
    let host = PackHost::new(store.clone());
    host.stage("test", release, &build)?;
    host.publish("test", release, TARGET)?;
    Ok(release)
}

fn backend(name: &str, server: &RunningEngine, release: ReleaseId) -> Backend {
    Backend {
        release: Some(release.to_string()),
        ..Backend::ready(name, 1, server.local_addr(), 20)
    }
}

#[derive(Clone, Default)]
struct Events(Arc<Mutex<Vec<PackEvent>>>);

impl Events {
    fn all(&self) -> Vec<PackEvent> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn activations(&self, player: Uuid, release: ReleaseId) -> usize {
        self.all()
            .iter()
            .filter(|e| e.player == player && e.change == Change::Action(Action::Activate(release)))
            .count()
    }
}

async fn serve(
    key: String,
    store: &Store,
    routes: Vec<Backend>,
    base: PublicBaseUrl,
    deadline: Duration,
) -> Result<(Edge, DirectoryPublisher, Events)> {
    serve_with(key, store, routes, base, deadline, |proxy, _| proxy).await
}

async fn serve_with(
    key: String,
    store: &Store,
    routes: Vec<Backend>,
    base: PublicBaseUrl,
    deadline: Duration,
    configure: impl FnOnce(Proxy, &mut PackConfig) -> Proxy,
) -> Result<(Edge, DirectoryPublisher, Events)> {
    let (publisher, directory) = DirectoryPublisher::new(Snapshot::new(1, routes)?);
    let events = Events::default();
    let history = events.clone();
    let mut packs = PackConfig::new(PackHost::new(store.clone()), "test", base);
    packs.timeout = deadline;
    packs.prompt = Some(PROMPT.into());
    packs.observe = Some(Arc::new(move |event| {
        history
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(event);
    }));
    let config = ProxyConfig {
        compression_threshold: 1,
        ..offline()
    };
    let listener = TcpListener::bind(config.listen).await?;
    let proxy = Proxy::new(
        config,
        key,
        Arc::new(directory),
        Arc::new(Sessions::default()),
    )
    .await?;
    let proxy = configure(proxy, &mut packs).with_packs(packs)?;
    Ok((launch(listener, proxy)?, publisher, events))
}

fn script(name: &str, pack_responses: Vec<Vec<Status>>) -> BotOptions {
    BotOptions {
        pack_responses,
        ..BotOptions::named(name)
    }
}

async fn push(bot: &mut Bot, play: bool) -> Result<Arc<Push>> {
    let event = bot
        .wait_for(|event| matches!(event, BotEvent::PackPush { .. }), WAIT)
        .await?;
    let BotEvent::PackPush { pack, in_play } = event else {
        return Err("missing push".into());
    };
    assert_eq!(in_play, play);
    assert_eq!(pack.prompt.as_deref(), Some(PROMPT));
    Ok(pack)
}

async fn pop(bot: &mut Bot, play: bool, id: Uuid) -> Result {
    let event = bot
        .wait_for(
            |event| matches!(event, BotEvent::PackPop { .. } | BotEvent::PackPush { .. }),
            WAIT,
        )
        .await?;
    assert_eq!(
        event,
        BotEvent::PackPop {
            in_play: play,
            uuid: Some(id)
        }
    );
    Ok(())
}

// The next world's first position bounds the packet trace, even on a slow client.
async fn pack_changes_until_join(bot: &mut Bot) -> Result<Vec<BotEvent>> {
    let mut changes = Vec::new();
    bot.wait_for(
        |event| {
            if matches!(event, BotEvent::PackPop { .. } | BotEvent::PackPush { .. }) {
                changes.push(event.clone());
            }
            matches!(event, BotEvent::Reconfigured { .. })
        },
        WAIT,
    )
    .await?;
    Ok(changes)
}

async fn gate(
    server: &RunningEngine,
    bot: &Bot,
    check: impl Fn(&Gate) -> bool,
) -> Result<Arc<Gate>> {
    Ok(timeout(WAIT, async {
        loop {
            if let Some(snapshot) = server.pack_gate(PlayerId(bot.uuid()))
                && check(&snapshot)
            {
                return snapshot;
            }
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await?)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn configuration_confirms_the_hosted_zip_once_per_connection() -> Result {
    forwarded(async |server, key| {
        let root = tempfile::tempdir()?;
        let store = Store::open(root.path())?;
        let release = publish_base(&store, true)?;
        let host = PackHost::new(store.clone());
        let published = host.get("test", release, TARGET)?;
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let base: PublicBaseUrl = format!("http://{}", listener.local_addr()?).parse()?;
        let router = atoll_api::packs::router(host, Default::default());
        let downloads = tokio::spawn(async move {
            axum::serve(
                listener,
                router.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await
        });
        let (edge, _directory, events) = serve(
            key,
            &store,
            vec![backend("lobby", server, release)],
            base.clone(),
            WAIT,
        )
        .await?;
        let options = script(
            "Viewer",
            vec![vec![
                Status::Accepted,
                Status::Downloaded,
                Status::Accepted,
                Status::Loaded,
                Status::Loaded,
            ]],
        );
        let mut bot = Bot::connect(edge.addr, options.clone()).await?;
        let offer = push(&mut bot, false).await?;
        let layer = &published.packs[0];
        assert!(offer.required && !offer.uuid.is_nil());
        assert_eq!(offer.sha1, layer.sha1);
        assert_eq!(offer.url, base.pack_url(layer.pack.blake3));
        let zip = reqwest::get(&offer.url)
            .await?
            .error_for_status()?
            .bytes()
            .await?;
        assert_eq!(atoll_store::BlobId::digest(&zip), layer.pack.blake3);
        let first = gate(server, &bot, |g| g.base_usable(release)).await?;
        assert_eq!(first.layers[0].uuid, offer.uuid);
        let reports = events.all();
        let applied = reports
            .iter()
            .position(|e| e.change == Change::Response(offer.uuid, Response::Loaded))
            .ok_or("no load")?;
        assert!(
            reports[..applied]
                .iter()
                .all(|e| !matches!(e.change, Change::Action(Action::Activate(_))))
        );
        assert!(
            reports
                .iter()
                .all(|e| e.offer.session == first.session && e.offer.phase == Phase::Configuration)
        );
        assert_eq!(events.activations(bot.uuid(), release), 1);
        bot.disconnect().await?;
        timeout(WAIT, async {
            while !server.online_players().is_empty() {
                sleep(Duration::from_millis(5)).await;
            }
        })
        .await?;
        let mut rejoined = Bot::connect(edge.addr, options).await?;
        let other = push(&mut rejoined, false).await?;
        // The client finds its earlier download under this ID.
        assert_eq!(other.uuid, offer.uuid);
        let current = gate(server, &rejoined, |g| g.ready).await?;
        assert_ne!(first.session, current.session);
        assert_eq!(events.activations(rejoined.uuid(), release), 2);
        rejoined.disconnect().await?;
        downloads.abort();
        Ok(())
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn each_player_downloads_from_the_name_they_typed() -> Result {
    forwarded(async |server, key| {
        let root = tempfile::tempdir()?;
        let store = Store::open(root.path())?;
        let release = publish_base(&store, true)?;
        let digest = PackHost::new(store.clone())
            .get("test", release, TARGET)?
            .packs[0]
            .pack
            .blake3;
        let (edge, _directory, _) = serve_with(
            key,
            &store,
            vec![backend("lobby", server, release)],
            "https://shared.example.org".parse()?,
            WAIT,
            |proxy, packs| {
                packs.player_port = Some(8081);
                proxy
            },
        )
        .await?;
        let join = async |name: &str, host: &str| -> Result<String> {
            let options = BotOptions {
                host: Some(host.into()),
                ..script(name, vec![vec![Status::Loaded]])
            };
            let mut bot = Bot::connect(edge.addr, options).await?;
            let url = push(&mut bot, false).await?.url.clone();
            bot.disconnect().await?;
            Ok(url)
        };
        let (first, second, third) = tokio::join!(
            join("First", "Home.Example.org."),
            join("Second", "203.0.113.7\0FML3\0"),
            join("Third", "user@evil.example/x"),
        );
        let url = |host| format!("http://{host}:8081/packs/{digest}.zip");
        assert_eq!(first?, url("home.example.org"));
        assert_eq!(second?, url("203.0.113.7"));
        assert_eq!(third?, url("127.0.0.1"));
        Ok(())
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pack_application_outlasts_normal_hold_and_decline_frees_the_last_seat() -> Result {
    use atoll_control::admission::Authority;
    use atoll_routing::seats::Limits;
    use atoll_types::Timestamp;
    use std::sync::atomic::{AtomicU64, Ordering};

    forwarded(async |server, key| {
        let root = tempfile::tempdir()?;
        let store = Store::open(root.path())?;
        let release = publish_base(&store, true)?;
        let start = Timestamp::now();
        let clock = Arc::new(AtomicU64::new(0));
        let offset = clock.clone();
        let authority = Authority::local(
            Limits {
                connections: 1,
                hold_seconds: 1,
                reconnect_seconds: 0,
                ..Limits::default()
            },
            move || {
                start
                    .checked_add(Duration::from_secs(offset.load(Ordering::SeqCst)))
                    .unwrap_or(start)
            },
        );
        let (edge, _directory, events) = serve_with(
            key,
            &store,
            vec![backend("lobby", server, release)],
            Default::default(),
            WAIT,
            |proxy, packs| {
                let history = packs.observe.take();
                // Advance the authority past ordinary expiry between the
                // authenticated client's acceptance and its final report.
                packs.observe = Some(Arc::new(move |event| {
                    if matches!(event.change, Change::Response(_, Response::Accepted)) {
                        clock.fetch_add(2, Ordering::SeqCst);
                    }
                    if let Some(record) = &history {
                        record(event);
                    }
                }));
                proxy.with_authority(authority.clone())
            },
        )
        .await?;
        let rejected = script("Decline", vec![vec![Status::Accepted, Status::Declined]]);
        assert!(matches!(
            Bot::connect(edge.addr, rejected).await,
            Err(BotError::Disconnected(_))
        ));
        timeout(WAIT, async {
            while !authority.inspect()?.reservations.is_empty() {
                tokio::task::yield_now().await;
            }
            Result::Ok(())
        })
        .await??;
        let options = script(
            "Applied",
            vec![vec![Status::Accepted, Status::Downloaded, Status::Loaded]],
        );
        let bot = Bot::connect(edge.addr, options).await?;
        gate(server, &bot, |g| g.base_usable(release)).await?;
        timeout(WAIT, async {
            while authority.inspect()?.occupied != 1 {
                tokio::task::yield_now().await;
            }
            Result::Ok(())
        })
        .await??;
        let view = authority.inspect()?;
        assert_eq!(
            (view.held, view.occupied, view.reservations.len()),
            (0, 1, 1)
        );
        assert!(view.reservations[0].age_seconds >= 2);
        assert_eq!(events.activations(bot.uuid(), release), 1);
        bot.disconnect().await?;
        Ok(())
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn required_failures_and_silence_never_reach_the_world() -> Result {
    forwarded(async |server, key| {
        let root = tempfile::tempdir()?;
        let store = Store::open(root.path())?;
        let release = publish_base(&store, true)?;
        let (edge, _directory, events) = serve(
            key,
            &store,
            vec![backend("lobby", server, release)],
            Default::default(),
            Duration::from_millis(450),
        )
        .await?;
        for (index, (scripted, terminal)) in [
            (vec![Status::Declined], Response::Declined),
            (vec![Status::InvalidUrl], Response::InvalidUrl),
            (vec![Status::FailedDownload], Response::FailedDownload),
            (vec![Status::FailedReload], Response::FailedReload),
            (vec![Status::Discarded], Response::Discarded),
            (vec![Status::Unknown(79)], Response::Unknown(79)),
            (
                vec![Status::Accepted, Status::Downloaded],
                Response::Timeout,
            ),
            (vec![], Response::Timeout),
        ]
        .into_iter()
        .enumerate()
        {
            let name = format!("Failed{index}");
            let id = Profile::offline(&name).id;
            let result = Bot::connect(edge.addr, script(&name, vec![scripted])).await;
            let Err(BotError::Disconnected(reason)) = result else {
                return Err("required failure must send a configuration disconnect".into());
            };
            let packet = atoll_wire::packs::disconnect(terminal == Response::Declined, false)?;
            assert_eq!(
                atoll_wire::decode_config(&packet)?,
                atoll_wire::ConfigPacket::Disconnect(reason)
            );
            assert!(server.online_players().is_empty());
            assert_eq!(events.activations(id, release), 0);
            let reports = events.all();
            assert!(reports.iter().any(|e| e.player == id
                && matches!(e.change, Change::Response(_, value) if value == terminal)));
            assert!(
                reports
                    .iter()
                    .any(|e| e.player == id && matches!(e.change, Change::Action(Action::Pop(_))))
            );
        }
        Ok(())
    })
    .await
}

// A managed server changes its phase when the first player connects. Until its
// next heartbeat the directory shows it as not ready, which can be the moment
// in which a slow client has loaded the pack.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_destination_between_two_reports_keeps_the_player_who_loaded_its_pack() -> Result {
    forwarded(async |first, key| {
        let root = tempfile::tempdir()?;
        let second = forwarded_engine(
            &root.path().join("second"),
            &key,
            Ipv4Addr::LOCALHOST.into(),
        )
        .await?;
        let store = Store::open(root.path().join("catalog"))?;
        let a = publish_base(&store, true)?;
        let b = publish(&store, true, "updated", None)?;
        let view = |ready| {
            vec![
                backend("first", first, a),
                Backend {
                    ready,
                    ..backend("second", &second, b)
                },
            ]
        };
        let (edge, mut directory, _) =
            serve(key, &store, view(true), Default::default(), WAIT).await?;
        // The second pack is loaded while its server has no matching report.
        let options = BotOptions {
            pack_delay: Duration::from_millis(600),
            ..script(
                "Patient",
                vec![vec![Status::Loaded], vec![Status::Accepted, Status::Loaded]],
            )
        };
        let mut bot = Bot::connect(edge.addr, options).await?;
        let old = push(&mut bot, false).await?;
        // Both lobbies are equal. Start on the first one.
        if first.online_players().is_empty() {
            return Err("the player started on the other server".into());
        }
        gate(first, &bot, |g| g.base_usable(a)).await?;
        let id = bot.uuid();
        let (moved, watched) =
            tokio::join!(timeout(WAIT, edge.switches.switch(id, "second")), async {
                pop(&mut bot, false, old.uuid).await?;
                push(&mut bot, false).await?;
                directory.replace(Snapshot::new(2, view(false))?)?;
                sleep(Duration::from_millis(900)).await;
                directory.replace(Snapshot::new(3, view(true))?)?;
                switched(&mut bot, &second).await
            });
        moved??;
        watched?;
        assert!(first.online_players().is_empty());
        bot.disconnect().await?;
        Ok(())
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn switches_preserve_the_base_and_replace_only_the_changed_suffix() -> Result {
    forwarded(async |first, key| {
        let root = tempfile::tempdir()?;
        let second = forwarded_engine(
            &root.path().join("second"),
            &key,
            Ipv4Addr::LOCALHOST.into(),
        )
        .await?;
        let store = Store::open(root.path().join("catalog"))?;
        let a = publish(&store, true, "same", Some("minecraft:entity.cat.purr"))?;
        let b = publish(&store, true, "same", Some("minecraft:entity.cat.hiss"))?;
        let common = backend("second", &second, a);
        let (edge, mut directory, events) = serve(
            key,
            &store,
            vec![backend("first", first, a), common.clone()],
            Default::default(),
            WAIT,
        )
        .await?;
        let options = script(
            "Switcher",
            vec![
                vec![Status::Loaded],
                vec![Status::Loaded],
                vec![Status::Declined],
            ],
        );
        let mut bot = Bot::connect(edge.addr, options).await?;
        let base = push(&mut bot, false).await?;
        let audio = push(&mut bot, false).await?;
        assert!(base.required && !audio.required);
        let initial = gate(first, &bot, |g| g.usable(a, "audio")).await?;
        timeout(WAIT, edge.switches.switch(bot.uuid(), "second")).await??;
        switched(&mut bot, &second).await?;
        let reused = gate(&second, &bot, |g| g.usable(a, "audio")).await?;
        assert_eq!(initial, reused);
        assert_eq!(events.activations(bot.uuid(), a), 1);
        assert_eq!(
            events
                .all()
                .iter()
                .filter(|e| matches!(e.change, Change::Action(Action::Push(_))))
                .count(),
            2
        );

        directory.replace(Snapshot::new(2, vec![backend("first", first, b), common])?)?;
        timeout(WAIT, edge.switches.switch(bot.uuid(), "first")).await??;
        pop(&mut bot, false, audio.uuid).await?;
        let replacement = push(&mut bot, false).await?;
        assert!(!replacement.required);
        assert_ne!(audio.uuid, replacement.uuid);
        assert_ne!(audio.sha1, replacement.sha1);
        switched(&mut bot, first).await?;
        let changed = gate(first, &bot, |g| g.base_usable(b)).await?;
        assert_eq!(changed.layers[0].uuid, base.uuid);
        assert!(!changed.usable(b, "audio"));
        assert!(
            events
                .all()
                .iter()
                .any(|e| e.change == Change::Action(Action::Fallback(replacement.uuid)))
        );
        assert_eq!(events.activations(bot.uuid(), b), 1);
        bot.disconnect().await?;
        second.shutdown().await?;
        Ok(())
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_required_replacement_blocks_switch_completion_until_loaded() -> Result {
    forwarded(async |first, key| {
        let root = tempfile::tempdir()?;
        let second = forwarded_engine(
            &root.path().join("second"),
            &key,
            Ipv4Addr::LOCALHOST.into(),
        ).await?;
        let store = Store::open(root.path().join("catalog"))?;
        let a = publish_base(&store, true)?;
        let b = publish(&store, true, "second", None)?;
        let (edge, _directory, events) = serve(
            key,
            &store,
            vec![backend("first", first, a), backend("second", &second, b)],
            Default::default(),
            Duration::from_secs(1),
        ).await?;
        let mut bot = Bot::connect(
            edge.addr,
            script("Pending", vec![vec![Status::Loaded], vec![Status::Accepted, Status::Downloaded]]),
        ).await?;
        let initial = push(&mut bot, false).await?;
        gate(first, &bot, |g| g.base_usable(a)).await?;
        let request = edge.switches.switch(bot.uuid(), "second");
        tokio::pin!(request);
        let next = tokio::select! {
            done = &mut request => return Err(format!("switch ended before offer: {done:?}").into()),
            pack = async {
                pop(&mut bot, false, initial.uuid).await?;
                push(&mut bot, false).await
            } => pack?,
        };
        assert!(next.required && next.sha1 != initial.sha1);
        assert!(second.online_players().is_empty());
        assert_eq!(timeout(WAIT, request).await?, Err(atoll_proxy::SwitchError::Unavailable));
        assert!(second.online_players().is_empty());
        assert_eq!(events.activations(bot.uuid(), b), 0);
        assert!(events.all().iter().any(|e| {
            e.offer.release == b && e.change == Change::Response(next.uuid, Response::Timeout)
        }));
        second.shutdown().await?;
        Ok(())
    }).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn loaded_custom_blocks_return_from_fallback_after_the_new_pack_applies() -> Result {
    use atoll_wire::blocks::ChunkColumn;

    forwarded(async |server, key| {
        let root = tempfile::tempdir()?;
        let store = Store::open(root.path())?;
        let before = publish_base(&store, true)?;
        let after = publish(&store, true, "updated", None)?;
        let mut blocks = crate::blocks::blocks(true, false)?;
        blocks.release = Some(before);
        server.install_blocks(blocks)?;
        let (edge, mut directory, _) = serve(
            key,
            &store,
            vec![backend("lobby", server, before)],
            Default::default(),
            WAIT,
        )
        .await?;
        let mut bot = Bot::connect(edge.addr, BotOptions {
            observe_chunks: true,
            ..script("Builder", vec![vec![Status::Loaded]])
        }).await?;
        gate(server, &bot, |g| g.base_usable(before)).await?;
        let [px, y, pz] = bot.position().map(|n| n.floor() as i32);
        let (x, z) = (px.div_euclid(16), pz.div_euclid(16));
        let here = |e: &BotEvent| matches!(e, BotEvent::Chunk {position, ..} if *position == [x,z]);
        bot.wait_for(here, WAIT).await?;
        let dx = if px.rem_euclid(16) < 8 { 2 } else { -2 };
        let at = [px + dx, y, pz];
        server.set_custom_blocks(vec![(at, Some(crate::blocks::lamp()))]).await?;
        let carrier = server.loaded_block_state(at).ok_or("missing block")?;
        assert_ne!(carrier, 1);
        bot.wait_for(
            |e| matches!(e, BotEvent::BlocksChanged { states, .. } if states.contains(&(at, carrier))),
            WAIT,
        ).await?;
        let switch = server.repin_blocks(after);
        server.commands().try_enqueue(move |_| switch())?.wait().await?;
        // A batch already framed for the previous gate can arrive after
        // the block update. Wait for the actual transition on this socket.
        let wait_cell = async |bot: &mut Bot, expected: u16| -> Result {
            timeout(WAIT, async {
                loop {
                    let BotEvent::Chunk { packet, .. } = bot.wait_for(here, WAIT).await? else {
                        return Err("missing chunk".into());
                    };
                    let local = |v: i32| v.rem_euclid(16) as usize;
                    let state = ChunkColumn::decode(&packet[1..])?
                        .get(local(at[0]), y, local(at[2]), -64)
                        .ok_or("missing block")?;
                    if state == expected {
                        return Ok::<_, Box<dyn Error>>(());
                    }
                }
            }).await?
        };
        wait_cell(&mut bot, 1).await?;
        // The click resends the cell after playing its optional effect. A
        // viewer still on the previous pack must see only the fallback.
        let click = |e: &BotEvent| matches!(e, BotEvent::Sound { name, .. } if name == "port:click");
        bot.use_item_on(at, 1).await?;
        let event = bot.wait_for(
            |e| click(e) || matches!(e, BotEvent::BlocksChanged { states, .. } if states.contains(&(at, 1))),
            WAIT,
        ).await?;
        assert!(!click(&event));
        directory.replace(Snapshot::new(2, vec![backend("lobby", server, after)])?)?;
        let pack = push(&mut bot, true).await?;
        bot.respond_pack(pack.uuid, Status::Loaded).await?;
        gate(server, &bot, |g| g.base_usable(after)).await?;
        wait_cell(&mut bot, carrier).await?;
        bot.use_item_on(at, 2).await?;
        bot.wait_for(click, WAIT).await?;
        assert_eq!(server.loaded_block_state(at), Some(carrier));
        bot.disconnect().await?;
        Ok(())
    }).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_registry_change_waits_for_a_heartbeat_and_reuses_the_applied_pack() -> Result {
    forwarded(async |server, key| {
        let root = tempfile::tempdir()?;
        let store = Store::open(root.path())?;
        let before = publish_base(&store, true)?;
        let after = publish_base(&store, true)?;
        let (edge, mut directory, events) = serve(
            key,
            &store,
            vec![backend("lobby", server, before)],
            Default::default(),
            WAIT,
        )
        .await?;
        let mut bot =
            Bot::connect(edge.addr, script("Registry", vec![vec![Status::Loaded]])).await?;
        let applied = push(&mut bot, false).await?;
        let first = gate(server, &bot, |g| g.base_usable(before)).await?;

        let mut next = backend("lobby", server, after);
        next.ready = false;
        directory.replace(Snapshot::new(2, vec![next.clone()])?)?;
        // Pack responses consume any pending directory update before the
        // chat barrier. This one cannot activate the unconfirmed release.
        bot.respond_pack(applied.uuid, Status::Loaded).await?;
        chat_echo(&mut bot, "waiting").await?;
        assert_eq!(events.activations(bot.uuid(), after), 0);
        next.ready = true;
        directory.replace(Snapshot::new(3, vec![next])?)?;
        let current = gate(server, &bot, |g| g.base_usable(after)).await?;
        assert_eq!(current.session, first.session);
        assert!(current.revision > first.revision);
        assert_eq!(current.layers, first.layers);
        chat_echo(&mut bot, "updated").await?;
        assert_eq!(events.activations(bot.uuid(), after), 1);
        assert!(!events.all().iter().any(|e| {
            e.phase == Phase::Play
                && matches!(e.change, Change::Action(Action::Push(_) | Action::Pop(_)))
        }));
        bot.disconnect().await?;
        Ok(())
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_slow_live_catalog_lookup_keeps_forwarding_and_cannot_offer_a_superseded_pin() -> Result {
    forwarded(async |server, key| {
        let root = tempfile::tempdir()?;
        let store = Store::open(root.path())?;
        let initial = publish_base(&store, true)?;
        let slow = ReleaseId::generate();
        let latest = publish(&store, true, "latest", None)?;
        let started = Arc::new(tokio::sync::Notify::new());
        let reading = Arc::clone(&started);
        let (resume, wait) = std::sync::mpsc::channel();
        let wait = Mutex::new(wait);
        let (edge, mut directory, events) = serve_with(
            key,
            &store,
            vec![backend("lobby", server, initial)],
            Default::default(),
            WAIT * 2,
            |proxy, config| {
                config.packless = Some(Arc::new(move |release| {
                    if release != slow {
                        return false;
                    }
                    reading.notify_one();
                    wait.lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .recv_timeout(WAIT * 3)
                        .is_ok()
                }));
                proxy
            },
        )
        .await?;
        let mut bot = Bot::connect(edge.addr, script("Relay", vec![vec![Status::Loaded]])).await?;
        let first = push(&mut bot, false).await?;
        gate(server, &bot, |g| g.base_usable(initial)).await?;
        directory.replace(Snapshot::new(2, vec![backend("lobby", server, slow)])?)?;
        tokio::time::timeout(WAIT, started.notified()).await?;
        chat_echo(&mut bot, "during lookup").await?;
        directory.replace(Snapshot::new(3, vec![backend("lobby", server, latest)])?)?;
        pop(&mut bot, true, first.uuid).await?;
        let next = push(&mut bot, true).await?;
        resume.send(())?;
        bot.respond_pack(next.uuid, Status::Loaded).await?;
        gate(server, &bot, |g| g.base_usable(latest)).await?;
        assert!(!events.all().iter().any(|e| e.offer.release == slow));
        bot.disconnect().await?;
        Ok(())
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_packless_release_can_gain_lose_and_reoffer_the_first_pack_in_play() -> Result {
    forwarded(async |server, key| {
        let root = tempfile::tempdir()?;
        let store = Store::open(root.path())?;
        let plain = ReleaseId::generate();
        let packed = publish_base(&store, true)?;
        let view =
            |revision, release| Snapshot::new(revision, vec![backend("lobby", server, release)]);
        let (edge, mut directory, events) = serve_with(
            key,
            &store,
            vec![backend("lobby", server, plain)],
            Default::default(),
            WAIT,
            |proxy, config| {
                config.packless = Some(Arc::new(move |release| release == plain));
                proxy
            },
        )
        .await?;
        let mut bot = Bot::connect(edge.addr, script("Artist", vec![])).await?;
        chat_echo(&mut bot, "plain").await?;
        assert!(server.pack_gate(PlayerId(bot.uuid())).is_none());
        directory.replace(view(2, packed)?)?;
        let first = push(&mut bot, true).await?;
        bot.respond_pack(first.uuid, Status::Loaded).await?;
        let applied = gate(server, &bot, |g| g.base_usable(packed)).await?;

        directory.replace(view(3, plain)?)?;
        pop(&mut bot, true, first.uuid).await?;
        let held = gate(server, &bot, |g| g.active().is_none()).await?;
        assert_eq!(held.session, applied.session);
        directory.replace(view(4, packed)?)?;
        let again = push(&mut bot, true).await?;
        assert_eq!(first.sha1, again.sha1);
        assert_ne!(first.uuid, again.uuid);
        bot.respond_pack(first.uuid, Status::Loaded).await?;
        chat_echo(&mut bot, "old reply").await?;
        assert!(
            server
                .pack_gate(PlayerId(bot.uuid()))
                .is_some_and(|g| !g.base_usable(packed))
        );
        bot.respond_pack(again.uuid, Status::Loaded).await?;
        let resumed = gate(server, &bot, |g| g.base_usable(packed)).await?;
        assert_eq!(resumed.session, applied.session);
        chat_echo(&mut bot, "resumed").await?;
        assert_eq!(events.activations(bot.uuid(), packed), 1);
        assert!(events.all().iter().any(|e| e.change == Change::Resume));
        bot.disconnect().await?;
        Ok(())
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_replacement_is_per_viewer_and_a_failed_reload_enters_limbo() -> Result {
    forwarded(async |server, key| {
        let root = tempfile::tempdir()?;
        let store = Store::open(root.path())?;
        let a = publish_base(&store, true)?;
        let b = publish(&store, true, "updated", None)?;
        let view =
            |revision, release| Snapshot::new(revision, vec![backend("lobby", server, release)]);
        let authority = atoll_control::admission::Authority::standalone();
        let (edge, mut directory, events) = serve_with(
            key,
            &store,
            vec![backend("lobby", server, a)],
            Default::default(),
            WAIT,
            |proxy, _| proxy.with_authority(authority.clone()),
        )
        .await?;
        let mut fast = Bot::connect(edge.addr, script("Early", vec![vec![Status::Loaded]])).await?;
        let old = push(&mut fast, false).await?;
        let mut slow = Bot::connect(edge.addr, script("Late", vec![vec![Status::Loaded]])).await?;
        let other = push(&mut slow, false).await?;
        assert_eq!(old.uuid, other.uuid);
        let before = gate(server, &fast, |g| g.base_usable(a)).await?;
        directory.replace(view(2, b)?)?;
        pop(&mut fast, true, old.uuid).await?;
        let next = push(&mut fast, true).await?;
        pop(&mut slow, true, other.uuid).await?;
        let delayed = push(&mut slow, true).await?;
        assert_eq!(next.uuid, delayed.uuid);
        assert_ne!(next.uuid, old.uuid);
        assert_ne!(next.sha1, old.sha1);
        assert!(next.required);
        let held = gate(server, &fast, |g| g.release == b && !g.ready).await?;
        assert_eq!(held.active(), None);
        assert!(!held.base_usable(a));
        assert!(held.revision > before.revision);
        for id in [old.uuid, Uuid::nil()] {
            fast.respond_pack(id, Status::Loaded).await?;
        }
        fast.respond_pack(next.uuid, Status::Downloaded).await?;
        fast.respond_pack(next.uuid, Status::Accepted).await?;
        chat_echo(&mut fast, "ordered").await?;
        assert_eq!(events.activations(fast.uuid(), b), 0);
        fast.respond_pack(next.uuid, Status::Loaded).await?;
        fast.respond_pack(next.uuid, Status::Loaded).await?;
        let active = gate(server, &fast, |g| g.base_usable(b)).await?;
        assert!(active.revision > held.revision);
        assert_eq!(active.session, before.session);
        assert_eq!(events.activations(fast.uuid(), b), 1);
        let late = gate(server, &slow, |g| g.release == b).await?;
        assert!(!late.ready && !late.base_usable(b));
        slow.respond_pack(delayed.uuid, Status::FailedReload)
            .await?;
        pop(&mut slow, true, delayed.uuid).await?;
        slow.wait_for(|event| matches!(event, BotEvent::Reconfigured { .. }), WAIT)
            .await?;
        slow.wait_for(
            |event| matches!(event, BotEvent::SystemMessage(text) if text.contains("Reconnect")),
            WAIT,
        )
        .await?;
        assert_eq!(events.activations(slow.uuid(), b), 0);
        timeout(WAIT, async {
            while server.online_players().len() != 1 {
                sleep(Duration::from_millis(5)).await;
            }
        })
        .await?;
        assert!(server.pack_gate(PlayerId(slow.uuid())).is_none());
        let seats = authority.inspect()?;
        assert_eq!((seats.occupied, seats.held, seats.grants), (1, 0, 0));

        // Reconfirm a historical release with fresh IDs, without repeating
        // initialization. A late success from the replaced stack cannot help.
        directory.replace(view(3, a)?)?;
        pop(&mut fast, true, next.uuid).await?;
        let rollback = push(&mut fast, true).await?;
        assert_eq!(rollback.url, old.url);
        assert_ne!(rollback.uuid, old.uuid);
        fast.respond_pack(old.uuid, Status::Loaded).await?;
        fast.respond_pack(rollback.uuid, Status::Loaded).await?;
        gate(server, &fast, |g| g.base_usable(a)).await?;
        assert_eq!(events.activations(fast.uuid(), a), 1);
        assert_eq!(events.activations(fast.uuid(), b), 1);
        assert!(
            events.all().iter().any(|e| e.offer.release == a
                && e.phase == Phase::Play
                && e.change == Change::Resume)
        );
        slow.disconnect().await?;
        fast.disconnect().await?;
        Ok(())
    })
    .await
}

/// A player declines a pack that is offered while they play. Nobody loses
/// their connection: an optional pack leaves them on the server with the pack
/// they had, a required one moves them to the waiting room.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn declining_during_play_keeps_the_old_pack_or_enters_limbo() -> Result {
    for required in [false, true] {
        forwarded(async |server, key| {
            let root = tempfile::tempdir()?;
            let store = Store::open(root.path())?;
            let a = publish_base(&store, true)?;
            let b = publish(&store, required, "updated", None)?;
            let (edge, mut directory, events) = serve(
                key,
                &store,
                vec![backend("lobby", server, a)],
                Default::default(),
                WAIT,
            )
            .await?;
            let mut bot =
                Bot::connect(edge.addr, script("Refuses", vec![vec![Status::Loaded]])).await?;
            let old = push(&mut bot, false).await?;
            gate(server, &bot, |g| g.base_usable(a)).await?;
            directory.replace(Snapshot::new(2, vec![backend("lobby", server, b)])?)?;
            if required {
                pop(&mut bot, true, old.uuid).await?;
            }
            let next = push(&mut bot, true).await?;
            assert_eq!(next.required, required);
            bot.respond_pack(next.uuid, Status::Declined).await?;
            pop(&mut bot, true, next.uuid).await?;
            if required {
                bot.wait_for(|event| matches!(event, BotEvent::Reconfigured { .. }), WAIT)
                    .await?;
                bot.wait_for(
                    |event| matches!(event, BotEvent::SystemMessage(text) if text.contains("Reconnect")),
                    WAIT,
                )
                .await?;
                assert_eq!(events.activations(bot.uuid(), b), 0);
            } else {
                // Still in play on the same server, without the new pack.
                chat_echo(&mut bot, "still here").await?;
                let current = gate(server, &bot, |g| g.release == b && g.ready).await?;
                assert!(!current.base_usable(b));
                assert!(!events.all().iter().any(|e| {
                    e.change == Change::Action(Action::Pop(old.uuid))
                }));
            }
            bot.disconnect().await?;
            Ok(())
        })
        .await?;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_hud_icons_return_on_each_viewers_own_pack_confirmation() -> Result {
    use atoll_content::{HudCommand, HudHandle, HudHandleId};
    use atoll_pumpkin::{HudContent, HudScope};
    use atoll_wire::hud::HudPacket;

    use crate::hud::{ACTION, COIN, registry, view};

    forwarded(async |server, key| {
        let root = tempfile::tempdir()?;
        let store = Store::open(root.path())?;
        let before = publish_base(&store, true)?;
        let after = publish(&store, true, "updated", None)?;
        let (edge, mut directory, _) = serve(
            key,
            &store,
            vec![backend("lobby", server, before)],
            Default::default(),
            WAIT,
        )
        .await?;
        let content = HudContent {
            release: Some(before),
            registry: Arc::new(registry()?),
            direct_pack: false,
        };
        let huds = server.install_huds(content.clone())?;
        let mut fast = Bot::connect(edge.addr, script("Early", vec![vec![Status::Loaded]])).await?;
        let mut slow = Bot::connect(edge.addr, script("Late", vec![vec![Status::Loaded]])).await?;
        let icon = |e: &BotEvent| {
            matches!(e, BotEvent::Hud(HudPacket::ActionBar(t)) if t.contains(COIN) && t.contains("Coins 2"))
        };
        let mut handles = Vec::new();
        for bot in [&mut fast, &mut slow] {
            gate(server, bot, |g| g.base_usable(before)).await?;
            let viewer = PlayerId(bot.uuid());
            let handle = HudHandle {
                viewer,
                scope: huds.open_scope(viewer, HudScope::Server)?,
                id: HudHandleId::generate(),
            };
            huds.apply(HudCommand::Create {
                handle,
                view: view(before, ACTION, "en", 2),
            })?;
            bot.wait_for(icon, WAIT).await?;
            handles.push(handle);
        }

        // The server switches first. Neither player has the next font yet.
        let running = huds.clone();
        server
            .commands()
            .try_enqueue(move |_| {
                running.replace(HudContent {
                    release: Some(after),
                    ..content
                });
            })?
            .wait()
            .await?;
        for bot in [&mut fast, &mut slow] {
            bot.wait_for(
                |e| matches!(e, BotEvent::Hud(HudPacket::ActionBar(t)) if t == "Coins 2"),
                WAIT,
            )
            .await?;
        }

        directory.replace(Snapshot::new(2, vec![backend("lobby", server, after)])?)?;
        let early = push(&mut fast, true).await?;
        let late = push(&mut slow, true).await?;
        fast.respond_pack(early.uuid, Status::Loaded).await?;
        fast.wait_for(icon, WAIT).await?;
        assert_eq!(huds.shown(PlayerId(slow.uuid()))[0].text, "Coins 2");
        slow.respond_pack(late.uuid, Status::Loaded).await?;
        slow.wait_for(icon, WAIT).await?;
        for handle in handles {
            assert_eq!(huds.shown(handle.viewer)[0].handle, handle);
        }
        fast.disconnect().await?;
        slow.disconnect().await?;
        Ok(())
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn actors_require_the_optional_base_on_each_connection() -> Result {
    use atoll_model::{RigNode, RuntimeDisplay, RuntimeRig, rig::Rig};
    use atoll_pumpkin::actors::ActorSpec;

    forwarded(async |server, key| {
        let root = tempfile::tempdir()?;
        let store = Store::open(root.path())?;
        let release = publish_base(&store, false)?;
        let (edge, mut directory, _events) = serve(
            key,
            &store,
            vec![backend("lobby", server, release)],
            Default::default(),
            WAIT,
        )
        .await?;
        let mut applied =
            Bot::connect(edge.addr, script("Applied", vec![vec![Status::Loaded]])).await?;
        let mut declined =
            Bot::connect(edge.addr, script("Declined", vec![vec![Status::Accepted]])).await?;
        let offer = push(&mut declined, false).await?;
        let initial = gate(server, &declined, |g| g.ready).await?;
        declined.respond_pack(offer.uuid, Status::Declined).await?;
        pop(&mut declined, true, offer.uuid).await?;
        let fallback = gate(server, &declined, |g| g.revision > initial.revision).await?;
        assert_eq!(fallback.active(), Some(release));
        assert!(!fallback.base_usable(release));
        gate(server, &applied, |g| g.base_usable(release)).await?;
        // Menus draw custom models only for the player who has the pack.
        let (menus, _events) = server.install_menus();
        let sees = |bot: &Bot, release| menus.sees_pack(PlayerId(bot.uuid()), release);
        assert!(sees(&applied, Some(release)));
        assert!(!sees(&declined, Some(release)));
        assert!(!sees(&applied, Some(ReleaseId::generate())));
        assert!(!sees(&applied, None));

        let rig = Rig::new(RuntimeRig {
            nodes: vec![RigNode {
                id: "bone:body".into(),
                parent: None,
                pivot: [0.; 3],
                rotation: [0.; 3],
                display: Some(RuntimeDisplay {
                    item_model: "test:rig/body".parse()?,
                    scale: 1.,
                    compensation: 1.,
                }),
            }],
        })?;
        let actors = server.actors();
        let spec = ActorSpec::new(Arc::new(rig), vec![], applied.position());
        let gated = actors.spawn(ActorSpec {
            release: Some(release),
            ..spec.clone()
        })?;
        let display = |event: &BotEvent| {
            matches!(
                event,
                BotEvent::DisplaySpawned { .. } | BotEvent::DisplayData { .. }
            )
        };
        let gated_id = actors.display_entities(gated)?[0];
        assert!(matches!(
            applied.wait_for(display, WAIT).await?,
            BotEvent::DisplaySpawned { entity_id, .. } if entity_id == gated_id
        ));

        // Same anchor and range. The first display on the declined connection
        // must be this later, ungated actor, including its initial metadata.
        let public = actors.spawn(spec)?;
        let public_id = actors.display_entities(public)?[0];
        assert!(matches!(
            declined.wait_for(display, WAIT).await?,
            BotEvent::DisplaySpawned { entity_id, .. } if entity_id == public_id
        ));
        assert!(matches!(
            declined.wait_for(display, WAIT).await?,
            BotEvent::DisplayData { entity_id, .. } if entity_id == public_id
        ));
        // The same actor follows a new pin without losing its logical or
        // entity identity. It vanishes until this connection has the pack.
        let next = publish(&store, false, "updated", None)?;
        let held = actors.clone();
        server
            .commands()
            .try_enqueue(move |_| held.repin(release, next))?
            .wait()
            .await?;
        applied
            .wait_for(
                |event| matches!(event, BotEvent::EntitiesRemoved(ids) if ids.contains(&gated_id)),
                WAIT,
            )
            .await?;
        directory.replace(Snapshot::new(2, vec![backend("lobby", server, next)])?)?;
        let offered = push(&mut applied, true).await?;
        applied.respond_pack(offered.uuid, Status::Loaded).await?;
        gate(server, &applied, |g| g.base_usable(next)).await?;
        applied
            .wait_for(
                |event| matches!(event, BotEvent::DisplaySpawned { entity_id, .. } if *entity_id == gated_id),
                WAIT,
            )
            .await?;
        assert_eq!(actors.display_entities(gated)?[0], gated_id);
        assert_eq!(actors.display_entities(public)?[0], public_id);
        applied.disconnect().await?;
        declined.disconnect().await?;
        Ok(())
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn optional_replies_cross_finish_and_silence_reverts_to_vanilla() -> Result {
    forwarded(async |server, key| {
        let root = tempfile::tempdir()?;
        let store = Store::open(root.path())?;
        let release = publish_base(&store, false)?;
        let (edge, _directory, events) = serve(
            key,
            &store,
            vec![backend("lobby", server, release)],
            Default::default(),
            Duration::from_secs(2),
        )
        .await?;
        for (index, status) in [
            Some(Status::Loaded),
            Some(Status::Declined),
            Some(Status::InvalidUrl),
            Some(Status::FailedDownload),
            Some(Status::FailedReload),
            Some(Status::Discarded),
            Some(Status::Unknown(79)),
            None,
        ]
        .into_iter()
        .enumerate()
        {
            let mut bot = Bot::connect(
                edge.addr,
                script(&format!("Optional{index}"), vec![vec![Status::Accepted]]),
            )
            .await?;
            let base = push(&mut bot, false).await?;
            assert!(!base.required);
            let initial = gate(server, &bot, |g| g.ready).await?;
            assert!(!initial.base_usable(release));
            if let Some(status) = status {
                bot.respond_pack(base.uuid, status).await?;
            }
            let change = if status == Some(Status::Loaded) {
                Action::Refresh(base.uuid)
            } else {
                pop(&mut bot, true, base.uuid).await?;
                Action::Fallback(base.uuid)
            };
            let current = gate(server, &bot, |g| g.revision > initial.revision).await?;
            assert_eq!(current.base_usable(release), status == Some(Status::Loaded));
            assert_eq!(events.activations(bot.uuid(), release), 1);
            assert!(
                events
                    .all()
                    .iter()
                    .any(|e| e.offer.phase == Phase::Configuration
                        && e.phase == Phase::Play
                        && e.change == Change::Action(change))
            );
            bot.disconnect().await?;
        }
        Ok(())
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn superseding_a_pending_replacement_and_removing_the_pin_withdraws_stale_assets() -> Result {
    forwarded(async |server, key| {
        let root = tempfile::tempdir()?;
        let store = Store::open(root.path())?;
        let a = publish_base(&store, true)?;
        let b = publish(&store, true, "second", None)?;
        let c = publish(&store, true, "third", None)?;
        let view =
            |revision, release| Snapshot::new(revision, vec![backend("lobby", server, release)]);
        let (edge, mut directory, events) = serve(
            key,
            &store,
            vec![backend("lobby", server, a)],
            Default::default(),
            WAIT,
        )
        .await?;
        let mut bot =
            Bot::connect(edge.addr, script("Changed", vec![vec![Status::Loaded]])).await?;
        let first = push(&mut bot, false).await?;
        directory.replace(view(2, b)?)?;
        pop(&mut bot, true, first.uuid).await?;
        let pending = push(&mut bot, true).await?;
        bot.respond_pack(pending.uuid, Status::Downloaded).await?;
        directory.replace(view(3, c)?)?;
        bot.respond_pack(pending.uuid, Status::Loaded).await?;
        pop(&mut bot, true, pending.uuid).await?;
        let next = push(&mut bot, true).await?;
        chat_echo(&mut bot, "ordered").await?;
        assert_eq!(events.activations(bot.uuid(), b), 0);
        assert_eq!(events.activations(bot.uuid(), c), 0);
        bot.respond_pack(next.uuid, Status::Loaded).await?;
        gate(server, &bot, |g| g.base_usable(c)).await?;
        assert_eq!(events.activations(bot.uuid(), c), 1);
        let vanilla = Backend::ready("lobby", 1, server.local_addr(), 20);
        directory.replace(Snapshot::new(4, vec![vanilla])?)?;
        pop(&mut bot, true, next.uuid).await?;
        gate(server, &bot, |g| g.active().is_none()).await?;
        bot.respond_pack(next.uuid, Status::Loaded).await?;
        chat_echo(&mut bot, "vanilla").await?;
        assert_eq!(events.activations(bot.uuid(), c), 1);
        assert_eq!(server.online_players().len(), 1);
        bot.disconnect().await?;
        Ok(())
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_live_pin_must_match_routing_and_be_published_before_an_offer() -> Result {
    forwarded(async |server, key| {
        let root = tempfile::tempdir()?;
        let store = Store::open(root.path())?;
        let a = publish_base(&store, true)?;
        let b = publish(&store, true, "updated", None)?;
        let unavailable = ReleaseId::generate();
        let pinned = Profile::offline("Pinned").id;
        let (edge, mut directory, events) = serve_with(
            key,
            &store,
            vec![backend("lobby", server, a)],
            Default::default(),
            WAIT,
            |proxy, _| {
                proxy.with_routing_context(move |id| atoll_routing::RouteRequest {
                    release: (id == pinned).then(|| a.to_string()),
                    ..Default::default()
                })
            },
        )
        .await?;
        let options = |name| script(name, vec![vec![Status::Loaded], vec![Status::Loaded]]);
        let mut restricted = Bot::connect(edge.addr, options("Pinned")).await?;
        let mut free = Bot::connect(edge.addr, options("Free")).await?;
        push(&mut restricted, false).await?;
        let original = push(&mut free, false).await?;
        directory.replace(Snapshot::new(2, vec![backend("lobby", server, b)])?)?;
        // The rejected pin never reaches the client. The previously confirmed
        // stack stays in place while the player waits in spectator limbo.
        assert!(pack_changes_until_join(&mut restricted).await?.is_empty());
        assert!(
            !events
                .all()
                .iter()
                .any(|e| e.player == pinned && e.offer.release == b)
        );
        pop(&mut free, true, original.uuid).await?;
        push(&mut free, true).await?;
        gate(server, &free, |g| g.base_usable(b)).await?;

        directory.replace(Snapshot::new(
            3,
            vec![backend("lobby", server, unavailable)],
        )?)?;
        assert!(pack_changes_until_join(&mut free).await?.is_empty());
        let result = Bot::connect(edge.addr, options("Missing")).await;
        assert!(matches!(result, Err(BotError::Disconnected(_))));
        assert!(!events.all().iter().any(|e| e.offer.release == unavailable));
        free.disconnect().await?;
        restricted.disconnect().await?;
        Ok(())
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_timeout_withdraws_all_layers_and_never_automatically_reoffers() -> Result {
    forwarded(async |server, key| {
        let root = tempfile::tempdir()?;
        let store = Store::open(root.path())?;
        let old = publish(&store, true, "initial", Some("minecraft:entity.cat.purr"))?;
        let new = publish(&store, true, "changed", None)?;
        let (edge, mut directory, events) = serve(
            key,
            &store,
            vec![backend("lobby", server, old)],
            Default::default(),
            Duration::from_millis(600),
        )
        .await?;
        let mut bot = Bot::connect(
            edge.addr,
            script("Silent", vec![vec![Status::Loaded], vec![Status::Loaded]]),
        )
        .await?;
        let base = push(&mut bot, false).await?;
        let audio = push(&mut bot, false).await?;
        gate(server, &bot, |g| g.usable(old, "audio")).await?;
        directory.replace(Snapshot::new(2, vec![backend("lobby", server, new)])?)?;
        pop(&mut bot, true, audio.uuid).await?;
        pop(&mut bot, true, base.uuid).await?;
        let pending = push(&mut bot, true).await?;
        pop(&mut bot, true, pending.uuid).await?;
        bot.wait_for(|e| matches!(e, BotEvent::Reconfigured { .. }), WAIT)
            .await?;
        // Cross the ordinary one-second placement retry without a new push.
        assert!(matches!(
            bot.wait_for(
                |event| matches!(event, BotEvent::PackPush { .. }),
                Duration::from_millis(1250)
            )
            .await,
            Err(BotError::Timeout(_))
        ));
        assert!(server.online_players().is_empty());
        assert_eq!(events.activations(bot.uuid(), new), 0);
        assert!(
            events
                .all()
                .iter()
                .any(|event| event.change == Change::Response(pending.uuid, Response::Timeout))
        );
        bot.disconnect().await?;
        Ok(())
    })
    .await
}
