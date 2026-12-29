//! Staff observation with bots on two real servers behind a real proxy.
//! The control plane's session authority and observation state machine
//! decide every step; the engines carry it out at the tick boundary. The
//! test plays the proxy's session reports (transfer, disconnect, login)
//! into the authority after the real proxy finished each move.
#![cfg(test)]

use std::{collections::VecDeque, net::Ipv4Addr, sync::Arc, time::Duration};

use atoll_auth::{
    Authenticator, Issued, Scope,
    players::{PlayerSession, Subject},
};
use atoll_moderation::observe::{
    Effect, GameMode, HostCommand, HostReply, Notice, Outcome, Signal, Snapshot, Stage,
};
use atoll_ops::{Call, Context, Mode, Plan, PrincipalKind, Registry};
use atoll_proxy::{Backend, Proxy, StaticDirectory};
use atoll_pumpkin::{Engine, EngineConfig, RunningEngine};
use atoll_store::Store;
use atoll_testkit::{Bot, BotEvent, BotOptions};
use atoll_types::{
    InstanceId, NetworkId, OperationId, Timestamp,
    players::{Destination, PlayerRef, Profile},
};
use atoll_wire::player::PlayerPacket;
use serde_json::{Value, json};
use tokio::{
    net::TcpListener,
    time::{sleep, timeout},
};
use uuid::Uuid;

use super::{Edge, Result, Sessions, WAIT, forwarded_config, launch, offline, secret};

const LOBBY: usize = 0;
const GAME: usize = 1;

struct Server {
    id: InstanceId,
    name: &'static str,
    engine: RunningEngine,
}

/// What the staff client received, with a marker where control accepted
/// the destination's acknowledgement.
#[derive(Debug, PartialEq)]
enum Seen {
    Event(BotEvent),
    Ready,
}

struct Rig {
    servers: Vec<Server>,
    edge: Edge,
    auth: Authenticator,
    registry: Registry,
    network: NetworkId,
    proxy: InstanceId,
    admin: Context,
    moderator: Context,
    staff: Option<Bot>,
    target: Bot,
    staff_session: PlayerSession,
    target_session: PlayerSession,
    staff_ref: PlayerRef,
    target_ref: PlayerRef,
    staff_on: usize,
    spectate: bool,
    seen: Vec<Seen>,
    notices: Vec<Notice>,
    _dirs: Vec<tempfile::TempDir>,
}

fn login(
    auth: &Authenticator,
    network: NetworkId,
    proxy: InstanceId,
    backend: InstanceId,
    player: Uuid,
    name: &str,
) -> Result<PlayerSession> {
    Ok(auth.player_login(
        Subject {
            network,
            player: player.to_string().parse()?,
        },
        Profile {
            name: name.into(),
            skin: None,
        },
        Destination {
            proxy,
            backend,
            world: "minecraft:overworld".into(),
        },
    )?)
}

fn context(auth: &Authenticator, session: &Issued, scope: Option<Scope>) -> Result<Context> {
    Ok(auth.context(auth.authenticate(&session.token, PrincipalKind::Staff, scope)?))
}

fn apply_call(plan: &Plan, input: Value) -> Call {
    Call {
        mode: Mode::Apply,
        input,
        plan_id: Some(plan.plan_id),
    }
}

impl Rig {
    async fn new() -> Result<Self> {
        Self::with_nether(false).await
    }

    async fn with_nether(nether: bool) -> Result<Self> {
        let key = secret()?;
        let mut dirs = Vec::new();
        let mut servers = Vec::new();
        for name in ["lobby", "game"] {
            let dir = tempfile::tempdir()?;
            let mut config = forwarded_config(dir.path(), &key, Ipv4Addr::LOCALHOST.into())?;
            config.nether = nether;
            let engine = Engine::start(config).await?;
            dirs.push(dir);
            servers.push(Server {
                id: InstanceId::generate(),
                name,
                engine,
            });
        }
        let directory = StaticDirectory::new(vec![
            Backend::ready("lobby", 1, servers[LOBBY].engine.local_addr(), 20),
            Backend {
                lobby: false,
                ..Backend::ready("game", 1, servers[GAME].engine.local_addr(), 20)
            },
        ])?;
        let config = offline();
        let listener = TcpListener::bind(config.listen).await?;
        let proxy = Proxy::new(
            config,
            key,
            Arc::new(directory),
            Arc::new(Sessions::default()),
        )
        .await?;
        let edge = launch(listener, proxy)?;

        // Control plane: an owner, a moderator with a linked staff character.
        let dir = tempfile::tempdir()?;
        let store = Store::open(dir.path())?;
        dirs.push(dir);
        let auth = Authenticator::new(store);
        let registry = atoll_auth::registry()?;
        let network = NetworkId::generate();
        let password = OperationId::generate().to_string();
        auth.bootstrap("owner", "Owner", &password)?;
        let owner = auth.login("owner", &password, "fixture")?;
        let admin = context(&auth, &owner, None)?;
        let owner = context(&auth, &owner, Some(Scope::Network(network)))?;

        let mut staff = Bot::connect(edge.addr, BotOptions::named("Warden")).await?;
        let target = Bot::connect(edge.addr, BotOptions::named("Suspect")).await?;
        staff
            .wait_for(|e| matches!(e, BotEvent::PositionSync { .. }), WAIT)
            .await?;
        let proxy = InstanceId::generate();
        let lobby = servers[LOBBY].id;
        let staff_session = login(&auth, network, proxy, lobby, staff.uuid(), "Warden")?;
        let target_session = login(&auth, network, proxy, lobby, target.uuid(), "Suspect")?;
        let mut rig = Self {
            servers,
            edge,
            auth,
            registry,
            network,
            proxy,
            admin,
            moderator: owner.clone(),
            staff_session,
            target_session,
            staff: Some(staff),
            target,
            staff_ref: PlayerRef::generate(),
            target_ref: PlayerRef::generate(),
            staff_on: LOBBY,
            spectate: true,
            seen: Vec::new(),
            notices: Vec::new(),
            _dirs: dirs,
        };
        rig.move_target(GAME).await?;
        let warden = rig.account("warden", "moderator").await?;
        rig.moderator = context(&rig.auth, &warden, Some(Scope::Network(network)))?;
        rig.staff_ref = rig.lookup("Warden").await?;
        rig.target_ref = rig.lookup("Suspect").await?;
        rig.link(&owner, &warden).await?;
        Ok(rig)
    }

    fn bot(&mut self) -> &mut Bot {
        self.staff.as_mut().expect("staff client connected")
    }

    fn uuid(&self) -> Uuid {
        self.staff.as_ref().expect("staff client connected").uuid()
    }

    fn entity(&self) -> i32 {
        self.staff
            .as_ref()
            .expect("staff client connected")
            .entity_id()
    }

    fn destination(&self, server: usize) -> Destination {
        Destination {
            proxy: self.proxy,
            backend: self.servers[server].id,
            world: "minecraft:overworld".into(),
        }
    }

    fn login(&self, player: Uuid, name: &str, server: usize) -> Result<PlayerSession> {
        login(
            &self.auth,
            self.network,
            self.proxy,
            self.servers[server].id,
            player,
            name,
        )
    }

    async fn call(&self, ctx: &Context, op: &str, input: Value) -> Result<Value> {
        let call = Call {
            input,
            ..Call::default()
        };
        Ok(self.registry.dispatch(&ctx.fresh(), op, call).await?)
    }

    async fn change(&self, ctx: &Context, op: &str, input: Value) -> Result<Value> {
        let call = Call {
            mode: Mode::Plan,
            input: input.clone(),
            plan_id: None,
        };
        let plan: Plan =
            serde_json::from_value(self.registry.dispatch(&ctx.fresh(), op, call).await?)?;
        let request = ctx.fresh().with_approval(&plan, &ctx.principal);
        Ok(self
            .registry
            .dispatch(&request, op, apply_call(&plan, input))
            .await?)
    }

    async fn account(&self, handle: &str, role: &str) -> Result<Issued> {
        let password = OperationId::generate().to_string();
        let id = self
            .change(
                &self.admin,
                "account.create",
                json!({"handle":handle, "display_name":handle, "password":password}),
            )
            .await?;
        self.change(
            &self.admin,
            "role.assign",
            json!({"account_id":id, "role":role, "scope":{"network":self.network}}),
        )
        .await?;
        self.auth.reset_password(handle, &password)?;
        Ok(self.auth.login(handle, &password, "fixture")?)
    }

    async fn lookup(&self, name: &str) -> Result<PlayerRef> {
        let found = self
            .call(&self.moderator, "player.lookup", json!({"name":name}))
            .await?;
        Ok(serde_json::from_value(found)?)
    }

    async fn link(&self, owner: &Context, warden: &Issued) -> Result {
        let proof = self
            .auth
            .verify_external(self.network, "atoll", &warden.token)?;
        let start = owner.fresh().with_service(proof);
        let challenge = self
            .change(
                &start,
                "player.link.start",
                json!({"reference":self.staff_ref, "provider":"atoll"}),
            )
            .await?;
        let code = challenge["confirmation"].as_str().ok_or("no code")?;
        let confirm = owner
            .fresh()
            .with_service(self.staff_session.link_decision(code, true));
        self.change(
            &confirm,
            "player.link.confirm",
            json!({"reference":self.staff_ref, "confirmation":code, "accept":true}),
        )
        .await?;
        Ok(())
    }

    fn record(&mut self) {
        while let Ok(event) = self.bot().events().try_recv() {
            self.seen.push(Seen::Event(event));
        }
    }

    // Wait for a staff client event, keeping everything it saw in order.
    async fn staff_wait(&mut self, wanted: impl Fn(&BotEvent) -> bool) -> Result {
        timeout(WAIT, async {
            loop {
                let event = self.bot().events().recv().await?;
                let done = wanted(&event);
                self.seen.push(Seen::Event(event));
                if done {
                    return Ok::<_, Box<dyn std::error::Error>>(());
                }
            }
        })
        .await??;
        Ok(())
    }

    async fn loaded(&self, server: usize, player: Uuid) -> Result {
        let id = self.servers[server].id;
        timeout(WAIT, async {
            loop {
                let found = self.servers[server]
                    .engine
                    .commands()
                    .try_enqueue(move |ctx| ctx.observer_snapshot(player, id).is_some())?
                    .wait()
                    .await?
                    .1;
                if found {
                    return Ok::<_, Box<dyn std::error::Error>>(());
                }
                sleep(Duration::from_millis(20)).await;
            }
        })
        .await??;
        Ok(())
    }

    // The real proxy moves the staff client, then reports to the authority.
    async fn move_staff(&mut self, server: usize) -> Result {
        let name = self.servers[server].name;
        self.edge.switches.switch(self.uuid(), name).await?;
        self.staff_wait(|e| matches!(e, BotEvent::Reconfigured { .. }))
            .await?;
        self.loaded(server, self.uuid()).await?;
        self.staff_session = self
            .auth
            .player_transfer(&self.staff_session, self.destination(server))?;
        self.staff_on = server;
        Ok(())
    }

    async fn move_target(&mut self, server: usize) -> Result {
        let name = self.servers[server].name;
        self.edge.switches.switch(self.target.uuid(), name).await?;
        self.target
            .wait_for(|e| matches!(e, BotEvent::Reconfigured { .. }), WAIT)
            .await?;
        self.loaded(server, self.target.uuid()).await?;
        self.target_session = self
            .auth
            .player_transfer(&self.target_session, self.destination(server))?;
        Ok(())
    }

    fn server(&self, id: InstanceId) -> usize {
        self.servers
            .iter()
            .position(|s| s.id == id)
            .unwrap_or(usize::MAX)
    }

    async fn snapshot(&self, server: usize) -> Result<Option<Snapshot>> {
        let (staff, id) = (self.uuid(), self.servers[server].id);
        Ok(self.servers[server]
            .engine
            .commands()
            .try_enqueue(move |ctx| ctx.observer_snapshot(staff, id))?
            .wait()
            .await?
            .1)
    }

    fn report(&self, signal: Signal) -> Result<Vec<Effect>> {
        Ok(self
            .auth
            .observation_report(self.network, self.staff_ref, signal)?
            .map(|(_, effects)| effects)
            .unwrap_or_default())
    }

    fn pending(&self) -> Result<Vec<Effect>> {
        Ok(self
            .auth
            .observation(self.network, self.staff_ref)?
            .and_then(|o| o.pending())
            .into_iter()
            .collect())
    }

    fn stage(&self) -> Result<Stage> {
        Ok(self
            .auth
            .observation(self.network, self.staff_ref)?
            .ok_or("no observation")?
            .stage)
    }

    async fn start(&mut self, spectate: bool) -> Result<Vec<Effect>> {
        self.spectate = spectate;
        self.record();
        self.seen.clear();
        self.notices.clear();
        let session = self.target_session.session();
        let target = json!({
            "reference": self.target_ref,
            "epoch": session.epoch,
            "destination": session.destination,
        });
        let mode = if spectate { "spectate" } else { "teleport" };
        let view = self
            .change(
                &self.moderator,
                "observe.start",
                json!({"target":target, "mode":mode}),
            )
            .await?;
        assert_eq!(view["applied"], false);
        self.pending()
    }

    /// Carry out one effect on the real servers and return what follows.
    async fn perform(&mut self, effect: Effect) -> Result<Vec<Effect>> {
        let (staff, target) = (self.uuid(), self.target.uuid());
        match effect {
            Effect::CaptureSnapshot { server } => {
                let index = self.server(server);
                match self.snapshot(index).await? {
                    Some(taken) => self.report(Signal::Snapshot(taken)),
                    None => self.report(Signal::TransferFailed),
                }
            }
            Effect::Transfer { server } => {
                let index = self.server(server);
                if index == usize::MAX {
                    return self.report(Signal::TransferFailed);
                }
                let expect = HostCommand::Expect {
                    staff: staff.to_string().parse()?,
                    expected: true,
                };
                let told = self.servers[index]
                    .engine
                    .commands()
                    .try_enqueue(move |ctx| ctx.observe(expect, server))?
                    .wait()
                    .await?
                    .1;
                assert_eq!(told, HostReply::Done(true));
                // The session hook advances the observation to the prepare step.
                self.move_staff(index).await?;
                self.pending()
            }
            Effect::Prepare { server } => {
                let index = self.server(server);
                let ready = self.servers[index]
                    .engine
                    .commands()
                    .try_enqueue(move |ctx| ctx.observation_ready(staff, target))?
                    .wait()
                    .await?
                    .1;
                if !ready {
                    return self.report(Signal::TargetMoved);
                }
                // The destination saw the target's session the authority holds now.
                let epoch = self.target_session.session().epoch;
                self.record();
                self.seen.push(Seen::Ready);
                self.report(Signal::Ready {
                    server,
                    target: epoch,
                })
            }
            Effect::Apply { server } => {
                let index = self.server(server);
                let spectate = self.spectate;
                let applied = self.servers[index]
                    .engine
                    .commands()
                    .try_enqueue(move |ctx| ctx.apply_observation(staff, target, spectate))?
                    .wait()
                    .await?
                    .1;
                if applied {
                    Ok(Vec::new())
                } else {
                    self.report(Signal::Rejected)
                }
            }
            Effect::Restore(snapshot) => {
                let home = self.server(snapshot.server);
                if self.staff_on != home {
                    self.move_staff(home).await?;
                }
                let restored = self.servers[home]
                    .engine
                    .commands()
                    .try_enqueue(move |ctx| ctx.restore_observer(staff, &snapshot))?
                    .wait()
                    .await?
                    .1;
                if restored {
                    self.report(Signal::Restored)
                } else {
                    Ok(Vec::new())
                }
            }
            Effect::Notify(notice) => {
                self.notices.push(notice);
                Ok(Vec::new())
            }
        }
    }

    /// Run effects until none are left or the next one matches `hold`.
    async fn run(
        &mut self,
        effects: Vec<Effect>,
        hold: impl Fn(&Effect) -> bool,
    ) -> Result<Option<Effect>> {
        let mut queue: VecDeque<Effect> = effects.into();
        while let Some(effect) = queue.pop_front() {
            if hold(&effect) {
                return Ok(Some(effect));
            }
            queue.extend(self.perform(effect).await?);
        }
        Ok(None)
    }

    /// The staff character is back exactly as the snapshot recorded, on the
    /// snapshot's server, and the client never saw a camera or mode change
    /// before the acknowledgement.
    async fn assert_restored(&mut self, before: &Snapshot, outcome: Outcome) -> Result {
        assert_eq!(
            self.stage()?,
            Stage::Closed {
                outcome,
                restored: true
            }
        );
        assert_eq!(self.notices.last(), Some(&Notice::Restored(outcome)));
        let home = self.server(before.server);
        assert_eq!(self.staff_on, home);
        // Give the last packets time to arrive, then compare.
        sleep(Duration::from_millis(200)).await;
        self.record();
        let now = self.snapshot(home).await?.ok_or("staff missing")?;
        assert_eq!(now.game_mode, before.game_mode);
        assert_eq!(now.visible, before.visible);
        assert_eq!(now.own_camera, before.own_camera);
        assert_eq!(now.world, before.world);
        for axis in 0..3 {
            assert!(
                (now.position[axis] - before.position[axis]).abs() < 0.01,
                "{now:?} {before:?}"
            );
            assert!((self.bot().position()[axis] - before.position[axis]).abs() < 0.01);
        }
        let ready = self.seen.iter().position(|s| *s == Seen::Ready);
        let own = self.entity();
        let first_change = self.seen.iter().position(|s| {
            matches!(s, Seen::Event(BotEvent::GameMode(3)))
                || matches!(s, Seen::Event(BotEvent::Camera(id)) if *id != own)
        });
        if let Some(change) = first_change {
            assert!(
                ready.is_some_and(|r| r < change),
                "premature change {:?}",
                self.seen
            );
        }
        let started = self.notices.iter().position(|n| *n == Notice::Started);
        assert!(
            started.is_none() || ready.is_some(),
            "success before acknowledgement"
        );
        // The client's last mode and camera are its own again. A server
        // switch starts over, so only what followed the last one counts.
        let rejoined = self
            .seen
            .iter()
            .rposition(|s| matches!(s, Seen::Event(BotEvent::Reconfigured { .. })))
            .map_or(0, |at| at + 1);
        let mode = self.seen[rejoined..].iter().rev().find_map(|s| match s {
            Seen::Event(BotEvent::GameMode(mode)) => Some(*mode),
            _ => None,
        });
        assert!(
            mode.is_none_or(|m| m == before.game_mode as u8),
            "{:?}",
            self.seen
        );
        let camera = self.seen[rejoined..].iter().rev().find_map(|s| match s {
            Seen::Event(BotEvent::Camera(id)) => Some(*id),
            _ => None,
        });
        assert!(camera.is_none_or(|id| id == own));
        Ok(())
    }

    /// Give the staff character a distinct place and mode in the lobby, so
    /// a restore has to put back more than the spawn defaults.
    async fn settle(&mut self) -> Result<Snapshot> {
        let wanted = Snapshot {
            server: self.servers[LOBBY].id,
            world: "minecraft:overworld".into(),
            position: [12.5, 200.0, -4.5],
            rotation: [90.0, 10.0],
            game_mode: GameMode::Creative,
            own_camera: true,
            visible: true,
        };
        let (staff, placed) = (self.uuid(), wanted.clone());
        let done = self.servers[LOBBY]
            .engine
            .commands()
            .try_enqueue(move |ctx| ctx.restore_observer(staff, &placed))?
            .wait()
            .await?
            .1;
        assert!(done);
        self.staff_wait(
            |e| matches!(e, BotEvent::PositionSync { position, .. } if position[0] > 12.0),
        )
        .await?;
        self.staff_wait(|e| matches!(e, BotEvent::GameMode(1)))
            .await?;
        sleep(Duration::from_millis(100)).await;
        let before = self.snapshot(LOBBY).await?.ok_or("staff missing")?;
        assert_eq!(before.game_mode, GameMode::Creative);
        assert!((before.position[0] - 12.5).abs() < 0.01, "{before:?}");
        Ok(before)
    }

    /// The staff client disconnects from the network.
    async fn leave(&mut self) -> Result {
        let epoch = self.staff_session.session().epoch;
        let subject = self.staff_session.subject();
        self.staff
            .take()
            .ok_or("no staff client")?
            .disconnect()
            .await?;
        self.auth.player_disconnect(subject, epoch)?;
        Ok(())
    }

    /// The staff client comes back after its old session ended. The seat is still
    /// kept, so the proxy leads it to the server that it left.
    async fn join(&mut self) -> Result {
        timeout(WAIT, async {
            while self
                .servers
                .iter()
                .any(|s| s.engine.online_players().iter().any(|p| p.name == "Warden"))
            {
                sleep(Duration::from_millis(20)).await;
            }
        })
        .await?;
        self.staff = Some(Bot::connect(self.edge.addr, BotOptions::named("Warden")).await?);
        self.loaded(self.staff_on, self.uuid()).await?;
        self.staff_session = self.login(self.uuid(), "Warden", self.staff_on)?;
        Ok(())
    }

    async fn reconnect(&mut self) -> Result {
        self.leave().await?;
        self.join().await
    }

    /// The way home is given up: `server` makes the character a normal
    /// player there, as often asked as the proxy would.
    async fn give_up(&self, server: usize, home: &Snapshot) -> Result {
        let (staff, id) = (self.uuid().to_string().parse()?, self.servers[server].id);
        timeout(WAIT, async {
            loop {
                let command = HostCommand::Restore {
                    staff,
                    snapshot: home.clone(),
                    place: false,
                };
                let answer = self.servers[server]
                    .engine
                    .commands()
                    .try_enqueue(move |ctx| ctx.observe(command, id))?
                    .wait()
                    .await?
                    .1;
                if answer == HostReply::Done(true) {
                    return Ok::<_, Box<dyn std::error::Error>>(());
                }
                sleep(Duration::from_millis(50)).await;
            }
        })
        .await??;
        Ok(())
    }

    async fn audited(&self, operation: &str) -> Result<usize> {
        let rows = self
            .call(
                &self.admin,
                "audit.query",
                json!({"limit":50, "operation":operation}),
            )
            .await?;
        Ok(rows["items"].as_array().map_or(0, Vec::len))
    }

    async fn shutdown(self) -> Result {
        for server in self.servers {
            timeout(Duration::from_secs(10), server.engine.shutdown()).await??;
        }
        Ok(())
    }
}

fn is_prepare(effect: &Effect) -> bool {
    matches!(effect, Effect::Prepare { .. })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn spectate_across_servers_applies_after_acknowledgement_and_always_restores() -> Result {
    let mut rig = Rig::new().await?;
    let before = rig.settle().await?;

    // 1. Spectate a player on another server, then stop.
    let effects = rig.start(true).await?;
    assert_eq!(rig.run(effects, |_| false).await?, None);
    assert_eq!(rig.stage()?, Stage::Active);
    assert_eq!(rig.staff_on, GAME);
    // It arrived as a spectator. The camera follows the acknowledgement.
    rig.staff_wait(|e| matches!(e, BotEvent::Camera(_))).await?;
    let now = rig.snapshot(GAME).await?.ok_or("staff missing")?;
    assert_eq!(now.game_mode, GameMode::Spectator);
    assert!(!now.own_camera);
    let ready = rig.seen.iter().position(|s| *s == Seen::Ready);
    let camera = rig
        .seen
        .iter()
        .position(|s| matches!(s, Seen::Event(BotEvent::Camera(_))));
    assert!(ready.is_some() && ready < camera, "{:?}", rig.seen);
    assert_eq!(rig.notices, [Notice::Started]);
    let stop = rig
        .change(&rig.moderator, "observe.stop", json!({}))
        .await?;
    assert_eq!(stop["stage"]["restoring"]["outcome"], "ended");
    let effects = rig.pending()?;
    rig.run(effects, |_| false).await?;
    rig.assert_restored(&before, Outcome::Ended).await?;
    assert_eq!(rig.audited("observe.restored").await?, 1);

    // 2. Race: the target transfers while the staff character is handed over.
    let effects = rig.start(true).await?;
    let held = rig.run(effects, is_prepare).await?.ok_or("no prepare")?;
    rig.move_target(LOBBY).await?;
    let effects = rig.perform(held).await?;
    assert_eq!(
        rig.stage()?,
        Stage::Restoring {
            outcome: Outcome::TargetMoved
        }
    );
    rig.run(effects, |_| false).await?;
    rig.assert_restored(&before, Outcome::TargetMoved).await?;
    rig.move_target(GAME).await?;

    // 3. The destination never becomes ready: the clock ends the handoff.
    let effects = rig.start(true).await?;
    rig.run(effects, is_prepare).await?.ok_or("no prepare")?;
    let later = Timestamp::now()
        .checked_add(Duration::from_secs(16))
        .ok_or("clock")?;
    let work = rig.auth.observation_tick(rig.network, later)?;
    let (_, effects) = work.into_iter().next().ok_or("no timeout")?;
    rig.run(effects, |_| false).await?;
    rig.assert_restored(&before, Outcome::TimedOut).await?;

    // 4. The destination rejects a teleport.
    let effects = rig.start(false).await?;
    rig.run(effects, is_prepare).await?.ok_or("no prepare")?;
    let effects = rig.report(Signal::Rejected)?;
    rig.run(effects, |_| false).await?;
    rig.assert_restored(&before, Outcome::Rejected).await?;
    assert_eq!(rig.audited("observe.interrupted").await?, 3);
    rig.shutdown().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn interrupting_each_handoff_stage_restores_the_saved_snapshot() -> Result {
    let mut rig = Rig::new().await?;
    let before = rig.settle().await?;

    // Failure: the transfer to the destination fails before anything moved.
    let effects = rig.start(true).await?;
    let held = rig
        .run(effects, |e| matches!(e, Effect::Transfer { .. }))
        .await?
        .ok_or("no transfer")?;
    assert!(matches!(held, Effect::Transfer { .. }));
    let effects = rig.report(Signal::TransferFailed)?;
    rig.run(effects, |_| false).await?;
    rig.assert_restored(&before, Outcome::Failed).await?;

    // Disconnect while waiting for the destination, then reconnect: the
    // snapshot survived the server switch and the reconnect.
    let effects = rig.start(true).await?;
    rig.run(effects, is_prepare).await?.ok_or("no prepare")?;
    assert_eq!(rig.staff_on, GAME);
    rig.leave().await?;
    assert_eq!(
        rig.stage()?,
        Stage::Restoring {
            outcome: Outcome::Disconnected
        }
    );
    rig.join().await?;
    rig.seen.clear();
    let effects = rig.pending()?;
    assert!(matches!(effects[..], [Effect::Restore(_)]));
    rig.run(effects, |_| false).await?;
    rig.assert_restored(&before, Outcome::Disconnected).await?;
    assert_eq!(rig.audited("observe.interrupted").await?, 2);
    rig.shutdown().await
}

// The snapshot holds what others saw at the start, which is no longer true
// once a potion ran out during the observation.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_potion_that_ran_out_while_observing_does_not_hide_the_character_for_good() -> Result {
    let mut rig = Rig::new().await?;
    rig.settle().await?;
    rig.move_target(LOBBY).await?;
    let console = async |rig: &Rig, command: &str| -> Result {
        let engine = &rig.servers[LOBBY].engine;
        Ok(engine.run_console_command(command).await.map(drop)?)
    };
    console(&rig, "effect give Warden minecraft:invisibility 1000").await?;
    let before = rig.snapshot(LOBBY).await?.ok_or("staff missing")?;
    assert!(!before.visible, "the potion did not work");
    let effects = rig.start(false).await?;
    rig.run(effects, |_| false).await?;
    assert_eq!(rig.stage()?, Stage::Active);
    console(&rig, "effect clear Warden").await?;
    rig.change(&rig.moderator, "observe.stop", json!({}))
        .await?;
    let effects = rig.pending()?;
    rig.run(effects, |_| false).await?;
    let after = rig.snapshot(LOBBY).await?.ok_or("staff missing")?;
    assert!(after.visible);
    rig.shutdown().await
}

// The engine saves a leaving player where it stands. That must be the staff
// character's own place, not the one of the player it watched.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn observing_leaves_the_own_place_on_the_targets_server_alone() -> Result {
    let mut rig = Rig::new().await?;
    let before = rig.settle().await?;
    rig.move_staff(GAME).await?;
    let own = Snapshot {
        server: rig.servers[GAME].id,
        position: [40.5, 180.0, 30.5],
        ..before.clone()
    };
    let (staff, wanted) = (rig.uuid(), own.clone());
    let placed = rig.servers[GAME]
        .engine
        .commands()
        .try_enqueue(move |ctx| ctx.restore_observer(staff, &wanted))?
        .wait()
        .await?
        .1;
    assert!(placed);
    rig.staff_wait(|e| matches!(e, BotEvent::PositionSync { position, .. } if position[0] > 40.0))
        .await?;
    sleep(Duration::from_millis(100)).await;
    rig.move_staff(LOBBY).await?;

    let stands_at_own_place = async |rig: &mut Rig| -> Result {
        rig.move_staff(GAME).await?;
        let now = rig.snapshot(GAME).await?.ok_or("staff missing")?;
        assert_eq!(now.game_mode, own.game_mode);
        assert!(now.visible && now.own_camera);
        for axis in 0..3 {
            assert!(
                (now.position[axis] - own.position[axis]).abs() < 0.01,
                "{now:?} {own:?}"
            );
        }
        rig.move_staff(LOBBY).await
    };

    let effects = rig.start(true).await?;
    rig.run(effects, |_| false).await?;
    assert_eq!(rig.stage()?, Stage::Active);
    rig.change(&rig.moderator, "observe.stop", json!({}))
        .await?;
    let effects = rig.pending()?;
    rig.run(effects, |_| false).await?;
    stands_at_own_place(&mut rig).await?;

    // The same when the connection ends in the middle.
    let effects = rig.start(false).await?;
    rig.run(effects, |_| false).await?;
    assert_eq!(rig.stage()?, Stage::Active);
    rig.reconnect().await?;
    let effects = rig.pending()?;
    rig.run(effects, |_| false).await?;
    stands_at_own_place(&mut rig).await?;
    rig.shutdown().await
}

// Both ways: a spectator the target's client never hears about.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_target_never_sees_the_staff_character_arrive_or_leave() -> Result {
    let mut rig = Rig::new().await?;
    rig.settle().await?;
    let staff = rig.uuid();
    let noticed = move |event: &BotEvent| match event {
        BotEvent::EntitySpawned { uuid, .. } => *uuid == staff,
        BotEvent::SystemMessage(text) => text.contains("Warden"),
        _ => false,
    };
    while rig.target.events().try_recv().is_ok() {}
    for spectate in [true, false] {
        let effects = rig.start(spectate).await?;
        rig.run(effects, |_| false).await?;
        assert_eq!(rig.stage()?, Stage::Active);
        let now = rig.snapshot(GAME).await?.ok_or("staff missing")?;
        assert_eq!(now.game_mode, GameMode::Spectator);
        // Only spectate attaches the camera.
        assert_eq!(now.own_camera, !spectate);
        sleep(Duration::from_millis(300)).await;
        rig.change(&rig.moderator, "observe.stop", json!({}))
            .await?;
        let effects = rig.pending()?;
        rig.run(effects, |_| false).await?;
        sleep(Duration::from_millis(300)).await;
        while let Ok(event) = rig.target.events().try_recv() {
            assert!(!noticed(&event), "the target saw {event:?}");
        }
    }
    // The same client does notice an ordinary visit, so the check can fail.
    rig.move_staff(GAME).await?;
    rig.target.wait_for(noticed, WAIT).await?;
    rig.shutdown().await
}

// The character can change worlds during an observation, for example through
// a portal. It still comes back, and nobody sees it before it has arrived.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_character_in_another_world_of_the_server_is_brought_back() -> Result {
    let mut rig = Rig::with_nether(true).await?;
    let before = rig.settle().await?;
    rig.move_target(LOBBY).await?;
    let effects = rig.start(false).await?;
    rig.run(effects, |_| false).await?;
    assert_eq!(rig.stage()?, Stage::Active);
    rig.servers[LOBBY]
        .engine
        .run_console_command("execute in minecraft:the_nether run tp Warden 8 100 8")
        .await?;
    timeout(WAIT, async {
        while rig
            .snapshot(LOBBY)
            .await?
            .is_none_or(|now| now.world != "minecraft:the_nether")
        {
            sleep(Duration::from_millis(20)).await;
        }
        Ok::<_, Box<dyn std::error::Error>>(())
    })
    .await??;
    rig.change(&rig.moderator, "observe.stop", json!({}))
        .await?;
    timeout(WAIT, async {
        while !matches!(rig.stage()?, Stage::Closed { .. }) {
            let effects = rig.pending()?;
            rig.run(effects, |_| false).await?;
            if let Some(now) = rig.snapshot(LOBBY).await?
                && now.world == "minecraft:the_nether"
            {
                assert_eq!(now.game_mode, GameMode::Spectator);
                assert!(!now.visible);
            }
            sleep(Duration::from_millis(5)).await;
        }
        Ok::<_, Box<dyn std::error::Error>>(())
    })
    .await??;
    rig.assert_restored(&before, Outcome::Ended).await?;
    rig.shutdown().await
}

// Creative on the home server, observing on another one, a reconnect that
// lands there, and a home server that never takes the character back. The
// other server knows its own mode and place for it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn giving_up_the_way_home_never_brings_the_home_servers_mode() -> Result {
    let mut rig = Rig::new().await?;
    let home = rig.settle().await?;
    assert_eq!(home.game_mode, GameMode::Creative);
    let effects = rig.start(false).await?;
    rig.run(effects, |_| false).await?;
    assert_eq!(rig.stage()?, Stage::Active);
    rig.reconnect().await?;
    assert_eq!(rig.staff_on, GAME);
    assert!(matches!(rig.stage()?, Stage::Restoring { .. }));
    let own = rig.snapshot(GAME).await?.ok_or("staff missing")?;
    assert_eq!(own.game_mode, GameMode::Survival);

    rig.give_up(GAME, &home).await?;
    let now = rig.snapshot(GAME).await?.ok_or("staff missing")?;
    assert_eq!(now.game_mode, GameMode::Survival);
    assert_eq!(now.position, own.position);
    assert!(now.visible && now.own_camera);
    rig.shutdown().await
}

fn near(found: [f64; 3], wanted: [f64; 3]) -> bool {
    (0..3).all(|axis| (found[axis] - wanted[axis]).abs() < 0.01)
}

// The staff member flies high above the target's server when the way home is
// given up. The place comes first, then the mode, so nobody falls. After
// that the character lives there normally and saves where it really is.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn giving_up_the_way_home_goes_to_the_own_place_and_ends_the_record() -> Result {
    let mut rig = Rig::new().await?;
    let home = rig.settle().await?;
    let staff = rig.uuid();
    let console = async |rig: &Rig, command: &str| -> Result {
        let engine = &rig.servers[GAME].engine;
        Ok(engine.run_console_command(command).await.map(drop)?)
    };
    let fly = async |rig: &Rig| -> Result {
        console(rig, "tp Warden 100.5 250 100.5").await?;
        let now = rig.snapshot(GAME).await?.ok_or("staff missing")?;
        assert!(near(now.position, [100.5, 250.0, 100.5]), "{now:?}");
        assert_eq!(now.game_mode, GameMode::Spectator);
        Ok(())
    };
    rig.move_staff(GAME).await?;
    let spawn = rig.snapshot(GAME).await?.ok_or("staff missing")?;
    let own = Snapshot {
        server: rig.servers[GAME].id,
        position: [40.5, 80.0, 30.5],
        game_mode: GameMode::Survival,
        ..home.clone()
    };
    let wanted = own.clone();
    let placed = rig.servers[GAME]
        .engine
        .commands()
        .try_enqueue(move |ctx| ctx.restore_observer(staff, &wanted))?
        .wait()
        .await?
        .1;
    assert!(placed);
    sleep(Duration::from_millis(200)).await;
    rig.move_staff(LOBBY).await?;

    let effects = rig.start(false).await?;
    rig.run(effects, |_| false).await?;
    assert_eq!(rig.stage()?, Stage::Active);
    fly(&rig).await?;
    sleep(Duration::from_millis(200)).await;
    rig.record();
    rig.seen.clear();
    rig.change(&rig.moderator, "observe.stop", json!({}))
        .await?;
    rig.give_up(GAME, &home).await?;
    let now = rig.snapshot(GAME).await?.ok_or("staff missing")?;
    assert!(near(now.position, own.position), "{now:?}");
    assert_eq!(now.game_mode, GameMode::Survival);
    assert!(now.visible && now.own_camera);
    rig.staff_wait(|e| matches!(e, BotEvent::GameMode(0)))
        .await?;
    let placed = rig.seen.iter().position(|s| {
        matches!(s, Seen::Event(BotEvent::PositionSync { position, .. })
            if near(*position, own.position))
    });
    assert!(
        placed.is_some(),
        "survival before its own place: {:?}",
        rig.seen
    );
    let effects = rig.report(Signal::HomeLost)?;
    rig.run(effects, |_| false).await?;
    assert_eq!(
        rig.stage()?,
        Stage::Closed {
            outcome: Outcome::Ended,
            restored: false
        }
    );
    assert_eq!(rig.notices.last(), Some(&Notice::HomeLost));

    // One save while it plays, one when it leaves.
    console(&rig, "tp Warden 44.5 90 44.5").await?;
    sleep(Duration::from_millis(200)).await;
    console(&rig, "save-all").await?;
    rig.reconnect().await?;
    assert_eq!(rig.staff_on, GAME);
    let now = rig.snapshot(GAME).await?.ok_or("staff missing")?;
    assert!(near(now.position, [44.5, 90.0, 44.5]), "{now:?}");
    assert_eq!(now.game_mode, GameMode::Survival);

    // A spectator without a record goes to the spawn in the default mode.
    console(&rig, "gamemode spectator Warden").await?;
    fly(&rig).await?;
    rig.give_up(GAME, &home).await?;
    let now = rig.snapshot(GAME).await?.ok_or("staff missing")?;
    assert!(near(now.position, spawn.position), "{now:?} {spawn:?}");
    assert_eq!(now.game_mode, GameMode::Survival);
    rig.shutdown().await
}

// The engine stops waiting for a client's "loaded" report after 60 ticks, on
// the death screen as well. A respawn would undo whatever was done there.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn nobody_on_the_death_screen_is_observed_or_restored() -> Result {
    #[derive(Debug, PartialEq)]
    struct Steps {
        captured: bool,
        ready: bool,
        applied: bool,
        restored: bool,
    }

    let dir = tempfile::tempdir()?;
    let engine = Engine::start(EngineConfig {
        data_dir: dir.path().to_owned(),
        port: 0,
        online_mode: false,
        april_fools: false,
        view_distance: 3,
        simulation_distance: 2,
        ..EngineConfig::default()
    })
    .await?;
    let server = InstanceId::generate();
    let connect = async |name: &str| {
        let options = BotOptions {
            auto_respawn: false,
            ..BotOptions::named(name)
        };
        Bot::connect(engine.local_addr(), options).await
    };
    let mut staff = connect("Warden").await?;
    let mut target = connect("Suspect").await?;
    let (warden, suspect) = (staff.uuid(), target.uuid());
    let commands = engine.commands();
    let snapshot = async |player: Uuid| -> Result<Option<Snapshot>> {
        let found = commands.try_enqueue(move |ctx| ctx.observer_snapshot(player, server))?;
        Ok(found.wait().await?.1)
    };
    let present = async |player: Uuid| -> Result<Snapshot> {
        timeout(WAIT, async {
            loop {
                if let Some(found) = snapshot(player).await? {
                    return Ok(found);
                }
            }
        })
        .await?
    };
    let home = Snapshot {
        position: [12.5, 200.0, -4.5],
        ..present(warden).await?
    };
    present(suspect).await?;
    // Every step in every tick, until well after the engine's 60 ticks.
    let attempt = async |restore: bool, expected: Steps| -> Result {
        let mut first = None;
        loop {
            let home = home.clone();
            let (tick, found) = commands
                .try_enqueue(move |ctx| Steps {
                    captured: ctx.observer_snapshot(warden, server).is_some(),
                    ready: ctx.observation_ready(warden, suspect),
                    applied: ctx.apply_observation(warden, suspect, true),
                    restored: restore && ctx.restore_observer(warden, &home),
                })?
                .wait()
                .await?;
            assert_eq!(found, expected, "tick {tick}");
            if tick > *first.get_or_insert(tick) + 80 {
                return Ok(());
            }
        }
    };
    let died = |event: &BotEvent| matches!(event, BotEvent::Player(PlayerPacket::Health { health, .. }) if *health <= 0.0);

    engine.run_console_command("kill Suspect").await?;
    target.wait_for(died, WAIT).await?;
    let nothing_applied = Steps {
        captured: true,
        ready: false,
        applied: false,
        restored: false,
    };
    attempt(false, nothing_applied).await?;
    let now = present(warden).await?;
    assert_eq!(now.game_mode, home.game_mode);
    assert!(now.own_camera && now.visible);
    target.respawn().await?;
    present(suspect).await?;

    engine.run_console_command("kill Warden").await?;
    staff.wait_for(died, WAIT).await?;
    let nothing = Steps {
        captured: false,
        ready: false,
        applied: false,
        restored: false,
    };
    attempt(true, nothing).await?;
    staff.respawn().await?;
    present(warden).await?;
    let wanted = home.clone();
    let (_, restored) = commands
        .try_enqueue(move |ctx| ctx.restore_observer(warden, &wanted))?
        .wait()
        .await?;
    assert!(restored);
    staff
        .wait_for(
            |e| matches!(e, BotEvent::PositionSync { position, .. } if near(*position, home.position)),
            WAIT,
        )
        .await?;
    engine.shutdown().await?;
    Ok(())
}
