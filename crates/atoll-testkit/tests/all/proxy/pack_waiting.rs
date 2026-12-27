//! Observe both changes of world separately. A pop at the gate is already
//! a resource reload, even if the arena later needs a different pack.

use atoll_control::admission::Authority;

use super::*;

const SOUND: &str = "minecraft:entity.cat.purr";

struct Visit {
    bot: Bot,
    first: Arc<Gate>,
    edge: Edge,
    directory: DirectoryPublisher,
    seats: Authority,
    lobby: RunningEngine,
    arena: RunningEngine,
    store: Store,
    _root: tempfile::TempDir,
}

impl Visit {
    async fn start(audio: Option<Status>) -> Result<Self> {
        let root = tempfile::tempdir()?;
        let key = secret()?;
        let trusted = Ipv4Addr::LOCALHOST.into();
        let lobby = forwarded_engine(&root.path().join("lobby"), &key, trusted).await?;
        let arena = forwarded_engine(&root.path().join("arena"), &key, trusted).await?;
        let store = Store::open(root.path().join("catalog"))?;
        let release = publish(&store, true, "shared", audio.map(|_| SOUND))?;
        let seats = Authority::standalone();
        let (edge, directory, _) = serve_with(
            key,
            &store,
            vec![backend("lobby", &lobby, release)],
            Default::default(),
            Duration::from_secs(20),
            |proxy, _| proxy.with_authority(seats.clone()),
        )
        .await?;
        let mut replies = vec![vec![Status::Loaded]];
        if let Some(status) = audio {
            replies.push(vec![status]);
        }
        // A new required base can load. Leave any new audio for a manual reply.
        replies.push(vec![Status::Loaded]);
        let mut bot = Bot::connect(edge.addr, script("Traveler", replies)).await?;
        push(&mut bot, false).await?;
        if audio.is_some() {
            push(&mut bot, false).await?;
        }
        let first = gate(&lobby, &bot, |g| {
            g.base_usable(release) && (audio != Some(Status::Loaded) || g.usable(release, "audio"))
        })
        .await?;
        chat_echo(&mut bot, "in the lobby").await?;
        Ok(Self {
            bot,
            first,
            edge,
            directory,
            seats,
            lobby,
            arena,
            store,
            _root: root,
        })
    }

    async fn wait(&mut self) -> Result<Vec<BotEvent>> {
        // A recoverable departure with no free lobby takes the real limbo
        // path. Wait for the keepalive and queue rank before asking to play.
        self.directory.replace(Snapshot::new(2, vec![])?)?;
        release_player(&self.lobby, self.bot.uuid(), "Server stopped").await?;
        let changes = pack_changes_until_join(&mut self.bot).await?;
        timeout(WAIT, async {
            loop {
                let view = self.seats.inspect_queues()?;
                if matches!(&view.tickets[..], [ticket] if ticket.ready && ticket.rank == Some(1)) {
                    return Result::Ok(());
                }
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await??;
        Ok(changes)
    }

    async fn play(&mut self, release: Option<ReleaseId>) -> Result<Vec<BotEvent>> {
        let arena = Backend {
            lobby: false,
            release: release.map(|id| id.to_string()),
            ..Backend::ready("arena", 1, self.arena.local_addr(), 20)
        };
        self.directory.replace(Snapshot::new(3, vec![arena])?)?;
        timeout(
            WAIT,
            self.edge.switches.quick_join(self.bot.uuid(), "arena"),
        )
        .await??;
        let changes = pack_changes_until_join(&mut self.bot).await?;
        assert!(matches!(&*self.arena.online_players(), [p] if p.uuid == self.bot.uuid()));
        Ok(changes)
    }

    async fn close(self) -> Result {
        self.bot.disconnect().await?;
        tokio::try_join!(self.lobby.shutdown(), self.arena.shutdown())?;
        Ok(())
    }
}

async fn release_player(server: &RunningEngine, id: Uuid, reason: &'static str) -> Result {
    let (_, found) = server
        .commands()
        .try_enqueue(move |ctx| ctx.kick(id, reason))?
        .wait()
        .await?;
    assert!(found);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn confirmed_layers_cross_the_waiting_room_and_the_end_of_the_match() -> Result {
    let mut visit = Visit::start(Some(Status::Loaded)).await?;
    let game = publish(&visit.store, true, "shared", Some(SOUND))?;
    assert_ne!(game, visit.first.release);
    assert!(visit.wait().await?.is_empty());
    assert!(visit.play(Some(game)).await?.is_empty());
    let playing = gate(&visit.arena, &visit.bot, |g| g.usable(game, "audio")).await?;
    assert_eq!(playing.session, visit.first.session);
    assert_eq!(playing.layers, visit.first.layers);
    assert!(playing.base_usable(game));

    let lobby = Backend {
        generation: 2,
        ..backend("lobby", &visit.lobby, visit.first.release)
    };
    visit.directory.replace(Snapshot::new(4, vec![lobby])?)?;
    release_player(
        &visit.arena,
        visit.bot.uuid(),
        "The match was reset or closed.",
    )
    .await?;
    assert!(pack_changes_until_join(&mut visit.bot).await?.is_empty());
    let back = gate(&visit.lobby, &visit.bot, |g| {
        g.revision > playing.revision && g.usable(visit.first.release, "audio")
    })
    .await?;
    assert_eq!(back.layers, visit.first.layers);
    visit.close().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_different_arena_pack_pops_then_pushes_only_after_the_wait() -> Result {
    let mut visit = Visit::start(None).await?;
    let game = publish(&visit.store, true, "different", None)?;
    assert!(visit.wait().await?.is_empty());
    let changes = visit.play(Some(game)).await?;
    let [
        BotEvent::PackPop {
            uuid: Some(old),
            in_play: false,
        },
        BotEvent::PackPush {
            pack,
            in_play: false,
        },
    ] = changes.as_slice()
    else {
        return Err(format!("expected a pop followed by a push, got {changes:?}").into());
    };
    assert_eq!(*old, visit.first.layers[0].uuid);
    assert_ne!(pack.uuid, *old);
    let published = PackHost::new(visit.store.clone()).get("test", game, TARGET)?;
    assert_eq!(pack.sha1, published.packs[0].sha1);
    let playing = gate(&visit.arena, &visit.bot, |g| g.base_usable(game)).await?;
    assert_eq!(playing.layers[0].uuid, pack.uuid);
    visit.close().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_packless_arena_clears_the_stack_only_after_the_wait() -> Result {
    let mut visit = Visit::start(None).await?;
    assert!(visit.wait().await?.is_empty());
    assert_eq!(
        visit.play(None).await?,
        [BotEvent::PackPop {
            in_play: false,
            uuid: Some(visit.first.layers[0].uuid),
        }]
    );
    assert!(visit.arena.pack_gate(PlayerId(visit.bot.uuid())).is_none());
    visit.close().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pending_audio_retires_the_stack_on_entering_the_waiting_room() -> Result {
    let mut visit = Visit::start(Some(Status::Downloaded)).await?;
    let release = visit.first.release;
    assert!(!visit.first.usable(release, "audio"));
    let old = visit.first.layers[1].uuid;
    let pops: Vec<_> = visit
        .first
        .layers
        .iter()
        .rev()
        .map(|layer| BotEvent::PackPop {
            uuid: Some(layer.uuid),
            in_play: false,
        })
        .collect();
    assert_eq!(visit.wait().await?, pops);
    let changes = visit.play(Some(release)).await?;
    let [
        BotEvent::PackPush { pack: base, .. },
        BotEvent::PackPush { pack: audio, .. },
    ] = changes.as_slice()
    else {
        return Err(format!("expected fresh offers for both layers, got {changes:?}").into());
    };
    assert_ne!(base.uuid, visit.first.layers[0].uuid);
    assert_ne!(audio.uuid, old);
    visit.bot.respond_pack(old, Status::Loaded).await?;
    chat_echo(&mut visit.bot, "after the late reply").await?;
    let current = gate(&visit.arena, &visit.bot, |g| g.base_usable(release)).await?;
    assert!(!current.usable(release, "audio"));
    visit.bot.respond_pack(audio.uuid, Status::Loaded).await?;
    gate(&visit.arena, &visit.bot, |g| g.usable(release, "audio")).await?;
    visit.close().await
}
