//! Live staff console through the real registry: directory fields per role,
//! stale actions and the observation handoff with restore.
#![cfg(test)]

use std::time::Duration;

use atoll_auth::{
    Authenticator, Issued, Scope,
    players::{
        PlayerSession, Subject,
        console::{DIRECTORY_TOPIC, DirectoryEvent},
        game::Command,
    },
    registry,
};
use atoll_moderation::{
    decisions::{Change, Confirmation, NetworkPolicy, RoleLimits, commit, configure},
    feed::Feed,
    observe::{Effect, GameMode, Outcome, Signal, Snapshot, Stage},
};
use atoll_ops::{Authority, Call, Context, Mode, Plan, Principal, PrincipalKind, Registry};
use atoll_store::{EventStream, ReadTransaction, Storage, Store, WriteTransaction, WriteTx};
use atoll_types::{
    AccountId, ApiError, CaseId, ErrorCode, InstanceId, NetworkId, OperationId, Timestamp, TokenId,
    moderation::{Explanation, SanctionKind, SanctionScope},
    players::{Destination, PlayerRef, Profile},
    sanctions::Issue,
};
use serde_json::{Value, json};

struct Host {
    auth: Authenticator,
    registry: Registry,
    store: Store,
    network: NetworkId,
}

impl Host {
    fn staff(&self, session: &Issued) -> Context {
        self.scoped(session, Some(Scope::Network(self.network)))
    }

    fn scoped(&self, session: &Issued, scope: Option<Scope>) -> Context {
        let principal = self
            .auth
            .authenticate(&session.token, PrincipalKind::Staff, scope)
            .unwrap();
        self.auth.context(principal)
    }

    async fn read(&self, ctx: &Context, op: &str, input: Value) -> Result<Value, ApiError> {
        let call = Call {
            input,
            ..Call::default()
        };
        self.registry.dispatch(&ctx.fresh(), op, call).await
    }

    async fn plan(&self, ctx: &Context, op: &str, input: &Value) -> Result<Plan, ApiError> {
        let call = Call {
            mode: Mode::Plan,
            input: input.clone(),
            plan_id: None,
        };
        let value = self.registry.dispatch(&ctx.fresh(), op, call).await?;
        Ok(serde_json::from_value(value).unwrap())
    }

    async fn apply(
        &self,
        ctx: &Context,
        op: &str,
        plan: &Plan,
        input: Value,
    ) -> Result<Value, ApiError> {
        let request = ctx.fresh().with_approval(plan, &ctx.principal);
        let call = Call {
            mode: Mode::Apply,
            input,
            plan_id: Some(plan.plan_id),
        };
        self.registry.dispatch(&request, op, call).await
    }

    async fn change(&self, ctx: &Context, op: &str, input: Value) -> Result<Value, ApiError> {
        let plan = self.plan(ctx, op, &input).await?;
        self.apply(ctx, op, &plan, input).await
    }

    fn login(&self, name: &str, player: &str, backend: InstanceId) -> PlayerSession {
        self.auth
            .player_login(
                Subject {
                    network: self.network,
                    player: player.parse().unwrap(),
                },
                Profile {
                    name: name.into(),
                    skin: None,
                },
                Destination {
                    proxy: InstanceId::generate(),
                    backend,
                    world: "lobby".into(),
                },
            )
            .unwrap()
    }

    fn transfer(&self, session: &PlayerSession, backend: InstanceId) -> PlayerSession {
        let mut destination = session.session().destination.clone();
        destination.backend = backend;
        self.auth.player_transfer(session, destination).unwrap()
    }

    async fn account(&self, owner: &Context, handle: &str, role: &str) -> Issued {
        let password = OperationId::generate().to_string();
        let id = self
            .change(
                owner,
                "account.create",
                json!({"handle":handle, "display_name":handle, "password":password}),
            )
            .await
            .unwrap();
        self.change(
            owner,
            "role.assign",
            json!({"account_id":id, "role":role, "scope":{"network":self.network}}),
        )
        .await
        .unwrap();
        self.auth.reset_password(handle, &password).unwrap();
        self.auth.login(handle, &password, "fixture").unwrap()
    }

    // Link a staff account to a game character with the in-game confirmation.
    async fn link(&self, owner: &Context, game: &PlayerSession, user: &Issued, name: &str) {
        let lookup = self
            .read(owner, "player.lookup", json!({"name":name}))
            .await
            .unwrap();
        let reference: PlayerRef = serde_json::from_value(lookup).unwrap();
        let proof = self
            .auth
            .verify_external(self.network, "atoll", &user.token)
            .unwrap();
        let start = owner.fresh().with_service(proof);
        let input = json!({"reference":reference, "provider":"atoll"});
        let plan = self
            .plan(&start, "player.link.start", &input)
            .await
            .unwrap();
        let challenge = self
            .apply(&start, "player.link.start", &plan, input)
            .await
            .unwrap();
        let code = challenge["confirmation"].as_str().unwrap();
        let confirm = owner.fresh().with_service(game.link_decision(code, true));
        let input = json!({"reference":reference, "confirmation":code, "accept":true});
        let plan = self
            .plan(&confirm, "player.link.confirm", &input)
            .await
            .unwrap();
        self.apply(&confirm, "player.link.confirm", &plan, input)
            .await
            .unwrap();
    }
}

struct Fixture {
    host: Host,
    supporter: Context,
    moderator: Context,
    staff: PlayerSession,
    target: PlayerSession,
    lobby: InstanceId,
    arena: InstanceId,
    password: String,
    _dir: tempfile::TempDir,
}

const STAFF: &str = "00000000-0000-4000-8000-0000000000a1";
const TARGET: &str = "00000000-0000-4000-8000-0000000000b2";

async fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let host = Host {
        auth: Authenticator::new(store.clone()),
        registry: registry().unwrap(),
        store,
        network: NetworkId::generate(),
    };
    let password = OperationId::generate().to_string();
    host.auth.bootstrap("owner", "Owner", &password).unwrap();
    let owner = host.auth.login("owner", &password, "fixture").unwrap();
    let admin = host.scoped(&owner, None);
    let owner = host.staff(&owner);
    let helper = host.account(&admin, "helper", "supporter").await;
    let warden = host.account(&admin, "warden", "moderator").await;
    let (lobby, arena) = (InstanceId::generate(), InstanceId::generate());
    let staff = host.login("WardenAlt", STAFF, lobby);
    let target = host.login("Suspect", TARGET, arena);
    host.link(&owner, &staff, &warden, "WardenAlt").await;
    Fixture {
        supporter: host.staff(&helper),
        moderator: host.staff(&warden),
        host,
        staff,
        target,
        lobby,
        arena,
        password,
        _dir: dir,
    }
}

async fn directory(f: &Fixture, ctx: &Context, input: Value) -> Result<Value, ApiError> {
    f.host.read(ctx, "player.directory", input).await
}

fn row<'a>(listing: &'a Value, name: &str) -> &'a Value {
    listing["players"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["name"] == name)
        .unwrap_or_else(|| panic!("{name} missing from {listing}"))
}

#[tokio::test]
async fn player_list_keeps_a_concealed_staff_character_out_of_every_directory_count() {
    let f = fixture().await;
    let login = f.host.auth.login("owner", &f.password, "fixture").unwrap();
    let owner = f.host.staff(&login);
    let name = json!({"name":"WardenAlt"});
    let hidden = f
        .host
        .read(&owner, "player.lookup", name.clone())
        .await
        .unwrap();
    f.host
        .change(
            &owner,
            "social.hide",
            json!({"target":hidden,"hidden":true}),
        )
        .await
        .unwrap();
    let log = f
        .host
        .read(
            &f.host.scoped(&login, None),
            "audit.query",
            json!({"operation":"social.hide"}),
        )
        .await
        .unwrap();
    let person = atoll_ops::audit::resource_target(&[hidden.as_str().unwrap().into()]);
    assert_eq!(log["items"][0]["target"], json!(person));

    for reader in [&f.supporter, &f.moderator] {
        let live = directory(&f, reader, json!({"limit":1})).await.unwrap();
        assert_eq!(live["total"], 1);
        assert_eq!(live["players"][0]["name"], "Suspect");
        let page = f
            .host
            .read(reader, "player.list", json!({"limit":1}))
            .await
            .unwrap();
        assert_eq!(page["items"][0]["name"], "Suspect");
        assert!(page["next_cursor"].is_null());
        let summary = f
            .host
            .read(reader, "player.summary", json!({}))
            .await
            .unwrap();
        assert_eq!(summary["known"], 1);
        assert_eq!(summary["online"], 1);
        assert_eq!(summary["active_24h"], 1);
        assert_eq!(summary["sessions_24h"], 1);
        let exactly = json!({"reference":hidden});
        let page = f.host.read(reader, "player.list", exactly).await.unwrap();
        assert_eq!(page, json!({"items":[],"next_cursor":null}));
    }
    // Who has to act on somebody can address them by the exact name. Nobody
    // else learns that the name exists.
    let lookup = async |reader| f.host.read(reader, "player.lookup", name.clone()).await;
    assert_eq!(lookup(&f.moderator).await.unwrap(), hidden);
    assert_eq!(
        lookup(&f.supporter).await.unwrap_err().code,
        ErrorCode::NotFound
    );

    f.host
        .auth
        .player_disconnect(f.staff.subject(), f.staff.session().epoch)
        .unwrap();
    let filter = json!({"prefix":"warden"});
    let page = f
        .host
        .read(&f.supporter, "player.list", filter.clone())
        .await
        .unwrap();
    assert_eq!(page, json!({"items":[],"next_cursor":null}));
    f.host
        .change(
            &owner,
            "social.hide",
            json!({"target":hidden,"hidden":false}),
        )
        .await
        .unwrap();
    let restored = f
        .host
        .read(&f.supporter, "player.list", filter)
        .await
        .unwrap();
    assert_eq!(restored["items"][0]["reference"], hidden);
    assert_eq!(restored["items"][0]["online"], false);
}

#[tokio::test]
async fn losing_session_access_blocks_directory_filters_and_observation_retries() {
    use atoll_ops::{Authority, Principal};
    use atoll_store::WriteTx;

    struct Revoked(Principal);
    impl Authority for Revoked {
        fn generation(&self) -> Option<String> {
            self.0.generation()
        }

        fn policy_revision(&self) -> String {
            self.0.policy_revision()
        }

        fn check(&self, _: &Principal, grant: &str, tx: Option<&WriteTx>) -> Result<(), ApiError> {
            if grant == "players.sessions" && tx.is_some() {
                return Err(ApiError::new(ErrorCode::Forbidden, "Role changed"));
            }
            Ok(())
        }
    }

    let f = fixture().await;
    let moderator = &f.moderator.principal;
    let principal = moderator.clone().authenticated(
        moderator.kind(),
        moderator.credential().unwrap(),
        Revoked(moderator.clone()),
    );
    let revoked = f.host.auth.context(principal);
    for query in [json!({"limit":10}), json!({"limit":10, "world":"absent"})] {
        let error = directory(&f, &revoked, query).await.unwrap_err();
        assert_eq!(error.code, ErrorCode::Forbidden);
    }
    let listing = directory(&f, &f.moderator, json!({"limit":10}))
        .await
        .unwrap();
    let input = json!({"target":target_of(&listing, "Suspect"), "mode":"spectate"});
    let plan = f
        .host
        .plan(&f.moderator, "observe.start", &input)
        .await
        .unwrap();
    let request = f
        .moderator
        .fresh()
        .with_approval(&plan, &f.moderator.principal);
    let call = Call {
        mode: Mode::Apply,
        input,
        plan_id: Some(plan.plan_id),
    };
    f.host
        .registry
        .dispatch(&request, "observe.start", call.clone())
        .await
        .unwrap();
    let mut retry = revoked.with_approval(&plan, &f.moderator.principal);
    retry.request_id = request.request_id;
    let error = f
        .host
        .registry
        .dispatch(&retry, "observe.start", call)
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
}

#[tokio::test]
async fn two_roles_see_different_fields_and_actions_and_follow_changes() {
    let f = fixture().await;
    let mut events = f.host.store.subscribe_from(0);
    let all = json!({"limit":50});
    let helper = directory(&f, &f.supporter, all.clone()).await.unwrap();
    let warden = directory(&f, &f.moderator, all.clone()).await.unwrap();
    assert_eq!(helper["total"], 2);
    let seen = row(&helper, "Suspect");
    assert_eq!(seen["server"], json!(f.arena));
    assert!(seen["session"].is_null());
    assert_eq!(seen["actions"], json!([]));
    let full = row(&warden, "Suspect");
    assert_eq!(full["session"]["epoch"], json!(f.target.session().epoch));
    assert_eq!(full["session"]["destination"]["world"], "lobby");
    assert!(full["session"]["world_confirmed_at"].is_string());
    assert_eq!(
        full["actions"],
        json!(["observe.spectate", "observe.teleport"])
    );
    // Search and filters. Session fields stay behind their grant.
    let found = directory(&f, &f.supporter, json!({"limit":5, "query":"susp"}))
        .await
        .unwrap();
    assert_eq!(found["total"], 1);
    let on_lobby = directory(&f, &f.moderator, json!({"limit":5, "server":f.lobby}))
        .await
        .unwrap();
    assert_eq!(on_lobby["players"][0]["name"], "WardenAlt");
    let proxy = f.target.session().destination.proxy;
    let denied = directory(&f, &f.supporter, json!({"limit":5, "proxy":proxy})).await;
    assert_eq!(denied.unwrap_err().code, ErrorCode::Forbidden);
    let by_proxy = directory(&f, &f.moderator, json!({"limit":5, "proxy":proxy}))
        .await
        .unwrap();
    assert_eq!(by_proxy["total"], 1);

    // Join, transfer and leave each publish a network-only notification.
    let network = f.host.network;
    let mut directory_events = async || {
        loop {
            let event = events.recv().await.unwrap().unwrap();
            if event.topic == DIRECTORY_TOPIC {
                let change: DirectoryEvent = serde_json::from_value(event.payload).unwrap();
                assert_eq!(change.network, network);
                return event.seq;
            }
        }
    };
    let mut last = 0;
    for _ in 0..2 {
        last = directory_events().await;
    }
    let late = f
        .host
        .login("Latecomer", "00000000-0000-4000-8000-0000000000c3", f.lobby);
    assert!(directory_events().await > last);
    assert_eq!(
        directory(&f, &f.supporter, all.clone()).await.unwrap()["total"],
        3
    );
    let moved = f.host.transfer(&late, f.arena);
    directory_events().await;
    let now = directory(&f, &f.moderator, all.clone()).await.unwrap();
    assert_eq!(row(&now, "Latecomer")["server"], json!(f.arena));
    assert_eq!(
        row(&now, "Latecomer")["session"]["epoch"],
        json!(moved.session().epoch)
    );
    f.host
        .auth
        .player_disconnect(moved.subject(), moved.session().epoch)
        .unwrap();
    directory_events().await;
    assert_eq!(directory(&f, &f.supporter, all).await.unwrap()["total"], 2);
}

fn target_of(listing: &Value, name: &str) -> Value {
    let row = row(listing, name);
    json!({
        "reference": row["reference"],
        "epoch": row["session"]["epoch"],
        "destination": row["session"]["destination"],
    })
}

fn snapshot(server: InstanceId) -> Snapshot {
    Snapshot {
        server,
        world: "lobby".into(),
        position: [4.5, 70.0, 12.5],
        rotation: [180.0, 0.0],
        game_mode: GameMode::Survival,
        own_camera: true,
        visible: true,
    }
}

#[tokio::test]
async fn a_stale_action_changes_nothing_and_a_handoff_restores_the_snapshot() {
    let f = fixture().await;
    let listing = directory(&f, &f.moderator, json!({"limit":10}))
        .await
        .unwrap();
    let input = json!({"target":target_of(&listing, "Suspect"), "mode":"spectate"});
    // Supporters can neither see the session nor start an observation.
    let refused = f.host.plan(&f.supporter, "observe.start", &input).await;
    assert_eq!(refused.unwrap_err().code, ErrorCode::Forbidden);
    let plan = f
        .host
        .plan(&f.moderator, "observe.start", &input)
        .await
        .unwrap();
    // The target transfers between review and confirmation.
    let target = f.host.transfer(&f.target, f.lobby);
    let stale = f
        .host
        .apply(&f.moderator, "observe.start", &plan, input.clone())
        .await;
    assert_eq!(stale.unwrap_err().code, ErrorCode::Conflict);
    let none = f
        .host
        .read(&f.moderator, "observe.get", json!({}))
        .await
        .unwrap();
    assert!(none.is_null(), "{none}");
    let stale_plan = f.host.plan(&f.moderator, "observe.start", &input).await;
    assert_eq!(stale_plan.unwrap_err().code, ErrorCode::Conflict);

    // Move the target back to the arena, then start against the fresh row.
    let target = f.host.transfer(&target, f.arena);
    let listing = directory(&f, &f.moderator, json!({"limit":10}))
        .await
        .unwrap();
    let input = json!({"target":target_of(&listing, "Suspect"), "mode":"spectate"});
    let started = f
        .host
        .change(&f.moderator, "observe.start", input.clone())
        .await
        .unwrap();
    assert_eq!(started["stage"], "snapshotting");
    assert_eq!(started["applied"], false);
    let again = f.host.change(&f.moderator, "observe.start", input).await;
    assert_eq!(again.unwrap_err().code, ErrorCode::Conflict);
    // Refused attempts name their target in the audit log like the accepted
    // one does: the same reference, never the player's own.
    let owner = f.host.auth.login("owner", &f.password, "fixture").unwrap();
    let admin = f.host.scoped(&owner, None);
    let audit = f
        .host
        .read(
            &admin,
            "audit.query",
            json!({"limit":50, "operation":"observe.start"}),
        )
        .await
        .unwrap();
    let rows = audit["items"].as_array().unwrap();
    let accepted = rows.iter().find(|r| r["outcome"] == "success").unwrap();
    for outcome in ["denied", "failed"] {
        let mut refused = rows.iter().filter(|r| r["outcome"] == outcome).peekable();
        assert!(refused.peek().is_some(), "{audit}");
        assert!(refused.all(|r| r["target"] == accepted["target"]));
    }
    assert_ne!(accepted["target"], "observe.start");
    let suspect = row(&listing, "Suspect")["reference"].as_str().unwrap();
    assert!(!audit.to_string().contains(suspect));

    let staff = f.staff.session().destination.clone();
    let reference: PlayerRef =
        serde_json::from_value(row(&listing, "WardenAlt")["reference"].clone()).unwrap();
    let report = |signal| {
        f.host
            .auth
            .observation_report(f.host.network, reference, signal)
            .unwrap()
            .unwrap()
    };
    let taken = snapshot(staff.backend);
    let (_, effects) = report(Signal::Snapshot(taken.clone()));
    assert_eq!(effects, [Effect::Transfer { server: f.arena }]);
    // The proxy's completed transfer reaches the observation through the
    // session authority, not through a separate report.
    let moved = f.host.transfer(&f.staff, f.arena);
    let view = f
        .host
        .read(&f.moderator, "observe.get", json!({}))
        .await
        .unwrap();
    assert_eq!(view["stage"], "awaiting_ready");
    assert_eq!(view["applied"], false);
    // Race: the target moves before the destination acknowledges.
    let old = target.session().epoch;
    f.host.transfer(&target, f.lobby);
    let (observation, effects) = report(Signal::Ready {
        server: f.arena,
        target: old,
    });
    assert_eq!(effects, [Effect::Restore(taken.clone())]);
    assert_eq!(
        observation.stage,
        Stage::Restoring {
            outcome: Outcome::TargetMoved
        }
    );
    assert!(!observation.applied());
    // The staff character reconnects before the restore is confirmed: the
    // snapshot survives the server switch and the restore is repeated.
    f.host
        .auth
        .player_disconnect(moved.subject(), moved.session().epoch)
        .unwrap();
    f.host.login("WardenAlt", STAFF, f.arena);
    let view = f
        .host
        .read(&f.moderator, "observe.get", json!({}))
        .await
        .unwrap();
    assert_eq!(view["stage"]["restoring"]["outcome"], "target_moved");
    let (observation, effects) = report(Signal::Restored);
    assert_eq!(
        observation.stage,
        Stage::Closed {
            outcome: Outcome::TargetMoved,
            restored: true
        }
    );
    assert_eq!(effects.len(), 1);
}

#[tokio::test]
async fn observation_requires_a_linked_online_character_and_restores_on_disconnect() {
    let f = fixture().await;
    let listing = directory(&f, &f.moderator, json!({"limit":10}))
        .await
        .unwrap();
    let input = json!({"target":target_of(&listing, "Suspect"), "mode":"teleport"});
    // Own character is refused.
    let own = json!({"target":target_of(&listing, "WardenAlt"), "mode":"teleport"});
    let refused = f.host.plan(&f.moderator, "observe.start", &own).await;
    assert_eq!(refused.unwrap_err().code, ErrorCode::InvalidInput);
    // Offline staff character.
    f.host
        .auth
        .player_disconnect(f.staff.subject(), f.staff.session().epoch)
        .unwrap();
    let offline = f.host.plan(&f.moderator, "observe.start", &input).await;
    assert_eq!(offline.unwrap_err().code, ErrorCode::Conflict);
    let staff = f.host.login("WardenAlt", STAFF, f.lobby);
    f.host
        .change(&f.moderator, "observe.start", input)
        .await
        .unwrap();
    let reference: PlayerRef =
        serde_json::from_value(row(&listing, "WardenAlt")["reference"].clone()).unwrap();
    let taken = snapshot(f.lobby);
    f.host
        .auth
        .observation_report(f.host.network, reference, Signal::Snapshot(taken.clone()))
        .unwrap();
    // Disconnect during the transfer stage restores on the next login.
    f.host
        .auth
        .player_disconnect(staff.subject(), staff.session().epoch)
        .unwrap();
    let view = f
        .host
        .read(&f.moderator, "observe.get", json!({}))
        .await
        .unwrap();
    assert_eq!(view["stage"]["restoring"]["outcome"], "disconnected");
    f.host.login("WardenAlt", STAFF, f.lobby);
    let (observation, effects) = f
        .host
        .auth
        .observation_report(f.host.network, reference, Signal::Restored)
        .unwrap()
        .unwrap();
    assert_eq!(effects.len(), 1);
    assert_eq!(observation.snapshot, Some(taken));
    // The observation is closed; a late acknowledgement changes nothing.
    assert!(
        f.host
            .auth
            .observation_report(
                f.host.network,
                reference,
                Signal::Ready {
                    server: f.arena,
                    target: f.target.session().epoch
                }
            )
            .unwrap()
            .is_none()
    );
    // Stopping a finished observation reports its final state.
    let stopped = f
        .host
        .change(&f.moderator, "observe.stop", json!({}))
        .await
        .unwrap();
    assert_eq!(stopped["stage"]["closed"]["restored"], true);
}

#[tokio::test]
async fn a_code_from_studio_links_the_character_that_types_it_once() {
    let f = fixture().await;
    // The fixture links its moderator without asking whether the character
    // acts for the account, like links from before that question. Such a link
    // gives no rights in the game, until the same character confirms again.
    let Subject { network, player } = f.staff.subject();
    let acting = || f.host.auth.linked_staff(network, player.0);
    assert!(acting().is_err());
    let renewed = f
        .host
        .change(&f.moderator, "observe.link", json!({}))
        .await
        .unwrap();
    let command = renewed["command"].as_str().unwrap();
    let code = command.strip_prefix("/link ").unwrap().to_owned();
    let answer = |command| f.host.auth.game_command(&f.staff, command).unwrap();
    assert!(answer(Command::Link(code)).contains("acts for the account"));
    assert!(acting().is_err());
    assert!(answer(Command::ConfirmLink).contains("now linked"));
    assert_eq!(acting().unwrap().id, f.moderator.principal.id);
    let linked = f.host.plan(&f.moderator, "observe.link", &json!({})).await;
    assert_eq!(linked.unwrap_err().code, ErrorCode::Conflict);
    let refused = f.host.plan(&f.supporter, "observe.link", &json!({})).await;
    assert_eq!(refused.unwrap_err().code, ErrorCode::Forbidden);

    let owner = f.host.auth.login("owner", &f.password, "fixture").unwrap();
    let admin = f.host.scoped(&owner, None);
    // A builder links a character without the right to observe players.
    let mason = f.host.account(&admin, "mason", "builder").await;
    let mason = f.host.staff(&mason);
    let refused = f.host.plan(&mason, "observe.link", &json!({})).await;
    assert_eq!(refused.unwrap_err().code, ErrorCode::Forbidden);
    let own = f
        .host
        .change(&mason, "build.link", json!({}))
        .await
        .unwrap();
    assert!(own["command"].as_str().unwrap().starts_with("/link "));
    let scout = f.host.account(&admin, "scout", "moderator").await;
    let staff = f.host.staff(&scout);
    let game = f
        .host
        .login("ScoutAlt", "00000000-0000-4000-8000-0000000000c3", f.lobby);
    let listing = directory(&f, &staff, json!({"limit":10})).await.unwrap();
    let start = json!({"target":target_of(&listing, "Suspect"), "mode":"spectate"});
    let unlinked = f.host.plan(&staff, "observe.start", &start).await;
    assert_eq!(unlinked.unwrap_err().code, ErrorCode::Conflict);

    let first = f
        .host
        .change(&staff, "observe.link", json!({}))
        .await
        .unwrap();
    let second = f
        .host
        .change(&staff, "observe.link", json!({}))
        .await
        .unwrap();
    let code = |answer: &Value| {
        let command = answer["command"].as_str().unwrap();
        command.strip_prefix("/link ").unwrap().to_owned()
    };
    let run = |command| f.host.auth.game_command(&game, command).unwrap();
    let redeem = |code: String| run(Command::Link(code));
    // A newer code replaces the first, and an unknown one links nothing.
    assert!(redeem(code(&first)).starts_with("Unknown or expired"));
    assert!(redeem("AAAAAAAAAAAA".into()).starts_with("Unknown or expired"));
    assert!(f.host.plan(&staff, "observe.start", &start).await.is_err());
    assert!(run(Command::ConfirmLink).starts_with("Nothing to confirm"));

    // The code alone links nothing. The player sees whose account it is, and
    // another player cannot answer for them.
    let question = redeem(code(&second));
    assert!(question.contains("scout") && question.contains("/link confirm"));
    assert!(question.contains("acts for the account"), "{question}");
    assert!(f.host.plan(&staff, "observe.start", &start).await.is_err());
    let confirm = f.host.auth.game_command(&f.target, Command::ConfirmLink);
    assert!(confirm.unwrap().starts_with("Nothing to confirm"));
    assert!(redeem(code(&second)).starts_with("Unknown or expired"));
    assert!(run(Command::ConfirmLink).contains("now linked"));
    assert!(run(Command::ConfirmLink).starts_with("Nothing to confirm"));
    f.host.plan(&staff, "observe.start", &start).await.unwrap();
    let linked = f.host.plan(&staff, "observe.link", &json!({})).await;
    assert_eq!(linked.unwrap_err().code, ErrorCode::Conflict);

    // The player takes it back without any staff permission.
    assert!(run(Command::RemoveLink).contains("no longer linked"));
    assert!(run(Command::RemoveLink).contains("not linked"));
    assert!(f.host.plan(&staff, "observe.start", &start).await.is_err());
    f.host
        .plan(&staff, "observe.link", &json!({}))
        .await
        .unwrap();
}

#[tokio::test]
async fn only_the_proxy_holding_the_staff_character_gets_and_reports_its_work() {
    let f = fixture().await;
    let network = f.host.network;
    let proxy = f.staff.session().destination.proxy;
    let work = |proxy| {
        f.host
            .auth
            .observation_work(network, proxy, atoll_types::Timestamp::now())
            .unwrap()
    };
    assert!(work(proxy).is_empty());
    let listing = directory(&f, &f.moderator, json!({"limit":10}))
        .await
        .unwrap();
    let input = json!({"target":target_of(&listing, "Suspect"), "mode":"spectate"});
    f.host
        .change(&f.moderator, "observe.start", input.clone())
        .await
        .unwrap();
    assert!(work(InstanceId::generate()).is_empty());
    let found = work(proxy).remove(0);
    assert_eq!(found.effects, [Effect::CaptureSnapshot { server: f.lobby }]);
    assert_eq!(found.epoch, f.target.session().epoch);
    let report = |proxy, started, signal| {
        f.host
            .auth
            .observation_reported(network, proxy, found.staff, started, signal)
    };
    let taken = Signal::Snapshot(snapshot(f.lobby));
    // Another proxy, or a report about an earlier observation, does nothing.
    let other = InstanceId::generate();
    let earlier = "2026-01-01T00:00:00Z".parse().unwrap();
    assert!(
        report(other, found.started, taken.clone())
            .unwrap()
            .is_empty()
    );
    assert!(report(proxy, earlier, taken.clone()).unwrap().is_empty());
    // A proxy cannot claim a transfer or a stop.
    assert!(report(proxy, found.started, Signal::Stop).is_err());
    assert_eq!(
        report(proxy, found.started, taken.clone()).unwrap(),
        [Effect::Transfer { server: f.arena }]
    );
    // The target leaves while the staff character is on its way: the next
    // look ends the handoff without waiting for the stage's timeout.
    f.host.transfer(&f.target, f.lobby);
    let found = work(proxy).remove(0);
    assert_eq!(found.effects, [Effect::Restore(snapshot(f.lobby))]);
    let effects = report(proxy, found.started, Signal::HomeLost).unwrap();
    assert_eq!(effects.len(), 1);
    let view = f
        .host
        .read(&f.moderator, "observe.get", json!({}))
        .await
        .unwrap();
    assert_eq!(view["stage"]["closed"]["restored"], false);
    assert!(work(proxy).is_empty());
}

#[tokio::test]
async fn losing_the_grant_ends_a_running_observation() {
    let f = fixture().await;
    let listing = directory(&f, &f.moderator, json!({"limit":10}))
        .await
        .unwrap();
    let input = json!({"target":target_of(&listing, "Suspect"), "mode":"spectate"});
    f.host
        .change(&f.moderator, "observe.start", input)
        .await
        .unwrap();
    let proxy = f.staff.session().destination.proxy;
    let work = || {
        f.host
            .auth
            .observation_work(f.host.network, proxy, atoll_types::Timestamp::now())
            .unwrap()
    };
    let found = work().remove(0);
    f.host
        .auth
        .observation_reported(
            f.host.network,
            proxy,
            found.staff,
            found.started,
            Signal::Snapshot(snapshot(f.lobby)),
        )
        .unwrap();
    let owner = f.host.auth.login("owner", &f.password, "fixture").unwrap();
    let admin = f.host.scoped(&owner, None);
    f.host
        .change(
            &admin,
            "role.assign",
            json!({"account_id":f.moderator.principal.id, "role":"moderator",
                "scope":{"network":f.host.network}, "remove":true}),
        )
        .await
        .unwrap();
    let found = work().remove(0);
    assert_eq!(found.effects, [Effect::Restore(snapshot(f.lobby))]);
}

#[tokio::test]
async fn erasing_a_staff_character_ends_only_its_own_observation() {
    let f = fixture().await;
    let network = f.host.network;
    // A second staff member on the same proxy as the first.
    let owner = f.host.auth.login("owner", &f.password, "fixture").unwrap();
    let keeper = f
        .host
        .account(&f.host.scoped(&owner, None), "keeper", "moderator")
        .await;
    let player = "00000000-0000-4000-8000-0000000000c3";
    let second = f.host.login("KeeperAlt", player, f.lobby);
    f.host
        .link(&f.host.staff(&owner), &second, &keeper, "KeeperAlt")
        .await;
    let keeper = f.host.staff(&keeper);

    let listing = directory(&f, &f.moderator, json!({"limit":10}))
        .await
        .unwrap();
    let input = json!({"target":target_of(&listing, "Suspect"), "mode":"spectate"});
    let work = |proxy, now| f.host.auth.observation_work(network, proxy, now).unwrap();
    let begin = async |staff: &Context, session: &PlayerSession| {
        f.host
            .change(staff, "observe.start", input.clone())
            .await
            .unwrap();
        let proxy = session.session().destination.proxy;
        let found = work(proxy, atoll_types::Timestamp::now()).remove(0);
        let taken = Signal::Snapshot(snapshot(f.lobby));
        f.host
            .auth
            .observation_reported(network, proxy, found.staff, found.started, taken)
            .unwrap();
        (proxy, found)
    };
    let (_, first) = begin(&f.moderator, &f.staff).await;

    // The first staff member leaves in the middle and is erased.
    let subject = f.staff.subject();
    f.host
        .auth
        .player_disconnect(subject, f.staff.session().epoch)
        .unwrap();
    let stage = |staff| {
        let found = f.host.auth.observation(network, staff).unwrap();
        found.map(|o| o.stage)
    };
    assert!(matches!(stage(first.staff), Some(Stage::Restoring { .. })));
    f.host
        .store
        .write(|tx| {
            atoll_auth::players::privacy::PrivacyRegistry::default().erase(tx, subject)?;
            Ok(())
        })
        .unwrap();
    assert_eq!(stage(first.staff), None);

    // A row an older version left behind neither stops nor outlives the poll.
    let orphan = PlayerRef::generate();
    let left = atoll_moderation::observe::Observation::start(
        atoll_moderation::observe::Mode::Spectate,
        orphan,
        f.lobby,
        f.target.session().epoch,
        f.arena,
        atoll_types::Timestamp::now(),
    )
    .0;
    f.host
        .store
        .write(|tx| {
            atoll_moderation::observe::save(tx, network, orphan, &left)?;
            Ok(())
        })
        .unwrap();
    let (proxy, second) = begin(&keeper, &second).await;
    assert_eq!(stage(orphan), None);

    // The other observation still times out and restores.
    let later = atoll_types::Timestamp::now()
        .checked_add(std::time::Duration::from_secs(16))
        .unwrap();
    let found = work(proxy, later).remove(0);
    assert_eq!(found.effects, [Effect::Restore(snapshot(f.lobby))]);
    f.host
        .auth
        .observation_reported(
            network,
            proxy,
            second.staff,
            second.started,
            Signal::Restored,
        )
        .unwrap();
    assert!(matches!(
        stage(second.staff),
        Some(Stage::Closed { restored: true, .. })
    ));
}

#[tokio::test]
async fn a_hidden_person_causes_one_event_when_hidden_or_shown_and_none_in_between() {
    let f = fixture().await;
    let login = f.host.auth.login("owner", &f.password, "fixture").unwrap();
    let owner = f.host.staff(&login);
    let reference = f
        .host
        .read(&owner, "player.lookup", json!({"name":"WardenAlt"}))
        .await
        .unwrap();
    let hide = async |hidden: bool| {
        let input = json!({"target":reference, "hidden":hidden});
        f.host.change(&owner, "social.hide", input).await.unwrap();
    };
    let mut events = f.host.store.subscribe_from(0);
    let mut seen = 0;
    // Count directory events up to the present. The marker ends each wait.
    let mut count = async || {
        let tail = f
            .host
            .store
            .write(|tx| {
                tx.append("test.marker", json!({}))?;
                Ok(())
            })
            .map(|()| f.host.store.read(ReadTransaction::outbox_tail).unwrap())
            .unwrap();
        let before = seen;
        loop {
            let event = events.recv().await.unwrap().unwrap();
            seen += usize::from(event.topic == DIRECTORY_TOPIC);
            if event.seq == tail {
                return seen - before;
            }
        }
    };
    count().await;
    hide(true).await;
    assert_eq!(count().await, 1);
    hide(true).await;
    assert_eq!(count().await, 0);
    let moved = f.host.transfer(&f.staff, f.arena);
    f.host
        .auth
        .player_disconnect(moved.subject(), moved.session().epoch)
        .unwrap();
    let back = f
        .host
        .login("WardenAlt", &moved.subject().player.to_string(), f.lobby);
    assert_eq!(count().await, 0);
    hide(false).await;
    assert_eq!(count().await, 1);
    f.host.transfer(&back, f.arena);
    assert_eq!(count().await, 1);
}

/// Grants that stay as they are.
struct Granted;

impl Authority for Granted {
    fn check(&self, _: &Principal, _: &str, _: Option<&WriteTx>) -> Result<(), ApiError> {
        Ok(())
    }
}

#[tokio::test]
async fn a_hidden_person_is_found_only_by_those_who_act_or_answer_for_their_data() {
    let f = fixture().await;
    let h = &f.host;
    // The account of the moderator, whose character is online, with chosen grants.
    let with = |grants: &[&str]| {
        let id = f.moderator.principal.id.clone();
        let mut principal = Principal::new(id, grants.iter().copied()).authenticated(
            PrincipalKind::Staff,
            TokenId::generate(),
            Granted,
        );
        principal.scope = format!("network:{}", h.network);
        h.auth.context(principal)
    };
    let watching = ["players.read", "players.sessions", "moderation.observe"];
    let listing = directory(&f, &f.moderator, json!({"limit":10})).await;
    let target = target_of(&listing.unwrap(), "Suspect");
    let subject = json!({"reference":target["reference"]});
    let observe = json!({"target":target, "mode":"teleport"});
    let name = json!({"name":"Suspect"});
    let watcher = with(&watching);
    h.read(&watcher, "player.sessions", subject.clone())
        .await
        .unwrap();
    h.plan(&watcher, "observe.start", &observe).await.unwrap();

    let login = h.auth.login("owner", &f.password, "fixture").unwrap();
    let hide = json!({"target":target["reference"], "hidden":true});
    h.change(&h.staff(&login), "social.hide", hide)
        .await
        .unwrap();
    for (operation, input) in [("player.lookup", &name), ("player.sessions", &subject)] {
        let refused = h.read(&watcher, operation, input.clone()).await;
        assert_eq!(refused.unwrap_err().code, ErrorCode::NotFound);
    }
    let refused = h.plan(&watcher, "observe.start", &observe).await;
    assert_eq!(refused.unwrap_err().code, ErrorCode::NotFound);

    let session = json!({"name":"Suspect", "session":true});
    for grant in ["privacy.export", "privacy.erase"] {
        let officer = with(&["players.read", grant]);
        let found = h.read(&officer, "player.lookup", name.clone()).await;
        assert_eq!(found.unwrap(), target["reference"]);
        let refused = h.read(&officer, "player.lookup", session.clone()).await;
        assert_eq!(refused.unwrap_err().code, ErrorCode::Forbidden);
    }
    // A kick needs the live session, which no directory shows.
    let found = h
        .read(&f.moderator, "player.lookup", session.clone())
        .await
        .unwrap();
    let epoch = f.target.session().epoch;
    assert_eq!(
        found,
        json!({"reference":target["reference"], "session":epoch})
    );
    h.auth.player_disconnect(f.target.subject(), epoch).unwrap();
    let away = h.read(&f.moderator, "player.lookup", session).await;
    assert!(away.unwrap()["session"].is_null());
}

#[tokio::test]
async fn a_name_goes_to_its_new_owner_and_everything_else_stays_with_the_person() {
    const NEXT: &str = "00000000-0000-4000-8000-0000000000c3";
    // A ban on either of the two hits that person, whatever they are called.
    for old_is_banned in [true, false] {
        let f = fixture().await;
        let h = &f.host;
        let login = h.auth.login("owner", &f.password, "fixture").unwrap();
        let owner = h.staff(&login);
        let lookup = async |name: &str| {
            let input = json!({"name":name});
            h.read(&owner, "player.lookup", input).await
        };
        let old: PlayerRef = serde_json::from_value(lookup("Suspect").await.unwrap()).unwrap();
        // The old holder is still online here, and offline in the other round.
        if old_is_banned {
            let epoch = f.target.session().epoch;
            h.auth.player_disconnect(f.target.subject(), epoch).unwrap();
        }
        h.login("suspect", NEXT, f.lobby);
        let new: PlayerRef = serde_json::from_value(lookup("SUSPECT").await.unwrap()).unwrap();
        assert_ne!(old, new);

        let banned = if old_is_banned { old } else { new };
        ban(h, banned);
        let hit = |player: PlayerRef| {
            let snapshot = Feed::new(h.store.clone(), h.network).snapshot().unwrap();
            snapshot
                .policies
                .get(&player)
                .is_some_and(|policy| !policy.restrictions.is_empty())
        };
        assert_eq!((hit(old), hit(new)), (old_is_banned, !old_is_banned));

        // Completing the name must not hide the former holder.
        for prefix in ["sus", "SUSPECT"] {
            let input = json!({"prefix":prefix});
            let page = h.read(&owner, "player.list", input).await.unwrap();
            let mut rows: Vec<_> = page["items"]
                .as_array()
                .unwrap()
                .iter()
                .map(|row| (row["reference"].clone(), row["former_name"] == true))
                .collect();
            rows.sort_by_key(|(_, former)| *former);
            assert_eq!(rows, [(json!(new), false), (json!(old), true)]);
        }
        let input = json!({"reference":old});
        let page = h.read(&owner, "player.list", input.clone()).await.unwrap();
        assert_eq!(page["items"][0]["name"], "Suspect");
        let names = h.read(&owner, "player.history", input.clone()).await;
        assert!(!names.unwrap()["names"][0]["valid_until"].is_null());

        // They return under their new name as the same person.
        h.login("Renamed", TARGET, f.lobby);
        assert_eq!(lookup("Renamed").await.unwrap(), json!(old));
        assert_eq!(lookup("Suspect").await.unwrap(), json!(new));
        let page = h.read(&owner, "player.list", input).await.unwrap();
        assert!(page["items"][0].get("former_name").is_none());
        let page = h.read(&owner, "player.list", json!({"prefix":"sus"})).await;
        assert_eq!(page.unwrap()["items"].as_array().unwrap().len(), 1);
        assert_eq!((hit(old), hit(new)), (old_is_banned, !old_is_banned));

        // The name can come back the same way.
        h.login("Suspect", TARGET, f.lobby);
        assert_eq!(lookup("Suspect").await.unwrap(), json!(old));
    }
}

fn ban(host: &Host, subject: PlayerRef) {
    let staff = AccountId::generate();
    let now = Timestamp::now();
    let mut policy = NetworkPolicy::default();
    policy.staff.insert(staff, RoleLimits::network(1, 3600));
    let issue = Issue {
        subject,
        expected_revision: 0,
        case_id: CaseId::generate(),
        reason: "Synthetic policy violation".into(),
        address: None,
        kind: SanctionKind::Ban,
        scope: SanctionScope::Network,
        explanation: Explanation::plain("Access suspended"),
        starts_at: now,
        expires_at: now.checked_add(Duration::from_secs(600)),
    };
    let confirmation = Confirmation {
        requester: staff,
        reviewer: staff,
        permanent: false,
    };
    host.store
        .write(|tx| {
            configure(tx, host.network, &policy, 0)?;
            let change = Change::Issue(&issue);
            commit(tx, host.network, confirmation, change, now)?;
            Ok(())
        })
        .unwrap();
}

#[test]
fn a_name_that_nobody_verified_stays_with_its_first_holder() {
    let dir = tempfile::tempdir().unwrap();
    let auth = Authenticator::new(Store::open(dir.path()).unwrap());
    let network = NetworkId::generate();
    let login = |player: &str, name: &str| {
        let player = player.parse().unwrap();
        let profile = Profile {
            name: name.into(),
            skin: None,
        };
        let destination = Destination {
            proxy: InstanceId::generate(),
            backend: InstanceId::generate(),
            world: "lobby".into(),
        };
        auth.player_login(Subject { network, player }, profile, destination)
    };
    login(TARGET, "Holder").unwrap();
    // An offline proxy derives version 3 identifiers from the name as typed.
    let claimed = login("00000000-0000-3000-8000-0000000000c3", "holder");
    assert_eq!(claimed.err().map(|e| e.code), Some(ErrorCode::Conflict));

    // Both editions can use the same base name. Only an authenticated
    // account can take over a marked name, even on a local network.
    let xbox = "61746f6c-6c00-8001-8000-0000000000b2";
    let local = "61746f6c-6c00-8002-8000-0000000000b2";
    assert!(login(TARGET, ".Holder").is_err());
    assert!(login(xbox, "Holder").is_err());
    assert!(login(xbox, ".two words").is_err());
    login(xbox, ".Holder").unwrap();
    assert_eq!(
        login(local, ".holder").err().map(|e| e.code),
        Some(ErrorCode::Conflict)
    );
    login(local, ".Visitor").unwrap();
}
