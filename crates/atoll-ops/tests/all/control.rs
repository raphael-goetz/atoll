//! Exercise the same plan, commit, authorization and recovery path as a remote node.
#![cfg(test)]

#[path = "control/actors.rs"]
mod actors;
#[path = "control/content.rs"]
mod content;
#[path = "control/deploy.rs"]
mod deploy;
#[path = "control/dev.rs"]
mod dev;
#[path = "control/furniture.rs"]
mod furniture;
#[path = "control/items.rs"]
mod items;
#[path = "control/matchmaking.rs"]
mod matchmaking;
#[path = "control/placement.rs"]
mod placement;
#[path = "control/player_console.rs"]
mod player_console;
#[path = "control/resources.rs"]
mod resources;
#[path = "control/results.rs"]
mod results;
#[path = "control/rollout.rs"]
mod rollout;
#[path = "control/scaling.rs"]
mod scaling;
#[path = "control/secrets.rs"]
mod secrets;

use atoll_auth::{Authenticator, players::Subject};
use atoll_control::{
    Instance, Manifest, RuntimePhase, RuntimeReport, RuntimeRequirements, admission,
};
use atoll_kraken::{DraftEdit, Kraken, Schema};
use atoll_ops::{
    AuditEvent, AuditSink, Authority, Call, Context, Mode, Plan, Principal, PrincipalKind,
    Registry, WriteServices, control,
};
use atoll_routing::{
    Purpose, Replica, RouteRequest,
    seats::{Member, PartyRevision, SeatError},
};
use atoll_store::{ReadTransaction, Storage, Store, Table, WriteTransaction, WriteTx};
use atoll_types::{
    AccountId, ApiError, ErrorCode, InstanceId, NetworkId, NodeId, OperationId, ReleaseId,
    Timestamp, TokenId,
    players::{Destination, Profile},
};
use serde_json::{Value, json};
use tempfile::TempDir;

const AUDIT: Table<OperationId, String> = Table::new("test.control_audit", 1);

struct Audit;

impl AuditSink for Audit {
    fn record(&self, tx: &mut WriteTx, event: &AuditEvent<'_>) -> Result<(), ApiError> {
        tx.put(
            AUDIT,
            &event.request_id,
            &event.operation.to_owned(),
            Some(0),
        )?;
        Ok(())
    }
}

struct TestAuthority;

impl Authority for TestAuthority {
    fn check(&self, _: &Principal, _: &str, _: Option<&WriteTx>) -> Result<(), ApiError> {
        Ok(())
    }
}

struct Host {
    registry: Registry,
    store: Store,
}

impl Host {
    fn open(dir: &TempDir) -> Self {
        let mut registry = Registry::standard().unwrap();
        control::register(&mut registry).unwrap();
        Self {
            registry,
            store: Store::open(dir.path()).unwrap(),
        }
    }

    fn client(&self, principal: Principal) -> Client<'_> {
        Client {
            registry: &self.registry,
            ctx: Context::new(principal)
                .with_service(WriteServices::new(self.store.clone(), Audit)),
        }
    }

    fn operator(&self) -> Client<'_> {
        let principal = Principal::new(
            "operator",
            [
                "network.read",
                "network.write",
                "network.scale",
                "ops.production",
            ],
        )
        .authenticated(PrincipalKind::Staff, TokenId::generate(), TestAuthority);
        self.client(principal)
    }

    fn login(&self, network: NetworkId, name: &str) -> Member {
        holding_player(&self.store, network, name)
    }
}

pub(super) fn holding_player(store: &Store, network: NetworkId, name: &str) -> Member {
    let auth = Authenticator::new(store.clone());
    let raw: u128 = OperationId::generate().into_ulid().into();
    let player = format!("{raw:032x}").parse().unwrap();
    let proxy = InstanceId::generate();
    let session = auth
        .player_login(
            Subject { network, player },
            Profile {
                name: name.into(),
                skin: None,
            },
            Destination {
                proxy,
                backend: proxy,
                world: "atoll:holding".into(),
            },
        )
        .unwrap();
    let subject = &auth.player_context(&session).unwrap().principal.id;
    Member {
        player,
        reference: Some(subject.parse().unwrap()),
        epoch: session.session().epoch,
    }
}

struct Client<'a> {
    registry: &'a Registry,
    ctx: Context,
}

impl Client<'_> {
    async fn preview(&self, name: &str, input: Value) -> Result<Value, ApiError> {
        self.registry
            .dispatch(
                &self.ctx.fresh(),
                name,
                Call {
                    input,
                    ..Call::default()
                },
            )
            .await
    }

    async fn read(&self, name: &str, input: Value) -> Value {
        self.preview(name, input).await.unwrap()
    }

    async fn denied(&self, name: &str, input: Value) {
        let error = self.preview(name, input).await.unwrap_err();
        assert_eq!(error.code, ErrorCode::Forbidden, "{name}");
    }

    async fn plan(&self, name: &str, input: &Value) -> Plan {
        let call = Call {
            input: input.clone(),
            mode: Mode::Plan,
            plan_id: None,
        };
        serde_json::from_value(
            self.registry
                .dispatch(&self.ctx.fresh(), name, call)
                .await
                .unwrap(),
        )
        .unwrap()
    }

    async fn apply(&self, name: &str, input: Value, plan: &Plan) -> Result<Value, ApiError> {
        let ctx = self.ctx.fresh().with_approval(plan, &self.ctx.principal);
        self.registry
            .dispatch(&ctx, name, apply_call(input, plan))
            .await
    }

    async fn change(&self, name: &str, input: Value) -> Value {
        let plan = self.plan(name, &input).await;
        self.apply(name, input, &plan).await.unwrap()
    }
}

fn apply_call(input: Value, plan: &Plan) -> Call {
    Call {
        input,
        mode: Mode::Apply,
        plan_id: Some(plan.plan_id),
    }
}

struct FakeNode {
    network: NetworkId,
    id: NodeId,
    credential: TokenId,
}

impl FakeNode {
    async fn register(host: &Host, network: NetworkId, name: &str) -> Self {
        let credential = TokenId::generate();
        let node = host
            .operator()
            .change(
                "node.register",
                json!({
                    "network_id":network, "name":name, "credential_id":credential,
                    "capacity":{"cpu_millis":1000,"memory_mib":1024},
                    "ports":[{"first":27000,"last":27009}], "monthly_cost_cents":900
                }),
            )
            .await;
        Self {
            network,
            id: serde_json::from_value(node["id"].clone()).unwrap(),
            credential,
        }
    }

    fn client<'a>(&self, host: &'a Host) -> Client<'a> {
        let mut principal =
            Principal::new("issuer", [control::NODE_ASSIGNMENTS, control::NODE_REPORT])
                .authenticated(PrincipalKind::Node, self.credential, TestAuthority);
        principal.scope = format!("network:{}", self.network);
        host.client(principal)
    }

    fn reference(&self) -> Value {
        json!({"network_id":self.network,"node_id":self.id})
    }

    async fn poll(&self, host: &Host) -> Value {
        let mut input = self.reference();
        input["world_recovery"] = json!(true);
        self.client(host)
            .read(control::NODE_ASSIGNMENTS, input)
            .await
    }

    fn observation(&self, assignment: &Value, phase: &str) -> Value {
        json!({
            "network_id":self.network,"node_id":self.id,"instance_id":assignment["id"],
            "generation":assignment["generation"],"phase":phase,"reason":"node_acknowledged"
        })
    }

    async fn report(&self, host: &Host, assignment: &Value, phase: &str) {
        self.client(host)
            .change(control::NODE_REPORT, self.observation(assignment, phase))
            .await;
    }

    fn ready_heartbeat(&self, snapshot: &Value) -> Value {
        let assignment = &snapshot["assignments"][0];
        let manifest: Manifest = serde_json::from_value(assignment["manifest"].clone()).unwrap();
        let required = RuntimeRequirements::from(&manifest);
        let mut runtime = RuntimeReport {
            phase: RuntimePhase::Ready,
            capabilities: required.required_capabilities,
            release: required.release,
            map: required.map,
            connection_limit: required.connection_limit,
            participant_limit: required.participant_limit,
            connections: Some(0),
            participants: Some(0),
            ..Default::default()
        };
        runtime
            .capabilities
            .extend(["java".to_owned(), "velocity".to_owned()]);
        runtime.metrics.tick_count = 2;
        runtime.metrics.tps_milli = 20_000;
        runtime.metrics.rss_bytes = 512;
        json!({
            "network_id": self.network, "node_id": self.id, "generation": snapshot["generation"],
            "architecture": "test", "labels": ["test"], "logical_cpus": 4,
            "total_memory_bytes": 2048, "available_memory_bytes": 1024, "cpu_millis": 200,
            "cached_digests": [manifest.configuration],
            "instances": [{
                "instance_id":assignment["id"], "generation": assignment["generation"],
                "live": true, "ready": true, "cpu_millis": 100, "rss_bytes": 512,
                "attempts": 1, "limits_enforced": false, "log_rotations": 0, "log_error": false,
                "runtime": runtime
            }]
        })
    }
}

fn release(store: &Store, network: NetworkId) -> ReleaseId {
    let cms = Kraken::new(store.clone(), network);
    let author = AccountId::generate();
    cms.register_schema(Schema::new("message", 1, json!({"type":"string"})))
        .unwrap();
    let message = cms
        .create(
            "hub:welcome".parse().unwrap(),
            "message",
            1,
            json!("Welcome"),
        )
        .unwrap();
    let draft = cms.create_draft("dev", "First release", author).unwrap();
    let draft = cms
        .save_draft(
            draft.id,
            draft.edit_version,
            &[DraftEdit::Pin(message.reference())],
        )
        .unwrap();
    let candidate = cms.submit_draft(draft.id, draft.edit_version).unwrap();
    cms.publish(draft.id, candidate.digest, author)
        .unwrap()
        .release
}

struct Fixture {
    network: NetworkId,
    node: FakeNode,
    template: Value,
    group: Value,
}

impl Fixture {
    async fn create(host: &Host) -> Self {
        Self::with_capacity(host, json!({"players":20})).await
    }

    async fn with_capacity(host: &Host, capacity: Value) -> Self {
        Self::with_distro(host, capacity, "lobby").await
    }

    async fn with_distro(host: &Host, capacity: Value, distro: &str) -> Self {
        Self::with_replicas(host, capacity, distro, 1).await
    }

    async fn with_replicas(host: &Host, capacity: Value, distro: &str, replicas: u32) -> Self {
        Self::build(host, "test", capacity, distro, replicas, None).await
    }

    async fn named(host: &Host, name: &str, capacity: Value, distro: &str, replicas: u32) -> Self {
        Self::build(host, name, capacity, distro, replicas, None).await
    }

    /// A template that pins `game` under the name `ring`, or none.
    async fn with_game(
        host: &Host,
        capacity: Value,
        distro: &str,
        replicas: u32,
        game: Option<atoll_store::BlobId>,
    ) -> Self {
        Self::build(host, "test", capacity, distro, replicas, game).await
    }

    async fn build(
        host: &Host,
        name: &str,
        capacity: Value,
        distro: &str,
        replicas: u32,
        game: Option<atoll_store::BlobId>,
    ) -> Self {
        let op = host.operator();
        let created = op
            .change(
                "network.create",
                json!({
                    "name":name,"budget":{"cpu_millis":8000,"memory_mib":8192}
                }),
            )
            .await;
        let network = serde_json::from_value(created["id"].clone()).unwrap();
        op.change(
            "environment.create",
            json!({"network_id":network,"name":"dev"}),
        )
        .await;
        let node = FakeNode::register(host, network, "local").await;
        let template = op
            .change(
                "template.create",
                json!({"network_id":network,"name":"hub"}),
            )
            .await;
        let named = game.map(|_| {
            let manifest = br#"{"game":"ring","version":"1"}"#;
            host.store.blobs().put(manifest).unwrap()
        });
        let template = json!({
            "network_id":network,"template_id":template["id"],
            "manifest":{
                "runtime_digest":host.store.blobs().put(b"runtime").unwrap(),
                "configuration":host.store.blobs().put(b"[server]").unwrap(),
                "content_release":release(&host.store, network),
                "protocol":779,"distro":distro,"game":game,"game_manifest":named,"capacity":capacity,
                "resources":{
                    "steady":{"cpu_millis":200,"memory_mib":256},
                    "startup":{"cpu_millis":300,"memory_mib":512}
                }
            }
        });
        assert_eq!(
            op.change("template.publish", template.clone()).await["revision"],
            1
        );
        let group = op.change("group.create", json!({
            "network_id":network,"name":"hub","environment":"dev","kind":distro,
            "template_id":template["template_id"],"revision":1,"policy":{"fixed":{"replicas":replicas}}
        })).await;
        Self {
            network,
            node,
            template,
            group: json!({"network_id":network,"group_id":group["id"]}),
        }
    }

    fn scale(&self, replicas: u32) -> Value {
        let mut input = self.group.clone();
        input["replicas"] = json!(replicas);
        input
    }

    async fn ready_replica(&self, host: &Host) -> Replica {
        let assignment = &self.node.poll(host).await["assignments"][0];
        for phase in ["preparing", "starting", "ready"] {
            self.node.report(host, assignment, phase).await;
        }
        let snapshot = self.node.poll(host).await;
        self.node
            .client(host)
            .change(
                control::NODE_HEARTBEAT,
                self.node.ready_heartbeat(&snapshot),
            )
            .await;
        let instances: Vec<Instance> = serde_json::from_value(
            host.operator()
                .read("instance.list", self.group.clone())
                .await,
        )
        .unwrap();
        instances[0].routing_replica(Timestamp::now())
    }
}

#[tokio::test]
async fn reservation_inspection_and_limits_share_network_scope_and_revision_guards() {
    let dir = tempfile::tempdir().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::create(&host).await;
    let op = host.operator();
    let reader = host.client(Principal::new("reader", ["network.read"]));
    let mut outside = Principal::new("operator", ["network.read", "network.write"]);
    outside.scope = format!("network:{}", NetworkId::generate());
    let outside = host.client(outside);
    let scope = json!({"network_id": f.network});
    let inspect = "reservation.inspect";
    let get = "reservation.limits.get";
    let set = "reservation.limits.set";
    for name in [inspect, get, set] {
        let tool = host
            .registry
            .descriptor_by_tool(&name.replace('.', "_"))
            .unwrap();
        assert_eq!(tool.name, name);
        assert_eq!(tool.supports_plan, name == set);
        assert!(host.registry.mcp_allowed(name));
    }
    for name in [inspect, get] {
        outside.denied(name, scope.clone()).await;
        let missing = json!({"network_id": NetworkId::generate()});
        assert_eq!(
            reader.preview(name, missing).await.unwrap_err().code,
            ErrorCode::NotFound
        );
    }
    let empty = reader.read(inspect, scope.clone()).await;
    assert_eq!(empty["held"], 0);
    assert_eq!(empty["occupied"], 0);
    assert_eq!(empty["grants"], 0);
    assert_eq!(empty["reservations"], json!([]));
    let initial = reader.read(get, scope.clone()).await;
    assert_eq!(initial["revision"], 0);
    let input = json!({
        "network_id": f.network, "expected_revision": 0,
        "limits": {"participants": 8, "spectators": 4, "connections": 10,
                   "hold_seconds": 12, "reconnect_seconds": 30, "replay_seconds": 3600}
    });
    reader.denied(set, input.clone()).await;
    outside.denied(set, input.clone()).await;
    for (field, value) in [("hold_seconds", 0), ("replay_seconds", 59)] {
        let mut invalid = input.clone();
        invalid["limits"][field] = json!(value);
        assert_eq!(
            op.preview(set, invalid).await.unwrap_err().code,
            ErrorCode::InvalidInput
        );
    }
    // Omitting the replay window selects the 24-hour default.
    let mut defaulted = input.clone();
    defaulted["limits"]
        .as_object_mut()
        .unwrap()
        .remove("replay_seconds");
    assert_eq!(
        op.plan(set, &defaulted).await.impact.changes["next"]["limits"]["replay_seconds"],
        86_400
    );

    let development = op.plan(set, &input).await;
    op.change(
        "environment.create",
        json!({"network_id": f.network, "name": "prod"}),
    )
    .await;
    assert_eq!(
        op.apply(set, input.clone(), &development)
            .await
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );
    let plan = op.plan(set, &input).await;
    assert!(
        plan.impact
            .approvals
            .iter()
            .any(|grant| grant == "ops.production")
    );
    assert_eq!(reader.read(get, scope.clone()).await, initial);
    let ctx = op.ctx.fresh().with_approval(&plan, &op.ctx.principal);
    let apply = || {
        host.registry
            .dispatch(&ctx, set, apply_call(input.clone(), &plan))
    };
    let saved = apply().await.unwrap();
    assert_eq!(saved["revision"], 1);
    assert_eq!(saved["limits"], input["limits"]);
    assert_eq!(apply().await.unwrap(), saved);
    let audit = host
        .store
        .read(|tx| tx.get(AUDIT, &ctx.request_id))
        .unwrap()
        .unwrap();
    assert_eq!(audit.value, set);
    assert_eq!(
        op.preview(set, input).await.unwrap_err().code,
        ErrorCode::Conflict
    );
    assert_eq!(reader.read(inspect, scope.clone()).await, empty);
    assert_eq!(reader.read(get, scope).await, saved);
}

#[tokio::test]
async fn managed_requests_share_the_inspected_limits_and_survive_control_restart() {
    let dir = tempfile::tempdir().unwrap();
    let request = OperationId::generate();
    let route = RouteRequest::default();
    let inspect = "reservation.inspect";
    let (network, replica, claim, other) = {
        let host = Host::open(&dir);
        let f = Fixture::create(&host).await;
        let op = host.operator();
        let network = f.network;
        let scope = json!({"network_id": network});
        op.change(
            "reservation.limits.set",
            json!({
                "network_id": network, "expected_revision": 0,
                "limits": {"participants": 20, "spectators": 20, "connections": 1,
                           "hold_seconds": 30, "reconnect_seconds": 30}
            }),
        )
        .await;
        let replica = f.ready_replica(&host).await;
        let first = host.login(network, "First");
        let other = host.login(network, "Second");
        let seats = admission::Authority::managed(host.store.clone(), network);
        let claim = seats
            .reserve(request, first, &route, &replica, true)
            .unwrap();
        let view = op.read(inspect, scope.clone()).await;
        assert_eq!(view["held"], 1);
        assert_eq!(
            view["reservations"][0]["reservation"],
            json!(claim.reservation)
        );
        let redacted = view.to_string();
        for marker in [
            request.to_string(),
            first.reference.unwrap().to_string(),
            first.player.to_string(),
            first.epoch.to_string(),
        ] {
            assert!(!redacted.contains(&marker));
        }
        assert_eq!(
            seats.reserve(OperationId::generate(), other, &route, &replica, true),
            Err(SeatError::GlobalFull)
        );
        seats.redeem(&claim).unwrap();
        seats.confirm(&claim, first.epoch).unwrap();
        let arrived = op.read(inspect, scope).await;
        assert_eq!(arrived["held"], 0);
        assert_eq!(arrived["occupied"], 1);
        (network, replica, claim, other)
    };
    let host = Host::open(&dir);
    let seats = admission::Authority::managed(host.store.clone(), network);
    let scope = json!({"network_id": network});
    assert_eq!(
        seats.reserve(request, other, &route, &replica, true),
        Err(SeatError::Conflict)
    );
    for _ in 0..100 {
        assert_eq!(
            seats.reserve(request, claim.member, &route, &replica, true),
            Err(SeatError::Replay)
        );
    }
    let view = host.operator().read(inspect, scope.clone()).await;
    assert_eq!(view["occupied"], 1);
    assert_eq!(view["held"], 0);
    seats.release(&claim).unwrap();
    assert_eq!(host.operator().read(inspect, scope).await["occupied"], 0);
    assert_eq!(
        seats.reserve(request, claim.member, &route, &replica, true),
        Err(SeatError::Replay)
    );
    seats
        .reserve(OperationId::generate(), other, &route, &replica, true)
        .unwrap();
}

#[tokio::test]
async fn managed_admission_refreshes_policy_and_drain_state_between_handoff_steps() {
    let dir = tempfile::tempdir().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::create(&host).await;
    let op = host.operator();
    let replica = f.ready_replica(&host).await;
    let member = host.login(f.network, "Visitor");
    let seats = admission::Authority::managed(host.store.clone(), f.network);
    // Keep using the same authority and stale edge snapshot throughout.
    let reserve = || {
        seats.reserve(
            OperationId::generate(),
            member,
            &RouteRequest::default(),
            &replica,
            true,
        )
    };
    let held = reserve().unwrap();
    let publish = |revision, selection: &str| {
        op.change(
            "routing.policy.publish",
            json!({
                "network_id": f.network, "expected_revision": revision,
                "policy": {"rules": [{"name": "entry", "selection": selection}]}
            }),
        )
    };
    publish(0, "deny").await;
    assert_eq!(seats.redeem(&held), Err(SeatError::Stale));
    seats.release(&held).unwrap();
    assert_eq!(reserve(), Err(SeatError::Ineligible));

    publish(1, "lobby").await;
    let pending = reserve().unwrap();
    seats.redeem(&pending).unwrap();
    let mut drain = f.group;
    drain["instance_id"] = json!(replica.replica);
    drain["generation"] = json!(replica.generation);
    op.change("instance.drain", drain).await;
    assert_eq!(
        seats.confirm(&pending, member.epoch),
        Err(SeatError::Ineligible)
    );
    seats.release(&pending).unwrap();
    assert_eq!(reserve(), Err(SeatError::Ineligible));
    let view = seats.inspect().unwrap();
    assert_eq!((view.held, view.occupied), (0, 0));
}

#[tokio::test]
async fn party_seats_require_the_committed_roster_and_pinned_role_limits() {
    use atoll_social::{Change, commit, overview};
    use atoll_types::social::{FriendAction, FriendChange, InviteRequest, PartyAction};

    let dir = tempfile::tempdir().unwrap();
    let host = Host::open(&dir);
    let op = host.operator();
    let f = Fixture::with_capacity(
        &host,
        json!({
            "players": 3, "custom": {"participants": 2, "spectators": 1}
        }),
    )
    .await;
    let mut latest = f.template.clone();
    latest["manifest"]["capacity"]["custom"]["spectators"] = json!(2);
    op.change("template.publish", latest).await;
    let replica = f.ready_replica(&host).await;
    assert_eq!(replica.spectator_limit, Some(1));
    let network = f.network;
    let players = ["Leader", "Member"].map(|name| host.login(network, name));
    let [leader, member] = players.map(|p| p.reference.unwrap());
    let now = Timestamp::now();
    let [old, current] = host
        .store
        .write(|tx| {
            for (actor, target, action) in [
                (leader, member, FriendAction::Request),
                (member, leader, FriendAction::Accept),
            ] {
                commit(
                    tx,
                    network,
                    actor,
                    &Change::Friend(FriendChange { target, action }),
                    now,
                )?;
            }
            for action in [
                PartyAction::Create,
                PartyAction::Invite {
                    request: InviteRequest { recipient: member },
                },
            ] {
                commit(tx, network, leader, &Change::Party(action), now)?;
            }
            let before = overview(tx, network, leader, now)?.party.unwrap();
            let offer = before.invites[0];
            let accept = Change::Party(PartyAction::Accept {
                party: offer.party,
                invite: offer.id,
            });
            commit(tx, network, member, &accept, now)?;
            let after = overview(tx, network, leader, now)?.party.unwrap();
            Ok([before, after].map(|party| PartyRevision {
                party: party.party,
                revision: party.revision,
            }))
        })
        .unwrap();
    let scope = json!({"network_id": network});
    let seats = admission::Authority::managed(host.store.clone(), network);
    let route = RouteRequest {
        purpose: Purpose::PartyMove,
        party_size: 2,
        ..Default::default()
    };
    let spectate = RouteRequest {
        player_state: Some("spectator".into()),
        permissions: vec!["network.spectate".into()],
        ..route.clone()
    };
    let reserve = |party, route: &RouteRequest| {
        seats.reserve_party(
            OperationId::generate(),
            party,
            &players,
            route,
            &replica,
            true,
        )
    };
    assert_eq!(reserve(old, &route), Err(SeatError::Party));
    assert_eq!(reserve(current, &spectate), Err(SeatError::Full));
    assert_eq!(
        op.read("reservation.inspect", scope.clone()).await["held"],
        0
    );
    let claims = reserve(current, &route).unwrap();
    assert_eq!(claims.len(), 2);
    assert_eq!(claims[0].reservation, claims[1].reservation);
    let simulated = op
        .read(
            "routing.simulate",
            json!({"network_id": network, "request": {}}),
        )
        .await;
    assert_eq!(simulated["rejected"][0]["reason"], "full");
    assert_eq!(simulated["rejected"][0]["capacity"]["pending"], 2);
    let spectator = host.login(network, "Viewer");
    let spectate = RouteRequest {
        party_size: 1,
        purpose: Purpose::Join,
        ..spectate
    };
    seats
        .reserve(
            OperationId::generate(),
            spectator,
            &spectate,
            &replica,
            true,
        )
        .unwrap();
    assert_eq!(op.read("reservation.inspect", scope).await["held"], 3);
}

#[tokio::test]
async fn bedrock_switch_is_scoped_planned_and_preserves_advanced_settings() {
    let dir = tempfile::tempdir().unwrap();
    let host = Host::open(&dir);
    let network = NetworkId::generate();
    let get = "network.bedrock.get";
    let set = "network.bedrock.set";
    let mut op = host.operator();
    op.denied(get, json!({})).await;
    let mut reader = Principal::new("reader", ["network.read"]);
    reader.scope = format!("network:{network}");
    host.client(reader.clone()).denied(get, json!({})).await;
    host.client(reader)
        .denied(set, json!({"enabled":true}))
        .await;
    op.ctx.principal.scope = format!("network:{network}");
    let live =
        atoll_ops::bedrock::Host::new(network, true, || vec!["192.168.1.20".parse().unwrap()]);
    op.ctx = op.ctx.with_service(live.clone());
    let first = op.read(get, json!({})).await;
    assert_eq!(first["settings"]["enabled"], false);
    assert_eq!(first["settings"]["port"], 19132);
    let on = json!({"enabled":true,"port":19135,"name_mark":"!"});
    let plan = op.plan(set, &on).await;
    assert_eq!(op.read(get, json!({})).await, first);
    op.apply(set, on, &plan).await.unwrap();
    live.refresh(&host.store).unwrap();
    let settings = live.subscribe().borrow().clone();
    assert!(settings.enabled);
    assert_eq!(settings.port, 19135);
    assert_eq!(op.read(get, json!({})).await["listening"], false);
    live.report(&settings, Ok(()));
    for _ in 0..10 {
        live.failed("The client closed the connection.");
    }
    let view = op.read(get, json!({})).await;
    assert_eq!(view["listening"], true);
    assert_eq!(view["addresses"], json!(["192.168.1.20"]));
    assert_eq!(view["failures"].as_array().unwrap().len(), 8);
    let off = op.change(set, json!({"enabled":false})).await;
    assert_eq!(off["name_mark"], "!");
    assert_eq!(off["port"], 19135);
    for input in [
        json!({"enabled":true,"port":0}),
        json!({"enabled":true,"name_mark":"A"}),
        json!({"enabled":true,"public_address":"0.0.0.0"}),
    ] {
        assert_eq!(
            op.preview(set, input).await.unwrap_err().code,
            ErrorCode::InvalidInput
        );
    }
    op.ctx.principal.scope = format!("network:{}", NetworkId::generate());
    let other = op.read(get, json!({})).await;
    assert_eq!(other["settings"]["enabled"], false);
    assert_eq!(other["failures"], json!([]));
    assert!(other["accounts_checked"].is_null());
}

#[tokio::test]
async fn join_addresses_use_the_scoped_java_listener_and_the_current_host_rules() {
    let dir = tempfile::tempdir().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::with_distro(&host, json!({"players":20,"matches":8}), "arena").await;
    let op = host.operator();
    let join = "network.join";
    let scoped = |grant| {
        let mut reader = Principal::new("reader", [grant]);
        reader.scope = format!("network:{}", f.network);
        host.client(reader)
    };
    let friends = std::sync::Arc::new(control::Friends {
        home: || vec!["192.168.1.20".parse().unwrap(), "fd00::20".parse().unwrap()],
        pack_port: Some(8081),
        open: "atoll up --friends".into(),
        close: "atoll up".into(),
    });
    let with_proxy = |network, address: &str| {
        let mut client = scoped("network.read");
        client.ctx = client.ctx.with_service(control::JavaListener {
            network,
            address: address.parse().unwrap(),
            accounts_checked: true,
            friends: Some(friends.clone()),
        });
        client
    };
    op.denied(join, json!({})).await;
    scoped("system.read").denied(join, json!({})).await;
    let local = with_proxy(f.network, "127.0.0.1:23456");
    let result = local.read(join, json!({})).await;
    assert_eq!(result["address"], "127.0.0.1:23456");
    assert_eq!(result["port"], 23456);
    assert_eq!(result["local_only"], true);
    assert_eq!(result["hosts"], json!([]));
    assert_eq!(result["access"], "everyone");
    for (bind, expected) in [
        ("0.0.0.0:25565", "127.0.0.1"),
        ("[::]:24444", "[::1]:24444"),
    ] {
        let result = with_proxy(f.network, bind).read(join, json!({})).await;
        assert_eq!(result["address"], expected);
        assert_eq!(result["local_only"], true);
    }
    // Where this machine is in its own network is no business of a reader.
    for bind in [
        "10.0.0.5:25566",
        "169.254.1.1:25566",
        "100.64.0.9:25566",
        "100.127.255.1:25566",
        "[fd00::5]:25566",
        "[fe80::5]:25566",
        "[::ffff:192.168.0.5]:25566",
    ] {
        let reader = with_proxy(f.network, bind);
        let result = reader.read(join, json!({})).await;
        assert!(result["address"].is_null());
        assert_eq!(
            (&result["port"], &result["local_only"]),
            (&json!(25566), &json!(false))
        );
        let mut manager = Principal::new("manager", ["network.read", "network.write"]);
        manager.scope = format!("network:{}", f.network);
        let ctx = Context::new(manager)
            .with_service(WriteServices::new(host.store.clone(), Audit))
            .with_service(control::JavaListener {
                network: f.network,
                address: bind.parse().unwrap(),
                accounts_checked: true,
                friends: None,
            });
        let registry = &host.registry;
        let result = Client { registry, ctx }.read(join, json!({})).await;
        assert_eq!(result["address"], bind);
        assert!(result["friends"].is_null());
    }
    // How friends get in: before the network is open to them, and after.
    for (bind, open, address, addresses) in [
        (
            "127.0.0.1:25565",
            false,
            "127.0.0.1",
            json!(["192.168.1.20"]),
        ),
        (
            "0.0.0.0:25570",
            true,
            "192.168.1.20:25570",
            json!(["192.168.1.20:25570"]),
        ),
        (
            "[::]:25570",
            true,
            "192.168.1.20:25570",
            json!(["192.168.1.20:25570", "[fd00::20]:25570"]),
        ),
        (
            "192.168.1.9:25565",
            true,
            "192.168.1.9",
            json!(["192.168.1.9"]),
        ),
    ] {
        let reader = with_proxy(f.network, bind);
        let seen = reader.read(join, json!({})).await;
        assert_eq!(seen["open"], open, "{bind}");
        assert!(seen["friends"].is_null());
        let text = seen.to_string();
        assert!(!text.contains("192.168.1") && !text.contains("atoll up"));

        let mut manager = Principal::new("manager", ["network.read", "network.write"]);
        manager.scope = format!("network:{}", f.network);
        let mut client = host.client(manager);
        client.ctx = client.ctx.with_service(control::JavaListener {
            network: f.network,
            address: bind.parse().unwrap(),
            accounts_checked: true,
            friends: Some(friends.clone()),
        });
        let seen = client.read(join, json!({})).await;
        assert_eq!(seen["address"], address, "{bind}");
        assert_eq!(seen["local_only"], !open);
        assert_eq!(seen["friends"]["addresses"], addresses);
        assert_eq!(seen["friends"]["ports"], json!([seen["port"], 8081]));
        assert_eq!(seen["friends"]["open_command"], "atoll up --friends");
    }
    for address in ["203.0.113.7", "100.63.0.1", "100.128.0.1"] {
        let public = with_proxy(f.network, &format!("{address}:25565"));
        assert_eq!(public.read(join, json!({})).await["address"], address);
    }
    for other in [
        scoped("network.read"),
        with_proxy(NetworkId::generate(), "127.0.0.1:23456"),
    ] {
        let result = other.read(join, json!({})).await;
        assert!(result["address"].is_null() && result["port"].is_null());
    }

    op.change(
        "queue.settings.set",
        json!({
            "network_id": f.network, "expected_revision":0,
            "policy":{"rooms":[{
                "host":"game.localhost", "group":f.group["group_id"], "minimum":1,
                "shorten_at":2, "capacity":2, "countdown_seconds":2, "short_seconds":0
            }]}
        }),
    )
    .await;
    let result = local.read(join, json!({})).await;
    let game = &result["hosts"][0];
    assert_eq!(game["group_id"], f.group["group_id"]);
    assert_eq!(game["address"], "game.localhost:23456");
    assert_eq!(game["room"], true);

    op.change(
        "routing.policy.publish",
        json!({
            "network_id": f.network, "expected_revision":0,
            "policy": {"rules":[
                {"name":"protected","when":{"host":"*.private.invalid"},"selection":"deny"},
                {"name":"shadowed","when":{"host":"hub.private.invalid"},"selection":"lobby"},
                {"name":"public","when":{"host":"Play.Example.Invalid."},"selection":"lobby"},
                {"name":"default"}
            ]}
        }),
    )
    .await;
    let published = with_proxy(f.network, "0.0.0.0:25565")
        .read(join, json!({}))
        .await;
    assert_eq!(published["address"], "play.example.invalid");
    assert_eq!(published["port"], 25565);
    assert_eq!(published["local_only"], false);
    let hosts = published["hosts"].as_array().unwrap();
    assert_eq!(hosts.len(), 3);
    assert_eq!(hosts[0]["address"], "game.localhost");
    assert_eq!(hosts[0]["local_only"], true);
    assert_eq!(hosts[1]["host"], "hub.private.invalid");
    assert!(hosts[1]["address"].is_null());
    assert_eq!(hosts[2]["selection"], "lobby");
    assert_eq!(
        local.read(join, json!({})).await["address"],
        "127.0.0.1:23456"
    );

    op.change(
        "routing.policy.publish",
        json!({
            "network_id": f.network, "expected_revision":1,
            "policy": {"rules":[
                {"name":"game","when":{"host":"arena.example.invalid"},
                    "group":f.group["group_id"]},
                {"name":"second","when":{"host":"play.example.invalid"}},
                {"name":"third","when":{"host":"beta.example.invalid"},"selection":"lobby"},
                {"name":"default"}
            ]}
        }),
    )
    .await;
    // The first rule for a lobby wins, with or without a selection, and not
    // the first name in the alphabet or the name of a game.
    let ordered = with_proxy(f.network, "0.0.0.0:25565")
        .read(join, json!({}))
        .await;
    assert_eq!(ordered["address"], "play.example.invalid");
    assert_eq!(ordered["local_only"], false);

    op.change(
        "routing.policy.publish",
        json!({
            "network_id": f.network, "expected_revision":2,
            "policy": {"rules":[{"name":"closed","selection":"deny"}]}
        }),
    )
    .await;
    let closed = local.read(join, json!({})).await;
    assert_eq!(closed["port"], 23456);
    assert!(closed["address"].is_null() && closed["hosts"][0]["address"].is_null());
}

#[tokio::test]
async fn a_rule_that_names_the_lobby_itself_is_the_way_into_the_network() {
    let dir = tempfile::tempdir().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::create(&host).await;
    let op = host.operator();
    op.change(
        "routing.policy.publish",
        json!({
            "network_id": f.network, "expected_revision":0,
            "policy": {"rules":[
                {"name":"lobby","when":{"host":"play.example.invalid"},
                    "group":f.group["group_id"]},
                {"name":"default"}
            ]}
        }),
    )
    .await;
    let mut reader = Principal::new("reader", ["network.read"]);
    reader.scope = format!("network:{}", f.network);
    let mut reader = host.client(reader);
    reader.ctx = reader.ctx.with_service(control::JavaListener {
        network: f.network,
        address: "0.0.0.0:25565".parse().unwrap(),
        accounts_checked: true,
        friends: None,
    });
    let result = reader.read("network.join", json!({})).await;
    assert_eq!(result["address"], "play.example.invalid");
    assert_eq!(result["local_only"], false);
}

#[tokio::test]
async fn routing_publication_is_scoped_validated_and_audited_once() {
    let dir = tempfile::tempdir().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::create(&host).await;
    let op = host.operator();
    let reader = host.client(Principal::new("reader", ["network.read"]));
    let mut outside = Principal::new("operator", ["network.read", "network.write"]);
    outside.scope = format!("network:{}", NetworkId::generate());
    let outside = host.client(outside);
    let scope = json!({"network_id": f.network});
    let get = "routing.policy.get";
    let publish = "routing.policy.publish";
    let validate = "routing.policy.validate";
    let history = "routing.policy.history";
    let mut policy = reader.read(get, scope.clone()).await;
    assert_eq!(policy["revision"], 0);
    policy["policy"]["rules"][0]["name"] = json!("primary");
    let proposal = json!({"network_id": f.network, "policy": policy["policy"]});
    let mut input = proposal.clone();
    input["expected_revision"] = json!(0);
    outside.denied(get, scope.clone()).await;
    outside.denied(history, scope.clone()).await;
    outside.denied(validate, proposal.clone()).await;
    outside.denied(publish, input.clone()).await;
    reader.denied(publish, input.clone()).await;
    assert_eq!(reader.read(validate, proposal).await["errors"], json!([]));

    let plan = op.plan(publish, &input).await;
    let stale = op.plan(publish, &input).await;
    assert_eq!(reader.read(get, scope.clone()).await["revision"], 0);
    let ctx = op.ctx.fresh().with_approval(&plan, &op.ctx.principal);
    let apply = || {
        host.registry
            .dispatch(&ctx, publish, apply_call(input.clone(), &plan))
    };
    let receipt = apply().await.unwrap();
    assert_eq!(receipt["revision"], 1);
    assert_eq!(apply().await.unwrap(), receipt);
    let audit = host
        .store
        .read(|tx| tx.get(AUDIT, &ctx.request_id))
        .unwrap()
        .unwrap();
    assert_eq!(audit.value, publish);
    assert_eq!(
        op.apply(publish, input, &stale).await.unwrap_err().code,
        ErrorCode::Conflict
    );

    let mut invalid = json!({"network_id": f.network, "policy": {"rules": []}});
    let errors = reader.read(validate, invalid.clone()).await;
    assert!(
        errors["errors"][0]["path"]
            .as_str()
            .unwrap()
            .ends_with("rules")
    );
    invalid["expected_revision"] = json!(1);
    let error = op.preview(publish, invalid).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(
        error
            .field_paths()
            .iter()
            .any(|path| path.ends_with("rules"))
    );
    assert_eq!(reader.read(get, scope.clone()).await, receipt);
    assert_eq!(reader.read(history, scope).await, json!([receipt]));
}

#[tokio::test]
async fn routing_publication_rechecks_production_approval_before_activation() {
    let dir = tempfile::tempdir().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::create(&host).await;
    let op = host.operator();
    let scope = json!({"network_id": f.network});
    let mut policy = op.read("routing.policy.get", scope.clone()).await["policy"].clone();
    policy["rules"][0]["name"] = json!("reviewed");
    let proposal = json!({"network_id": f.network, "policy": policy, "expected_revision": 0});
    let publish = "routing.policy.publish";
    let development = op.plan(publish, &proposal).await;
    op.change(
        "environment.create",
        json!({"network_id": f.network, "name": "prod"}),
    )
    .await;
    let stale = op
        .apply(publish, proposal.clone(), &development)
        .await
        .unwrap_err();
    assert_eq!(stale.code, ErrorCode::Conflict);
    let plan = op.plan(publish, &proposal).await;
    assert!(
        plan.impact
            .approvals
            .iter()
            .any(|grant| grant == "ops.production")
    );
    let error = host
        .registry
        .dispatch(
            &op.ctx.fresh(),
            publish,
            apply_call(proposal.clone(), &plan),
        )
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(op.read("routing.policy.get", scope).await["revision"], 0);
    assert_eq!(
        op.apply(publish, proposal, &plan).await.unwrap()["revision"],
        1
    );
}

#[tokio::test]
async fn routing_simulation_reads_the_live_directory_without_changing_assignments() {
    let dir = tempfile::tempdir().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::create(&host).await;
    let op = host.operator();
    op.change(
        "routing.policy.publish",
        json!({
            "network_id": f.network,
            "expected_revision": 0,
            "policy": {"rules": [
                {"name": "hub", "when": {"host": "play.example.invalid"}, "selection": "lobby"},
                {"name": "closed", "selection": "deny"}
            ]}
        }),
    )
    .await;
    let assignment = &f.node.poll(&host).await["assignments"][0];
    for phase in ["preparing", "starting", "ready"] {
        f.node.report(&host, assignment, phase).await;
    }
    let snapshot = f.node.poll(&host).await;
    f.node
        .client(&host)
        .change(control::NODE_HEARTBEAT, f.node.ready_heartbeat(&snapshot))
        .await;
    let before = op.read("instance.list", f.group.clone()).await;
    let simulate = "routing.simulate";
    let mut viewer = Principal::new("reader", ["network.read"]);
    viewer.scope = format!("network:{}", f.network);
    let reader = host.client(viewer);
    let descriptor = host
        .registry
        .descriptor_by_tool("routing_simulate")
        .unwrap();
    assert_eq!(descriptor.name, simulate);
    assert!(host.registry.mcp_allowed(simulate));
    assert!(!descriptor.supports_plan);
    let request = json!({
        "network_id": f.network,
        "request": {"host": "play.example.invalid", "protocol": 779}
    });
    let mut foreign = request.clone();
    foreign["network_id"] = json!(NetworkId::generate());
    reader.denied(simulate, foreign).await;
    let result = reader.read(simulate, request.clone()).await;
    assert_eq!(result["revision"], 1);
    assert_eq!(result["matched_rule"], "hub");
    assert_eq!(result["outcome"], "selected");
    assert_eq!(result["selected"]["replica"], assignment["id"]);
    assert_eq!(result["selected"]["generation"], assignment["generation"]);
    assert_eq!(reader.read(simulate, request.clone()).await, result);
    assert_eq!(f.node.poll(&host).await, snapshot);
    assert_eq!(op.read("instance.list", f.group.clone()).await, before);

    let mut drain = f.group;
    drain["instance_id"] = assignment["id"].clone();
    drain["generation"] = assignment["generation"].clone();
    op.change("instance.drain", drain).await;
    let result = reader.read(simulate, request).await;
    assert_eq!(result["outcome"], "no_destination");
    assert_eq!(result["rejected"][0]["reason"], "draining");
    assert_eq!(result["fallback_order"], json!([]));
}

#[tokio::test]
async fn restart_keeps_unacknowledged_work_and_scaling_reuses_reservations() {
    let dir = tempfile::tempdir().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::create(&host).await;
    let initial = f.node.poll(&host).await;
    assert_eq!(initial["assignments"].as_array().unwrap().len(), 1);
    drop(host);

    let host = Host::open(&dir);
    let op = host.operator();
    assert_eq!(f.node.poll(&host).await, initial);
    let mut resume = f.node.reference();
    resume["after"] = initial["generation"].clone();
    let node = f.node.client(&host);
    let current = node.read(control::NODE_ASSIGNMENTS, resume.clone()).await;
    assert_eq!(current["unchanged"], true);
    assert_eq!(current["assignments"], json!([]));
    let mut up = f.scale(2);
    let plan = op.plan("group.scale", &up).await;
    assert_eq!(op.read("group.scale", up.clone()).await, json!(plan.impact));
    assert!(!plan.impact.recovery.is_empty());
    // Clients can send the typed default explicitly when applying a plan.
    up["expires_at"] = Value::Null;
    assert_eq!(plan.impact.changes["actions"].as_array().unwrap().len(), 1);
    // Both reservations use the same fixed-price host.
    assert_eq!(plan.impact.changes["incremental_monthly_cents"], 0);
    assert_eq!(plan.impact.changes["before"]["capacity"]["players"], 20);
    assert_eq!(plan.impact.changes["after"]["capacity"]["players"], 40);
    assert_eq!(plan.impact.changes["after"]["ready_capacity"]["players"], 0);
    assert_eq!(f.node.poll(&host).await, initial);

    // Replaying the same receipt cannot consume the last startup slot twice.
    let ctx = op.ctx.fresh();
    let apply = || {
        host.registry
            .dispatch(&ctx, "group.scale", apply_call(up.clone(), &plan))
    };
    let (a, b) = tokio::join!(apply(), apply());
    assert_eq!(a.unwrap(), b.unwrap());
    let audit = host
        .store
        .read(|tx| tx.get(AUDIT, &ctx.request_id))
        .unwrap()
        .unwrap();
    assert_eq!(audit.value, "group.scale");
    let full = f.node.poll(&host).await;
    let reservations = full["assignments"].as_array().unwrap();
    assert_eq!(reservations.len(), 2);
    assert_ne!(reservations[0]["port"], reservations[1]["port"]);
    let start = &plan.impact.changes["actions"][0];
    assert_eq!(start["action"], "start");
    assert!(
        reservations
            .iter()
            .any(|a| a["id"] == start["id"] && a["port"] == start["port"])
    );
    assert_eq!(node.read(control::NODE_ASSIGNMENTS, resume).await, full);
    for _ in 0..2 {
        let plan = op.plan("group.reconcile", &f.group).await;
        assert_eq!(plan.impact.changes["actions"], json!([]));
        op.apply("group.reconcile", f.group.clone(), &plan)
            .await
            .unwrap();
    }
    assert_eq!(f.node.poll(&host).await, full);
    let blocked = op.plan("group.scale", &f.scale(3)).await;
    assert!(
        blocked.impact.changes["blocked"]
            .to_string()
            .contains("memory")
    );
    assert!(blocked.impact.cost.is_some());
    assert_eq!(
        op.apply("group.scale", f.scale(3), &blocked)
            .await
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );
    assert_eq!(f.node.poll(&host).await, full);
    op.change("group.scale", f.scale(1)).await;
    let down = f.node.poll(&host).await;
    let cancelled = down["assignments"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["intent"] == "stop")
        .unwrap();
    f.node.report(&host, cancelled, "stopped").await;
    assert_eq!(
        f.node.poll(&host).await["assignments"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn completed_node_reports_do_not_exhaust_the_issuers_pending_plan_limit() {
    let dir = tempfile::tempdir().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::create(&host).await;
    let poll = f.node.poll(&host).await;
    let assignment = &poll["assignments"][0];
    for phase in ["preparing", "starting", "ready"] {
        f.node.report(&host, assignment, phase).await;
    }
    // The limit is 256 outstanding proposals per issuer, across all nodes.
    for _ in 0..128 {
        f.node.report(&host, assignment, "allocated").await;
        f.node.report(&host, assignment, "ready").await;
    }
}

#[tokio::test]
async fn two_plans_cannot_reserve_the_same_startup_capacity() {
    let dir = tempfile::tempdir().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::create(&host).await;
    let op = host.operator();
    let create = json!({
        "network_id":f.network,"name":"other","environment":"dev","kind":"lobby",
        "template_id":f.template["template_id"],"revision":1,"policy":{"fixed":{"replicas":1}}
    });
    let scale = op.plan("group.scale", &f.scale(2)).await;
    let new = op.plan("group.create", &create).await;
    let (one, two) = tokio::join!(
        op.apply("group.scale", f.scale(2), &scale),
        op.apply("group.create", create, &new)
    );
    let error = match (one, two) {
        (Ok(_), Err(error)) | (Err(error), Ok(_)) => error,
        _ => panic!("expected exactly one reservation"),
    };
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(
        f.node.poll(&host).await["assignments"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
}

#[tokio::test]
async fn moving_out_and_back_preserves_identity_and_fences_old_processes() {
    let dir = tempfile::tempdir().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::create(&host).await;
    let op = host.operator();
    let remote = FakeNode::register(&host, f.network, "remote").await;
    let mut revision = f.template.clone();
    revision["manifest"]["configuration"] = json!(host.store.blobs().put(b"new").unwrap());
    assert_eq!(op.change("template.publish", revision).await["revision"], 2);

    for (source, destination) in [(&f.node, &remote), (&remote, &f.node)] {
        let assignment = &source.poll(&host).await["assignments"][0];
        let mut target = f.group.clone();
        target["instance_id"] = assignment["id"].clone();
        target["generation"] = assignment["generation"].clone();
        let skipped = source.observation(assignment, "ready");
        let invalid = source
            .client(&host)
            .preview(control::NODE_REPORT, skipped)
            .await
            .unwrap_err();
        assert_eq!(invalid.code, ErrorCode::Conflict);
        for phase in ["preparing", "starting", "ready"] {
            if phase == "ready" {
                let mut mismatch = source.observation(assignment, phase);
                mismatch["capacity"] = json!({"players":21});
                let error = source
                    .client(&host)
                    .preview(control::NODE_REPORT, mismatch)
                    .await
                    .unwrap_err();
                assert_eq!(error.code, ErrorCode::InvalidInput);
            }
            source.report(&host, assignment, phase).await;
        }
        let mut cordon = source.reference();
        cordon["cordoned"] = json!(true);
        op.change("node.cordon", cordon).await;
        for (command, intent, phase) in [
            ("instance.drain", "drain", "draining"),
            ("instance.stop", "stop", "saving"),
        ] {
            let before = source.poll(&host).await;
            let plan = op.plan(command, &target).await;
            assert!(!plan.impact.recovery.is_empty());
            assert_eq!(plan.impact.changes["actions"].as_array().unwrap().len(), 1);
            if command == "instance.stop" {
                assert!(plan.impact.approvals.iter().any(|a| a == "ops.production"));
                let unconfirmed = apply_call(target.clone(), &plan);
                let error = host
                    .registry
                    .dispatch(&op.ctx.fresh(), command, unconfirmed)
                    .await
                    .unwrap_err();
                assert_eq!(error.code, ErrorCode::Forbidden);
            }
            assert_eq!(source.poll(&host).await, before);
            op.apply(command, target.clone(), &plan).await.unwrap();
            assert_eq!(source.poll(&host).await["assignments"][0]["intent"], intent);
            source.report(&host, assignment, phase).await;
        }
        source.report(&host, assignment, "stopped").await;
        let instances = op.read("instance.list", f.group.clone()).await;
        let history = instances[0]["transitions"].as_array().unwrap();
        let phases: Vec<_> = history
            .iter()
            .map(|t| t["phase"].as_str().unwrap())
            .collect();
        assert!(phases.ends_with(&[
            "pending",
            "assigned",
            "preparing",
            "starting",
            "ready",
            "draining",
            "saving",
            "stopped"
        ]));
        for transition in history {
            assert!(!transition["reason"].as_str().unwrap().is_empty());
            serde_json::from_value::<Timestamp>(transition["at"].clone()).unwrap();
        }
        let mut uncordon = destination.reference();
        uncordon["cordoned"] = json!(false);
        op.change("node.cordon", uncordon).await;
        destination.inventory(&host, json!({})).await;
        op.change("group.reconcile", f.group.clone()).await;
        let moved = &destination.poll(&host).await["assignments"][0];
        assert_eq!(moved["node_id"], json!(destination.id));
        assert_eq!(moved["id"], assignment["id"]);
        assert_eq!(
            moved["generation"],
            assignment["generation"].as_u64().unwrap() + 1
        );
        assert_eq!(moved["manifest"], assignment["manifest"]);
        assert_eq!(
            moved["manifest"]["content_release"],
            f.template["manifest"]["content_release"]
        );
        let stale = destination.observation(assignment, "failed");
        assert_eq!(
            destination
                .client(&host)
                .preview(control::NODE_REPORT, stale)
                .await
                .unwrap_err()
                .code,
            ErrorCode::Conflict
        );
        source
            .client(&host)
            .denied(control::NODE_ASSIGNMENTS, destination.reference())
            .await;
    }
}

#[tokio::test]
async fn ready_buffer_counts_allocations_and_only_accepts_temporary_overrides() {
    let dir = tempfile::tempdir().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::create(&host).await;
    let op = host.operator();
    let first = &f.node.poll(&host).await["assignments"][0];
    f.node.report(&host, first, "failed").await;
    let failed = op.read("instance.list", f.group.clone()).await;
    assert_eq!(failed[0]["phase"], "failed");
    f.node.report(&host, first, "failed").await;
    assert_eq!(op.read("instance.list", f.group).await, failed);

    let policy = json!({"ready_buffer":{"ready":1,"max":2}});
    let group = op
        .change(
            "group.create",
            json!({
                "network_id":f.network, "name":"warm", "environment":"dev", "kind":"lobby",
                "template_id":f.template["template_id"], "revision":1, "policy":policy
            }),
        )
        .await;
    let target = json!({"network_id":f.network,"group_id":group["id"]});
    let warm = &f.node.poll(&host).await["assignments"][0];
    for phase in ["preparing", "starting", "ready", "allocated"] {
        f.node.report(&host, warm, phase).await;
    }
    op.change("group.reconcile", target.clone()).await;
    let full = f.node.poll(&host).await;
    let active = full["assignments"].as_array().unwrap();
    assert_eq!(active.len(), 2);
    let next = active.iter().find(|a| a["id"] != warm["id"]).unwrap();
    let client = f.node.client(&host);
    let release = f.node.observation(warm, "ready");
    let boot = f.node.observation(next, "preparing");
    let release_plan = client.plan(control::NODE_REPORT, &release).await;
    let boot_plan = client.plan(control::NODE_REPORT, &boot).await;
    client
        .apply(control::NODE_REPORT, release, &release_plan)
        .await
        .unwrap();
    client
        .apply(control::NODE_REPORT, boot, &boot_plan)
        .await
        .unwrap();

    let mut scale = target.clone();
    scale["replicas"] = json!(1);
    let err = op.preview("group.scale", scale.clone()).await.unwrap_err();
    assert_eq!(err.field_paths(), ["expires_at"]);
    let end = Timestamp::now()
        .checked_add(std::time::Duration::from_secs(600))
        .unwrap();
    scale["expires_at"] = json!(end);
    op.change("group.scale", scale).await;
    let current = op.read("group.get", target).await;
    assert_eq!(current["policy"], policy);
    assert_eq!(current["manual"], json!({"replicas":1,"expires_at":end}));
}

#[tokio::test]
async fn grants_scope_and_validation_errors_are_checked_before_scheduling() {
    let dir = tempfile::tempdir().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::create(&host).await;
    let viewer = host.client(Principal::new("reader", ["network.read"]));
    viewer.denied("group.scale", f.scale(0)).await;
    let mut outside = Principal::new("operator", ["network.read", "network.scale"]);
    outside.scope = format!("network:{}", NetworkId::generate());
    for (name, input) in [
        ("group.scale", f.scale(0)),
        ("instance.list", f.group.clone()),
    ] {
        host.client(outside.clone()).denied(name, input).await;
    }
    let before = f.node.poll(&host).await;
    for (field, invalid) in [
        ("distro", json!("unknown")),
        ("protocol", json!(1)),
        ("pack", json!(atoll_store::BlobId::digest(b"absent"))),
    ] {
        let mut publication = f.template.clone();
        publication["manifest"][field] = invalid;
        let error = host
            .operator()
            .preview("template.publish", publication)
            .await
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert!(error.field_paths().iter().any(|path| path.ends_with(field)));
    }
    assert_eq!(f.node.poll(&host).await, before);
}

#[tokio::test]
async fn health_is_bounded_to_the_reporting_identity_and_never_advances_placement() {
    let dir = tempfile::tempdir().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::create(&host).await;
    let other = FakeNode::register(&host, f.network, "other").await;
    let node = f.node.client(&host);
    let operator = host.operator();
    let snapshot = f.node.poll(&host).await;
    let mut heartbeat = f.node.ready_heartbeat(&snapshot);
    let name = control::NODE_HEARTBEAT;
    // A live process alone cannot attest to engine readiness.
    let mut unconfirmed = heartbeat.clone();
    unconfirmed["instances"][0]["runtime"] = Value::Null;
    let error = node.preview(name, unconfirmed).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(error.field_paths().contains(&"instances"));

    // Even a ready runtime matching the assignment cannot advance placement.
    let other_node = other.client(&host);
    other_node.denied(name, heartbeat.clone()).await;
    let mut forged = heartbeat.clone();
    forged["node_id"] = json!(other.id);
    other_node.denied(name, forged).await;
    node.denied("node.health", f.node.reference()).await;
    assert_eq!(
        operator.read("node.health", f.node.reference()).await,
        json!([])
    );

    let stale = node.plan(name, &heartbeat).await;
    let at = node.change(name, heartbeat.clone()).await;
    assert_eq!(
        node.apply(name, heartbeat.clone(), &stale)
            .await
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );
    let samples = operator.read("node.health", f.node.reference()).await;
    assert_eq!(samples[0]["at"], at);
    assert_eq!(samples[0]["heartbeat"]["instances"], heartbeat["instances"]);
    assert_eq!(f.node.poll(&host).await, snapshot);
    assert_eq!(
        operator.read("instance.list", f.group.clone()).await[0]["phase"],
        "assigned"
    );

    for (field, invalid_value) in [
        ("io_pressure_millis", json!(1001)),
        ("labels", json!(vec!["x"; 33])),
        ("cached_digests", json!(["invalid"])),
    ] {
        let mut bad = heartbeat.clone();
        bad[field] = invalid_value;
        assert_eq!(
            node.preview(name, bad).await.unwrap_err().code,
            ErrorCode::InvalidInput
        );
    }
    let mut stale = heartbeat.clone();
    stale["instances"][0]["generation"] = json!(0);
    assert_eq!(
        node.preview(name, stale).await.unwrap_err().code,
        ErrorCode::Conflict
    );
    let mut stale = heartbeat.clone();
    stale["generation"] = json!(1);
    assert_eq!(
        node.preview(name, stale).await.unwrap_err().code,
        ErrorCode::Conflict
    );
    f.node
        .report(&host, &snapshot["assignments"][0], "failed")
        .await;
    assert_eq!(
        node.preview(name, heartbeat.clone())
            .await
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );
    heartbeat["instances"] = json!([]);
    node.change(name, heartbeat).await;
}

#[tokio::test]
async fn crash_replacement_rechecks_the_whole_startup_peak() {
    let dir = tempfile::tempdir().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::create(&host).await;
    host.operator().change("group.scale", f.scale(2)).await;
    let snapshot = f.node.poll(&host).await;
    let first = &snapshot["assignments"][0];
    for a in snapshot["assignments"].as_array().unwrap() {
        for phase in ["preparing", "starting", "ready"] {
            f.node.report(&host, a, phase).await;
        }
    }
    let mut crash = f.node.observation(first, "failed");
    crash["restart"] = json!(true);
    let node = f.node.client(&host);
    let stale = node.plan(control::NODE_REPORT, &crash).await;
    assert_eq!(stale.impact.changes["replacement"]["generation"], 2);
    // Two steady reservations and the third startup now consume all memory.
    host.operator().change("group.scale", f.scale(3)).await;
    let error = node
        .apply(control::NODE_REPORT, crash.clone(), &stale)
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    let safe = node.plan(control::NODE_REPORT, &crash).await;
    assert!(safe.impact.changes["replacement"].is_null());
    node.apply(control::NODE_REPORT, crash, &safe)
        .await
        .unwrap();
    let after = f.node.poll(&host).await;
    assert_eq!(after["assignments"].as_array().unwrap().len(), 2);
    assert!(
        after["assignments"]
            .as_array()
            .unwrap()
            .iter()
            .all(|a| a["id"] != first["id"])
    );
}
