//! A real managed proxy drives admission and matchmaking on its own timer.
//! Only the node is simulated. It applies the observed commands to an arena
//! and forwards the resulting runtime observations.

use std::{net::Ipv4Addr, sync::Arc, time::Duration};

use atoll_control::{
    self as control, ArenaAction, Boundary, Change, Query, RuntimePhase, RuntimeReport,
    admission::Authority,
    queues::{MatchInputs, MatchPhase, SetQueueSettings},
};
use atoll_proxy::{
    Backend, Proxy, StaticDirectory,
    sanctions::{EdgeConfig, local_authority},
};
use atoll_pumpkin::{Distro, Engine, ManagedArrival, MatchId, MatchTemplate, RunningEngine};
use atoll_store::{Storage, Store};
use atoll_testkit::{Bot, BotEvent, BotOptions};
use atoll_types::{InstanceId, NetworkId, NodeId, Timestamp, TokenId};
use serde_json::{Value, json};
use tokio::{
    net::TcpListener,
    time::{sleep, timeout},
};

use super::{Result, Sessions, forwarded_config, launch, offline, secret, switched};

fn apply<C: Change>(store: &Store, scope: Boundary, input: Value) -> Result<C::Output> {
    let command: C = serde_json::from_value(input)?;
    Ok(store.write(|tx| {
        let prepared = command.preview(tx, store, scope, Timestamp::now())?;
        Ok(prepared.commit(tx)?)
    })?)
}

pub(super) struct Node {
    store: Store,
    scope: Boundary,
    pub(super) network: NetworkId,
    id: NodeId,
}

impl Node {
    fn new(store: Store) -> Result<Self> {
        let game = store.blobs().put(b"game component")?;
        let manifest = store.blobs().put(br#"{"game":"duel","version":"1"}"#)?;
        let node = Self::with_group(
            store,
            "duel",
            "arena",
            json!({"distro":"arena","game":game,"game_manifest":manifest,
                "capacity":{"players":1,"matches":1}}),
        )?;
        let group = node.poll()?.assignments.remove(0).assignment.group_id;
        let settings: SetQueueSettings = serde_json::from_value(json!({
            "network_id":node.network,"expected_revision":0,"policy":{"rooms":[{
                "host":"127.0.0.1","group":group,"minimum":1,"shorten_at":1,"capacity":1,
                "countdown_seconds":0,"short_seconds":0,
                "matchmaking":{"revision":3,"teams":1,"team_size":1,"prepare_seconds":20,
                    "max_latency_ms":90,"round_seconds":120,"capabilities":["java","velocity"]}
            }]}
        }))?;
        // The proxy below supplies a measured latency via with_match_context.
        let inputs = MatchInputs {
            latency: true,
            ..Default::default()
        };
        node.store.write(|tx| {
            let prepared = settings.preview_with_inputs(
                tx,
                Boundary::Installation,
                Timestamp::now(),
                inputs,
            )?;
            Ok(prepared.commit(tx)?)
        })?;
        Ok(node)
    }

    /// A node that already runs the only server of its only group.
    pub(super) fn with_group(store: Store, name: &str, kind: &str, profile: Value) -> Result<Self> {
        let admin = Boundary::Installation;
        let network = apply::<control::CreateNetwork>(
            &store,
            admin,
            json!({
                "name":"loopback","budget":{"cpu_millis":2000,"memory_mib":2048}
            }),
        )?
        .id;
        apply::<control::CreateEnvironment>(
            &store,
            admin,
            json!({"network_id":network,"name":"dev"}),
        )?;
        let token = TokenId::generate();
        let id = apply::<control::RegisterNode>(
            &store,
            admin,
            json!({
                "network_id":network,"name":"local","credential_id":token,
                "capacity":{"cpu_millis":1000,"memory_mib":1024},
                "ports":[{"first":27000,"last":27009}]
            }),
        )?
        .id;
        let template = apply::<control::CreateTemplate>(
            &store,
            admin,
            json!({
                "network_id":network,"name":name
            }),
        )?
        .id;
        let mut manifest = json!({
            "runtime_digest":store.blobs().put(b"runtime")?,
            "configuration":store.blobs().put(b"config")?,
            "protocol":atoll_wire::PROTOCOL_VERSION,
            "resources":{"steady":{"cpu_millis":200,"memory_mib":256},"startup":{"cpu_millis":300,"memory_mib":512}}
        });
        if let (Some(manifest), Value::Object(profile)) = (manifest.as_object_mut(), profile) {
            manifest.extend(profile);
        }
        apply::<control::PublishTemplate>(
            &store,
            admin,
            json!({
                "network_id":network,"template_id":template,"manifest":manifest
            }),
        )?;
        apply::<control::CreateGroup>(
            &store,
            admin,
            json!({
                "network_id":network,"name":name,"kind":kind,"environment":"dev",
                "template_id":template,"revision":1,"policy":{"fixed":{"replicas":1}}
            }),
        )?;
        let node = Self {
            store,
            scope: Boundary::Node(network, token),
            network,
            id,
        };
        let assignment = node.poll()?.assignments.remove(0).assignment;
        for phase in ["preparing", "starting", "ready"] {
            apply::<control::Report>(
                &node.store,
                node.scope,
                json!({
                    "network_id":network,"node_id":id,"instance_id":assignment.id,
                    "generation":assignment.generation,"phase":phase,"reason":"node_acknowledged"
                }),
            )?;
        }
        Ok(node)
    }

    pub(super) fn poll(&self) -> Result<control::Assignments> {
        Ok(self.store.read(|tx| {
            Ok(control::Poll {
                network_id: self.network,
                node_id: self.id,
                after: 0,
                world_recovery: true,
            }
            .query(tx, self.scope)?)
        })?)
    }

    async fn command(&self, sequence: u64) -> Result<ArenaAction> {
        loop {
            if let Some(command) = self.poll()?.assignments[0].arena_command
                && command.sequence == sequence
            {
                return Ok(command.action);
            }
            sleep(Duration::from_millis(100)).await;
        }
    }

    /// Report the arena; `completed` acknowledges a command, with no match
    /// when the arena refused it.
    async fn report(
        &self,
        server: &RunningEngine,
        completed: Option<(u64, Option<MatchId>)>,
    ) -> Result {
        let mut runtime = RuntimeReport {
            phase: RuntimePhase::Ready,
            connection_limit: 1,
            participant_limit: 1,
            capabilities: [
                "java".into(),
                "velocity".into(),
                control::ARENA_CAPABILITY.into(),
            ]
            .into(),
            connections: Some(0),
            participants: Some(0),
            ..Default::default()
        };
        runtime.metrics = server.sample_runtime_metrics().await?;
        runtime.connections = Some(runtime.metrics.players);
        runtime.participants = Some(runtime.metrics.participants);
        let matches = server
            .matches()?
            .into_iter()
            .map(|m| control::MatchReport {
                id: m.id.0,
                revision: m.revision,
                map: m.map,
                resets: m.resets,
                state: m.state.as_str().into(),
                players: m.players as u32,
            })
            .collect();
        runtime.arena = Some(control::ArenaReport {
            capacity: 1,
            matches,
            last_command: completed.map(|(sequence, id)| control::ArenaAck {
                sequence,
                match_id: id.map(|id| id.0),
            }),
        });
        self.heartbeat(&runtime)
    }

    /// Say that the server runs and what it reports.
    pub(super) fn heartbeat(&self, runtime: &RuntimeReport) -> Result {
        let snapshot = self.poll()?;
        let work = &snapshot.assignments[0];
        let a = &work.assignment;
        apply::<control::Heartbeat>(
            &self.store,
            self.scope,
            json!({
                "network_id":self.network,"node_id":self.id,"generation":snapshot.generation,
                "architecture":"test","labels":["test"],"logical_cpus":4,"total_memory_bytes":2048,
                "available_memory_bytes":1024,"cpu_millis":200,"cached_digests":[work.manifest.configuration],
                "instances":[{"instance_id":a.id,"generation":a.generation,"live":true,"ready":true,
                    "cpu_millis":100,"rss_bytes":512,"attempts":1,"limits_enforced":false,
                    "log_rotations":0,"log_error":false,"runtime":runtime}]
            }),
        )?;
        Ok(())
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn listener_timer_runs_a_managed_match_through_an_authenticated_world_handoff() -> Result {
    queued_match(true).await
}

/// The arena refuses the template's game: the match closes before any seat
/// is handed over and the ticket shows why.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_game_closes_the_match_with_a_visible_reason() -> Result {
    queued_match(false).await
}

/// The queue creates a match, assigns the template's game to it, hands the
/// player over and starts it. With `game_ok` false the arena refuses the
/// game instead.
#[allow(clippy::too_many_lines)]
async fn queued_match(game_ok: bool) -> Result {
    let root = tempfile::tempdir()?;
    let node = Node::new(Store::open(root.path().join("control"))?)?;
    let assignment = node.poll()?.assignments.remove(0).assignment;
    let target = (assignment.id, assignment.generation);
    let key = secret()?;
    let mut config = Distro::Arena.settings();
    config.data_dir = root.path().join("arena");
    config.forwarding = forwarded_config(root.path(), &key, Ipv4Addr::LOCALHOST.into())?.forwarding;
    config.online_mode = false;
    config.april_fools = false;
    config.port = 0;
    config.view_distance = 2;
    config.simulation_distance = 2;
    let server = Engine::start_managed(
        config,
        Arc::new(move |socket, key| {
            Box::pin(async move {
                let pending = control::handoff::accept(socket, key, target).await?;
                let placement = pending
                    .claim()
                    .placement
                    .ok_or(std::io::ErrorKind::PermissionDenied)?;
                let slot = placement.slot.ok_or(std::io::ErrorKind::PermissionDenied)?;
                Ok(ManagedArrival {
                    epoch: pending.claim().member.epoch,
                    slot: Some((MatchId(slot), placement.resets)),
                    player: pending.claim().member.player,
                    spectator: pending.spectator(),
                    expires_at: pending.claim().expires_at,
                    confirm: Box::pin(pending.loaded()),
                })
            })
        }),
    )
    .await?;
    let (router, token) = local_authority(node.store.clone(), node.network, InstanceId::generate());
    let control = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let endpoint = format!("http://{}", control.local_addr()?);
    let api = tokio::spawn(async move { axum::serve(control, router).await });
    let seats = Authority::managed(node.store.clone(), node.network);
    let listener = TcpListener::bind(offline().listen).await?;
    let backend = Backend {
        group: Some(assignment.group_id),
        instance: Some(target.0),
        lobby: false,
        includes_local: true,
        participant_limit: Some(1),
        participants: Some(0),
        ..Backend::ready(&target.0.to_string(), target.1, server.local_addr(), 1)
    };
    let proxy = Proxy::new(
        offline(),
        key,
        Arc::new(StaticDirectory::new(vec![backend])?),
        Arc::new(Sessions::default()),
    )
    .await?
    .with_authority(seats.clone())
    .with_match_context(|_| atoll_routing::matchmaking::Facts {
        latency_ms: Some(50),
        ..Default::default()
    })
    .with_sanctions(EdgeConfig {
        network: node.network,
        endpoint,
        token,
        data_dir: root.path().join("edge"),
        freshness: Duration::from_secs(10),
        address_key: [31; 32],
        channels: Default::default(),
    })
    .await?;
    let edge = launch(listener, proxy)?;
    timeout(Duration::from_secs(20), async {
        while server.sample_runtime_metrics().await?.tick_count < 2 {
            sleep(Duration::from_millis(20)).await;
        }
        node.report(&server, None).await?;
        let mut bot = Bot::connect(edge.addr, BotOptions::named("Joiner")).await?;
        let ArenaAction::Create { revision } = node.command(1).await? else {
            panic!("expected arena creation")
        };
        let slot = server
            .create_match(MatchTemplate {
                map: "empty".into(),
                map_id: None,
                revision,
                snapshot: None,
            })
            .await?
            .id;
        node.report(&server, Some((1, Some(slot)))).await?;
        // The template pins a game: it is assigned before anyone is seated.
        let ArenaAction::Game { match_id, build } = node.command(2).await? else {
            panic!("expected the game assignment")
        };
        assert_eq!(match_id, slot.0);
        assert_eq!(Some(build), node.poll()?.assignments[0].manifest.game);
        assert_eq!(server.match_info(slot)?.players, 0);
        if !game_ok {
            node.report(&server, Some((2, None))).await?;
            // The lease closes its match and tells the waiting player why.
            assert_eq!(
                node.command(3).await?,
                ArenaAction::Close { match_id: slot.0 }
            );
            // The close stays unacknowledged, so the lease keeps its record.
            let queues = seats.inspect_queues()?;
            let closed = queues
                .matches
                .iter()
                .find(|lease| lease.slot == Some(slot.0))
                .ok_or("no lease for the refused match")?;
            assert_eq!(closed.phase, MatchPhase::Closing, "{queues:?}");
            assert!(
                closed
                    .reason
                    .as_deref()
                    .is_some_and(|r| r.contains("refused to run game")),
                "{queues:?}"
            );
            assert_eq!(queues.failures.len(), 1, "{queues:?}");
            // The waiting player reads it in the proxy's limbo.
            bot.wait_for(
                |event| matches!(event, BotEvent::SystemMessage(text) if text.contains("Game unavailable")),
                super::WAIT,
            )
            .await?;
            assert_eq!(server.match_info(slot)?.players, 0);
            bot.disconnect().await?;
            return Result::Ok(());
        }
        node.report(&server, Some((2, Some(slot)))).await?;
        switched(&mut bot, &server).await?;
        assert_eq!(
            node.command(3).await?,
            ArenaAction::Start { match_id: slot.0 }
        );
        assert_eq!(server.match_info(slot)?.players, 1);
        server.start_match(slot)?;
        node.report(&server, Some((3, Some(slot)))).await?;
        while !seats
            .inspect_queues()?
            .matches
            .iter()
            .any(|lease| lease.phase == MatchPhase::Running)
        {
            sleep(Duration::from_millis(100)).await;
        }
        assert_eq!(seats.inspect()?.occupied, 1);
        bot.disconnect().await?;
        Result::Ok(())
    })
    .await??;
    api.abort();
    server.shutdown().await?;
    Ok(())
}
